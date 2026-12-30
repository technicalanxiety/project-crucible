//! Records what callers report. README.md, "`crucible_learn`", describes it.
//!
//! The gate decides first. The record, the facts it states and the audit entry
//! are then written in the one transaction the gate opened, so there is never
//! one without the others. Nothing here looks at what is already in memory, and
//! a caller is never told.

mod event;

use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use thiserror::Error;
use tokio::time::Instant;
use uuid::Uuid;

pub use event::{Conversation, Event, MAX_FACTS, Observation, Outcome, Record, StatedFact};

use crate::{
    audit::{self, Action, AuditError, Entry, micros},
    gate::{Claim, Gate, RecordDecision, RecordOutcome},
    think::CallerReason,
};

/// Something to record, and who reports it.
#[derive(Debug, Clone)]
pub struct LearnRequest {
    pub claim: Claim,
    pub event: Event,
}

/// Everything the caller learns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Receipt {
    /// Identifies this request in the audit log.
    pub audit_id: Uuid,
    pub recorded: bool,
    /// Why the gate refused, as far as the caller may know.
    pub reject_reason: Option<CallerReason>,
}

#[derive(Debug, Error)]
pub enum LearnError {
    /// The caller can correct this. The message is meant for it.
    #[error(transparent)]
    Refused(#[from] Refusal),
    #[error("recording failed: {0}")]
    Write(#[from] sqlx::Error),
    #[error("writing the audit entry failed: {0}")]
    Audit(#[from] AuditError),
    #[error("the database gave an unknown answer about an event")]
    UnknownAnswer,
}

/// Why an approved principal's event was not recorded.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Refusal {
    #[error("event_id was already used for something different. Use a new one for each event")]
    EventIdReused,
    #[error(
        "too many of your records are waiting to be processed. Try again in a few minutes with \
         the same event_id"
    )]
    BacklogFull,
    #[error("this namespace does not define the predicate \"{0}\"")]
    UndeclaredPredicate(String),
}

impl Refusal {
    /// How the audit log names it.
    const fn name(&self) -> &'static str {
        match self {
            Self::EventIdReused => "event_id_reused",
            Self::BacklogFull => "backlog_full",
            Self::UndeclaredPredicate(_) => "undeclared_predicate",
        }
    }
}

/// What was added for a request.
#[derive(Debug)]
enum Written {
    New {
        episode: Uuid,
        facts: Vec<Uuid>,
    },
    /// The same event was already recorded.
    Repeated,
}

/// Records events. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Recorder {
    gate: Gate,
    pool: PgPool,
}

impl Recorder {
    #[must_use]
    pub const fn new(gate: Gate, pool: PgPool) -> Self {
        Self { gate, pool }
    }

    pub async fn record(&self, request: LearnRequest) -> Result<Receipt, LearnError> {
        let started = Instant::now();
        let LearnRequest { claim, event } = request;
        let authorization = self.gate.authorize_recording(claim).await;
        let gate = started.elapsed();
        let decision = &authorization.decision;
        let mut receipt = Receipt {
            audit_id: Uuid::new_v4(),
            recorded: false,
            reject_reason: match decision.outcome {
                RecordOutcome::Pass => None,
                RecordOutcome::Reject { reason } => Some(reason.into()),
            },
        };

        let Some(mut access) = authorization.access else {
            let entry = entry(decision, &receipt, "rejected", json!([]), gate, started)?;
            audit::write(&self.pool, entry).await?;
            return Ok(receipt);
        };
        let namespace = &decision.request.namespace;
        let written = match write(access.connection(), &decision.request, &event).await {
            Ok(written) => Ok(written),
            Err(LearnError::Refused(refusal)) => Err(refusal),
            Err(error) => return Err(error),
        };
        receipt.recorded = written.is_ok();
        let (result, items) = match &written {
            Ok(Written::New { episode, facts }) => {
                let mut items = vec![json!({ "kind": "episode", "id": episode })];
                items.extend(
                    facts
                        .iter()
                        .map(|id| json!({ "kind": "stated_fact", "id": id })),
                );
                ("recorded", Value::Array(items))
            }
            Ok(Written::Repeated) => ("repeated", json!([])),
            Err(refusal) => (refusal.name(), json!([])),
        };
        let entry = entry(decision, &receipt, result, items, gate, started)?;
        audit::write(access.connection(), entry).await?;
        access.finish().await?;
        tracing::info!(event = "recorded", audit_id = %receipt.audit_id, namespace, result);
        written?;
        Ok(receipt)
    }
}

