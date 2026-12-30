//! The confidence receipt: how far to trust a package, and why it looks the way
//! it does. README.md, "Confidence Receipt", defines the fields.

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use super::package::{Content, Package};
use crate::gate::{Depth, GateDecision, Outcome, RejectReason, Sensitivity, TrustBasis, TrustTier};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Receipt {
    /// Identifies this request in the audit log.
    pub audit_id: Uuid,
    pub gate_outcome: GateOutcome,
    pub reject_reason: Option<CallerReason>,
    pub compilation_depth_authorized: Option<Depth>,
    pub principal_trust_tier: Option<TrustTier>,
    pub principal_trust_basis: Option<TrustBasis>,
    /// One entry for each fact in the package, in the same order.
    pub facts: Vec<FactReceipt>,
    pub namespace_sensitivity_class: Option<Sensitivity>,
    pub namespace_confidence_floor_for_depth: Option<f64>,
    pub overall_compilation_note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GateOutcome {
    Pass,
    Narrow,
    Reject,
}

/// Why a request was rejected, as far as its caller may know. Anything more
/// would let callers find out which namespaces and roles exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CallerReason {
    MissingPrincipalId,
    MissingDeclaredTask,
    TemporarilyUnavailable,
    NotAuthorized,
}

impl From<RejectReason> for CallerReason {
    fn from(reason: RejectReason) -> Self {
        match reason {
            RejectReason::MissingPrincipalId => Self::MissingPrincipalId,
            RejectReason::MissingDeclaredTask => Self::MissingDeclaredTask,
            RejectReason::LookupFailed | RejectReason::LookupTimedOut => {
                Self::TemporarilyUnavailable
            }
            RejectReason::UndeclaredNamespace
            | RejectReason::UnknownRoleClass
            | RejectReason::PrincipalTypeMismatch
            | RejectReason::NoDepthAllowed
            | RejectReason::RecordingNotAllowed => Self::NotAuthorized,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FactReceipt {
    pub fact_id: Uuid,
    pub corroboration_count: i32,
    pub independent_source_count: i32,
    pub most_recent_corroboration_age_days: Option<i64>,
    pub active_contradiction: bool,
    pub sole_source_flag: bool,
}

impl Receipt {
    pub(super) fn new(
        audit_id: Uuid,
        decision: &GateDecision,
        package: &Package,
        now: DateTime<Utc>,
    ) -> Self {
        let authorized = decision.authorized_depth();
        // Nothing about the principal or namespace is revealed on a rejection.
        let evaluation = decision
            .evaluation
            .as_ref()
            .filter(|_| authorized.is_some());
        let requested = decision.request.requested_depth.as_str();
        let (gate_outcome, reject_reason, overall_compilation_note) = match decision.outcome {
            Outcome::Pass { depth } => (
                GateOutcome::Pass,
                None,
                format!(
                    "Package compiled at {} depth, as requested.",
                    depth.as_str()
                ),
            ),
            Outcome::Narrow { depth } => (
                GateOutcome::Narrow,
                None,
                format!(
                    "{}{} access was requested and denied; package compiled at {} depth only.",
                    requested[..1].to_uppercase(),
                    &requested[1..],
                    depth.as_str()
                ),
            ),
            Outcome::Reject { reason } => (
                GateOutcome::Reject,
                Some(reason.into()),
                "The request was rejected; nothing was compiled.".to_owned(),
            ),
        };

        Self {
            audit_id,
            gate_outcome,
            reject_reason,
            compilation_depth_authorized: authorized,
            principal_trust_tier: evaluation.map(|evaluation| evaluation.trust_tier),
            principal_trust_basis: evaluation.map(|evaluation| evaluation.trust_basis),
            facts: fact_receipts(package, now),
            namespace_sensitivity_class: evaluation.map(|evaluation| evaluation.sensitivity),
            namespace_confidence_floor_for_depth: evaluation
                .zip(authorized)
                .map(|(evaluation, depth)| evaluation.floors.for_depth(depth)),
            overall_compilation_note,
        }
    }
}

fn fact_receipts(package: &Package, now: DateTime<Utc>) -> Vec<FactReceipt> {
    package
        .items
        .iter()
        .filter_map(|item| match &item.content {
            Content::Fact { support, .. } => Some(FactReceipt {
                fact_id: item.id,
                corroboration_count: support.episodes,
                independent_source_count: support.independent_sources,
                most_recent_corroboration_age_days: support
                    .newest
                    .map(|newest| (now - newest).num_days().max(0)),
                active_contradiction: support.contradicted,
                sole_source_flag: support.independent_sources == 1,
            }),
            Content::Procedure { .. } | Content::Episode { .. } => None,
        })
        .collect()
}
