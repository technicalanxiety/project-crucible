//! Records each answer in the audit log before the caller gets it.

use std::time::Duration;

use serde_json::json;
use sqlx::PgPool;

use super::{Answer, AuditError};
use crate::gate::{GateDecision, Outcome};

/// Longest to wait for the entry to be written.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// How long each part of an answer took.
#[derive(Debug, Clone, Copy)]
pub(super) struct Timings {
    pub gate: Duration,
    pub read: Duration,
}

pub(super) async fn record(
    pool: &PgPool,
    decision: &GateDecision,
    answer: &Answer,
    timings: Timings,
) -> Result<(), AuditError> {
    let request = &decision.request;
    let (outcome, reason) = match decision.outcome {
        Outcome::Pass { .. } => ("pass", None),
        Outcome::Narrow { .. } => ("narrow", None),
        Outcome::Reject { reason } => ("reject", Some(serde_json::to_value(reason)?)),
    };
    let items: Vec<_> = answer
        .package
        .items
        .iter()
        .map(|item| json!({ "kind": item.content.kind(), "id": item.id }))
        .collect();
    let micros = |time: Duration| u64::try_from(time.as_micros()).unwrap_or(u64::MAX);

    let write = sqlx::query!(
        "INSERT INTO crucible_audit_log
             (id, principal_type, principal_id, role_class, declared_task, namespace,
              requested_depth, outcome, authorized_depth, reject_reason, decision, receipt,
              items, timings)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
        answer.receipt.audit_id,
        request.principal_type.as_str(),
        request.principal_id,
        request.role_class,
        request.declared_task,
        request.namespace,
        request.requested_depth.as_str(),
        outcome,
        decision.authorized_depth().map(|depth| depth.as_str()),
        reason.as_ref().and_then(|reason| reason.as_str()),
        serde_json::to_value(decision)?,
        serde_json::to_value(&answer.receipt)?,
        json!(items),
        json!({ "gate_us": micros(timings.gate), "read_us": micros(timings.read) }),
    )
    .execute(pool);
    tokio::time::timeout(WRITE_TIMEOUT, write)
        .await
        .map_err(|_| AuditError::TimedOut)??;
    Ok(())
}
