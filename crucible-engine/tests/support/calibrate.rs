//! Helpers for the tests that record and calibrate.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use crucible_engine::{
    calibrate::{Changes, TrustConfig, calibrate},
    gate::{Depth, Sensitivity, TrustTier},
    learn::{Event, LearnRequest, Observation, Outcome, Record, Recorder, StatedFact},
    operator::{
        declare::{Recording, declare},
        seed::seed,
    },
};
use sqlx::PgConnection;

use super::{
    calibrator, declare_example, example_seed,
    gate::{app_pool, patient_gate},
    operator,
    think::Example,
    unique,
};

/// The rules that Crucible ships with.
pub fn trust_config() -> TrustConfig {
    TrustConfig::parse(include_str!("../../../config/trust.toml")).expect("valid configuration")
}

pub const PATIENCE: Duration = Duration::from_secs(30);

/// The example namespace, open to records from anyone. Whoever holds a grant may
/// read everything in it.
pub async fn open_example() -> Example {
    let mut declaration = declare_example(Sensitivity::Low).await;
    declaration.pack.name = unique("pack");
    declaration.namespaces[0].name = unique("namespace");
    declaration.namespaces[0].floors.episodic.minimum = 0.8;
    declaration.namespaces[0].recording = Some(Recording {
        minimum_trust_tier: TrustTier::Unverified,
        reason: "test".to_owned(),
    });
    let mut operator = operator().await;
    declare(&mut operator, &declaration, "test")
        .await
        .expect("declare");
    let namespace = declaration.namespaces[0].name.clone();
    seed(&mut operator, &example_seed(&namespace), "test")
        .await
        .expect("seed");
    Example {
        declaration,
        namespace,
    }
}

pub fn owned_by(subject: &str, owner: &str) -> StatedFact {
    StatedFact {
        subject: subject.to_owned(),
        subject_type: "service".to_owned(),
        predicate: "owned_by".to_owned(),
        object: Some(owner.to_owned()),
        object_type: Some("team".to_owned()),
        value: None,
    }
}

/// States facts about something that happened an hour ago.
pub async fn state(example: &Example, principal: &str, facts: Vec<StatedFact>) {
    observe(example, principal, facts, Utc::now() - TimeDelta::hours(1)).await;
}

pub async fn observe(
    example: &Example,
    principal: &str,
    facts: Vec<StatedFact>,
    occurred_at: DateTime<Utc>,
) {
    let request = LearnRequest {
        claim: example.ask(principal, Depth::Procedural, "").gate.claim(),
        event: Event::new(
            unique("event"),
            occurred_at,
            Record::Observation(Observation {
                tool: "registry".to_owned(),
                input: None,
                output: "marmalade".into(),
                outcome: Outcome::Succeeded,
            }),
            facts,
            Utc::now(),
        )
        .expect("valid event"),
    };
    let receipt = Recorder::new(patient_gate(), app_pool())
        .record(request)
        .await
        .expect("record");
    assert!(receipt.recorded);
}

/// Other tests calibrate too, so this only says that everything is done.
pub async fn calibrated() -> Changes {
    calibrate(&mut calibrator().await, &trust_config(), PATIENCE)
        .await
        .expect("calibrate")
}

/// Keeps every calibration from running, including those of other tests, until
/// the connection is dropped.
pub async fn pause_calibration() -> PgConnection {
    let mut holder = calibrator().await;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(0x6372_7563_6962_6c65_i64)
        .execute(&mut holder)
        .await
        .expect("lock");
    holder
}
