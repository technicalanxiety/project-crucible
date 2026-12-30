//! Project Crucible engine executable: HTTP service and container probes.

use std::{net::SocketAddr, path::PathBuf, process::ExitCode, time::Duration};

use clap::{Args, Parser, Subcommand};
use crucible_engine::{
    api::{AccessToken, InvalidToken, Limits, router},
    calibrate::{CalibrateError, Changes, TrustConfig, TrustConfigError, calibrate},
    db::{ConnectError, InvalidDatabaseUrl, MIN_CONNECTIONS, connect, create_pool},
    gate::{Gate, GateConfig, GateConfigError},
    health::{HealthProbeError, probe_health},
    learn::Recorder,
    migrate::{MIGRATOR, MigrationError, apply_migrations},
    ollama::{OllamaConnectivityError, check_ollama},
    telemetry::{DEFAULT_FILTER, FILTER_ENV, emit_startup_event, init_tracing},
    think::{RankingConfig, RankingConfigError, Thinker},
};
use reqwest::Url;
use thiserror::Error;
use tokio::{
    net::TcpListener,
    signal::unix::{SignalKind, signal},
};

const EXECUTABLE_NAME: &str = "crucible-engine";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long `calibrate --once` waits for another calibration to finish.
const PATIENCE: Duration = Duration::from_secs(60);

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
    /// Run the HTTP service (the default when no mode is given). Needs
    /// DATABASE_URL and CRUCIBLE_API_TOKEN
    Serve(ServeArgs),
    /// Apply pending migrations to the database in DATABASE_URL
    Migrate,
    /// Accept the stated facts that trusted sources support, every few minutes.
    /// Needs DATABASE_URL with the crucible_calibrator role
    Calibrate {
        /// Calibrate once and exit
        #[arg(long)]
        once: bool,
        /// Time between calibrations
        #[arg(long, default_value_t = 300, value_parser = clap::value_parser!(u64).range(1..=86_400))]
        interval_seconds: u64,
        /// Trust rules
        #[arg(
            long,
            env = "CRUCIBLE_TRUST_CONFIG",
            default_value = "config/trust.toml"
        )]
        trust_config: PathBuf,
    },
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
    /// Ranking weights and package limits to load at startup
    #[arg(
        long,
        env = "CRUCIBLE_RANKING_CONFIG",
        default_value = "config/ranking.toml"
    )]
    ranking_config: PathBuf,
}

