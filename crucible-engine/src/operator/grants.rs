//! Grants and revokes trust. README.md, "Operator Grants", gives the rules; the
//! database enforces them.

use chrono::{DateTime, Utc};
use sqlx::{Connection, PgConnection};

use super::{OperatorError, check_name, check_text};
use crate::gate::{
    Depth, Floors, GateConfig, Grant, NamespacePolicy, PrincipalType, Sensitivity, TrustTier,
    namespace_limit,
};

/// Longest a grant can last.
pub const MAX_DAYS: u16 = 90;

/// A grant to make.
#[derive(Debug, Clone)]
pub struct NewGrant {
    pub principal_id: String,
    pub principal_type: PrincipalType,
    pub namespace: String,
    pub days: u16,
    pub reason: String,
}

/// What a grant would change: the deepest read in the namespace, before the
/// role class's own limit. `None` means no read at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Effect {
    pub before: Option<Depth>,
    pub after: Option<Depth>,
}

/// A grant as recorded.
#[derive(Debug, Clone)]
pub struct RecordedGrant {
    pub principal_id: String,
    pub namespace: String,
    pub trust_tier: String,
    pub reason: String,
    pub granted_by: String,
    pub granted_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub revoked_by: Option<String>,
    pub revoke_reason: Option<String>,
    pub active: bool,
}

/// Checks a grant and works out its effect, without making it.
pub async fn preview(
    connection: &mut PgConnection,
    config: &GateConfig,
    grant: &NewGrant,
) -> Result<Effect, OperatorError> {
    check_name("the principal ID", &grant.principal_id)?;
    check_text("the reason", &grant.reason)?;
    if !(1..=MAX_DAYS).contains(&grant.days) {
        return Err(OperatorError::Invalid(format!(
            "a grant must last between 1 and {MAX_DAYS} days"
        )));
    }

    let namespace = sqlx::query!(
        "SELECT sensitivity_class, min_confidence_episodic, min_confidence_semantic,
                min_confidence_procedural
         FROM crucible_namespaces WHERE namespace = $1",
        grant.namespace,
    )
    .fetch_optional(&mut *connection)
    .await?
    .ok_or_else(|| {
        OperatorError::Invalid(format!("namespace \"{}\" is not declared", grant.namespace))
    })?;
    let policy = NamespacePolicy {
        sensitivity: Sensitivity::parse(&namespace.sensitivity_class)
            .ok_or_else(|| unknown("sensitivity class"))?,
        floors: Floors {
            episodic: namespace.min_confidence_episodic,
            semantic: namespace.min_confidence_semantic,
            procedural: namespace.min_confidence_procedural,
        },
    };

    let principal = sqlx::query!(
        r#"SELECT p.principal_type, t.trust_tier AS "earned_tier?",
                  g.trust_tier AS "granted_tier?"
           FROM crucible_principals p
           LEFT JOIN crucible_principal_trust t
               ON t.principal_id = p.principal_id AND t.namespace = $2
           LEFT JOIN crucible_trust_grants g
               ON g.principal_id = p.principal_id AND g.namespace = $2
               AND g.revoked_at IS NULL AND g.expires_at > now()
           WHERE p.principal_id = $1"#,
        grant.principal_id,
        grant.namespace,
    )
    .fetch_optional(&mut *connection)
    .await?;
    let (earned, current) = match principal {
        None => (TrustTier::Unverified, TrustTier::Unverified),
        Some(principal) => {
            if principal.principal_type != grant.principal_type.as_str() {
                return Err(OperatorError::Conflict(format!(
                    "\"{}\" is recorded as type \"{}\", not \"{}\"",
                    grant.principal_id,
                    principal.principal_type,
                    grant.principal_type.as_str()
                )));
            }
            let tier = |text: &str| TrustTier::parse(text).ok_or_else(|| unknown("trust tier"));
            let earned = principal
                .earned_tier
                .as_deref()
                .map_or(Ok(TrustTier::Unverified), tier)?;
            let granted = principal.granted_tier.as_deref().map(tier).transpose()?;
            (
                earned,
                granted.map_or(earned, |granted| granted.max(earned)),
            )
        }
    };

    Ok(Effect {
        before: namespace_limit(&policy, current, config),
        after: namespace_limit(&policy, earned.max(Grant::TIER), config),
    })
}

