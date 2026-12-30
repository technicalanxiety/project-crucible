//! Runs the real engine executable and checks its logs, probes and exit codes.

use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener},
    process::{Child, ChildStderr, Command, ExitStatus, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const SHIPPED_GATE_CONFIG: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../config/gate.toml");

fn engine(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crucible-engine"));
    command
        .args(args)
        .env_remove("RUST_LOG")
        .env_remove("OLLAMA_BASE_URL")
        .env_remove("DATABASE_URL")
        .env("CRUCIBLE_GATE_CONFIG", SHIPPED_GATE_CONFIG);
    command
}

fn run(args: &[&str]) -> Output {
    engine(args).output().expect("engine should run")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout should be UTF-8")
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr should be UTF-8")
}

/// A running `serve` process that is killed if a test ends early.
struct Server {
    child: Child,
    logs: BufReader<ChildStderr>,
    address: String,
}

impl Server {
    fn start() -> Self {
        let mut child = engine(&["serve", "--listen", "127.0.0.1:0"])
            .stderr(Stdio::piped())
            .spawn()
            .expect("engine should start");
        let mut logs = BufReader::new(child.stderr.take().expect("stderr is piped"));

        let startup = next_event(&mut logs);
        assert_eq!(startup["event"], "startup");
        assert_eq!(startup["executable"], "crucible-engine");
        assert_eq!(startup["version"], VERSION);
        assert_eq!(startup["level"], "INFO");
        for field in ["timestamp", "target", "message"] {
            assert!(startup[field].is_string(), "missing {field}: {startup}");
        }

        let listening = next_event(&mut logs);
        assert_eq!(listening["event"], "listening");
        let address = listening["address"].as_str().expect("address").to_owned();

        Self {
            child,
            logs,
            address,
        }
    }

    fn stop_with(mut self, signal: &str) -> ExitStatus {
        let sent = Command::new("kill")
            .args([format!("-{signal}"), self.child.id().to_string()])
            .status()
            .expect("kill should run");
        assert!(sent.success());

        let shutdown = next_event(&mut self.logs);
        assert_eq!(shutdown["event"], "shutdown");
        assert_eq!(shutdown["signal"], format!("SIG{signal}"));

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().expect("wait should work") {
                return status;
            }
            assert!(Instant::now() < deadline, "engine did not stop in time");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn next_event(logs: &mut BufReader<ChildStderr>) -> Value {
    let mut line = String::new();
    logs.read_line(&mut line).expect("log line");
    serde_json::from_str(&line).unwrap_or_else(|error| panic!("not JSON ({error}): {line:?}"))
}

/// Answers one request with a fixed response after `delay`.
fn stub(status: &'static str, body: &'static str, delay: Duration) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
    let address = listener.local_addr().expect("stub address");
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let _ = stream.read(&mut [0_u8; 1024]);
        thread::sleep(delay);
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    });
    address
}

fn unused_address() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("address")
}

fn assert_failure(output: &Output, code: i32, message: &str) {
    let errors = stderr(output);
    assert_eq!(output.status.code(), Some(code), "{errors}");
    assert!(
        errors.contains(message),
        "expected {message:?} in: {errors}"
    );
    assert_eq!(stdout(output), "");
    for private in ["hunter2", "private-body"] {
        assert!(!errors.contains(private), "leaked {private}: {errors}");
    }
}

#[test]
fn serve_passes_its_own_healthcheck_and_stops_on_sigterm() {
    let server = Server::start();

    let output = run(&[
        "healthcheck",
        "--url",
        &format!("http://{}/health", server.address),
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        format!("crucible-engine {VERSION} is healthy\n")
    );

    assert!(server.stop_with("TERM").success());
}

#[test]
fn serve_stops_on_sigint() {
    assert!(Server::start().stop_with("INT").success());
}

#[test]
fn serve_reports_an_address_that_is_in_use() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address").to_string();

    let output = run(&["serve", "--listen", &address]);

    assert_failure(&output, 1, &format!("could not listen on {address}"));
}

