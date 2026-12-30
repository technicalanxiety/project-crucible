//! The confidence gate: decides how deeply a principal may read a namespace.
//!
//! README.md, "Gate Rules", is the specification. [`decide`] applies the rules
//! and has no side effects. [`Gate`] looks up what they need and enforces the
//! result.

mod config;
mod decision;
mod service;
mod types;

pub use config::{GateConfig, GateConfigError};
pub use decision::{
    Evaluation, GateDecision, Outcome, RejectReason, TrustBasis, decide, namespace_limit,
};
pub use service::{Authorization, AuthorizedRead, DECISION_TIMEOUT, Gate};
pub use types::{
    Depth, Floors, GateRequest, Grant, NamespacePolicy, PrincipalRecord, PrincipalType,
    RegistryFacts, Sensitivity, TrustTier,
};
