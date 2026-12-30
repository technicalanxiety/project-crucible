//! Tests for `crucible_learn`. Run with `scripts/phase0/integration-test.sh`.

mod support;

use std::collections::HashSet;

use crucible_engine::operator::audit::{Filter, list, show};
use serde_json::{Value, json};
use support::{
    grant_trust,
    mcp::{Engine, result},
    operator, owner,
    think::Example,
    unique,
};
use uuid::Uuid;

fn fact(predicate: &str, object: &str) -> Value {
    json!({
        "subject": "payments-api", "subject_type": "service", "predicate": predicate,
        "object": object, "object_type": "team",
    })
}

fn observation(namespace: &str, facts: Value) -> Value {
    json!({
        "namespace": namespace, "role_class": "reader", "declared_task": "test",
        "kind": "agent_observation", "event_id": unique("event"),
        "occurred_at": "2026-12-01T10:00:00+02:00",
        "record": {
            "tool": "service-registry", "input": {"service": "payments-api"},
            "output": {"note": "zanzibar"}, "outcome": "succeeded",
        },
        "facts": facts,
    })
}

/// The answer without its audit ID, which is different every time.
async fn learn(engine: &Engine, principal: &str, arguments: &Value) -> (Value, Uuid) {
    let mut answer = result(engine.learn(principal, arguments)).await;
    assert_eq!(answer["isError"], false, "{answer}");
    let id = answer["structuredContent"]["audit_id"].take();
    answer["content"].take();
    let id = id.as_str().expect("ID").parse().expect("UUID");
    (answer, id)
}

async fn problem(engine: &Engine, principal: &str, arguments: &Value) -> String {
    let answer = result(engine.learn(principal, arguments)).await;
    assert_eq!(answer["isError"], true, "{answer}");
    answer["content"][0]["text"]
        .as_str()
        .expect("text")
        .to_owned()
}