fn entry<'a>(
    decision: &'a RecordDecision,
    receipt: &Receipt,
    result: &'static str,
    items: Value,
    gate: Duration,
    started: Instant,
) -> Result<Entry<'a>, AuditError> {
    let mut receipt_json = serde_json::to_value(receipt)?;
    // More exact than what the caller is told.
    receipt_json["result"] = json!(result);
    Ok(Entry {
        id: receipt.audit_id,
        claim: &decision.request,
        action: Action::Record {
            rejected: match decision.outcome {
                RecordOutcome::Pass => None,
                RecordOutcome::Reject { reason } => Some(reason),
            },
        },
        decision: serde_json::to_value(decision)?,
        receipt: receipt_json,
        items,
        timings: json!({
            "gate_us": micros(gate),
            "write_us": micros(started.elapsed().saturating_sub(gate)),
        }),
    })
}

/// Adds the record and the facts it states, unless the event is already there.
async fn write(
    connection: &mut PgConnection,
    claim: &Claim,
    event: &Event,
) -> Result<Written, LearnError> {
    let stated: Vec<String> = event
        .facts
        .iter()
        .map(|fact| fact.predicate.clone())
        .collect();
    let pack = sqlx::query!(
        r#"SELECT governing_pack AS "name!", ARRAY(
               SELECT predicate FROM crucible_predicates
               WHERE pack = governing_pack AND predicate = ANY($2)
           ) AS "predicates!"
           FROM crucible_namespaces WHERE namespace = $1"#,
        claim.namespace,
        &stated,
    )
    .fetch_one(&mut *connection)
    .await?;
    if let Some(unknown) = stated
        .into_iter()
        .find(|predicate| !pack.predicates.contains(predicate))
    {
        return Err(Refusal::UndeclaredPredicate(unknown).into());
    }

    let hash = event.hash();
    let known = sqlx::query_scalar!(
        r#"SELECT crucible_check_event($1, $2) AS "answer!""#,
        event.id,
        hash,
    )
    .fetch_one(&mut *connection)
    .await?;
    match known.as_str() {
        "new" => {}
        "repeated" => return Ok(Written::Repeated),
        "conflict" => return Err(Refusal::EventIdReused.into()),
        "full" => return Err(Refusal::BacklogFull.into()),
        _ => return Err(LearnError::UnknownAnswer),
    }

    // The IDs are made here because the engine cannot read back what it adds.
    let episode = Uuid::new_v4();
    sqlx::query!(
        "INSERT INTO crucible_episodes
             (id, namespace, source, source_event_id, content, content_hash, occurred_at,
              principal_id, principal_type, ingestion_mode)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        episode,
        claim.namespace,
        event.record.source(),
        event.id,
        event.record.content(),
        hash,
        event.occurred_at,
        claim.principal_id,
        claim.principal_type.as_str(),
        event.record.ingestion_mode(),
    )
    .execute(&mut *connection)
    .await?;

    let ids: Vec<Uuid> = event.facts.iter().map(|_| Uuid::new_v4()).collect();
    if !ids.is_empty() {
        let column = |text: fn(&StatedFact) -> &str| -> Vec<String> {
            event
                .facts
                .iter()
                .map(|fact| text(fact).to_owned())
                .collect()
        };
        let optional = |text: fn(&StatedFact) -> &Option<String>| -> Vec<Option<String>> {
            event.facts.iter().map(|fact| text(fact).clone()).collect()
        };
        sqlx::query!(
            "INSERT INTO crucible_stated_facts
                 (id, namespace, episode_id, principal_id, pack, subject, subject_type, predicate,
                  object, object_type, object_value)
             SELECT id, $1, $2, $3, $4, subject, subject_type, predicate, object, object_type, value
             FROM unnest($5::uuid[], $6::text[], $7::text[], $8::text[], $9::text[], $10::text[],
                         $11::text[])
                 AS stated (id, subject, subject_type, predicate, object, object_type, value)",
            claim.namespace,
            episode,
            claim.principal_id,
            pack.name,
            &ids,
            &column(|fact| &fact.subject),
            &column(|fact| &fact.subject_type),
            &column(|fact| &fact.predicate),
            &optional(|fact| &fact.object) as &[Option<String>],
            &optional(|fact| &fact.object_type) as &[Option<String>],
            &optional(|fact| &fact.value) as &[Option<String>],
        )
        .execute(&mut *connection)
        .await?;
    }
    Ok(Written::New {
        episode,
        facts: ids,
    })
}
