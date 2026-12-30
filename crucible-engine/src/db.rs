//! The engine's database connections.

use std::{str::FromStr, time::Duration};

use sqlx::{
    Connection, PgConnection, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use thiserror::Error;

/// Maximum number of connections the engine opens.
pub const MAX_CONNECTIONS: u32 = 10;

/// Maximum time to wait for a free or new connection.
pub const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Error)]
#[error("DATABASE_URL is not a valid PostgreSQL URL")]
pub struct InvalidDatabaseUrl;

/// SQLx accepts any scheme, so a URL for something else would only fail later,
/// as a confusing connection error.
fn parse_url(database_url: &str) -> Result<PgConnectOptions, InvalidDatabaseUrl> {
    if !["postgres://", "postgresql://"]
        .iter()
        .any(|scheme| database_url.starts_with(scheme))
    {
        return Err(InvalidDatabaseUrl);
    }
    PgConnectOptions::from_str(database_url).map_err(|_| InvalidDatabaseUrl)
}

/// Maximum time to open a single connection.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Failures while opening a connection. Messages never include the URL.
#[derive(Debug, Error)]
pub enum ConnectError {
    #[error(transparent)]
    InvalidUrl(#[from] InvalidDatabaseUrl),
    #[error("timed out connecting to the database after {CONNECT_TIMEOUT:?}")]
    Timeout,
    #[error("could not connect to the database: {0}")]
    Failed(sqlx::Error),
}

/// Opens one connection, for commands that do a single piece of work.
pub async fn connect(
    database_url: &str,
    application_name: &str,
) -> Result<PgConnection, ConnectError> {
    let options = parse_url(database_url)?.application_name(application_name);
    tokio::time::timeout(CONNECT_TIMEOUT, PgConnection::connect_with(&options))
        .await
        .map_err(|_| ConnectError::Timeout)?
        .map_err(ConnectError::Failed)
}

/// Creates a pool that connects when first used. Use the `crucible_app` role:
/// any role that can bypass row-level security defeats the gate.
pub fn create_pool(database_url: &str) -> Result<PgPool, InvalidDatabaseUrl> {
    let options = parse_url(database_url)?.application_name("crucible-engine");

    Ok(PgPoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .acquire_timeout(ACQUIRE_TIMEOUT)
        .connect_lazy_with(options))
}
