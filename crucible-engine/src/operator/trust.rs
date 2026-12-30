//! Explains what a principal has earned, and withdraws trust entirely.

use chrono::{DateTime, Utc};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use super::{OperatorError, check_name, check_text, grants::revoke_active};
use crate::{calibrate::Merit, gate::TrustTier};

/// What a principal earned in one namespace, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Earned {
    pub namespace: String,
    pub principal_type: String,
    pub tier: TrustTier,
    pub merit: Merit,
    pub calculated_at: DateTime<Utc>,
    /// Up to 100 of each kind, oldest first.
    pub confirmed: Vec<NamedFact>,
    pub contradicted: Vec<NamedFact>,
    /// Oldest first.
    pub changes: Vec<TierChange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedFact {
    pub id: Uuid,
    pub statement: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierChange {
    pub at: DateTime<Utc>,
    pub from: String,
    pub to: String,
}

/// A time an operator withdrew everything a principal had recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Distrust {
    pub namespace: String,
    pub at: DateTime<Utc>,
    pub by: String,
    pub reason: String,
}

/// Everything on record about a principal's own trust. Grants are separate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustRecord {
    pub earned: Vec<Earned>,
    pub distrusts: Vec<Distrust>,
}

/// Reads a principal's trust as calibration last left it.
pub async fn show(
    connection: &mut PgConnection,
    principal_id: &str,
) -> Result<TrustRecord, OperatorError> {
    // One moment for all of it.
    let mut transaction = connection
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let rows = sqlx::query!(
        "SELECT t.namespace, p.principal_type, t.trust_tier, t.confirmed_facts,
                t.independent_sources, t.contradicted_facts, t.first_confirmed_at,
                t.calculated_at
         FROM crucible_principal_trust t JOIN crucible_principals p USING (principal_id)
         WHERE principal_id = $1 ORDER BY t.namespace",
        principal_id,
    )
    .fetch_all(&mut *transaction)
    .await?;

    let mut earned = Vec::new();
    for row in rows {
        let count = |value: i32| usize::try_from(value).unwrap_or_default();
        let changes = sqlx::query_as!(
            TierChange,
            r#"SELECT changed_at AS at, previous_tier AS "from", new_tier AS "to"
               FROM crucible_trust_changes WHERE principal_id = $1 AND namespace = $2
               ORDER BY changed_at, id"#,
            principal_id,
            row.namespace,
        )
        .fetch_all(&mut *transaction)
        .await?;
        let mut evidence = async |kind: &str| {
            sqlx::query_as!(
                NamedFact,
                r#"SELECT f.id, f.statement
                   FROM crucible_principal_trust t
                   CROSS JOIN LATERAL jsonb_array_elements_text(t.evidence -> $3::text)
                       WITH ORDINALITY AS named (id, position)
                   JOIN crucible_facts f ON f.id = named.id::uuid
                   WHERE t.principal_id = $1 AND t.namespace = $2
                   ORDER BY named.position"#,
                principal_id,
                row.namespace,
                kind,
            )
            .fetch_all(&mut *transaction)
            .await
        };
        let confirmed = evidence("confirmed").await?;
        let contradicted = evidence("contradicted").await?;
        earned.push(Earned {
            principal_type: row.principal_type,
            tier: TrustTier::parse(&row.trust_tier).ok_or_else(|| {
                OperatorError::Conflict("the database holds an unknown trust tier".to_owned())
            })?,
            merit: Merit {
                confirmed: count(row.confirmed_facts),
                sources: count(row.independent_sources),
                contradicted: count(row.contradicted_facts),
                first_confirmed_at: row.first_confirmed_at,
            },
            calculated_at: row.calculated_at,
            namespace: row.namespace,
            confirmed,
            contradicted,
            changes,
        });
    }
    let distrusts = sqlx::query_as!(
        Distrust,
        r#"SELECT namespace, distrusted_at AS at, distrusted_by AS "by", reason
           FROM crucible_distrusts WHERE principal_id = $1 ORDER BY distrusted_at, id"#,
        principal_id,
    )
    .fetch_all(&mut *transaction)
    .await?;
    Ok(TrustRecord { earned, distrusts })
}

/// Withdraws all trust in a principal in a namespace, including in everything
/// it has recorded there so far. Its own access ends at once; the next
/// calibration works out what else depended on it. Cannot be undone.
///
/// Returns whether a grant was revoked too.
pub async fn distrust(
    connection: &mut PgConnection,
    principal_id: &str,
    namespace: &str,
    reason: &str,
    operator: &str,
) -> Result<bool, OperatorError> {
    check_name("the principal ID", principal_id)?;
    check_name("the operator name", operator)?;
    check_text("the reason", reason)?;
    let mut transaction = connection.begin().await?;
    let declared = sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM crucible_namespaces WHERE namespace = $1
           ) AS "exists!""#,
        namespace,
    )
    .fetch_one(&mut *transaction)
    .await?;
    if !declared {
        return Err(OperatorError::Invalid(format!(
            "namespace \"{namespace}\" is not declared"
        )));
    }
    let revoked =
        revoke_active(&mut transaction, principal_id, namespace, reason, operator).await?;
    sqlx::query!(
        "INSERT INTO crucible_distrusts (principal_id, namespace, reason, distrusted_by)
         VALUES ($1, $2, $3, $4)",
        principal_id,
        namespace,
        reason,
        operator,
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(revoked)
}
