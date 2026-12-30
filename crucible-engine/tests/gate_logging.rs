//! Tests how gate decisions are logged. In its own file because captured logs
//! are unreliable while other tests run. Run with
//! `scripts/phase0/integration-test.sh`.

mod support;

use std::{
    io,
    sync::{Arc, Mutex},
};

use serde_json::Value;
use support::{
    gate::{FLOORS, Setup, patient_gate},
    owner, record_agent,
};
use tracing_subscriber::fmt::MakeWriter;

/// Collects log output in memory.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Logs {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn decisions_are_logged_with_their_reasons_and_no_episode_content() {
    let gate = patient_gate();
    let setup = Setup::new("high", FLOORS).await;
    let agent = record_agent(&mut owner().await, &setup.namespace, "corroborated").await;

    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .flatten_event(true)
        .with_max_level(tracing::Level::TRACE)
        .with_writer(logs.clone())
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let authorization = gate.authorize(setup.request(&agent)).await;
    drop(guard);
    drop(authorization);

    let output = String::from_utf8(logs.0.lock().expect("lock").clone()).expect("UTF-8");
    assert!(!output.contains("test episode content"), "{output}");
    let event: Value = output
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("JSON"))
        .find(|event| event["event"] == "gate_decision")
        .expect("a gate_decision event");
    assert!(event["elapsed_us"].is_u64());

    let decision: Value =
        serde_json::from_str(event["decision"].as_str().expect("decision")).expect("JSON");
    assert_eq!(decision["request"]["principal_id"], agent);
    assert_eq!(decision["request"]["requested_depth"], "episodic");
    assert_eq!(decision["outcome"]["result"], "narrow");
    assert_eq!(decision["evaluation"]["tier_confidence"], 0.8);
    assert_eq!(decision["evaluation"]["floors"]["episodic"], 0.85);
}
