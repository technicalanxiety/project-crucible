//! Reads the audit log.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use super::OperatorError;

/// Which entries to list. Anything left out matches everything.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub principal_id: Option<String>,
    pub namespace: Option<String>,
    pub outcome: Option<String>,
    pub limit: u16,
}

/// One line of the log.
#[derive(Debug, Clone)]
pub struct Entry {
    pub id: Uuid,
    pub occurred_at: DateTime<Utc>,
    pub action: String,
    pub principal_type: String,
    pub principal_id: String,
    pub namespace: String,
    /// Only for reads.
    pub requested_depth: Option<String>,
    pub outcome: String,
    pub authorized_depth: Option<String>,
    pub reject_reason: Option<String>,
    pub trust_tier: Option<String>,
    pub trust_basis: Option<String>,
    pub item_count: i32,
}

/// Lists matching entries, newest first.
pub async fn list(
    connection: &mut PgConnection,
    filter: &Filter,
) -> Result<Vec<Entry>, OperatorError> {
    Ok(sqlx::query_as!(
        Entry,
        r#"SELECT id, occurred_at, action, principal_type, principal_id, namespace, requested_depth,
                  outcome, authorized_depth, reject_reason,
                  decision #>> '{evaluation,trust_tier}' AS trust_tier,
                  decision #>> '{evaluation,trust_basis}' AS trust_basis,
                  jsonb_array_length(items) AS "item_count!"
           FROM crucible_audit_log
           WHERE ($1::text IS NULL OR principal_id = $1)
               AND ($2::text IS NULL OR namespace = $2)
               AND ($3::text IS NULL OR outcome = $3)
           ORDER BY occurred_at DESC, id
           LIMIT $4"#,
        filter.principal_id,
        filter.namespace,
        filter.outcome,
        i64::from(filter.limit),
    )
    .fetch_all(connection)
    .await?)
}

/// Returns everything recorded in one entry.
pub async fn show(connection: &mut PgConnection, id: Uuid) -> Result<Value, OperatorError> {
    sqlx::query_scalar!(
        r#"SELECT to_jsonb(entry) AS "entry!" FROM crucible_audit_log AS entry WHERE id = $1"#,
        id
    )
    .fetch_optional(connection)
    .await?
    .ok_or_else(|| OperatorError::Invalid(format!("there is no audit entry {id}")))
}
