//! Project Crucible operator commands.

mod telemetry;

use std::{path::PathBuf, process::ExitCode};

use clap::{Args, Parser, Subcommand};
use crucible_engine::{
    db::{ConnectError, connect},
    operator::{OperatorError, declare, read_file},
};
use sqlx::PgConnection;
use telemetry::{TracingError, init_tracing};
use thiserror::Error;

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
    Operator(#[from] OperatorError),
}

impl CliError {
    fn exit_code(&self) -> ExitCode {
        match self {
            Self::Tracing(_)
            | Self::MissingDatabaseUrl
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
    }
    Ok(())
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