/// Failures reported to the operator. Messages never include URLs, which may
/// carry credentials.
#[derive(Debug, Error)]
enum EngineError {
    #[error("--url must be a valid http or https URL")]
    InvalidUrl,
    #[error(transparent)]
    GateConfig(#[from] GateConfigError),
    #[error(transparent)]
    RankingConfig(#[from] RankingConfigError),
    #[error(transparent)]
    DatabaseUrl(#[from] InvalidDatabaseUrl),
    #[error(transparent)]
    Token(#[from] InvalidToken),
    #[error("could not listen on {address}: {source}")]
    Listen {
        address: SocketAddr,
        source: std::io::Error,
    },
    #[error("could not listen for signals: {0}")]
    Signals(std::io::Error),
    #[error("HTTP service failed: {0}")]
    Serve(std::io::Error),
    #[error("could not create the HTTP client")]
    HttpClient,
    #[error("{0} must be set")]
    MissingVariable(&'static str),
    #[error(transparent)]
    Migration(#[from] MigrationError),
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error(transparent)]
    TrustConfig(#[from] TrustConfigError),
    #[error(transparent)]
    Calibrate(#[from] CalibrateError),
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
            | Self::RankingConfig(_)
            | Self::TrustConfig(_)
            | Self::DatabaseUrl(_)
            | Self::Token(_)
            | Self::MissingVariable(_)
            | Self::Connect(ConnectError::InvalidUrl(_))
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
            apply_migrations(&MIGRATOR, &secret("DATABASE_URL")?).await?;
            println!("Database migrations are up to date");
            Ok(())
        }
        Mode::Calibrate {
            once,
            interval_seconds,
            trust_config,
        } => {
            let config = TrustConfig::load(&trust_config)?;
            let url = secret("DATABASE_URL")?;
            if !once {
                return keep_calibrating(&url, &config, Duration::from_secs(interval_seconds))
                    .await;
            }
            let changes = calibrate_once(&url, &config, PATIENCE).await?;
            println!(
                "Calibrated: {} new records, {} facts accepted, evidence +{} -{}, {} trust tiers changed",
                changes.records,
                changes.facts_accepted,
                changes.evidence_added,
                changes.evidence_removed,
                changes.tiers_changed
            );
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

async fn calibrate_once(
    url: &str,
    config: &TrustConfig,
    patience: Duration,
) -> Result<Changes, EngineError> {
    let mut connection = connect(url, "crucible-calibrator").await?;
    Ok(calibrate(&mut connection, config, patience).await?)
}

/// Calibrates until told to stop. A failure is logged and tried again next
/// time, except one that only a change of configuration can fix.
async fn keep_calibrating(
    url: &str,
    config: &TrustConfig,
    interval: Duration,
) -> Result<(), EngineError> {
    let stop = shutdown_signal().map_err(EngineError::Signals)?;
    tracing::info!(
        event = "calibrating",
        interval_seconds = interval.as_secs(),
        "calibrating until stopped"
    );
    let work = async {
        loop {
            match calibrate_once(url, config, Duration::ZERO).await {
                Ok(_) => {}
                Err(error @ EngineError::Connect(ConnectError::InvalidUrl(_))) => return error,
                Err(error) => tracing::error!(event = "calibration_failed", %error),
            }
            tokio::time::sleep(interval).await;
        }
    };
    // Stopping part way undoes only the namespace in progress.
    tokio::select! {
        error = work => Err(error),
        () = stop => Ok(()),
    }
}

/// Completes when the process is asked to stop.
fn shutdown_signal() -> std::io::Result<impl Future<Output = ()>> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        let signal = tokio::select! {
            _ = terminate.recv() => "SIGTERM",
            _ = interrupt.recv() => "SIGINT",
        };
        tracing::info!(event = "shutdown", signal, "shutting down");
    })
}

async fn serve(args: ServeArgs) -> Result<(), EngineError> {
    // Anything wrong here must stop the engine from starting.
    let gate_config = GateConfig::load(&args.gate_config)?;
    let ranking = RankingConfig::load(&args.ranking_config)?;
    let pool = create_pool(&secret("DATABASE_URL")?, MIN_CONNECTIONS)?;
    let token = AccessToken::new(&secret("CRUCIBLE_API_TOKEN")?)?;
    let gate = Gate::new(gate_config, pool.clone());
    let recorder = Recorder::new(gate.clone(), pool.clone());
    let thinker = Thinker::new(gate, ranking, pool);

    // Handlers are installed before listening so an early signal still shuts down cleanly.
    let stop = shutdown_signal().map_err(EngineError::Signals)?;

    let listen_error = |source| EngineError::Listen {
        address: args.listen,
        source,
    };
    let listener = TcpListener::bind(args.listen).await.map_err(listen_error)?;
    let address = listener.local_addr().map_err(listen_error)?;
    tracing::info!(event = "listening", %address, "accepting requests");

    axum::serve(
        listener,
        router(thinker, recorder, token, Limits::default()),
    )
    .with_graceful_shutdown(stop)
    .await
    .map_err(EngineError::Serve)
}

/// Reads a secret from the environment. There is no option for it, because
/// anyone listing processes would see it.
fn secret(variable: &'static str) -> Result<String, EngineError> {
    std::env::var(variable).map_err(|_| EngineError::MissingVariable(variable))
}

/// Parses an HTTP URL without echoing the rejected value.
fn parse_url(value: &str) -> Result<Url, EngineError> {
    Url::parse(value)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or(EngineError::InvalidUrl)
}