#[test]
fn serve_refuses_to_start_without_valid_gate_rules() {
    let invalid = env::temp_dir().join(format!("crucible-gate-{}.toml", std::process::id()));
    fs::write(&invalid, "[tier_confidence]\nunverified = 2\n").expect("write configuration");

    for (path, message) in [
        ("no/such/gate.toml", "no/such/gate.toml"),
        (
            invalid.to_str().expect("UTF-8 path"),
            "gate configuration is not valid",
        ),
    ] {
        // With and without the mode name, which is optional.
        for mode in [&["serve"][..], &[]] {
            let args = [mode, &["--listen", "127.0.0.1:0", "--gate-config", path]].concat();
            assert_failure(&run(&args), 2, message);
        }
    }
    fs::remove_file(invalid).expect("remove configuration");
}

#[test]
fn version_prints_only_the_version() {
    let output = run(&["--version"]);

    assert!(output.status.success());
    assert_eq!(stdout(&output), format!("crucible-engine {VERSION}\n"));
    assert_eq!(stderr(&output), "");
}

#[test]
fn invalid_filter_fails_before_any_work() {
    let output = engine(&["serve", "--listen", "127.0.0.1:0"])
        .env("RUST_LOG", "[invalid")
        .output()
        .expect("engine should run");

    assert_failure(&output, 2, "invalid tracing filter from RUST_LOG");
}

#[test]
fn healthcheck_distinguishes_each_failure() {
    let cases = [
        (unused_address(), "could not connect"),
        (
            stub("503 Service Unavailable", "private-body", Duration::ZERO),
            "HTTP status 503",
        ),
        (
            stub("200 OK", "private-body", Duration::ZERO),
            "invalid payload",
        ),
        (stub("200 OK", "{}", Duration::from_secs(2)), "timed out"),
    ];

    for (address, message) in cases {
        let url = format!("http://user:hunter2@{address}/health");
        let output = run(&["healthcheck", "--url", &url, "--timeout-ms", "500"]);
        assert_failure(&output, 1, message);
    }
}

#[test]
fn ollama_smoke_distinguishes_each_failure() {
    let cases = [
        (unused_address(), "could not resolve or connect"),
        (
            stub("500 Internal Server Error", "private-body", Duration::ZERO),
            "HTTP status 500",
        ),
        (
            stub("200 OK", "private-body", Duration::ZERO),
            "response validation failed",
        ),
        (stub("200 OK", "{}", Duration::from_secs(2)), "timed out"),
    ];

    for (address, message) in cases {
        let url = format!("http://user:hunter2@{address}");
        let output = run(&["ollama-smoke", "--url", &url, "--timeout-ms", "500"]);
        assert_failure(&output, 1, message);
    }
}

#[test]
fn ollama_smoke_accepts_an_empty_model_list_from_the_environment_url() {
    let address = stub("200 OK", r#"{"models":[]}"#, Duration::ZERO);

    let output = engine(&["ollama-smoke"])
        .env("OLLAMA_BASE_URL", format!("http://{address}"))
        .output()
        .expect("engine should run");

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "Ollama is reachable, models: 0\n");
}

#[test]
fn migrate_reports_configuration_and_connection_failures() {
    let refused = format!("postgres://user:hunter2@{}/db", unused_address());
    let cases = [
        (None, 2, "DATABASE_URL must be set"),
        (
            Some("mysql//user:hunter2@bad"),
            2,
            "DATABASE_URL is not a valid PostgreSQL URL",
        ),
        (
            Some(refused.as_str()),
            1,
            "could not connect to the database",
        ),
    ];

    for (url, code, message) in cases {
        let mut command = engine(&["migrate"]);
        if let Some(url) = url {
            command.env("DATABASE_URL", url);
        }
        let output = command.output().expect("engine should run");
        assert_failure(&output, code, message);
    }
}

#[test]
fn invalid_urls_are_rejected_without_being_echoed() {
    for url in [
        "http://user:hunter2@:bad",
        "ftp://user:hunter2@example.test",
    ] {
        for mode in ["healthcheck", "ollama-smoke"] {
            let output = run(&[mode, "--url", url]);
            assert_failure(&output, 2, "--url must be a valid http or https URL");
        }
    }
}
