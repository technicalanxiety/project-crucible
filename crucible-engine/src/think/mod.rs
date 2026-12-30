//! Answers a request with the memory its caller may read, and a receipt.
//!
//! The gate decides first. Everything after that runs inside the read-only
//! transaction it opened, so row-level security limits every query. The answer is
//! recorded in the audit log before the caller gets it.

mod audit;
mod package;
mod ranking;
mod receipt;
mod search;

use std::time::Duration;

use chrono::Utc;
use serde::Serialize;
use sqlx::PgPool;
use thiserror::Error;
use tokio::time::Instant;
use uuid::Uuid;

pub use package::{Content, Item, Package};
pub use ranking::{RankingConfig, RankingConfigError};
pub use receipt::{CallerReason, FactReceipt, GateOutcome, Receipt};

use crate::gate::{Gate, GateRequest};
use audit::Timings;

/// A question, and who is asking.
#[derive(Debug, Clone)]
pub struct ThinkRequest {
    pub gate: GateRequest,
    pub query: String,
}

/// What the caller gets. A rejection is an answer too, with an empty package.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Answer {
    pub package: Package,
    pub receipt: Receipt,
}

#[derive(Debug, Error)]
pub enum ThinkError {
    #[error("reading memory failed: {0}")]
    Read(#[from] sqlx::Error),
    /// The answer existed, but giving it out would have left no record.
    #[error("writing the audit entry failed: {0}")]
    Audit(#[from] AuditError),
}

#[derive(Debug, Error)]
pub enum AuditError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("the entry could not be serialized: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("it took too long")]
    TimedOut,
}

/// Answers requests. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Thinker {
    gate: Gate,
    ranking: RankingConfig,
    pool: PgPool,
}

impl Thinker {
    #[must_use]
    pub const fn new(gate: Gate, ranking: RankingConfig, pool: PgPool) -> Self {
        Self {
            gate,
            ranking,
            pool,
        }
    }

    pub async fn think(&self, request: ThinkRequest) -> Result<Answer, ThinkError> {
        let started = Instant::now();
        let authorization = self.gate.authorize(request.gate).await;
        let gate = started.elapsed();
        let package = match authorization.access {
            Some(mut access) => {
                let namespace = &authorization.decision.request.namespace;
                let candidates =
                    search::search(&mut access, namespace, &request.query, &self.ranking).await?;
                access.finish().await?;
                package::compile(candidates, &self.ranking)
            }
            None => Package::default(),
        };
        let read = match authorization.decision.authorized_depth() {
            Some(_) => started.elapsed().saturating_sub(gate),
            None => Duration::ZERO,
        };
        let receipt = Receipt::new(
            Uuid::new_v4(),
            &authorization.decision,
            &package,
            Utc::now(),
        );
        let answer = Answer { package, receipt };
        audit::record(
            &self.pool,
            &authorization.decision,
            &answer,
            Timings { gate, read },
        )
        .await?;
        Ok(answer)
    }
}
