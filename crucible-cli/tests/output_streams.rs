//! Verifies that command output and logs stay on separate streams.

use std::process::{Command, Output};

use serde_json::Value;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const EXAMPLE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../config/examples/incident-response.toml"
);
const DECLARE: [&str; 4] = ["declare", EXAMPLE, "--operator", "test"];

fn run(args: &[&str], environment: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_crucible-cli"))
        .args(args)
        .env_remove("RUST_LOG")
        .env_remove("DATABASE_URL")
        .env_remove("CRUCIBLE_OPERATOR")
        .envs(environment.iter().copied())
        .output()
        .expect("crucible-cli should run")
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).expect("output should be UTF-8")
}

fn assert_refused(output: &Output, message: &str) {
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(text(&output.stdout), "");
    let errors = text(&output.stderr);
    assert!(
        errors.contains(message),
        "expected {message:?} in: {errors}"
    );
    assert!(!errors.contains("hunter2"), "{errors}");
}

#[test]
fn version_prints_only_the_version() {
    let output = run(&["--version"], &[]);

    assert!(output.status.success());
    assert_eq!(text(&output.stdout), format!("crucible-cli {VERSION}\n"));
    assert_eq!(text(&output.stderr), "");
}

#[test]
fn logs_are_json_on_stderr_and_off_by_default() {
    let quiet = run(&DECLARE, &[]);
    assert_eq!(
        text(&quiet.stderr),
        "crucible-cli: DATABASE_URL must be set\n"
    );

    let output = run(&DECLARE, &[("RUST_LOG", "info")]);
    assert_eq!(text(&output.stdout), "");
    let first = text(&output.stderr).lines().next().expect("a log line");
    let event: Value = serde_json::from_str(first).expect("log line should be JSON");
    assert_eq!(event["event"], "startup");
    assert_eq!(event["executable"], "crucible-cli");
    assert_eq!(event["version"], VERSION);
    assert_eq!(event["level"], "INFO");
}

#[test]
fn bad_configuration_is_refused_without_revealing_it() {
    assert_refused(
        &run(&DECLARE, &[("RUST_LOG", "[invalid")]),
        "invalid tracing filter from RUST_LOG",
    );
    assert_refused(
        &run(&DECLARE, &[("DATABASE_URL", "http://user:hunter2@host")]),
        "DATABASE_URL is not a valid PostgreSQL URL",
    );
    assert_refused(&run(&["--no-such-option"], &[]), "--no-such-option");
    // Every change is recorded with a name.
    assert_refused(&run(&["declare", EXAMPLE], &[]), "--operator <NAME>");
}
