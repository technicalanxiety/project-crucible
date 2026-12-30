//! The engine's database connections.

use std::{str::FromStr, time::Duration};

use sqlx::{
    PgPool,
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

/// Creates a pool that connects when first used. Use the `crucible_app` role:
/// any role that can bypass row-level security defeats the gate.
pub fn create_pool(database_url: &str) -> Result<PgPool, InvalidDatabaseUrl> {
    let options = PgConnectOptions::from_str(database_url)
        .map_err(|_| InvalidDatabaseUrl)?
        .application_name("crucible-engine");

    Ok(PgPoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .acquire_timeout(ACQUIRE_TIMEOUT)
        .connect_lazy_with(options))
}
