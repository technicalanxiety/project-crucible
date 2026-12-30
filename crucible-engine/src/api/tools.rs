//! The tools callers can use.

use std::sync::Arc;

use axum::http::request::Parts;
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
};
use serde::Serialize;

use super::{access::Principal, learn, think};
use crate::{
    gate::Claim,
    learn::{LearnError, LearnRequest, Recorder},
    operator::{OperatorError, check_name, check_text},
    think::{ThinkRequest, Thinker},
};

/// Checks what every tool is told about its caller.
pub(super) fn check_claim(claim: &Claim) -> Result<(), OperatorError> {
    check_name("namespace", &claim.namespace)?;
    check_name("role_class", &claim.role_class)?;
    // The gate decides whether a missing task matters.
    match &claim.declared_task {
        Some(task) if !task.trim().is_empty() => check_text("declared_task", task),
        _ => Ok(()),
    }
}

#[derive(Clone)]
pub(super) struct Tools {
    thinker: Thinker,
    recorder: Recorder,
    list: Arc<[Tool; 2]>,
}

impl Tools {
    pub fn new(thinker: Thinker, recorder: Recorder) -> Self {
        Self {
            thinker,
            recorder,
            list: Arc::new([think::tool(), learn::tool()]),
        }
    }

    async fn think(&self, request: ThinkRequest) -> CallToolResult {
        match self.thinker.think(request).await {
            Ok(answer) => structured(&answer, think::UNAVAILABLE),
            Err(problem) => {
                tracing::error!(event = "think_failed", error = %problem, "no answer given");
                error(think::UNAVAILABLE)
            }
        }
    }

    async fn learn(&self, request: LearnRequest) -> CallToolResult {
        match self.recorder.record(request).await {
            Ok(receipt) => structured(&receipt, learn::UNAVAILABLE),
            Err(LearnError::Refused(refusal)) => error(&refusal.to_string()),
            Err(problem) => {
                tracing::error!(event = "learn_failed", error = %problem, "nothing recorded");
                error(learn::UNAVAILABLE)
            }
        }
    }
}

impl ServerHandler for Tools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("crucible-engine", env!("CARGO_PKG_VERSION")),
        )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.list.to_vec()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.list.iter().find(|tool| tool.name == name).cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let principal = context
            .extensions
            .get::<Parts>()
            .and_then(|parts| parts.extensions.get::<Principal>())
            .cloned()
            .ok_or_else(|| ErrorData::internal_error("the request has no principal", None))?;
        // Wrong arguments are reported as a result, so that a model can correct
        // its own mistake. A caller that leaves stops the work, and anything
        // not yet committed is undone.
        let name = request.name.as_ref();
        let answer = async {
            match name {
                think::NAME => match think::parse(principal, request.arguments) {
                    Ok(request) => Ok(self.think(request).await),
                    Err(problem) => Ok(error(&problem)),
                },
                learn::NAME => match learn::parse(principal, request.arguments) {
                    Ok(request) => Ok(self.learn(request).await),
                    Err(problem) => Ok(error(&problem)),
                },
                _ => Err(ErrorData::invalid_params("there is no such tool", None)),
            }
        };
        tokio::select! {
            result = answer => result.map(Into::into),
            () = context.ct.cancelled() => Ok(error("The request was cancelled.").into()),
        }
    }
}

fn structured(answer: &impl Serialize, unavailable: &str) -> CallToolResult {
    match serde_json::to_value(answer) {
        Ok(answer) => CallToolResult::structured(answer),
        Err(problem) => {
            tracing::error!(event = "serialize_failed", error = %problem, "no answer given");
            error(unavailable)
        }
    }
}

fn error(message: &str) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}
