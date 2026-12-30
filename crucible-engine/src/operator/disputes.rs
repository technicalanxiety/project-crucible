//! Settles which of several values is right. README.md, "Disputes", gives the
//! rules.

use chrono::{DateTime, Utc};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use super::{OperatorError, check_name, check_text};

/// What was the matter with a value that another one replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// It was never true.
    Wrong,
    /// It was true and has since changed.
    Outdated,
}

impl Verdict {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wrong => "wrong",
            Self::Outdated => "outdated",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Wrong, Self::Outdated]
            .into_iter()
            .find(|verdict| verdict.as_str() == value)
    }
}

/// Why one fact replaces another.
#[derive(Debug, Clone, Copy)]
pub(super) struct Settlement<'a> {
    pub fact: Uuid,
    pub replaced_by: Uuid,
    pub verdict: Verdict,
    pub reason: &'a str,
    pub operator: &'a str,
}

/// Replaces a current fact and records why. Needs a transaction.
pub(super) async fn supersede(
    connection: &mut PgConnection,
    namespace: &str,
    settlement: &Settlement<'_>,
) -> Result<(), OperatorError> {
    let updated = sqlx::query!(
        "UPDATE crucible_facts SET superseded_by = $3
         WHERE namespace = $1 AND id = $2 AND superseded_by IS NULL",
        namespace,
        settlement.fact,
        settlement.replaced_by,
    )
    .execute(&mut *connection)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(OperatorError::Conflict(
            "somebody else replaced the same fact; try again".to_owned(),
        ));
    }
    sqlx::query!(
        "INSERT INTO crucible_settlements
             (namespace, fact_id, replaced_by, verdict, reason, settled_by)
         VALUES ($1, $2, $3, $4, $5, $6)",
        namespace,
        settlement.fact,
        settlement.replaced_by,
        settlement.verdict.as_str(),
        settlement.reason,
        settlement.operator,
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// One of the values that rule each other out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Value {
    pub fact: Uuid,
    pub statement: String,
    pub since: DateTime<Utc>,
    pub episodes: i32,
    /// Up to [`SHOWN_SOURCES`] of the principals and systems that support it.
    pub sources: Vec<String>,
    pub independent_sources: i32,
}

/// Several supported values where only one can be right.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dispute {
    pub namespace: String,
    pub subject: String,
    pub predicate: String,
    /// The best supported first.
    pub values: Vec<Value>,
}

/// Most sources named for one value.
pub const SHOWN_SOURCES: i64 = 5;

/// Lists open disputes, in one namespace or in all of them.
pub async fn list(
    connection: &mut PgConnection,
    namespace: Option<&str>,
) -> Result<Vec<Dispute>, OperatorError> {
    read(connection, namespace, None).await
}

/// Finds the open dispute that a fact is part of.
pub async fn find(connection: &mut PgConnection, fact: Uuid) -> Result<Dispute, OperatorError> {
    read(connection, None, Some(fact))
        .await?
        .pop()
        .ok_or_else(|| {
            OperatorError::Invalid(format!("fact {fact} is not part of an open dispute"))
        })
}

async fn read(
    connection: &mut PgConnection,
    namespace: Option<&str>,
    fact: Option<Uuid>,
) -> Result<Vec<Dispute>, OperatorError> {
    let rows = sqlx::query!(
        r#"WITH disputed AS (
               SELECT f.namespace, f.subject_id, f.predicate
               FROM crucible_facts f JOIN crucible_predicates p USING (pack, predicate)
               WHERE f.superseded_by IS NULL AND f.supporting_episode_count > 0
                   AND p.single_valued AND ($1::text IS NULL OR f.namespace = $1)
               GROUP BY 1, 2, 3
               HAVING count(*) > 1 AND ($2::uuid IS NULL OR bool_or(f.id = $2))
           )
           SELECT f.namespace, s.name AS subject, f.predicate, f.id, f.statement, f.valid_from,
                  f.supporting_episode_count, f.independent_source_count,
                  ARRAY(
                      SELECT DISTINCT coalesce(e.principal_id, e.source)
                      FROM crucible_fact_sources l JOIN crucible_episodes e ON e.id = l.episode_id
                      WHERE l.fact_id = f.id ORDER BY 1 LIMIT $3
                  ) AS "sources!"
           FROM disputed d
           JOIN crucible_facts f USING (namespace, subject_id, predicate)
           JOIN crucible_entities s ON s.id = f.subject_id
           WHERE f.superseded_by IS NULL AND f.supporting_episode_count > 0
           ORDER BY f.namespace, s.name, f.predicate, f.independent_source_count DESC,
                    f.supporting_episode_count DESC, f.id"#,
        namespace,
        fact,
        SHOWN_SOURCES,
    )
    .fetch_all(connection)
    .await?;

    let mut disputes: Vec<Dispute> = Vec::new();
    for row in rows {
        let value = Value {
            fact: row.id,
            statement: row.statement,
            since: row.valid_from,
            episodes: row.supporting_episode_count,
            sources: row.sources,
            independent_sources: row.independent_source_count,
        };
        match disputes.last_mut() {
            Some(last)
                if (&last.namespace, &last.subject, &last.predicate)
                    == (&row.namespace, &row.subject, &row.predicate) =>
            {
                last.values.push(value);
            }
            _ => disputes.push(Dispute {
                namespace: row.namespace,
                subject: row.subject,
                predicate: row.predicate,
                values: vec![value],
            }),
        }
    }
    Ok(disputes)
}

/// Settles a dispute in favor of one fact. All others are superseded, and the
/// next calibration works out whose trust that costs. Cannot be undone.
///
/// `seen` is the dispute as the operator saw it. If it has changed since,
/// nothing happens.
pub async fn settle(
    connection: &mut PgConnection,
    seen: &Dispute,
    right: Uuid,
    others: Verdict,
    reason: &str,
    operator: &str,
) -> Result<(), OperatorError> {
    check_name("the operator name", operator)?;
    check_text("the reason", reason)?;
    let mut transaction = connection.begin().await?;
    let now = find(&mut transaction, right).await?;
    let facts = |dispute: &Dispute| {
        let mut facts: Vec<Uuid> = dispute.values.iter().map(|value| value.fact).collect();
        facts.sort_unstable();
        facts
    };
    if facts(&now) != facts(seen) {
        return Err(OperatorError::Conflict(
            "the dispute has changed since you saw it; list it again".to_owned(),
        ));
    }
    for fact in facts(&now).into_iter().filter(|&fact| fact != right) {
        supersede(
            &mut transaction,
            &now.namespace,
            &Settlement {
                fact,
                replaced_by: right,
                verdict: others,
                reason,
                operator,
            },
        )
        .await?;
    }
    transaction.commit().await?;
    Ok(())
}
