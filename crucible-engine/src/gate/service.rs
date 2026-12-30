//! Connects the gate to the registry and enforces its decisions.

use std::{sync::Arc, time::Duration};

use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use thiserror::Error;
use tokio::time::{Instant, timeout};

use super::{
    config::GateConfig,
    decision::{GateDecision, RejectReason, decide, incomplete},
    types::{
        Depth, Floors, GateRequest, Grant, NamespacePolicy, PrincipalRecord, PrincipalType,
        RegistryFacts, Sensitivity, TrustTier,
    },
};

/// Default for how long a caller waits before the request is rejected.
pub const DECISION_TIMEOUT: Duration = Duration::from_millis(50);

/// Longest a lookup may run after its caller has stopped waiting.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

/// Decides requests against the registry. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Gate {
    config: Arc<GateConfig>,
    pool: PgPool,
    decision_timeout: Duration,
}

/// A decision, with access to the database if one was granted.
#[derive(Debug)]
pub struct Authorization {
    pub decision: GateDecision,
    /// Present exactly when the decision authorizes a depth.
    pub access: Option<AuthorizedRead>,
}

/// A read-only transaction limited to one namespace and depth. This is how
/// engine code reads episodes: without it, row-level security returns none.
#[derive(Debug)]
pub struct AuthorizedRead {
    transaction: Transaction<'static, Postgres>,
    depth: Depth,
}

impl AuthorizedRead {
    #[must_use]
    pub const fn depth(&self) -> Depth {
        self.depth
    }

    pub fn connection(&mut self) -> &mut PgConnection {
        &mut self.transaction
    }

    /// Ends the transaction and with it the authorization. Dropping this value
    /// does the same, but leaves the cleanup to the connection's next user.
    pub async fn finish(self) -> Result<(), sqlx::Error> {
        self.transaction.commit().await
    }
}

#[derive(Debug, Error)]
enum LookupError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("the registry holds an unknown {0}")]
    UnknownValue(&'static str),
    #[error("the lookup took longer than {LOOKUP_TIMEOUT:?}")]
    Abandoned,
}

impl Gate {
    #[must_use]
    pub fn new(config: GateConfig, pool: PgPool) -> Self {
        Self {
            config: Arc::new(config),
            pool,
            decision_timeout: DECISION_TIMEOUT,
        }
    }

    /// Replaces [`DECISION_TIMEOUT`].
    #[must_use]
    pub const fn with_decision_timeout(mut self, limit: Duration) -> Self {
        self.decision_timeout = limit;
        self
    }

    /// Decides a request and logs the decision. Never fails: if the registry
    /// cannot be read in time, the request is rejected.
    pub async fn authorize(&self, request: GateRequest) -> Authorization {
        let started = Instant::now();
        let authorization = self.evaluate(request).await;

        match serde_json::to_string(&authorization.decision) {
            Ok(decision) => tracing::info!(
                event = "gate_decision",
                decision,
                elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
                "gate decision"
            ),
            Err(error) => tracing::error!(%error, "could not log a gate decision"),
        }
        authorization
    }

    async fn evaluate(&self, request: GateRequest) -> Authorization {
        let rejected = |request, reason| Authorization {
            decision: GateDecision::rejected(request, reason),
            access: None,
        };
        if let Some(reason) = incomplete(&request) {
            return rejected(request, reason);
        }

        // Runs as its own task so that giving up on it does not cancel it.
        // Cancelling would discard a connection that is still being opened, so
        // on a slow network the pool could never fill.
        let gate = self.clone();
        let looked_up = request.clone();
        let task = tokio::spawn(async move {
            timeout(LOOKUP_TIMEOUT, gate.look_up_and_decide(looked_up))
                .await
                .unwrap_or(Err(LookupError::Abandoned))
        });

        match timeout(self.decision_timeout, task).await {
            Ok(Ok(Ok(authorization))) => authorization,
            Ok(Ok(Err(error))) => {
                tracing::error!(%error, "gate lookup failed");
                rejected(request, RejectReason::LookupFailed)
            }
            Ok(Err(error)) => {
                tracing::error!(%error, "gate lookup stopped unexpectedly");
                rejected(request, RejectReason::LookupFailed)
            }
            Err(_) => {
                tracing::error!(limit = ?self.decision_timeout, "gate lookup timed out");
                rejected(request, RejectReason::LookupTimedOut)
            }
        }
    }

