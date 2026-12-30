//! The engine's HTTP interface: `/health` for probes and `/mcp` for callers.

mod access;
mod learn;
mod think;
mod tools;

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    extract::{Request, State},
    http::header::AUTHORIZATION,
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};

pub use access::{AccessToken, InvalidToken, Limits};

use crate::{health::health_router, learn::Recorder, think::Thinker};
use access::{Guard, Refusal};
use tools::Tools;

/// Longest time to read a request and answer it. The database limits within an
/// answer add up to less.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Largest accepted request.
const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// Builds the router for everything the engine serves.
pub fn router(thinker: Thinker, recorder: Recorder, token: AccessToken, limits: Limits) -> Router {
    let tools = Tools::new(thinker, recorder);
    let config = StreamableHttpServerConfig::default()
        // No revision of the protocol gets a session, so every request passes
        // the guard with its own token and principal.
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_max_request_body_bytes(MAX_REQUEST_BYTES)
        // The access token already stops the attack this list is for, and the
        // engine cannot know the name of a proxy in front of it.
        .disable_allowed_hosts();
    let mcp = StreamableHttpService::new(
        move || Ok(tools.clone()),
        Arc::new(NeverSessionManager::default()),
        config,
    );
    Router::new()
        .route_service("/mcp", mcp)
        .layer(from_fn_with_state(
            Arc::new(Guard::new(token, limits)),
            guard,
        ))
        .merge(health_router())
}

/// Lets a request through to MCP only if it may be there.
async fn guard(State(guard): State<Arc<Guard>>, mut request: Request, next: Next) -> Response {
    let principal = match guard.admit(request.headers()) {
        Ok(principal) => principal,
        Err(refusal) => return refuse(&refusal),
    };
    // Later code sees the headers, and has no use for the token.
    request.headers_mut().remove(AUTHORIZATION);
    request.extensions_mut().insert(principal);
    tokio::time::timeout(REQUEST_TIMEOUT, next.run(request))
        .await
        .unwrap_or_else(|_| refuse(&Refusal::TimedOut))
}

fn refuse(refusal: &Refusal) -> Response {
    tracing::warn!(event = "refused", reason = %refusal, "request refused");
    refusal.into_response()
}
