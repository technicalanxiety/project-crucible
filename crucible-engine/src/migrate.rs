//! Applies the embedded database migrations.

use sqlx::migrate::{MigrateError, Migrator};
use thiserror::Error;

use crate::db::{ConnectError, connect};

/// Migrations from `crucible-engine/migrations`, embedded at build time.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Failures produced while applying migrations. Messages never include the
/// database URL.
#[derive(Debug, Error)]
pub enum MigrationError {
    #[error(transparent)]
    Connect(#[from] ConnectError),
    /// The source error names the migration that failed.
    #[error("migration failed: {0}")]
    Migrate(#[from] MigrateError),
}

/// Applies every pending migration in order.
pub async fn apply_migrations(
    migrator: &Migrator,
    database_url: &str,
) -> Result<(), MigrationError> {
    let mut connection = connect(database_url, "crucible-migrate").await?;
    migrator.run(&mut connection).await?;
    Ok(())
}
