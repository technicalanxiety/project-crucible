//! A running endpoint, and requests to it written by hand from the protocol's
//! specification.

use std::net::SocketAddr;

use crucible_engine::{
    api::{AccessToken, Limits, router},
    db::create_pool,
    gate::Gate,
    learn::Recorder,
    think::{RankingConfig, Thinker},
};
use reqwest::{Client, RequestBuilder, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;

use super::{
    gate::{app_pool, config, patient_gate},
    think::RANKING,
};

pub const TOKEN: &str = "test-token-0123456789-0123456789";
const REVISION: &str = "2026-07-28";

pub struct Engine {
    address: SocketAddr,
    client: Client,
}

impl Engine {
    pub async fn serve(gate: Gate, pool: PgPool, limits: Limits) -> Self {
        let ranking = RankingConfig::parse(RANKING).expect("valid configuration");
        let token = AccessToken::new(TOKEN).expect("valid token");
        let recorder = Recorder::new(gate.clone(), pool.clone());
        let app = router(Thinker::new(gate, ranking, pool), recorder, token, limits);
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
    pub async fn without_database(limits: Limits) -> Self {
        let pool = create_pool("postgres://app:hunter2@127.0.0.1:1/none", 0).expect("valid URL");
        Self::serve(Gate::new(config(), pool.clone()), pool, limits).await
    }

    pub async fn with_database() -> Self {
        Self::serve(patient_gate(), app_pool(), Limits::default()).await
    }

    pub fn post(&self) -> RequestBuilder {
        self.client
            .post(format!("http://{}/mcp", self.address))
            .header("Accept", "application/json, text/event-stream")
    }

    /// A complete request from a principal, in the current revision.
    pub fn request(&self, principal: &str, method: &str, mut params: Value) -> RequestBuilder {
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

    pub fn think(&self, principal: &str, arguments: &Value) -> RequestBuilder {
        let params = json!({"name": "crucible_think", "arguments": arguments});
        self.request(principal, "tools/call", params)
    }

    pub fn learn(&self, principal: &str, arguments: &Value) -> RequestBuilder {
        let params = json!({"name": "crucible_learn", "arguments": arguments});
        self.request(principal, "tools/call", params)
    }
}

pub async fn result(request: RequestBuilder) -> Value {
    let response = request.send().await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let mut body: Value = response.json().await.expect("JSON");
    assert_eq!(body["error"], Value::Null, "{body}");
    body["result"].take()
}
