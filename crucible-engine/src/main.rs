//! Project Crucible engine executable: HTTP service and container probes.

use std::{net::SocketAddr, path::PathBuf, process::ExitCode, time::Duration};

use clap::{Args, Parser, Subcommand};
use crucible_engine::{
    db::ConnectError,
    gate::{GateConfig, GateConfigError},
    health::{HealthProbeError, health_router, probe_health},
    migrate::{MIGRATOR, MigrationError, apply_migrations},
    ollama::{OllamaConnectivityError, check_ollama},
    telemetry::{DEFAULT_FILTER, FILTER_ENV, emit_startup_event, init_tracing},
};
use reqwest::Url;
use thiserror::Error;
use tokio::{
    net::TcpListener,
    signal::unix::{SignalKind, signal},
};

const EXECUTABLE_NAME: &str = "crucible-engine";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Exit code for invalid configuration, matching clap's usage-error code.
const EXIT_CONFIGURATION: u8 = 2;

#[derive(Debug, Parser)]
#[command(name = EXECUTABLE_NAME, version = VERSION, about = "Project Crucible engine")]
#[command(args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    mode: Option<Mode>,

    #[command(flatten)]
    serve: ServeArgs,
}

#[derive(Debug, Subcommand)]
enum Mode {
    /// Run the HTTP service (the default when no mode is given)
    Serve(ServeArgs),
    /// Apply pending migrations to the database in DATABASE_URL
    Migrate,
    /// Check that a running engine is healthy
    Healthcheck {
        /// Full URL of the health endpoint
        #[arg(long, default_value = "http://127.0.0.1:8080/health")]
        url: String,
        /// Time limit in milliseconds, up to 10 seconds
        #[arg(long, default_value_t = 3_000, value_parser = clap::value_parser!(u64).range(1..=10_000))]
        timeout_ms: u64,
    },
    /// Check that Ollama is reachable and returns a valid model list
    OllamaSmoke {
        /// Base URL of the Ollama service
        #[arg(long, env = "OLLAMA_BASE_URL", hide_env_values = true)]
        url: String,
        /// Time limit in milliseconds, up to 10 seconds
        #[arg(long, default_value_t = 10_000, value_parser = clap::value_parser!(u64).range(1..=10_000))]
        timeout_ms: u64,
    },
}

#[derive(Debug, Args)]
struct ServeArgs {
    /// Address and port to listen on
    #[arg(long, default_value = "127.0.0.1:8080")]
    listen: SocketAddr,
    /// Gate rules to load at startup
    #[arg(long, env = "CRUCIBLE_GATE_CONFIG", default_value = "config/gate.toml")]
    gate_config: PathBuf,
}

/// Failures reported to the operator. Messages never include URLs, which may
/// carry credentials.
#[derive(Debug, Error)]
enum EngineError {
    #[error("--url must be a valid http or https URL")]
    InvalidUrl,
    #[error(transparent)]
    GateConfig(#[from] GateConfigError),
    #[error("could not listen on {address}: {source}")]
    Listen {
        address: SocketAddr,
        source: std::io::Error,
    },
    #[error("HTTP service failed: {0}")]
    Serve(std::io::Error),
    #[error("could not create the HTTP client")]
    HttpClient,
    #[error("DATABASE_URL must be set")]
    MissingDatabaseUrl,
    #[error(transparent)]
    Migration(#[from] MigrationError),
    #[error("health check failed: {0}")]
    Health(#[from] HealthProbeError),
    #[error("Ollama check failed: {0}")]
    Ollama(#[from] OllamaConnectivityError),
}

impl EngineError {
    fn exit_code(&self) -> ExitCode {
        match self {
            Self::InvalidUrl
            | Self::GateConfig(_)
            | Self::MissingDatabaseUrl
            | Self::Migration(MigrationError::Connect(ConnectError::InvalidUrl(_))) => {
                ExitCode::from(EXIT_CONFIGURATION)
            }
            _ => ExitCode::FAILURE,
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    // Parsing first lets `--help`, `--version` and usage errors exit without logging.
    let cli = Cli::parse();

    if let Err(error) = init_tracing(FILTER_ENV, DEFAULT_FILTER) {
        eprintln!("{EXECUTABLE_NAME}: {error}");
        return ExitCode::from(EXIT_CONFIGURATION);
    }
    emit_startup_event(EXECUTABLE_NAME, VERSION);

    match run(cli.mode.unwrap_or(Mode::Serve(cli.serve))).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Written directly so the reason is visible whatever the log filter is.
            eprintln!("{EXECUTABLE_NAME}: {error}");
            error.exit_code()
        }
    }
}

async fn run(mode: Mode) -> Result<(), EngineError> {
    match mode {
        Mode::Serve(args) => serve(args).await,
        Mode::Migrate => {
            // Environment only: a command-line URL would expose the password to
            // anyone listing processes.
            let url = std::env::var("DATABASE_URL").map_err(|_| EngineError::MissingDatabaseUrl)?;
            apply_migrations(&MIGRATOR, &url).await?;
            println!("Database migrations are up to date");
            Ok(())
        }
        Mode::Healthcheck { url, timeout_ms } => {
            let health = probe_health(&parse_url(&url)?, Duration::from_millis(timeout_ms)).await?;
            println!("{} {} is healthy", health.service, health.version);
            Ok(())
        }
        Mode::OllamaSmoke { url, timeout_ms } => {
            let url = parse_url(&url)?;
            let client = reqwest::Client::builder()
                .no_proxy()
                .build()
                .map_err(|_| EngineError::HttpClient)?;
            let result = check_ollama(&client, &url, Duration::from_millis(timeout_ms)).await?;
            println!("Ollama is reachable, models: {}", result.model_count);
            Ok(())
        }
    }
}

async fn serve(args: ServeArgs) -> Result<(), EngineError> {
    // No endpoint uses the gate yet, but bad rules must stop the engine from starting.
    GateConfig::load(&args.gate_config)?;

    // Handlers are installed before listening so an early signal still shuts down cleanly.
    let mut terminate = signal(SignalKind::terminate()).map_err(EngineError::Serve)?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(EngineError::Serve)?;

    let listen_error = |source| EngineError::Listen {
        address: args.listen,
        source,
    };
    let listener = TcpListener::bind(args.listen).await.map_err(listen_error)?;
    let address = listener.local_addr().map_err(listen_error)?;
    tracing::info!(event = "listening", %address, "accepting requests");

    axum::serve(listener, health_router())
        .with_graceful_shutdown(async move {
            let signal = tokio::select! {
                _ = terminate.recv() => "SIGTERM",
                _ = interrupt.recv() => "SIGINT",
            };
            tracing::info!(event = "shutdown", signal, "shutting down");
        })
        .await
        .map_err(EngineError::Serve)
}

/// Parses an HTTP URL without echoing the rejected value.
fn parse_url(value: &str) -> Result<Url, EngineError> {
    Url::parse(value)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or(EngineError::InvalidUrl)
}