/// Makes a grant, replacing any earlier one for the same principal and
/// namespace. Returns when it expires.
pub async fn grant(
    connection: &mut PgConnection,
    config: &GateConfig,
    grant: &NewGrant,
    operator: &str,
) -> Result<DateTime<Utc>, OperatorError> {
    check_name("the operator name", operator)?;
    let mut transaction = connection.begin().await?;
    preview(&mut transaction, config, grant).await?;

    sqlx::query!(
        "INSERT INTO crucible_principals (principal_id, principal_type) VALUES ($1, $2)
         ON CONFLICT DO NOTHING",
        grant.principal_id,
        grant.principal_type.as_str(),
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query!(
        "UPDATE crucible_trust_grants
         SET revoked_by = $3, revoke_reason = 'Replaced by a new grant'
         WHERE principal_id = $1 AND namespace = $2 AND revoked_at IS NULL",
        grant.principal_id,
        grant.namespace,
        operator,
    )
    .execute(&mut *transaction)
    .await?;
    let expires_at = sqlx::query_scalar!(
        "INSERT INTO crucible_trust_grants
             (principal_id, namespace, reason, granted_by, expires_at)
         VALUES ($1, $2, $3, $4, now() + make_interval(hours => $5 * 24))
         RETURNING expires_at",
        grant.principal_id,
        grant.namespace,
        grant.reason,
        operator,
        i32::from(grant.days),
    )
    .fetch_one(&mut *transaction)
    .await?;

    transaction.commit().await?;
    Ok(expires_at)
}

/// Revokes the active grant for a principal in a namespace. What it vouched for
/// stays; see [`super::trust::distrust`].
pub async fn revoke(
    connection: &mut PgConnection,
    principal_id: &str,
    namespace: &str,
    reason: &str,
    operator: &str,
) -> Result<(), OperatorError> {
    check_name("the operator name", operator)?;
    check_text("the reason", reason)?;
    if !revoke_active(connection, principal_id, namespace, reason, operator).await? {
        return Err(OperatorError::Invalid(format!(
            "\"{principal_id}\" has no active grant in namespace \"{namespace}\""
        )));
    }
    Ok(())
}

/// Returns whether there was a grant to revoke.
pub(super) async fn revoke_active(
    connection: &mut PgConnection,
    principal_id: &str,
    namespace: &str,
    reason: &str,
    operator: &str,
) -> Result<bool, sqlx::Error> {
    let revoked = sqlx::query!(
        "UPDATE crucible_trust_grants SET revoked_by = $3, revoke_reason = $4
         WHERE principal_id = $1 AND namespace = $2
             AND revoked_at IS NULL AND expires_at > now()",
        principal_id,
        namespace,
        operator,
        reason,
    )
    .execute(connection)
    .await?
    .rows_affected();
    Ok(revoked > 0)
}

/// Lists grants, newest first. Expired and revoked ones are included on request.
pub async fn list(
    connection: &mut PgConnection,
    include_inactive: bool,
) -> Result<Vec<RecordedGrant>, OperatorError> {
    Ok(sqlx::query_as!(
        RecordedGrant,
        r#"SELECT principal_id, namespace, trust_tier, reason, granted_by, granted_at, expires_at,
                  revoked_at, revoked_by, revoke_reason,
                  (revoked_at IS NULL AND expires_at > now()) AS "active!"
           FROM crucible_trust_grants
           WHERE $1 OR (revoked_at IS NULL AND expires_at > now())
           ORDER BY granted_at DESC, id"#,
        include_inactive,
    )
    .fetch_all(connection)
    .await?)
}

fn unknown(what: &str) -> OperatorError {
    OperatorError::Conflict(format!("the database holds an unknown {what}"))
}
