//! Answers a request with the memory its caller may read, and a receipt.
//!
//! The gate decides first. Everything after that runs inside the read-only
//! transaction it opened, so row-level security limits every query.

mod package;
mod ranking;
mod receipt;
mod search;

use chrono::Utc;
use serde::Serialize;
use thiserror::Error;
use uuid::Uuid;

pub use package::{Content, Item, Package};
pub use ranking::{RankingConfig, RankingConfigError};
pub use receipt::{CallerReason, FactReceipt, GateOutcome, Receipt};

use crate::gate::{Gate, GateRequest};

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
}

/// Answers requests. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Thinker {
    gate: Gate,
    ranking: RankingConfig,
}

impl Thinker {
    #[must_use]
    pub const fn new(gate: Gate, ranking: RankingConfig) -> Self {
        Self { gate, ranking }
    }

    pub async fn think(&self, request: ThinkRequest) -> Result<Answer, ThinkError> {
        let authorization = self.gate.authorize(request.gate).await;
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
        let receipt = Receipt::new(
            Uuid::new_v4(),
            &authorization.decision,
            &package,
            Utc::now(),
        );
        Ok(Answer { package, receipt })
    }
}
