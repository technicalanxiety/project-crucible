//! Tests for the MCP endpoint, using requests written by hand from the
//! protocol's specification. Those marked ignored need a database; run them with
//! `scripts/phase0/integration-test.sh`.

mod support;

use std::{net::SocketAddr, num::NonZeroU32};

use crucible_engine::{
    api::{AccessToken, Limits, router},
    db::create_pool,
    gate::{Depth, Gate},
    operator::audit::{Filter, list, show},
    think::{RankingConfig, Thinker},
};
use reqwest::{Client, RequestBuilder, StatusCode, header::HeaderMap};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    gate::{app_pool, config, patient_gate},
    grant_trust, operator,
    think::{Example, QUESTION, RANKING, think},
    unique,
};
use tokio::net::TcpListener;

const TOKEN: &str = "test-token-0123456789-0123456789";
const REVISION: &str = "2026-07-28";

struct Engine {
    address: SocketAddr,
    client: Client,
}

impl Engine {
    async fn serve(gate: Gate, pool: PgPool, limits: Limits) -> Self {
        let ranking = RankingConfig::parse(RANKING).expect("valid configuration");
        let token = AccessToken::new(TOKEN).expect("valid token");
        let app = router(Thinker::new(gate, ranking, pool), token, limits);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self {
            address,
            client: Client::builder().no_proxy().build().expect("client"),
        }
    }

    /// An engine whose database cannot be reached, so any request that gets as
    /// far as the gate fails.
    async fn without_database(limits: Limits) -> Self {
        let pool = create_pool("postgres://app:hunter2@127.0.0.1:1/none", 0).expect("valid URL");
        Self::serve(Gate::new(config(), pool.clone()), pool, limits).await
    }

    async fn with_database() -> Self {
        Self::serve(patient_gate(), app_pool(), Limits::default()).await
    }

    fn post(&self) -> RequestBuilder {
        self.client
            .post(format!("http://{}/mcp", self.address))
            .header("Accept", "application/json, text/event-stream")
    }

    /// A complete request from a principal, in the current revision.
    fn request(&self, principal: &str, method: &str, mut params: Value) -> RequestBuilder {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": REVISION,
            "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let mut request = self
            .post()
            .bearer_auth(TOKEN)
            .header("Crucible-Principal-Type", "agent")
            .header("Crucible-Principal-Id", principal)
            .header("MCP-Protocol-Version", REVISION)
            .header("Mcp-Method", method);
        if let Some(name) = params["name"].as_str() {
            request = request.header("Mcp-Name", name);
        }
        request.json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
    }

    fn think(&self, principal: &str, arguments: &Value) -> RequestBuilder {
        let params = json!({"name": "crucible_think", "arguments": arguments});
        self.request(principal, "tools/call", params)
    }
}

async fn result(request: RequestBuilder) -> Value {
    let response = request.send().await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let mut body: Value = response.json().await.expect("JSON");
    assert_eq!(body["error"], Value::Null, "{body}");
    body["result"].take()
}

async fn refused(request: RequestBuilder) -> (StatusCode, HeaderMap, String) {
    let response = request.send().await.expect("response");
    let (status, headers) = (response.status(), response.headers().clone());
    (status, headers, response.text().await.expect("text"))
}

fn arguments() -> Value {
    json!({"query": QUESTION, "namespace": "n", "role_class": "reader", "declared_task": "test"})
}

