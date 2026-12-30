//! Settles which of several values is right. README.md, "Disputes", gives the
//! rules.

use sqlx::PgConnection;
use uuid::Uuid;

use super::OperatorError;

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
