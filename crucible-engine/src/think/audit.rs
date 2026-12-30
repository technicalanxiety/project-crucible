//! Records each answer in the audit log before the caller gets it.

use std::time::Duration;

use serde_json::json;
use sqlx::PgPool;

use super::Answer;
use crate::{
    audit::{self, Action, AuditError, Entry, ReadOutcome, micros},
    gate::{GateDecision, Outcome},
};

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
    let items: Vec<_> = answer
        .package
        .items
        .iter()
        .map(|item| json!({ "kind": item.content.kind(), "id": item.id }))
        .collect();
    let entry = Entry {
        id: answer.receipt.audit_id,
        claim: &decision.request.claim(),
        action: Action::Read {
            requested: decision.request.requested_depth,
            outcome: match decision.outcome {
                Outcome::Pass { depth } => ReadOutcome::Pass(depth),
                Outcome::Narrow { depth } => ReadOutcome::Narrow(depth),
                Outcome::Reject { reason } => ReadOutcome::Reject(reason),
            },
        },
        decision: serde_json::to_value(decision)?,
        receipt: serde_json::to_value(&answer.receipt)?,
        items: json!(items),
        timings: json!({ "gate_us": micros(timings.gate), "read_us": micros(timings.read) }),
    };
    audit::write(pool, entry).await
}
