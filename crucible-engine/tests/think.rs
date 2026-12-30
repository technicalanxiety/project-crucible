//! Tests for compiled packages and receipts. Run with
//! `scripts/phase0/integration-test.sh`.

mod support;

use crucible_engine::{
    gate::{Depth, GateRequest, PrincipalType, Sensitivity},
    operator::{
        declare::{Declaration, declare},
        seed::seed,
    },
    think::{Answer, CallerReason, Content, GateOutcome, RankingConfig, ThinkRequest, Thinker},
};
use serde_json::{Value, json};
use support::{
    declare_example, example_seed, gate::patient_gate, grant_trust, operator, owner, record_agent,
    unique,
};

const RANKING: &str = include_str!("../../config/ranking.toml");
const QUESTION: &str = "Who owns payments-api and what does it depend on?";

struct Example {
    declaration: Declaration,
    namespace: String,
}

impl Example {
    async fn load() -> Self {
        let declaration = declare_example(Sensitivity::High).await;
        let namespace = declaration.namespaces[0].name.clone();
        seed(&mut operator().await, &example_seed(&namespace), "test")
            .await
            .expect("seed");
        Self {
            declaration,
            namespace,
        }
    }

    fn ask(&self, principal: &str, depth: Depth, query: &str) -> ThinkRequest {
        ThinkRequest {
            gate: GateRequest {
                principal_type: PrincipalType::Agent,
                principal_id: principal.to_owned(),
                role_class: "reader".to_owned(),
                declared_task: Some("test".to_owned()),
                namespace: self.namespace.clone(),
                requested_depth: depth,
            },
            query: query.to_owned(),
        }
    }
}

fn thinker_with(ranking: &str) -> Thinker {
    Thinker::new(
        patient_gate(),
        RankingConfig::parse(ranking).expect("valid configuration"),
    )
}

async fn think(request: ThinkRequest) -> Answer {
    thinker_with(RANKING).think(request).await.expect("answer")
}

fn count(answer: &Answer, kind: &str) -> usize {
    let items = &answer.package.items;
    items
        .iter()
        .filter(|item| item.content.kind() == kind)
        .count()
}

