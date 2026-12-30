//! Calibration: accepts the stated facts that trusted sources support, and works
//! out which principals have earned trust. Runs apart from the engine, with the
//! database role `crucible_calibrator`.
//!
//! Each namespace is worked out from its full history every time, in a
//! transaction of its own. Stopping at any point therefore loses nothing.

mod apply;
mod config;
mod history;
mod replay;

use std::{ops::AddAssign, time::Duration};

use serde::Serialize;
use sqlx::{Connection, PgConnection};
use thiserror::Error;
use tokio::time::Instant;

use history::History;

pub use config::{Merit, Needs, TrustConfig, TrustConfigError};

/// Identifies the lock that lets only one calibration run at a time.
const LOCK: i64 = 0x6372_7563_6962_6c65;

/// How often to start a namespace again after somebody else changed it.
const ATTEMPTS: u32 = 3;

/// What a calibration changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Changes {
    /// Records seen for the first time.
    pub records: usize,
    pub facts_accepted: usize,
    /// Links between facts and the records that support them.
    pub evidence_added: usize,
    pub evidence_removed: usize,
    /// Principals whose earned trust tier rose or fell.
    pub tiers_changed: usize,
}

impl AddAssign for Changes {
    fn add_assign(&mut self, other: Self) {
        self.records += other.records;
        self.facts_accepted += other.facts_accepted;
        self.evidence_added += other.evidence_added;
        self.evidence_removed += other.evidence_removed;
        self.tiers_changed += other.tiers_changed;
    }
}

#[derive(Debug, Error)]
pub enum CalibrateError {
    #[error("another calibration is still running")]
    Busy,
    #[error("calibration failed: {0}")]
    Database(#[from] sqlx::Error),
    #[error("calibration failed in {failed} of {total} namespaces; the log says why")]
    Incomplete { failed: usize, total: usize },
}

/// Calibrates every namespace that holds records. One that fails does not stop
/// the others. Waits up to `patience` for another calibration to finish.
pub async fn calibrate(
    connection: &mut PgConnection,
    config: &TrustConfig,
    patience: Duration,
) -> Result<Changes, CalibrateError> {
    lock(connection, patience).await?;
    let result = calibrate_all(connection, config).await;
    // Closing the connection would release it too.
    sqlx::query_scalar!("SELECT pg_advisory_unlock($1)", LOCK)
        .fetch_one(connection)
        .await?;
    result
}

async fn lock(connection: &mut PgConnection, patience: Duration) -> Result<(), CalibrateError> {
    let started = Instant::now();
    loop {
        let locked = sqlx::query_scalar!(r#"SELECT pg_try_advisory_lock($1) AS "locked!""#, LOCK)
            .fetch_one(&mut *connection)
            .await?;
        if locked {
            return Ok(());
        }
        if started.elapsed() >= patience {
            return Err(CalibrateError::Busy);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn calibrate_all(
    connection: &mut PgConnection,
    config: &TrustConfig,
) -> Result<Changes, CalibrateError> {
    let namespaces = sqlx::query_scalar!(
        "SELECT namespace FROM crucible_namespaces n
         WHERE EXISTS (
             SELECT 1 FROM crucible_episodes e
             WHERE e.namespace = n.namespace
                 AND e.ingestion_mode IN ('live_mcp_capture', 'agent_observation')
         )
         ORDER BY namespace"
    )
    .fetch_all(&mut *connection)
    .await?;

    let mut total = Changes::default();
    let mut failed = 0;
    for namespace in &namespaces {
        let started = Instant::now();
        match calibrate_namespace(connection, config, namespace).await {
            Ok(changes) => {
                if changes != Changes::default() {
                    tracing::info!(
                        event = "calibrated",
                        namespace,
                        records = changes.records,
                        facts_accepted = changes.facts_accepted,
                        evidence_added = changes.evidence_added,
                        evidence_removed = changes.evidence_removed,
                        tiers_changed = changes.tiers_changed,
                        elapsed_ms =
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    );
                }
                total += changes;
            }
            Err(error) => {
                tracing::error!(event = "calibration_failed", namespace, %error);
                failed += 1;
            }
        }
    }
    if failed > 0 {
        return Err(CalibrateError::Incomplete {
            failed,
            total: namespaces.len(),
        });
    }
    Ok(total)
}

async fn calibrate_namespace(
    connection: &mut PgConnection,
    config: &TrustConfig,
    namespace: &str,
) -> Result<Changes, sqlx::Error> {
    let mut attempt = 1;
    loop {
        match try_namespace(connection, config, namespace).await {
            // An operator changed the same facts in the meantime.
            Err(error) if attempt < ATTEMPTS && conflicted(&error) => attempt += 1,
            result => return result,
        }
    }
}

async fn try_namespace(
    connection: &mut PgConnection,
    config: &TrustConfig,
    namespace: &str,
) -> Result<Changes, sqlx::Error> {
    // Every query sees the same moment, however long this takes.
    let mut transaction = connection
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let history = History::load(&mut transaction, namespace).await?;
    let replay = replay::replay(&history, config);
    let changes = apply::apply(&mut transaction, namespace, &history, &replay).await?;
    transaction.commit().await?;
    Ok(changes)
}

/// Whether trying again would see what caused the error.
fn conflicted(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .is_some_and(|code| ["40001", "40P01", "23505"].contains(&code.as_ref()))
}
