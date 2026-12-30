//! Project Crucible operator commands.

mod telemetry;

use std::{
    io::{BufRead, Write},
    path::PathBuf,
    process::ExitCode,
};

use clap::{Args, Parser, Subcommand};
use crucible_engine::{
    db::{ConnectError, connect},
    gate::{Depth, GateConfig, GateConfigError, PrincipalType},
    operator::{
        OperatorError,
        audit::{self, Entry, Filter},
        declare,
        grants::{self, MAX_DAYS, NewGrant, RecordedGrant},
        read_file, seed,
    },
};
use sqlx::PgConnection;
use telemetry::{TracingError, init_tracing};
use thiserror::Error;
use uuid::Uuid;

const EXECUTABLE_NAME: &str = "crucible-cli";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Exit code for invalid configuration, matching clap's usage-error code.
const EXIT_CONFIGURATION: u8 = 2;

/// Operator commands for Project Crucible. They connect to the database in
/// DATABASE_URL, which should use the crucible_operator role.
#[derive(Debug, Parser)]
#[command(name = EXECUTABLE_NAME, version = VERSION, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Declare a pack with its role classes, predicates and namespaces
    Declare {
        /// TOML file to apply, or - to read standard input
        file: PathBuf,
        #[command(flatten)]
        operator: Operator,
    },
    /// Load episodes, facts and procedures that a person wrote
    Seed {
        /// TOML file to load, or - to read standard input
        file: PathBuf,
        #[command(flatten)]
        operator: Operator,
    },
    /// Grant a principal its first trust, or revoke it
    #[command(subcommand)]
    Trust(Trust),
    /// Read the record of every request
    #[command(subcommand)]
    Audit(Audit),
}

#[derive(Debug, Subcommand)]
enum Audit {
    /// List entries, newest first
    List {
        /// Only this principal ID
        #[arg(long)]
        principal: Option<String>,
        /// Only this namespace, as the caller named it
        #[arg(long)]
        namespace: Option<String>,
        #[arg(long, value_parser = ["pass", "narrow", "reject"])]
        outcome: Option<String>,
        /// How many entries to show
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u16).range(1..=1000))]
        limit: u16,
    },
    /// Show everything recorded for one entry, as JSON
    Show {
        /// The audit ID from a receipt or the list
        id: Uuid,
    },
}

#[derive(Debug, Subcommand)]
enum Trust {
    /// Raise a principal to corroborated in one namespace, for a limited time
    Grant {
        principal_id: String,
        /// human, orchestrator or agent
        #[arg(long = "type", value_name = "TYPE", value_parser = principal_type)]
        principal_type: PrincipalType,
        #[arg(long)]
        namespace: String,
        /// How long the grant lasts
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u16).range(1..=i64::from(MAX_DAYS)))]
        days: u16,
        /// Why this principal should be trusted here
        #[arg(long)]
        reason: String,
        #[command(flatten)]
        operator: Operator,
        /// Do not ask for confirmation
        #[arg(long)]
        yes: bool,
        /// The engine's gate rules, used to show what the grant changes
        #[arg(long, env = "CRUCIBLE_GATE_CONFIG", default_value = "config/gate.toml")]
        gate_config: PathBuf,
    },
    /// Revoke a principal's grant in one namespace
    Revoke {
        principal_id: String,
        #[arg(long)]
        namespace: String,
        #[arg(long)]
        reason: String,
        #[command(flatten)]
        operator: Operator,
    },
    /// List active grants
    List {
        /// Include expired and revoked grants
        #[arg(long)]
        all: bool,
    },
}

fn principal_type(text: &str) -> Result<PrincipalType, String> {
    PrincipalType::parse(text).ok_or_else(|| "use human, orchestrator or agent".to_owned())
}

#[derive(Debug, Args)]
struct Operator {
    /// Your name, recorded with the change
    #[arg(long = "operator", env = "CRUCIBLE_OPERATOR", value_name = "NAME")]
    name: String,
}

