mod telemetry;

use clap::Parser;
use telemetry::init_tracing;

const EXECUTABLE_NAME: &str = "crucible-cli";
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Parser)]
#[command(name = EXECUTABLE_NAME, version = VERSION, about = "Project Crucible command-line interface")]
struct Cli {}

fn main() {
    // Parsing first lets `--help`, `--version` and usage errors exit without logging.
    let _cli = Cli::parse();

    if let Err(error) = init_tracing("RUST_LOG", "info") {
        eprintln!("failed to initialize tracing: {error}");
        std::process::exit(2);
    }

    tracing::info!(
        event = "startup",
        executable = EXECUTABLE_NAME,
        version = VERSION,
        "executable started"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;

    #[test]
    fn no_arguments_is_a_successful_no_op() {
        assert!(Cli::try_parse_from([EXECUTABLE_NAME]).is_ok());
    }

    #[test]
    fn help_and_version_are_available() {
        let help = Cli::try_parse_from([EXECUTABLE_NAME, "--help"])
            .expect_err("help should short-circuit parsing");
        let version = Cli::try_parse_from([EXECUTABLE_NAME, "--version"])
            .expect_err("version should short-circuit parsing");

        assert_eq!(help.kind(), ErrorKind::DisplayHelp);
        assert_eq!(version.kind(), ErrorKind::DisplayVersion);
        assert!(version.to_string().contains(VERSION));
    }
}