#[tokio::test]
async fn the_tool_is_listed_with_its_arguments() {
    let engine = Engine::without_database(Limits::default()).await;
    let discovered = result(engine.request("agent", "server/discover", json!({}))).await;
    assert!(discovered["capabilities"]["tools"].is_object());

    let listed = result(engine.request("agent", "tools/list", json!({}))).await;
    let tools = listed["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "crucible_think");
    let schema = &tools[0]["inputSchema"];
    assert_eq!(
        schema["required"],
        json!(["query", "namespace", "role_class"])
    );
    assert_eq!(
        schema["properties"]["requested_depth"]["enum"],
        json!(["procedural", "semantic", "episodic"])
    );
}

#[tokio::test]
async fn a_client_of_an_older_revision_gets_no_session() {
    let engine = Engine::without_database(Limits::default()).await;
    let from = |request: RequestBuilder| {
        request
            .bearer_auth(TOKEN)
            .header("Crucible-Principal-Type", "agent")
            .header("Crucible-Principal-Id", "older")
    };
    let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": {"name": "test", "version": "1"},
    }});
    let response = from(engine.post())
        .json(&initialize)
        .send()
        .await
        .expect("response");
    assert!(!response.headers().contains_key("mcp-session-id"));
    let body: Value = response.json().await.expect("JSON");
    assert_eq!(body["result"]["protocolVersion"], "2025-11-25");

    let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
    let listed = result(
        from(engine.post())
            .header("MCP-Protocol-Version", "2025-11-25")
            .json(&list),
    )
    .await;
    assert_eq!(listed["tools"][0]["name"], "crucible_think");

    // Each request needs its own token and principal.
    let (status, ..) = refused(engine.post().json(&list)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn each_bad_request_is_refused_for_the_first_thing_wrong_with_it() {
    let engine = Engine::without_database(Limits::default()).await;
    let bare = || engine.post().json(&json!({}));
    let agent = |request: RequestBuilder| request.header("Crucible-Principal-Type", "agent");
    let wrong = "wrong-token-0123456789-0123456789";

    for (name, request, status, message) in [
        ("no token", bare(), 401, "access token"),
        (
            "wrong token",
            bare().bearer_auth(wrong),
            401,
            "access token",
        ),
        (
            "part of the token",
            bare().bearer_auth(&TOKEN[1..]),
            401,
            "access token",
        ),
        (
            "other scheme",
            bare().header("Authorization", format!("Basic {TOKEN}")),
            401,
            "access token",
        ),
        (
            "two tokens",
            bare().bearer_auth(TOKEN).bearer_auth(wrong),
            401,
            "access token",
        ),
        (
            "wrong token and origin",
            bare().header("Origin", "https://a.example"),
            401,
            "access token",
        ),
        (
            "origin",
            bare()
                .bearer_auth(TOKEN)
                .header("Origin", "https://a.example"),
            403,
            "web pages",
        ),
        (
            "local origin",
            bare()
                .bearer_auth(TOKEN)
                .header("Origin", "http://localhost"),
            403,
            "web pages",
        ),
        (
            "hidden origin",
            bare().bearer_auth(TOKEN).header("Origin", "null"),
            403,
            "web pages",
        ),
        (
            "no principal",
            bare().bearer_auth(TOKEN),
            400,
            "principal-type",
        ),
        (
            "unknown type",
            bare()
                .bearer_auth(TOKEN)
                .header("Crucible-Principal-Type", "root"),
            400,
            "principal-type",
        ),
        (
            "two types",
            agent(agent(bare().bearer_auth(TOKEN))),
            400,
            "principal-type",
        ),
        (
            "no ID",
            agent(bare().bearer_auth(TOKEN)),
            400,
            "principal-id",
        ),
        (
            "empty ID",
            agent(bare().bearer_auth(TOKEN)).header("Crucible-Principal-Id", ""),
            400,
            "principal-id",
        ),
        (
            "long ID",
            agent(bare().bearer_auth(TOKEN)).header("Crucible-Principal-Id", "x".repeat(257)),
            400,
            "principal-id",
        ),
        (
            "two IDs",
            agent(bare().bearer_auth(TOKEN))
                .header("Crucible-Principal-Id", "a")
                .header("Crucible-Principal-Id", "b"),
            400,
            "principal-id",
        ),
    ] {
        let (actual, headers, text) = refused(request).await;
        assert_eq!(actual.as_u16(), status, "{name}: {text}");
        assert!(text.contains(message), "{name}: {text}");
        assert_eq!(
            headers.contains_key("www-authenticate"),
            status == 401,
            "{name}"
        );
        for private in [TOKEN, wrong, "a.example"] {
            assert!(!text.contains(private), "{name}: {text}");
        }
    }
}

#[tokio::test]
async fn too_many_requests_are_refused_until_later() {
    let limit = |count| NonZeroU32::new(count).expect("not zero");
    let engine = Engine::without_database(Limits {
        per_principal: limit(2),
        overall: limit(3),
    })
    .await;
    let ask = |principal: &str| refused(engine.request(principal, "tools/list", json!({})));

    for _ in 0..2 {
        assert_eq!(ask("busy").await.0, StatusCode::OK);
    }
    let (status, headers, text) = ask("busy").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(text.contains("this principal"), "{text}");
    let wait: u64 = headers["retry-after"]
        .to_str()
        .expect("text")
        .parse()
        .expect("seconds");
    assert!((1..=31).contains(&wait), "{wait}");

    assert_eq!(ask("other").await.0, StatusCode::OK);
    let (status, _, text) = ask("another").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(text.contains("this service"), "{text}");
}

#[tokio::test]
async fn oversized_and_malformed_requests_are_refused() {
    let engine = Engine::without_database(Limits::default()).await;
    let mut large = arguments();
    large["query"] = json!("x".repeat(70_000));
    let (status, ..) = refused(engine.think("agent", &large)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    let not_json = engine
        .request("agent", "tools/list", json!({}))
        .body("{not json");
    assert!(refused(not_json).await.0.is_client_error());

    // The header says one tool and the body another.
    let mismatch = engine
        .request(
            "agent",
            "tools/call",
            json!({"name": "other", "arguments": {}}),
        )
        .header("Mcp-Name", "crucible_think");
    assert_eq!(refused(mismatch).await.0, StatusCode::BAD_REQUEST);

    let unknown = engine.request("agent", "tools/call", json!({"name": "other"}));
    assert!(refused(unknown).await.2.contains("no such tool"));
}

#[tokio::test]
async fn bad_arguments_are_explained() {
    let engine = Engine::without_database(Limits::default()).await;
    for (field, value, message) in [
        ("query", Value::Null, "invalid type: null"),
        ("query", json!(" "), "query is empty"),
        ("query", json!("x".repeat(4_001)), "query is too long"),
        ("query", json!("a\0b"), "query contains a null character"),
        (
            "namespace",
            json!("a\nb"),
            "namespace contains a control character",
        ),
        (
            "role_class",
            json!("x".repeat(257)),
            "role_class is too long",
        ),
        (
            "declared_task",
            json!("x".repeat(4_001)),
            "declared_task is too long",
        ),
        ("requested_depth", json!("all"), "unknown variant `all`"),
        (
            "principal_id",
            json!("someone-else"),
            "unknown field `principal_id`",
        ),
    ] {
        let mut arguments = arguments();
        arguments[field] = value;
        let answer = result(engine.think("agent", &arguments)).await;
        assert_eq!(answer["isError"], true, "{field}");
        let text = answer["content"][0]["text"].as_str().expect("text");
        assert!(text.contains(message), "expected {message:?} in {text:?}");
    }
}

#[tokio::test]
async fn a_failure_inside_is_not_described_to_the_caller() {
    let engine = Engine::without_database(Limits::default()).await;
    let answer = result(engine.think("agent", &arguments())).await;
    assert_eq!(answer["isError"], true);
    assert_eq!(answer["structuredContent"], Value::Null);
    let text = answer["content"][0]["text"].as_str().expect("text");
    assert!(
        text.starts_with("Memory is temporarily unavailable"),
        "{text}"
    );
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn an_answer_is_the_engines_own_and_is_recorded() {
    let example = Example::load().await;
    let engine = Engine::with_database().await;
    let agent = unique("agent");
    grant_trust(&agent, &example.namespace).await;
    let arguments = json!({
        "query": QUESTION, "namespace": example.namespace, "role_class": "reader",
        "declared_task": "test",
    });

    let mut answer = result(engine.think(&agent, &arguments)).await;
    assert_eq!(answer["isError"], false);
    let mut content = answer["structuredContent"].take();
    assert_eq!(content["receipt"]["gate_outcome"], "pass");
    // Left out, so the default.
    assert_eq!(
        content["receipt"]["compilation_depth_authorized"],
        "semantic"
    );
    let text = answer["content"][0]["text"].as_str().expect("text");
    assert_eq!(serde_json::from_str::<Value>(text).expect("JSON"), content);

    let id = content["receipt"]["audit_id"].take();
    let id = id.as_str().expect("ID").parse().expect("UUID");
    let entry = show(&mut operator().await, id).await.expect("recorded");
    assert_eq!(entry["principal_id"], agent.as_str());

    let direct = think(example.ask(&agent, Depth::Semantic, QUESTION)).await;
    let mut direct = serde_json::to_value(direct).expect("JSON");
    direct["receipt"]["audit_id"].take();
    assert_eq!(content, direct);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn a_rejection_is_a_result_and_a_refusal_never_reaches_the_gate() {
    let example = Example::load().await;
    let engine = Engine::with_database().await;
    let stranger = unique("stranger");
    let mut arguments = json!({
        "query": QUESTION, "namespace": example.namespace, "role_class": "reader",
        "declared_task": "test",
    });
    let mut operator = operator().await;
    let by_stranger = Filter {
        principal_id: Some(stranger.clone()),
        limit: 100,
        ..Filter::default()
    };

    let refusal = engine
        .think(&stranger, &arguments)
        .header("Origin", "https://a.example");
    assert_eq!(refused(refusal).await.0, StatusCode::FORBIDDEN);
    assert!(
        list(&mut operator, &by_stranger)
            .await
            .expect("list")
            .is_empty()
    );

    let answer = result(engine.think(&stranger, &arguments)).await;
    assert_eq!(answer["isError"], false);
    let content = &answer["structuredContent"];
    assert_eq!(content["receipt"]["gate_outcome"], "reject");
    assert_eq!(content["receipt"]["reject_reason"], "not_authorized");
    assert_eq!(content["package"]["items"], json!([]));

    arguments["declared_task"] = json!("  ");
    let answer = result(engine.think(&stranger, &arguments)).await;
    assert_eq!(
        answer["structuredContent"]["receipt"]["reject_reason"],
        "missing_declared_task"
    );
    assert_eq!(
        list(&mut operator, &by_stranger).await.expect("list").len(),
        2
    );
}
