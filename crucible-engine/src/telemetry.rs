//! Structured tracing initialization for the engine executable.

use std::env;

use thiserror::Error;
use tracing::Level;
use tracing_subscriber::{EnvFilter, filter::filter_fn, fmt, prelude::*};

/// Environment variable used to configure the engine's tracing filter.
pub const FILTER_ENV: &str = "RUST_LOG";

/// Tracing filter used when [`FILTER_ENV`] is not set.
pub const DEFAULT_FILTER: &str = "info";

/// The controlled result of attempting to install the global tracing subscriber.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TracingInit {
    /// This call installed the global tracing subscriber.
    Installed,
    /// A global tracing subscriber was already installed.
    AlreadyInstalled,
}

/// Errors produced while preparing the tracing subscriber.
#[derive(Debug, Error)]
pub enum TracingError {
    /// The configured filter could not be parsed.
    #[error("invalid tracing filter from {env_var}: {reason}")]
    InvalidFilter {
        /// Name of the environment variable containing the filter.
        env_var: String,
        /// Parser diagnostic for the invalid filter.
        reason: String,
    },
}

/// Initializes structured JSON tracing on stderr from an environment filter.
///
/// If `env_var` is absent, `default_filter` is used. A subscriber that was
/// installed by another component is reported as [`TracingInit::AlreadyInstalled`]
/// instead of causing a panic.
pub fn init_tracing(env_var: &str, default_filter: &str) -> Result<TracingInit, TracingError> {
    let filter = filter_from_env(env_var, default_filter)?;
    let subscriber = tracing_subscriber::registry()
        .with(filter)
        // The MCP library's detailed events hold whole requests, which must not
        // reach the logs whatever the filter says.
        .with(filter_fn(|event| {
            !event.target().starts_with("rmcp") || *event.level() <= Level::WARN
        }))
        .with(
            fmt::layer()
                .json()
                .flatten_event(true)
                .with_writer(std::io::stderr)
                .with_target(true)
                .with_level(true),
        );

    match subscriber.try_init() {
        Ok(()) => Ok(TracingInit::Installed),
        Err(_) => Ok(TracingInit::AlreadyInstalled),
    }
}

/// Emits the startup event after tracing initialization succeeds or is already installed.
///
/// The executable entry point owns when this is called so initialization can remain
/// separate from application work.
pub fn emit_startup_event(executable: &str, version: &str) {
    tracing::info!(event = "startup", executable, version, "executable started");
}

fn filter_from_env(env_var: &str, default_filter: &str) -> Result<EnvFilter, TracingError> {
    let configured = match env::var(env_var) {
        Ok(value) => value,
        Err(env::VarError::NotPresent) => default_filter.to_owned(),
        Err(env::VarError::NotUnicode(_)) => {
            return Err(TracingError::InvalidFilter {
                env_var: env_var.to_owned(),
                reason: "value is not valid Unicode".to_owned(),
            });
        }
    };

    parse_filter(env_var, &configured)
}

fn parse_filter(env_var: &str, configured: &str) -> Result<EnvFilter, TracingError> {
    EnvFilter::try_new(configured).map_err(|error| TracingError::InvalidFilter {
        env_var: env_var.to_owned(),
        reason: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_default_info_filter() {
        assert!(parse_filter(FILTER_ENV, DEFAULT_FILTER).is_ok());
    }

    #[test]
    fn rejects_invalid_filter_with_typed_error() {
        let error = parse_filter(FILTER_ENV, "crate[not-a-filter").unwrap_err();

        assert!(matches!(
            error,
            TracingError::InvalidFilter { ref env_var, .. } if env_var == FILTER_ENV
        ));
    }

    #[test]
    fn duplicate_initialization_is_controlled() {
        init_tracing("CRUCIBLE_ENGINE_TEST_LOG", "off").expect("initialization should not fail");
        let second = init_tracing("CRUCIBLE_ENGINE_TEST_LOG", "off")
            .expect("duplicate initialization should not fail");

        assert_eq!(second, TracingInit::AlreadyInstalled);
    }
}
