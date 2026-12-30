//! Tests for the audit log. Run with `scripts/phase0/integration-test.sh`.

mod support;

use crucible_engine::{
    gate::Depth,
    operator::audit::{Filter, list, show},
    think::Answer,
};
use serde_json::json;
use support::{
    app, denied, grant_trust, operator, owner, record_agent,
    think::{Example, QUESTION, think},
    unique,
};

fn by(principal: &str) -> Filter {
    Filter {
        principal_id: Some(principal.to_owned()),
        limit: 100,
        ..Filter::default()
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn every_answer_has_one_entry_that_explains_it() {
    let example = Example::load().await;
    let agent = unique("agent");
    let mut operator = operator().await;

    let mut answers: Vec<Answer> = Vec::new();
    answers.push(think(example.ask(&agent, Depth::Semantic, QUESTION)).await);
    grant_trust(&agent, &example.namespace).await;
    answers.push(think(example.ask(&agent, Depth::Semantic, QUESTION)).await);
    answers.push(think(example.ask(&agent, Depth::Episodic, QUESTION)).await);
    let mut undeclared = example.ask(&agent, Depth::Semantic, QUESTION);
    undeclared.gate.namespace = unique("undeclared");
    answers.push(think(undeclared).await);

    let entries = list(&mut operator, &by(&agent)).await.expect("list");
    assert_eq!(entries.len(), answers.len());
    let summary: Vec<_> = entries
        .iter()
        .rev()
        .map(|entry| {
            (
                entry.outcome.as_str(),
                entry.authorized_depth.as_deref(),
                entry.reject_reason.as_deref(),
                entry.trust_basis.as_deref(),
                entry.item_count,
            )
        })
        .collect();
    // The log has the specific reasons that the caller did not get.
    assert_eq!(
        summary,
        [
            ("reject", None, Some("no_depth_allowed"), Some("none"), 0),
            ("pass", Some("semantic"), None, Some("granted"), 4),
            ("narrow", Some("semantic"), None, Some("granted"), 4),
            ("reject", None, Some("undeclared_namespace"), None, 0),
        ]
    );

    for answer in &answers {
        let entry = show(&mut operator, answer.receipt.audit_id)
            .await
            .expect("show");
        assert_eq!(entry["receipt"], json!(answer.receipt));
        assert_eq!(entry["declared_task"], "test");
        assert_eq!(entry["decision"]["request"]["principal_id"], agent.as_str());
        let items: Vec<_> = answer
            .package
            .items
            .iter()
            .map(|item| json!({"kind": item.content.kind(), "id": item.id}))
            .collect();
        assert_eq!(entry["items"], json!(items));
        assert!(entry["timings"]["gate_us"].is_u64());
    }
    let compared = show(&mut operator, answers[2].receipt.audit_id)
        .await
        .expect("show");
    assert_eq!(
        compared["decision"]["evaluation"]["floors"]["episodic"],
        0.85
    );
    assert_eq!(compared["decision"]["evaluation"]["tier_confidence"], 0.8);

    let error = show(&mut operator, uuid::Uuid::nil())
        .await
        .expect_err("missing");
    assert!(
        error.to_string().contains("there is no audit entry"),
        "{error}"
    );
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn filters_narrow_the_list() {
    let example = Example::load().await;
    let agent = record_agent(&mut owner().await, &example.namespace, "established").await;
    for depth in [Depth::Semantic, Depth::Episodic] {
        think(example.ask(&agent, depth, QUESTION)).await;
    }
    let mut operator = operator().await;
    for (filter, expected) in [
        (by(&agent), 2),
        (
            Filter {
                limit: 1,
                ..by(&agent)
            },
            1,
        ),
        (
            Filter {
                outcome: Some("reject".to_owned()),
                ..by(&agent)
            },
            0,
        ),
        (
            Filter {
                namespace: Some(example.namespace.clone()),
                limit: 9,
                ..Filter::default()
            },
            2,
        ),
        (
            Filter {
                namespace: Some("other".to_owned()),
                ..by(&agent)
            },
            0,
        ),
    ] {
        let found = list(&mut operator, &filter).await.expect("list").len();
        assert_eq!(found, expected, "{filter:?}");
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn entries_never_hold_the_query_or_memory() {
    let example = Example::load().await;
    let agent = record_agent(&mut owner().await, &example.namespace, "established").await;
    let query = format!("{QUESTION} zanzibar");
    let answer = think(example.ask(&agent, Depth::Episodic, &query)).await;
    assert!(!answer.package.items.is_empty());

    let entry = show(&mut operator().await, answer.receipt.audit_id)
        .await
        .expect("show")
        .to_string();
    for private in [
        "zanzibar",
        "Who owns",
        "payments-api",
        "orders-db",
        "Northwind",
        "depends on",
        "Restart",
    ] {
        assert!(!entry.contains(private), "{private} is in {entry}");
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn nobody_can_rewrite_the_log() {
    let insert = "INSERT INTO crucible_audit_log
             (id, occurred_at, action, principal_type, principal_id, role_class, namespace,
              requested_depth, outcome, reject_reason, decision, receipt, items, timings)
         VALUES (gen_random_uuid(), '2000-01-01', 'read', 'agent', 'p', 'r', 'n', 'semantic', 'reject',
                 'x', '{}', '{}', '[]', '{}')";
    let mut app = app().await;
    let mut operator = operator().await;
    for statement in [
        insert,
        "UPDATE crucible_audit_log SET outcome = 'pass'",
        "DELETE FROM crucible_audit_log",
        "TRUNCATE crucible_audit_log",
    ] {
        assert!(denied(&mut app, statement).await, "{statement}");
        assert!(denied(&mut operator, statement).await, "{statement}");
    }
    assert!(denied(&mut app, "SELECT id FROM crucible_audit_log").await);
}