fn facts(answer: &Answer) -> Vec<&str> {
    answer
        .package
        .items
        .iter()
        .filter_map(|item| match &item.content {
            Content::Fact { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn each_depth_returns_its_own_kinds_of_memory() {
    let example = Example::load().await;
    let agent = record_agent(&mut owner().await, "established").await;

    for (depth, procedures, facts, episodes) in [
        (Depth::Procedural, 1, 0, 0),
        (Depth::Semantic, 1, 3, 0),
        (Depth::Episodic, 1, 3, 3),
    ] {
        let answer = think(example.ask(&agent, depth, QUESTION)).await;
        assert_eq!(answer.receipt.gate_outcome, GateOutcome::Pass);
        assert_eq!(count(&answer, "procedure"), procedures, "{depth:?}");
        assert_eq!(count(&answer, "fact"), facts, "{depth:?}");
        assert_eq!(count(&answer, "episode"), episodes, "{depth:?}");
        assert!(answer.package.items.iter().all(|item| item.depth <= depth));
        assert!(!answer.package.truncated);
        // Only an episode holds this.
        let text = serde_json::to_string(&answer).expect("JSON");
        assert_eq!(text.contains("Northwind"), depth == Depth::Episodic);
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn support_and_contradiction_decide_the_order_and_reach_the_receipt() {
    let example = Example::load().await;
    let agent = unique("agent");
    grant_trust(&agent, &example.namespace).await;

    let answer = think(example.ask(&agent, Depth::Episodic, "payments-api")).await;

    // The text matches equally well. Two sources come before a contradiction.
    assert_eq!(facts(&answer)[0], "payments-api depends on orders-db");
    let receipt = serde_json::to_value(&answer.receipt).expect("JSON");
    assert_eq!(receipt["gate_outcome"], "narrow");
    assert_eq!(receipt["reject_reason"], Value::Null);
    assert_eq!(receipt["compilation_depth_authorized"], "semantic");
    assert_eq!(receipt["principal_trust_tier"], "corroborated");
    assert_eq!(receipt["principal_trust_basis"], "granted");
    assert_eq!(receipt["namespace_sensitivity_class"], "high");
    assert_eq!(receipt["namespace_confidence_floor_for_depth"], 0.65);
    assert_eq!(
        receipt["overall_compilation_note"],
        "Episodic access was requested and denied; package compiled at semantic depth only."
    );

    let evidence = receipt["facts"].as_array().expect("facts");
    let items: Vec<_> = answer
        .package
        .items
        .iter()
        .filter(|item| item.content.kind() == "fact")
        .collect();
    assert_eq!(evidence.len(), 3);
    for (index, (fact, item)) in evidence.iter().zip(items).enumerate() {
        assert_eq!(fact["fact_id"], json!(item.id));
        let two_sources = index == 0;
        assert_eq!(fact["corroboration_count"], if two_sources { 2 } else { 1 });
        assert_eq!(
            fact["independent_source_count"],
            if two_sources { 2 } else { 1 }
        );
        assert_eq!(fact["sole_source_flag"], !two_sources);
        assert_eq!(fact["active_contradiction"], !two_sources);
        assert!(fact["most_recent_corroboration_age_days"].is_u64());
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_same_request_gives_the_same_answer() {
    let example = Example::load().await;
    let agent = record_agent(&mut owner().await, "established").await;

    let first = think(example.ask(&agent, Depth::Episodic, QUESTION)).await;
    for _ in 0..5 {
        let mut again = think(example.ask(&agent, Depth::Episodic, QUESTION)).await;
        assert_ne!(again.receipt.audit_id, first.receipt.audit_id);
        again.receipt.audit_id = first.receipt.audit_id;
        assert_eq!(again, first);
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn rejections_do_not_reveal_what_exists() {
    let example = Example::load().await;
    let stranger = unique("stranger");
    let rejected = example.ask(&stranger, Depth::Procedural, QUESTION);

    let mut undeclared = rejected.clone();
    undeclared.gate.namespace = unique("undeclared");
    let mut unknown_role = rejected.clone();
    unknown_role.gate.role_class = "nobody".to_owned();
    let mut human = example.ask(
        &record_agent(&mut owner().await, "established").await,
        Depth::Procedural,
        QUESTION,
    );
    human.gate.principal_type = PrincipalType::Human;

    let mut answers = Vec::new();
    for request in [rejected.clone(), undeclared, unknown_role, human] {
        let mut answer = think(request).await;
        assert_eq!(
            answer.receipt.reject_reason,
            Some(CallerReason::NotAuthorized)
        );
        assert_eq!(answer.package.items, []);
        answer.receipt.audit_id = uuid::Uuid::nil();
        answers.push(serde_json::to_string(&answer).expect("JSON"));
    }
    // Word for word the same, whatever the real reason.
    answers.dedup();
    assert_eq!(answers.len(), 1, "{answers:?}");

    // A mistake the caller can fix is named.
    let mut no_task = rejected;
    no_task.gate.declared_task = None;
    let answer = think(no_task).await;
    assert_eq!(
        answer.receipt.reject_reason,
        Some(CallerReason::MissingDeclaredTask)
    );
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn limits_apply_and_are_reported() {
    let example = Example::load().await;
    let agent = record_agent(&mut owner().await, "established").await;
    let ask = || example.ask(&agent, Depth::Episodic, QUESTION);

    let two = thinker_with(&RANKING.replace("max_items = 20", "max_items = 2"));
    let answer = two.think(ask()).await.expect("answer");
    assert_eq!(answer.package.items.len(), 2);
    assert!(answer.package.truncated);
    let facts = count(&answer, "fact");
    assert_eq!(answer.receipt.facts.len(), facts);

    let one_each = thinker_with(&RANKING.replace("per_kind = 100", "per_kind = 1"));
    let answer = one_each.think(ask()).await.expect("answer");
    assert_eq!(answer.package.items.len(), 3);
    assert!(answer.package.truncated);

    let short = thinker_with(&RANKING.replace("item_characters = 8000", "item_characters = 20"));
    let answer = short.think(ask()).await.expect("answer");
    for item in &answer.package.items {
        if let Content::Procedure {
            text, shortened, ..
        }
        | Content::Episode {
            text, shortened, ..
        } = &item.content
        {
            assert!(shortened);
            assert_eq!(text.chars().count(), 20);
        }
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn any_query_text_is_safe() {
    let example = Example::load().await;
    let agent = record_agent(&mut owner().await, "established").await;
    for (query, found) in [
        ("", false),
        ("the of and", false),
        ("zebra", false),
        ("' | & ! ( ) <-> :* \\", false),
        ("payments-api' | 'x':* & !(", true),
        ("https://example.com/?a=1&b=2 orders-db", true),
        ("'; DROP TABLE crucible_facts; -- orders-db", true),
        ("数据库 orders-db 🦀", true),
        ("ORDERS-DB", true),
    ] {
        let answer = think(example.ask(&agent, Depth::Episodic, query)).await;
        assert_eq!(!answer.package.items.is_empty(), found, "{query}");
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn replaced_facts_and_other_namespaces_are_left_out() {
    let example = Example::load().await;
    // The same content elsewhere, which must not double anything.
    let elsewhere = Example::load().await;
    assert_ne!(
        example.declaration.pack.name,
        elsewhere.declaration.pack.name
    );
    let mut operator = operator().await;
    // Applying the declaration again shows it is unchanged by loading.
    declare(&mut operator, &example.declaration, "test")
        .await
        .expect("declare");

    let mut settled = example_seed(&example.namespace);
    settled.facts.remove(1);
    settled.facts[1].replaces = Some("platform-team".to_owned());
    seed(&mut operator, &settled, "test").await.expect("seed");

    let agent = record_agent(&mut owner().await, "established").await;
    let answer = think(example.ask(&agent, Depth::Semantic, "owned")).await;
    assert_eq!(facts(&answer), ["payments-api owned by payments-team"]);
    assert!(!answer.receipt.facts[0].active_contradiction);
}
