//! Applies the embedded database migrations.

use std::{str::FromStr, time::Duration};

use sqlx::{
    Connection,
    migrate::{MigrateError, Migrator},
    postgres::{PgConnectOptions, PgConnection},
};
use thiserror::Error;

/// Migrations from `crucible-engine/migrations`, embedded at build time.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Maximum duration allowed for connecting to the database.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Failures produced while applying migrations. Messages never include the
/// database URL.
#[derive(Debug, Error)]
pub enum MigrationError {
    #[error("DATABASE_URL is not a valid PostgreSQL URL")]
    InvalidUrl,
    #[error("timed out connecting to the database after {CONNECT_TIMEOUT:?}")]
    ConnectTimeout,
    #[error("could not connect to the database: {0}")]
    Connect(sqlx::Error),
    /// The source error names the migration that failed.
    #[error("migration failed: {0}")]
    Migrate(#[from] MigrateError),
}

/// Applies every pending migration in order.
pub async fn apply_migrations(
    migrator: &Migrator,
    database_url: &str,
) -> Result<(), MigrationError> {
    let options =
        PgConnectOptions::from_str(database_url).map_err(|_| MigrationError::InvalidUrl)?;
    let mut connection =
        tokio::time::timeout(CONNECT_TIMEOUT, PgConnection::connect_with(&options))
            .await
            .map_err(|_| MigrationError::ConnectTimeout)?
            .map_err(MigrationError::Connect)?;

    migrator.run(&mut connection).await?;
    Ok(())
}