    async fn look_up_and_decide(&self, request: GateRequest) -> Result<Authorization, LookupError> {
        let facts = look_up(&self.pool, &request).await?;
        let decision = decide(request, &facts, &self.config);
        let access = match decision.authorized_depth() {
            Some(depth) => Some(open_access(&self.pool, &decision.request.namespace, depth).await?),
            None => None,
        };
        Ok(Authorization { decision, access })
    }
}

/// Reads everything the gate needs in one query. Always returns one row; parts
/// that do not exist are null.
async fn look_up(pool: &PgPool, request: &GateRequest) -> Result<RegistryFacts, LookupError> {
    let row = sqlx::query!(
        r#"
        SELECT
            n.sensitivity_class         AS "sensitivity?",
            n.min_confidence_episodic   AS "episodic?",
            n.min_confidence_semantic   AS "semantic?",
            n.min_confidence_procedural AS "procedural?",
            r.default_min_trust_tier    AS "role_minimum_tier?",
            p.principal_type            AS "principal_type?",
            p.trust_tier                AS "trust_tier?",
            g.id                        AS "grant_id?"
        FROM (SELECT 1) AS request
        LEFT JOIN crucible_namespaces n ON n.namespace = $1
        LEFT JOIN crucible_role_classes r ON r.pack = n.governing_pack AND r.role_class = $2
        LEFT JOIN crucible_principal_trust p ON p.principal_id = $3
        LEFT JOIN crucible_trust_grants g
            ON g.principal_id = $3 AND g.namespace = $1
            AND g.revoked_at IS NULL AND g.expires_at > now()
        "#,
        request.namespace,
        request.role_class,
        request.principal_id,
    )
    .fetch_one(pool)
    .await?;

    let tier = |text: &str| TrustTier::parse(text).ok_or(LookupError::UnknownValue("trust tier"));

    let namespace = match (row.sensitivity, row.episodic, row.semantic, row.procedural) {
        (Some(sensitivity), Some(episodic), Some(semantic), Some(procedural)) => {
            Some(NamespacePolicy {
                sensitivity: Sensitivity::parse(&sensitivity)
                    .ok_or(LookupError::UnknownValue("sensitivity class"))?,
                floors: Floors {
                    episodic,
                    semantic,
                    procedural,
                },
            })
        }
        _ => None,
    };
    let principal = match (row.principal_type, row.trust_tier) {
        (Some(principal_type), Some(trust_tier)) => Some(PrincipalRecord {
            principal_type: PrincipalType::parse(&principal_type)
                .ok_or(LookupError::UnknownValue("principal type"))?,
            trust_tier: tier(&trust_tier)?,
        }),
        _ => None,
    };

    Ok(RegistryFacts {
        namespace,
        role_minimum_tier: row.role_minimum_tier.as_deref().map(tier).transpose()?,
        principal,
        grant: row.grant_id.map(|id| Grant { id }),
    })
}

/// Opens a transaction that row-level security limits to the authorization.
async fn open_access(
    pool: &PgPool,
    namespace: &str,
    depth: Depth,
) -> Result<AuthorizedRead, LookupError> {
    let mut transaction = pool.begin_with("BEGIN READ ONLY").await?;
    // The last argument limits these settings to this transaction, so a pooled
    // connection cannot carry them into another request. The time limit stops a
    // slow read from holding a connection.
    sqlx::query!(
        "SELECT set_config('crucible.authorized_namespace', $1, true) AS namespace,
                set_config('crucible.authorized_depth', $2, true) AS depth,
                set_config('statement_timeout', '2s', true) AS timeout",
        namespace,
        depth.as_str(),
    )
    .fetch_one(&mut *transaction)
    .await?;
    Ok(AuthorizedRead { transaction, depth })
}
