//! Tests for calibration. Run with `scripts/phase0/integration-test.sh`.

mod support;

use std::time::Duration;

use crucible_engine::{
    calibrate::{CalibrateError, calibrate},
    gate::Depth,
    learn::StatedFact,
    think::Content,
};
use sqlx::{Connection, PgConnection};
use support::{
    calibrate::{
        PATIENCE, calibrated, open_example, owned_by, pause_calibration, state, trust_config,
    },
    calibrator, denied, grant_trust, owner,
    think::{Example, think},
    unique,
};
use uuid::Uuid;

/// What a trusted reader finds: each fact with its episodes and independent
/// sources, and how many records.
async fn read(example: &Example, reader: &str, query: &str) -> (Vec<(String, i32, i32)>, usize) {
    let answer = think(example.ask(reader, Depth::Episodic, query)).await;
    let mut facts = Vec::new();
    let mut episodes = 0;
    for item in &answer.package.items {
        match &item.content {
            Content::Fact { text, support, .. } => {
                facts.push((text.clone(), support.episodes, support.independent_sources));
            }
            Content::Episode { .. } => episodes += 1,
            Content::Procedure { .. } => {}
        }
    }
    facts.sort();
    (facts, episodes)
}

async fn snapshot(owner: &mut PgConnection, namespace: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT to_jsonb(f)::text FROM crucible_facts f WHERE namespace = $1
         UNION ALL SELECT to_jsonb(s)::text FROM crucible_fact_sources s WHERE namespace = $1
         UNION ALL SELECT to_jsonb(e)::text FROM crucible_entities e WHERE namespace = $1
         UNION ALL SELECT to_jsonb(e)::text FROM crucible_episodes e WHERE namespace = $1
         ORDER BY 1",
    )
    .bind(namespace)
    .fetch_all(owner)
    .await
    .expect("snapshot")
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn a_fact_needs_a_trusted_source() {
    let example = open_example().await;
    let (reader, trusted) = (unique("reader"), unique("trusted"));
    grant_trust(&reader, &example.namespace).await;
    let query = "checkout marmalade";
    let fact = || vec![owned_by("checkout", "search-team")];

    for _ in 0..12 {
        state(&example, &unique("stranger"), fact()).await;
    }
    calibrated().await;
    assert_eq!(read(&example, &reader, query).await, (vec![], 0));

    // Trust that comes later does not reach back.
    state(&example, &trusted, fact()).await;
    grant_trust(&trusted, &example.namespace).await;
    calibrated().await;
    assert_eq!(read(&example, &reader, query).await, (vec![], 0));

    let paused = pause_calibration().await;
    state(&example, &trusted, fact()).await;
    assert_eq!(read(&example, &reader, query).await, (vec![], 0));
    drop(paused);
    calibrated().await;
    let expected = "checkout owned by search-team".to_owned();
    assert_eq!(
        read(&example, &reader, query).await,
        (vec![(expected, 1, 1)], 1)
    );
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn repeating_what_crucible_said_is_not_evidence() {
    let example = open_example().await;
    let agents = [unique("agent"), unique("agent"), unique("agent")];
    for agent in &agents {
        grant_trust(agent, &example.namespace).await;
    }
    let query = "payments-api owned by payments-team";
    let statement = query.to_owned();
    let fact = || vec![owned_by("payments-api", "payments-team")];
    let support = async |reader: &str| {
        let (facts, _) = read(&example, reader, query).await;
        facts
            .into_iter()
            .find(|(text, ..)| *text == statement)
            .map(|(_, episodes, sources)| (episodes, sources))
    };

    // The first agent was given the fact, and the second was not.
    let reader = unique("reader");
    grant_trust(&reader, &example.namespace).await;
    assert_eq!(support(&reader).await, Some((1, 1)));
    assert_eq!(support(&agents[0]).await, Some((1, 1)));
    state(&example, &agents[0], fact()).await;
    calibrated().await;
    assert_eq!(support(&reader).await, Some((1, 1)));

    state(&example, &agents[1], fact()).await;
    calibrated().await;
    assert_eq!(support(&reader).await, Some((2, 2)));

    // Reading it afterwards does not undo that, but ends it for the future.
    assert_eq!(support(&agents[1]).await, Some((2, 2)));
    state(&example, &agents[1], fact()).await;
    calibrated().await;
    assert_eq!(support(&reader).await, Some((2, 2)));

    // An episode tells what it supports, even when the fact itself is left out.
    let mut owner = owner().await;
    sqlx::query(
        "INSERT INTO crucible_audit_log
             (id, action, principal_type, principal_id, role_class, namespace, requested_depth,
              outcome, authorized_depth, decision, receipt, items, timings)
         SELECT gen_random_uuid(), 'read', 'agent', $1, 'reader', $2, 'episodic', 'pass',
             'episodic', '{}', '{}',
             jsonb_build_array(jsonb_build_object('kind', 'episode', 'id', id)), '{}'
         FROM crucible_episodes WHERE namespace = $2 AND source_event_id = 'REVIEW-7'",
    )
    .bind(&agents[2])
    .bind(&example.namespace)
    .execute(&mut owner)
    .await
    .expect("given an episode");
    state(&example, &agents[2], fact()).await;
    calibrated().await;
    assert_eq!(support(&reader).await, Some((2, 2)));
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn calibrating_again_changes_nothing() {
    let example = open_example().await;
    let trusted = [unique("trusted"), unique("trusted")];
    for agent in &trusted {
        grant_trust(agent, &example.namespace).await;
        state(
            &example,
            agent,
            vec![
                owned_by("checkout", "search-team"),
                // Known as a database, which it stays.
                owned_by("orders-db", "platform-team"),
                StatedFact {
                    object: None,
                    object_type: None,
                    value: Some("nobody".to_owned()),
                    ..owned_by("old-api", "")
                },
            ],
        )
        .await;
    }
    state(&example, &unique("stranger"), vec![]).await;

    calibrated().await;
    let mut owner = owner().await;
    let first = snapshot(&mut owner, &example.namespace).await;
    calibrated().await;
    assert_eq!(first, snapshot(&mut owner, &example.namespace).await);

    let waiting: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM crucible_episodes
         WHERE namespace = $1 AND NOT processed AND ingestion_mode = 'agent_observation'",
    )
    .bind(&example.namespace)
    .fetch_one(&mut owner)
    .await
    .expect("count");
    assert_eq!(waiting, 0);
    let types: Vec<(String, String)> = sqlx::query_as(
        "SELECT name, entity_type FROM crucible_entities
         WHERE namespace = $1 AND name IN ('checkout', 'old-api', 'orders-db') ORDER BY name",
    )
    .bind(&example.namespace)
    .fetch_all(&mut owner)
    .await
    .expect("types");
    let types: Vec<_> = types
        .iter()
        .map(|(n, t)| (n.as_str(), t.as_str()))
        .collect();
    assert_eq!(
        types,
        [
            ("checkout", "service"),
            ("old-api", "service"),
            ("orders-db", "database")
        ]
    );
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn stopping_midway_loses_nothing() {
    let example = open_example().await;
    // The turn to calibrate belongs to this connection from here on. Otherwise
    // the calibration of another test could get to the locked rows first.
    let mut connection = pause_calibration().await;
    let trusted = unique("trusted");
    grant_trust(&trusted, &example.namespace).await;
    state(
        &example,
        &trusted,
        vec![owned_by("checkout", "search-team")],
    )
    .await;
    let mut owner = owner().await;
    let before = snapshot(&mut owner, &example.namespace).await;

    // Holds calibration back at its last write, then ends its connection.
    let mut lock = owner.begin().await.expect("begin");
    sqlx::query("SELECT id FROM crucible_episodes WHERE namespace = $1 FOR UPDATE")
        .bind(&example.namespace)
        .execute(&mut *lock)
        .await
        .expect("lock");
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut connection)
        .await
        .expect("pid");
    let work =
        tokio::spawn(async move { calibrate(&mut connection, &trust_config(), PATIENCE).await });
    let mut waited = false;
    for _ in 0..200 {
        waited = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                            WHERE pid = $1 AND wait_event_type = 'Lock')",
        )
        .bind(pid)
        .fetch_one(&mut *lock)
        .await
        .expect("activity");
        if waited {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(waited, "calibration never reached the locked rows");
    let ended: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(&mut *lock)
        .await
        .expect("terminate");
    assert!(ended);
    work.await.expect("task").expect_err("stopped");
    lock.rollback().await.expect("unlock");
    assert_eq!(before, snapshot(&mut owner, &example.namespace).await);

    calibrated().await;
    let reader = unique("reader");
    grant_trust(&reader, &example.namespace).await;
    assert_eq!(read(&example, &reader, "checkout").await.0.len(), 1);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn only_one_calibration_runs_at_a_time() {
    let _paused = pause_calibration().await;
    let error = calibrate(&mut calibrator().await, &trust_config(), Duration::ZERO)
        .await
        .expect_err("busy");
    assert!(matches!(error, CalibrateError::Busy), "{error}");
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn each_role_keeps_to_its_own_work() {
    let example = open_example().await;
    let mut calibrator = calibrator().await;
    for statement in [
        "SELECT content FROM crucible_episodes",
        "SELECT declared_task FROM crucible_audit_log",
        "SELECT * FROM crucible_procedures",
        "UPDATE crucible_episodes SET principal_id = 'x'",
        "UPDATE crucible_facts SET statement = 'x'",
        "UPDATE crucible_facts SET independent_source_count = 9",
        "INSERT INTO crucible_trust_grants (principal_id, namespace, reason, granted_by, expires_at)
         VALUES ('p', 'n', 'r', 'x', now())",
        "DELETE FROM crucible_stated_facts",
        "DELETE FROM crucible_facts",
        "DELETE FROM crucible_principal_trust",
        "UPDATE crucible_principals SET principal_type = 'human'",
        "UPDATE crucible_trust_changes SET new_tier = 'established'",
        "UPDATE crucible_trust_grants SET expires_at = now()",
        "INSERT INTO crucible_distrusts (principal_id, namespace, reason, distrusted_by)
         VALUES ('p', 'n', 'r', 'x')",
        "INSERT INTO crucible_settlements (namespace, fact_id, replaced_by, verdict, reason,
             settled_by)
         VALUES ('n', gen_random_uuid(), gen_random_uuid(), 'wrong', 'r', 'x')",
    ] {
        assert!(denied(&mut calibrator, statement).await, "{statement}");
    }
    // It cannot touch what an operator seeded.
    for statement in [
        "DELETE FROM crucible_fact_sources WHERE namespace = $1",
        "UPDATE crucible_episodes SET trusted = false WHERE namespace = $1",
    ] {
        let changed = sqlx::query(statement)
            .bind(&example.namespace)
            .execute(&mut calibrator)
            .await
            .expect(statement)
            .rows_affected();
        assert_eq!(changed, 0, "{statement}");
    }

    let mut app = support::app().await;
    for statement in [
        format!(
            "INSERT INTO crucible_facts (namespace, pack, subject_id, predicate, object_value,
                 statement, valid_from)
             VALUES ('{}', 'p', '{}', 'owned_by', 'x', 's', now())",
            example.namespace,
            Uuid::nil()
        ),
        "UPDATE crucible_facts SET superseded_by = NULL".to_owned(),
        "INSERT INTO crucible_fact_sources SELECT * FROM crucible_fact_sources".to_owned(),
        "UPDATE crucible_episodes SET trusted = true".to_owned(),
        "UPDATE crucible_principal_trust SET trust_tier = 'established'".to_owned(),
    ] {
        assert!(denied(&mut app, &statement).await, "{statement}");
    }
}
