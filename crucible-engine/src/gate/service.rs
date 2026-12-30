//! Connects the gate to the registry and enforces its decisions.

use std::{sync::Arc, time::Duration};

use serde::Serialize;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use thiserror::Error;
use tokio::time::{Instant, timeout};

use super::{
    config::GateConfig,
    decision::{GateDecision, RejectReason, decide, incomplete},
    recording::{RecordDecision, RecordOutcome, decide_recording},
    types::{
        Claim, Depth, Floors, GateRequest, Grant, NamespacePolicy, PrincipalRecord, PrincipalType,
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

/// A decision about recording, with a way to do it if it was approved.
#[derive(Debug)]
pub struct RecordAuthorization {
    pub decision: RecordDecision,
    /// Present exactly when the decision is a pass.
    pub access: Option<AuthorizedRecording>,
}

/// A transaction that can add records for one principal in one namespace.
/// Row-level security refuses any other, and hides what it adds.
#[derive(Debug)]
pub struct AuthorizedRecording {
    transaction: Transaction<'static, Postgres>,
}

impl AuthorizedRecording {
    pub fn connection(&mut self) -> &mut PgConnection {
        &mut self.transaction
    }

    /// Keeps what was recorded. Dropping this value discards it.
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

    /// Decides a request to read and logs the decision. Never fails: if the
    /// registry cannot be read in time, the request is rejected.
    pub async fn authorize(&self, request: GateRequest) -> Authorization {
        let started = Instant::now();
        let gate = self.clone();
        let looked_up = request.clone();
        let decided = self
            .decide(&request.claim(), async move {
                gate.look_up_and_decide(looked_up).await
            })
            .await;
        let authorization = decided.unwrap_or_else(|reason| Authorization {
            decision: GateDecision::rejected(request, reason),
            access: None,
        });
        log("read", &authorization.decision, started);
        authorization
    }

    /// Decides a request to record and logs the decision. Never fails, like
    /// [`Gate::authorize`].
    pub async fn authorize_recording(&self, request: Claim) -> RecordAuthorization {
        let started = Instant::now();
        let pool = self.pool.clone();
        let looked_up = request.clone();
        let decided = self
            .decide(&request, async move {
                let facts = look_up(&pool, &looked_up).await?;
                let decision = decide_recording(looked_up, &facts);
                let access = match decision.outcome {
                    RecordOutcome::Pass => Some(open_recording(&pool, &decision.request).await?),
                    RecordOutcome::Reject { .. } => None,
                };
                Ok(RecordAuthorization { decision, access })
            })
            .await;
        let authorization = decided.unwrap_or_else(|reason| RecordAuthorization {
            decision: RecordDecision::rejected(request, reason),
            access: None,
        });
        log("record", &authorization.decision, started);
        authorization
    }

    /// Runs a lookup within the time limits. The error is the reason to reject.
    async fn decide<T: Send + 'static>(
        &self,
        claim: &Claim,
        lookup: impl Future<Output = Result<T, LookupError>> + Send + 'static,
    ) -> Result<T, RejectReason> {
        if let Some(reason) = incomplete(claim) {
            return Err(reason);
        }

        // Runs as its own task so that giving up on it does not cancel it.
        // Cancelling would discard a connection that is still being opened, so
        // on a slow network the pool could never fill.
        let task = tokio::spawn(async move {
            timeout(LOOKUP_TIMEOUT, lookup)
                .await
                .unwrap_or(Err(LookupError::Abandoned))
        });

        match timeout(self.decision_timeout, task).await {
            Ok(Ok(Ok(decided))) => Ok(decided),
            Ok(Ok(Err(error))) => {
                tracing::error!(%error, "gate lookup failed");
                Err(RejectReason::LookupFailed)
            }
            Ok(Err(error)) => {
                tracing::error!(%error, "gate lookup stopped unexpectedly");
                Err(RejectReason::LookupFailed)
            }
            Err(_) => {
                tracing::error!(limit = ?self.decision_timeout, "gate lookup timed out");
                Err(RejectReason::LookupTimedOut)
            }
        }
    }

    async fn look_up_and_decide(&self, request: GateRequest) -> Result<Authorization, LookupError> {
        let facts = look_up(&self.pool, &request.claim()).await?;
        let decision = decide(request, &facts, &self.config);
        let access = match decision.authorized_depth() {
            Some(depth) => Some(open_access(&self.pool, &decision.request.namespace, depth).await?),
            None => None,
        };
        Ok(Authorization { decision, access })
    }
}

fn log(action: &'static str, decision: &impl Serialize, started: Instant) {
    match serde_json::to_string(decision) {
        Ok(decision) => tracing::info!(
            event = "gate_decision",
            action,
            decision,
            elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
            "gate decision"
        ),
        Err(error) => tracing::error!(%error, "could not log a gate decision"),
    }
}

/// Reads everything the gate needs in one query. Always returns one row; parts
/// that do not exist are null.
async fn look_up(pool: &PgPool, request: &Claim) -> Result<RegistryFacts, LookupError> {
    let row = sqlx::query!(
        r#"
        SELECT
            n.sensitivity_class         AS "sensitivity?",
            n.min_confidence_episodic   AS "episodic?",
            n.min_confidence_semantic   AS "semantic?",
            n.min_confidence_procedural AS "procedural?",
            n.min_recording_tier        AS "recording_minimum_tier?",
            r.default_min_trust_tier    AS "role_minimum_tier?",
            p.principal_type            AS "principal_type?",
            t.trust_tier                AS "trust_tier?",
            g.id                        AS "grant_id?"
        FROM (SELECT 1) AS request
        LEFT JOIN crucible_namespaces n ON n.namespace = $1
        LEFT JOIN crucible_role_classes r ON r.pack = n.governing_pack AND r.role_class = $2
        LEFT JOIN crucible_principals p ON p.principal_id = $3
        LEFT JOIN crucible_principal_trust t ON t.principal_id = $3 AND t.namespace = $1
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
    let principal = match row.principal_type {
        Some(principal_type) => Some(PrincipalRecord {
            principal_type: PrincipalType::parse(&principal_type)
                .ok_or(LookupError::UnknownValue("principal type"))?,
            // Known, but without anything earned in this namespace.
            trust_tier: row
                .trust_tier
                .as_deref()
                .map_or(Ok(TrustTier::Unverified), tier)?,
        }),
        None => None,
    };

    Ok(RegistryFacts {
        namespace,
        recording_minimum_tier: row
            .recording_minimum_tier
            .as_deref()
            .map(tier)
            .transpose()?,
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

/// Opens a transaction that row-level security limits to recording for one
/// principal in one namespace.
async fn open_recording(pool: &PgPool, claim: &Claim) -> Result<AuthorizedRecording, LookupError> {
    let mut transaction = pool.begin().await?;
    sqlx::query!(
        "SELECT set_config('crucible.recording_namespace', $1, true) AS namespace,
                set_config('crucible.recording_principal', $2, true) AS principal,
                set_config('crucible.recording_principal_type', $3, true) AS principal_type,
                set_config('statement_timeout', '2s', true) AS timeout",
        claim.namespace,
        claim.principal_id,
        claim.principal_type.as_str(),
    )
    .fetch_one(&mut *transaction)
    .await?;
    Ok(AuthorizedRecording { transaction })
}
