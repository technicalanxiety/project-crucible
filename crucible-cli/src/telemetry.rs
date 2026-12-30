use std::env;

use thiserror::Error;
use tracing_subscriber::{EnvFilter, fmt, prelude::*};

/// The outcome of attempting to install the process-wide tracing subscriber.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TracingInit {
    Installed,
    AlreadyInstalled,
}

/// Errors produced while preparing tracing configuration.
#[derive(Debug, Error)]
pub enum TracingError {
    #[error("invalid tracing filter from {env_var}: {reason}")]
    InvalidFilter { env_var: String, reason: String },
}

/// Initializes structured JSON tracing on stderr from `env_var`, using
/// `default_filter` when the variable is absent.
///
/// A subscriber installed by this function or another library is treated as a
/// controlled `AlreadyInstalled` outcome rather than a process-terminating
/// error.
pub fn init_tracing(env_var: &str, default_filter: &str) -> Result<TracingInit, TracingError> {
    let configured_filter = match env::var(env_var) {
        Ok(value) => value,
        Err(env::VarError::NotPresent) => default_filter.to_owned(),
        Err(env::VarError::NotUnicode(_)) => {
            return Err(TracingError::InvalidFilter {
                env_var: env_var.to_owned(),
                reason: "value is not valid Unicode".to_owned(),
            });
        }
    };

    let filter = parse_filter(env_var, &configured_filter)?;
    let subscriber = fmt::layer()
        .json()
        .flatten_event(true)
        .with_writer(std::io::stderr)
        .with_target(true)
        .with_filter(filter);

    match tracing_subscriber::registry().with(subscriber).try_init() {
        Ok(()) => Ok(TracingInit::Installed),
        Err(_) => Ok(TracingInit::AlreadyInstalled),
    }
}

fn parse_filter(env_var: &str, value: &str) -> Result<EnvFilter, TracingError> {
    EnvFilter::try_new(value).map_err(|error| TracingError::InvalidFilter {
        env_var: env_var.to_owned(),
        reason: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_info_filter_is_valid() {
        let filter = parse_filter("RUST_LOG", "info").expect("info should be a valid filter");
        assert_eq!(filter.to_string(), "info");
    }

    #[test]
    fn malformed_filter_returns_a_typed_error() {
        let error = parse_filter("RUST_LOG", "[invalid").expect_err("filter should be rejected");

        assert!(matches!(
            error,
            TracingError::InvalidFilter { ref env_var, .. } if env_var == "RUST_LOG"
        ));
    }

    #[test]
    fn duplicate_initialization_is_controlled() {
        let first =
            init_tracing("CRUCIBLE_CLI_TEST_LOG", "off").expect("initialization should not fail");
        let second = init_tracing("CRUCIBLE_CLI_TEST_LOG", "off")
            .expect("duplicate initialization should not fail");

        assert!(matches!(
            first,
            TracingInit::Installed | TracingInit::AlreadyInstalled
        ));
        assert_eq!(second, TracingInit::AlreadyInstalled);
    }
}
