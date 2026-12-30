//! The confidence gate: decides how deeply a principal may read a namespace, and
//! whether it may record there.
//!
//! README.md, "Gate Rules", is the specification. [`decide`] and
//! [`decide_recording`] apply the rules and have no side effects. [`Gate`] looks up what they need and enforces the
//! result.

mod config;
mod decision;
mod recording;
mod service;
mod types;

pub use config::{GateConfig, GateConfigError};
pub use decision::{
    Evaluation, GateDecision, Outcome, RejectReason, TrustBasis, decide, namespace_limit,
};
pub use recording::{RecordDecision, RecordEvaluation, RecordOutcome, decide_recording};
pub use service::{
    Authorization, AuthorizedRead, AuthorizedRecording, DECISION_TIMEOUT, Gate, RecordAuthorization,
};
pub use types::{
    Claim, Depth, Floors, GateRequest, Grant, NamespacePolicy, PrincipalRecord, PrincipalType,
    RegistryFacts, Sensitivity, TrustTier,
};
