//! Verifies that command output and logs stay on separate streams.

use std::process::{Command, Output};

use serde_json::Value;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn run(args: &[&str], rust_log: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crucible-cli"));
    command.args(args).env_remove("RUST_LOG");
    if let Some(filter) = rust_log {
        command.env("RUST_LOG", filter);
    }
    command.output().expect("crucible-cli should run")
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).expect("output should be UTF-8")
}

#[test]
fn version_prints_only_the_version() {
    let output = run(&["--version"], None);

    assert!(output.status.success());
    assert_eq!(text(&output.stdout), format!("crucible-cli {VERSION}\n"));
    assert_eq!(text(&output.stderr), "");
}

#[test]
fn startup_logs_one_json_event_to_stderr_at_the_default_level() {
    let output = run(&[], None);

    assert!(output.status.success());
    assert_eq!(text(&output.stdout), "");

    let lines: Vec<&str> = text(&output.stderr).lines().collect();
    assert_eq!(lines.len(), 1, "expected one startup event: {lines:?}");
    let event: Value = serde_json::from_str(lines[0]).expect("log line should be JSON");
    assert_eq!(event["event"], "startup");
    assert_eq!(event["executable"], "crucible-cli");
    assert_eq!(event["version"], VERSION);
    assert_eq!(event["level"], "INFO");
    assert!(event["timestamp"].is_string());
    assert!(event["target"].is_string());
    assert!(event["message"].is_string());
}

#[test]
fn invalid_filter_fails_with_a_diagnostic() {
    let output = run(&[], Some("[invalid"));

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(text(&output.stdout), "");
    assert!(text(&output.stderr).contains("invalid tracing filter from RUST_LOG"));
}

#[test]
fn unknown_arguments_fail_without_logging() {
    let output = run(&["--no-such-option"], None);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(text(&output.stdout), "");
    assert!(!text(&output.stderr).contains("\"event\""));
}
