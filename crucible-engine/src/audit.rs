//! Writes the audit log. README.md, "Audit Log", describes it.

use std::time::Duration;

use serde_json::Value;
use sqlx::{PgExecutor, types::Uuid};
use thiserror::Error;

use crate::gate::{Claim, Depth, RejectReason};

/// Longest to wait for an entry to be written.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Error)]
pub enum AuditError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("the entry could not be serialized: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("it took too long")]
    TimedOut,
}

/// What a request wanted, and what the gate said.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Action {
    Read {
        requested: Depth,
        outcome: ReadOutcome,
    },
    Record {
        rejected: Option<RejectReason>,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ReadOutcome {
    Pass(Depth),
    Narrow(Depth),
    Reject(RejectReason),
}

/// One request and what came of it. Never holds the query, a record or any
/// memory text.
#[derive(Debug)]
pub(crate) struct Entry<'a> {
    pub id: Uuid,
    pub claim: &'a Claim,
    pub action: Action,
    pub decision: Value,
    pub receipt: Value,
    /// Kind and ID of each item returned or recorded.
    pub items: Value,
    pub timings: Value,
}

pub(crate) async fn write(
    executor: impl PgExecutor<'_>,
    entry: Entry<'_>,
) -> Result<(), AuditError> {
    let (action, requested, outcome, authorized, reason) = match entry.action {
        Action::Read { requested, outcome } => {
            let (outcome, authorized, reason) = match outcome {
                ReadOutcome::Pass(depth) => ("pass", Some(depth), None),
                ReadOutcome::Narrow(depth) => ("narrow", Some(depth), None),
                ReadOutcome::Reject(reason) => ("reject", None, Some(reason)),
            };
            ("read", Some(requested), outcome, authorized, reason)
        }
        Action::Record { rejected: None } => ("record", None, "pass", None, None),
        Action::Record { rejected } => ("record", None, "reject", None, rejected),
    };
    let reason = reason.map(serde_json::to_value).transpose()?;
    let claim = entry.claim;

    let write = sqlx::query!(
        "INSERT INTO crucible_audit_log
             (id, action, principal_type, principal_id, role_class, declared_task, namespace,
              requested_depth, outcome, authorized_depth, reject_reason, decision, receipt,
              items, timings)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
        entry.id,
        action,
        claim.principal_type.as_str(),
        claim.principal_id,
        claim.role_class,
        claim.declared_task,
        claim.namespace,
        requested.map(Depth::as_str),
        outcome,
        authorized.map(Depth::as_str),
        reason.as_ref().and_then(Value::as_str),
        entry.decision,
        entry.receipt,
        entry.items,
        entry.timings,
    )
    .execute(executor);
    tokio::time::timeout(WRITE_TIMEOUT, write)
        .await
        .map_err(|_| AuditError::TimedOut)??;
    Ok(())
}

/// A duration as whole microseconds.
pub(crate) fn micros(time: Duration) -> u64 {
    u64::try_from(time.as_micros()).unwrap_or(u64::MAX)
}