/// Failures shown to the operator. Messages never include the database URL.
#[derive(Debug, Error)]
enum CliError {
    #[error(transparent)]
    Tracing(#[from] TracingError),
    #[error("DATABASE_URL must be set")]
    MissingDatabaseUrl,
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error(transparent)]
    GateConfig(#[from] GateConfigError),
    #[error(transparent)]
    Operator(#[from] OperatorError),
    #[error("cancelled; nothing was changed")]
    Cancelled,
}

impl CliError {
    fn exit_code(&self) -> ExitCode {
        match self {
            Self::Tracing(_)
            | Self::MissingDatabaseUrl
            | Self::GateConfig(_)
            | Self::Connect(ConnectError::InvalidUrl(_)) => ExitCode::from(EXIT_CONFIGURATION),
            _ => ExitCode::FAILURE,
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    // Parsing first lets `--help`, `--version` and usage errors exit without logging.
    let cli = Cli::parse();

    match run(cli.command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{EXECUTABLE_NAME}: {error}");
            error.exit_code()
        }
    }
}

async fn run(command: Command) -> Result<(), CliError> {
    // Quiet by default: people read this output directly.
    init_tracing("RUST_LOG", "warn")?;
    tracing::info!(
        event = "startup",
        executable = EXECUTABLE_NAME,
        version = VERSION,
        "executable started"
    );

    match command {
        Command::Declare { file, operator } => {
            let declaration = read_file(&file)?;
            let added = declare::declare(&mut open().await?, &declaration, &operator.name).await?;
            report(&added, "Everything in the file is already declared");
        }
        Command::Seed { file, operator } => {
            let contents = read_file(&file)?;
            let loaded = seed::seed(&mut open().await?, &contents, &operator.name).await?;
            let added: Vec<String> = [
                (loaded.entities, "entities"),
                (loaded.episodes, "episodes"),
                (loaded.facts, "facts"),
                (loaded.evidence, "links from facts to episodes"),
                (loaded.replaced, "replacements of older facts"),
                (loaded.procedures, "procedures"),
            ]
            .iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, what)| format!("{count} {what}"))
            .collect();
            report(&added, "Everything in the file is already loaded");
        }
        Command::Trust(command) => trust(command).await?,
        Command::Audit(command) => read_audit(command).await?,
    }
    Ok(())
}

async fn trust(command: Trust) -> Result<(), CliError> {
    match command {
        Trust::Grant {
            principal_id,
            principal_type,
            namespace,
            days,
            reason,
            operator,
            yes,
            gate_config,
        } => {
            let config = GateConfig::load(&gate_config)?;
            let grant = NewGrant {
                principal_id,
                principal_type,
                namespace,
                days,
                reason,
            };
            let mut connection = open().await?;
            let effect = grants::preview(&mut connection, &config, &grant).await?;
            println!(
                "Deepest read for {} \"{}\" in \"{}\", before role limits:\n  now:             {}\n  with this grant: {}",
                principal_type.as_str(),
                grant.principal_id,
                grant.namespace,
                depth(effect.before),
                depth(effect.after),
            );
            if !yes && !confirm("Grant corroborated trust? Type yes to continue: ") {
                return Err(CliError::Cancelled);
            }
            let expires = grants::grant(&mut connection, &config, &grant, &operator.name).await?;
            println!("Granted until {}", expires.format("%Y-%m-%d %H:%M UTC"));
        }
        Trust::Revoke {
            principal_id,
            namespace,
            reason,
            operator,
        } => {
            grants::revoke(
                &mut open().await?,
                &principal_id,
                &namespace,
                &reason,
                &operator.name,
            )
            .await?;
            println!("Revoked the grant for \"{principal_id}\" in \"{namespace}\"");
        }
        Trust::List { all } => {
            let grants = grants::list(&mut open().await?, all).await?;
            if grants.is_empty() {
                println!("No {}grants", if all { "" } else { "active " });
            }
            for grant in &grants {
                print_grant(grant);
            }
        }
    }
    Ok(())
}

async fn read_audit(command: Audit) -> Result<(), CliError> {
    match command {
        Audit::List {
            principal,
            namespace,
            outcome,
            limit,
        } => {
            let filter = Filter {
                principal_id: principal,
                namespace,
                outcome,
                limit,
            };
            let entries = audit::list(&mut open().await?, &filter).await?;
            if entries.is_empty() {
                println!("No matching entries");
            }
            for entry in &entries {
                print_entry(entry);
            }
        }
        Audit::Show { id } => {
            let entry = audit::show(&mut open().await?, id).await?;
            println!("{entry:#}");
        }
    }
    Ok(())
}

fn print_entry(entry: &Entry) {
    let result = match (&entry.authorized_depth, &entry.reject_reason) {
        (Some(depth), _) => format!("{} at {depth}", entry.outcome),
        (None, Some(reason)) => format!("{}: {reason}", entry.outcome),
        (None, None) => entry.outcome.clone(),
    };
    let wanted = match &entry.requested_depth {
        Some(depth) => format!("for {depth} in"),
        None => format!("to {} in", entry.action),
    };
    let trust = match (&entry.trust_tier, &entry.trust_basis) {
        (Some(tier), Some(basis)) if basis != "none" => format!("{tier}, {basis}"),
        (Some(tier), _) => tier.clone(),
        _ => "trust not evaluated".to_owned(),
    };
    // Callers choose these names, so they are quoted and escaped.
    println!(
        "{}  {}\n  {} {:?} ({trust}) asked {wanted} {:?}: {result}, items: {}",
        entry.occurred_at.format("%Y-%m-%d %H:%M:%S"),
        entry.id,
        entry.principal_type,
        entry.principal_id,
        entry.namespace,
        entry.item_count,
    );
}

const fn depth(depth: Option<Depth>) -> &'static str {
    match depth {
        Some(depth) => depth.as_str(),
        None => "nothing",
    }
}

fn print_grant(grant: &RecordedGrant) {
    let day = "%Y-%m-%d";
    println!(
        "{} in {}: {} by {} on {}, expires {}\n  reason: {}",
        grant.principal_id,
        grant.namespace,
        grant.trust_tier,
        grant.granted_by,
        grant.granted_at.format(day),
        grant.expires_at.format(day),
        grant.reason,
    );
    if let (Some(at), Some(by), Some(reason)) =
        (&grant.revoked_at, &grant.revoked_by, &grant.revoke_reason)
    {
        println!("  revoked by {by} on {}: {reason}", at.format(day));
    } else if !grant.active {
        println!("  expired");
    }
}

/// Asks a question on stderr. Anything but "yes", including no input at all,
/// means no.
fn confirm(question: &str) -> bool {
    let mut error = std::io::stderr();
    let _ = write!(error, "{question}").and_then(|()| error.flush());
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer).is_ok() && answer.trim() == "yes"
}

/// Environment only: a command-line URL would expose the password to anyone
/// listing processes.
async fn open() -> Result<PgConnection, CliError> {
    let url = std::env::var("DATABASE_URL").map_err(|_| CliError::MissingDatabaseUrl)?;
    Ok(connect(&url, EXECUTABLE_NAME).await?)
}

fn report(added: &[String], nothing: &str) {
    if added.is_empty() {
        println!("{nothing}");
    }
    for item in added {
        println!("Added {item}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, error::ErrorKind};

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn no_arguments_shows_help() {
        let error = Cli::try_parse_from([EXECUTABLE_NAME]).expect_err("help");
        assert_eq!(
            error.kind(),
            ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
        );
    }
}