async fn recorded(principal: &str) -> (i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM crucible_episodes WHERE principal_id = $1),
                (SELECT count(*) FROM crucible_stated_facts WHERE principal_id = $1)",
    )
    .bind(principal)
    .fetch_one(&mut owner().await)
    .await
    .expect("count")
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn an_observation_is_kept_as_it_was_sent() {
    let example = Example::load().await;
    let engine = Engine::with_database().await;
    let agent = unique("agent");
    grant_trust(&agent, &example.namespace).await;
    let arguments = observation(
        &example.namespace,
        json!([
            fact("owned_by", "payments-team"),
            {"subject": "payments-api", "subject_type": "service", "predicate": "owned_by",
             "value": "nobody"},
        ]),
    );

    let (answer, audit_id) = learn(&engine, &agent, &arguments).await;
    assert_eq!(
        answer["structuredContent"],
        json!({"audit_id": null, "recorded": true, "reject_reason": null})
    );

    let mut owner = owner().await;
    let episode: (Uuid, String, String, String, String, bool, bool) = sqlx::query_as(
        "SELECT id, content, source, ingestion_mode, occurred_at::text, trusted, processed
         FROM crucible_episodes WHERE principal_id = $1 AND source_event_id = $2",
    )
    .bind(&agent)
    .bind(arguments["event_id"].as_str())
    .fetch_one(&mut owner)
    .await
    .expect("episode");
    assert_eq!(
        serde_json::from_str::<Value>(&episode.1).expect("JSON"),
        arguments["record"]
    );
    assert_eq!(
        (episode.2.as_str(), episode.3.as_str(), episode.5, episode.6),
        ("service-registry", "agent_observation", false, false)
    );
    assert!(
        episode.4.starts_with("2026-12-01 08:00:00"),
        "{}",
        episode.4
    );
    let stated: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT id, object, object_value FROM crucible_stated_facts WHERE episode_id = $1
         ORDER BY object",
    )
    .bind(episode.0)
    .fetch_all(&mut owner)
    .await
    .expect("facts");
    assert_eq!(stated[0].1.as_deref(), Some("payments-team"));
    assert_eq!(stated[1].2.as_deref(), Some("nobody"));

    // The audit log names what was added, and holds none of it.
    let entry = show(&mut operator().await, audit_id).await.expect("entry");
    assert_eq!(entry["action"], "record");
    assert_eq!(entry["outcome"], "pass");
    assert_eq!(entry["receipt"]["result"], "recorded");
    let items: HashSet<String> = entry["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["id"].as_str().expect("ID").to_owned())
        .collect();
    let added = [episode.0, stated[0].0, stated[1].0].map(|id| id.to_string());
    assert_eq!(items, HashSet::from(added));
    let text = entry.to_string();
    for private in ["zanzibar", "payments", "registry", "nobody"] {
        assert!(!text.contains(private), "{private} is in {text}");
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_answer_never_says_what_is_already_known() {
    let example = Example::load().await;
    let engine = Engine::with_database().await;
    let agent = unique("agent");
    grant_trust(&agent, &example.namespace).await;

    let mut answers = Vec::new();
    for facts in [
        json!([]),
        // Known, disagrees with what is known, and new.
        json!([fact("depends_on", "orders-db")]),
        json!([fact("owned_by", "search-team")]),
        json!([fact("depends_on", "never-seen-before")]),
        // The entity exists with another type.
        json!([{"subject": "orders-db", "subject_type": "sandwich", "predicate": "owned_by",
                "value": "x"}]),
    ] {
        let arguments = observation(&example.namespace, facts);
        answers.push(learn(&engine, &agent, &arguments).await.0);
        // Again: the same event.
        answers.push(learn(&engine, &agent, &arguments).await.0);
    }
    assert!(
        answers.windows(2).all(|pair| pair[0] == pair[1]),
        "{answers:?}"
    );
    assert_eq!(recorded(&agent).await, (5, 4));
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn an_event_id_stands_for_one_event() {
    let example = Example::load().await;
    let engine = Engine::with_database().await;
    let agent = unique("agent");
    grant_trust(&agent, &example.namespace).await;
    let arguments = observation(&example.namespace, json!([]));
    learn(&engine, &agent, &arguments).await;

    for (field, value) in [
        ("facts", json!([fact("owned_by", "payments-team")])),
        ("occurred_at", json!("2026-12-01T10:00:01+02:00")),
        (
            "record",
            json!({"tool": "other", "output": null, "outcome": "failed"}),
        ),
    ] {
        let mut changed = arguments.clone();
        changed[field] = value;
        let text = problem(&engine, &agent, &changed).await;
        assert!(
            text.contains("event_id was already used"),
            "{field}: {text}"
        );
    }
    // The same moment, written differently.
    let mut same = arguments.clone();
    same["occurred_at"] = json!("2026-12-01T08:00:00Z");
    learn(&engine, &agent, &same).await;
    assert_eq!(recorded(&agent).await, (1, 0));

    // Many at once are still one.
    let arguments = observation(&example.namespace, json!([]));
    let sent: Vec<_> = (0..8)
        .map(|_| {
            let request = engine.learn(&agent, &arguments);
            tokio::spawn(async move { result(request).await["isError"].take() })
        })
        .collect();
    for answer in sent {
        assert_eq!(answer.await.expect("answer"), false);
    }
    assert_eq!(recorded(&agent).await, (2, 0));
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn refusals_add_nothing_and_are_all_on_record() {
    let example = Example::load().await;
    let engine = Engine::with_database().await;
    let agent = unique("agent");

    // Not trusted enough, and a namespace that does not exist: no difference.
    let mut undeclared = observation(&example.namespace, json!([]));
    undeclared["namespace"] = json!(unique("undeclared"));
    let mut answers = Vec::new();
    for arguments in [observation(&example.namespace, json!([])), undeclared] {
        answers.push(learn(&engine, &agent, &arguments).await.0);
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(
        answers[0]["structuredContent"],
        json!({"audit_id": null, "recorded": false, "reject_reason": "not_authorized"})
    );

    grant_trust(&agent, &example.namespace).await;
    let unknown = observation(
        &example.namespace,
        json!([fact("owned_by", "payments-team"), fact("befriended", "ana")]),
    );
    let text = problem(&engine, &agent, &unknown).await;
    assert!(text.contains("predicate \"befriended\""), "{text}");
    assert_eq!(recorded(&agent).await, (0, 0));

    let filter = Filter {
        principal_id: Some(agent.clone()),
        limit: 10,
        ..Filter::default()
    };
    let mut operator = operator().await;
    let entries = list(&mut operator, &filter).await.expect("list");
    let mut summary = Vec::new();
    for entry in entries.iter().rev() {
        assert_eq!((entry.action.as_str(), entry.item_count), ("record", 0));
        assert_eq!(entry.requested_depth, None);
        let shown = show(&mut operator, entry.id).await.expect("show");
        summary.push((
            entry.outcome.clone(),
            entry.reject_reason.clone(),
            shown["receipt"]["result"]
                .as_str()
                .expect("result")
                .to_owned(),
        ));
    }
    let expected = [
        ("reject", Some("recording_not_allowed"), "rejected"),
        ("reject", Some("undeclared_namespace"), "rejected"),
        ("pass", None, "undeclared_predicate"),
    ]
    .map(|(outcome, reason, result)| {
        (
            outcome.to_owned(),
            reason.map(str::to_owned),
            result.to_owned(),
        )
    });
    assert_eq!(summary, expected);
}
