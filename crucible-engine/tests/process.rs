//! Runs the real engine executable and checks its logs, probes and exit codes.

use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    process::{Child, ChildStderr, Command, ExitStatus, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const SHIPPED_GATE_CONFIG: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../config/gate.toml");
const SHIPPED_RANKING_CONFIG: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../config/ranking.toml");
const SHIPPED_TRUST_CONFIG: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../config/trust.toml");
const TOKEN: &str = "process-token-0123456789-hunter2";

fn engine(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crucible-engine"));
    command
        .args(args)
        .env_remove("RUST_LOG")
        .env_remove("OLLAMA_BASE_URL")
        .env_remove("DATABASE_URL")
        .env_remove("CRUCIBLE_API_TOKEN")
        .env("CRUCIBLE_GATE_CONFIG", SHIPPED_GATE_CONFIG)
        .env("CRUCIBLE_RANKING_CONFIG", SHIPPED_RANKING_CONFIG)
        .env("CRUCIBLE_TRUST_CONFIG", SHIPPED_TRUST_CONFIG);
    command
}

/// An engine with everything `serve` needs. It starts without its database.
fn serving(args: &[&str]) -> Command {
    let mut command = engine(args);
    command
        .env("DATABASE_URL", "postgres://app:hunter2@127.0.0.1:1/none")
        .env("CRUCIBLE_API_TOKEN", TOKEN);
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
        let mut child = serving(&["serve", "--listen", "127.0.0.1:0"])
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

    let output = serving(&["serve", "--listen", &address])
        .output()
        .expect("engine should run");

    assert_failure(&output, 1, &format!("could not listen on {address}"));
}

#[test]
fn serve_refuses_to_start_without_valid_rules() {
    let invalid = env::temp_dir().join(format!("crucible-rules-{}.toml", std::process::id()));
    fs::write(&invalid, "unverified = 2\n").expect("write configuration");

    let invalid_path = invalid.to_str().expect("UTF-8 path");
    for (option, path, message) in [
        ("--gate-config", "no/such.toml", "no/such.toml"),
        (
            "--gate-config",
            invalid_path,
            "gate configuration is not valid",
        ),
        ("--ranking-config", "no/such.toml", "no/such.toml"),
        (
            "--ranking-config",
            invalid_path,
            "ranking configuration is not valid",
        ),
    ] {
        // With and without the mode name, which is optional.
        for mode in [&["serve"][..], &[]] {
            let args = [mode, &["--listen", "127.0.0.1:0", option, path]].concat();
            let output = serving(&args).output().expect("engine should run");
            assert_failure(&output, 2, message);
        }
    }
    fs::remove_file(invalid).expect("remove configuration");
}

#[test]
fn serve_refuses_to_start_without_a_database_url_and_a_strong_token() {
    for (variable, value, message) in [
        ("DATABASE_URL", None, "DATABASE_URL must be set"),
        (
            "DATABASE_URL",
            Some("mysql://user:hunter2@bad"),
            "DATABASE_URL is not a valid PostgreSQL URL",
        ),
        ("CRUCIBLE_API_TOKEN", None, "CRUCIBLE_API_TOKEN must be set"),
        (
            "CRUCIBLE_API_TOKEN",
            Some("hunter2"),
            "CRUCIBLE_API_TOKEN must have at least 32 characters",
        ),
    ] {
        let mut command = serving(&["serve", "--listen", "127.0.0.1:0"]);
        match value {
            Some(value) => command.env(variable, value),
            None => command.env_remove(variable),
        };
        assert_failure(&command.output().expect("engine should run"), 2, message);
    }
}

/// Sends a question to `/mcp` and returns the whole response.
fn ask(address: &str, token: &str) -> String {
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"crucible_think",
        "arguments":{"query":"zanzibar","namespace":"n","role_class":"r","declared_task":"t"}}}"#;
    let mut stream = TcpStream::connect(address).expect("connect");
    write!(
        stream,
        "POST /mcp HTTP/1.1\r\nHost: engine\r\nConnection: close\r\n\
         Authorization: Bearer {token}\r\nCrucible-Principal-Type: agent\r\n\
         Crucible-Principal-Id: agent-1\r\nMCP-Protocol-Version: 2025-11-25\r\n\
         Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .expect("send");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("response");
    response
}

#[test]
fn tokens_and_questions_are_never_logged_even_with_everything_on() {
    let wrong = "wrong-token-0123456789-0123456789";
    let mut child = serving(&["serve", "--listen", "127.0.0.1:0"])
        .env("RUST_LOG", "trace")
        .stderr(Stdio::piped())
        .spawn()
        .expect("engine should start");
    let mut logs = BufReader::new(child.stderr.take().expect("stderr is piped"));
    let address = loop {
        let event = next_event(&mut logs);
        if event["event"] == "listening" {
            break event["address"].as_str().expect("address").to_owned();
        }
    };
    // Read as they arrive, or a full pipe would block the engine.
    let reader = thread::spawn(move || {
        let mut text = String::new();
        logs.read_to_string(&mut text).expect("logs");
        text
    });

    let refused = ask(&address, wrong);
    let answered = ask(&address, TOKEN);
    child.kill().expect("kill");
    child.wait().expect("wait");
    let logs = reader.join().expect("logs");

    assert!(refused.starts_with("HTTP/1.1 401"), "{refused}");
    assert!(answered.contains("temporarily unavailable"), "{answered}");
    assert!(
        logs.contains("refused") && logs.contains("think_failed"),
        "{logs}"
    );
    for private in [TOKEN, wrong, "zanzibar", "hunter2"] {
        assert!(!logs.contains(private), "{private} is in {logs}");
        assert!(!refused.contains(private) && !answered.contains(private));
    }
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

#[test]
fn calibration_keeps_trying_until_stopped() {
    let mut child = engine(&["calibrate", "--interval-seconds", "1"])
        .env("DATABASE_URL", "postgres://app:hunter2@127.0.0.1:1/none")
        .stderr(Stdio::piped())
        .spawn()
        .expect("engine should start");
    let mut logs = BufReader::new(child.stderr.take().expect("stderr is piped"));
    let mut failures = 0;
    while failures < 2 {
        let event = next_event(&mut logs);
        assert!(!event.to_string().contains("hunter2"), "{event}");
        failures += i32::from(event["event"] == "calibration_failed");
    }
    let stopped = Command::new("kill")
        .arg(child.id().to_string())
        .status()
        .expect("kill");
    assert!(stopped.success());
    assert!(child.wait().expect("wait").success());

    let once = engine(&["calibrate", "--once"])
        .env("DATABASE_URL", "postgres://app:hunter2@127.0.0.1:1/none")
        .output()
        .expect("run");
    assert_eq!(once.status.code(), Some(1));
    assert!(!stderr(&once).contains("hunter2"));
    assert_eq!(run(&["calibrate", "--once"]).status.code(), Some(2));
    // Broken trust rules stop it, whatever the database would say.
    let broken = engine(&["calibrate", "--trust-config", "no-such-file"])
        .env("DATABASE_URL", "postgres://app:hunter2@127.0.0.1:1/none")
        .output()
        .expect("run");
    assert_eq!(broken.status.code(), Some(2));
    assert!(stderr(&broken).contains("could not read trust configuration"));
}
