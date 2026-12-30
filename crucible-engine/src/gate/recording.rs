//! Decides who may record. README.md, "Permission to Record", is the
//! specification.

use serde::Serialize;

use super::{
    decision::{RejectReason, Standing, TrustBasis, incomplete, standing},
    types::{Claim, Grant, RegistryFacts, TrustTier},
};

/// What the gate decided about a recording, with everything needed to explain
/// it later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordDecision {
    pub request: Claim,
    pub outcome: RecordOutcome,
    /// `None` if the request was rejected before any comparison.
    pub evaluation: Option<RecordEvaluation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum RecordOutcome {
    Pass,
    Reject { reason: RejectReason },
}

/// The tiers compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RecordEvaluation {
    /// The tier used: the higher of earned and granted.
    pub trust_tier: TrustTier,
    pub trust_basis: TrustBasis,
    pub earned_tier: TrustTier,
    pub grant: Option<Grant>,
    pub recording_minimum_tier: TrustTier,
    pub role_minimum_tier: TrustTier,
}

impl RecordDecision {
    /// A rejection made before any comparison.
    #[must_use]
    pub const fn rejected(request: Claim, reason: RejectReason) -> Self {
        Self {
            request,
            outcome: RecordOutcome::Reject { reason },
            evaluation: None,
        }
    }
}

/// Decides whether a request may record.
#[must_use]
pub fn decide_recording(request: Claim, facts: &RegistryFacts) -> RecordDecision {
    if let Some(reason) = incomplete(&request) {
        return RecordDecision::rejected(request, reason);
    }
    let Standing {
        role_minimum_tier,
        earned_tier,
        trust_tier,
        trust_basis,
        ..
    } = match standing(request.principal_type, facts) {
        Ok(standing) => standing,
        Err(reason) => return RecordDecision::rejected(request, reason),
    };
    let Some(recording_minimum_tier) = facts.recording_minimum_tier else {
        return RecordDecision::rejected(request, RejectReason::UndeclaredNamespace);
    };

    let outcome = if trust_tier >= recording_minimum_tier && trust_tier >= role_minimum_tier {
        RecordOutcome::Pass
    } else {
        RecordOutcome::Reject {
            reason: RejectReason::RecordingNotAllowed,
        }
    };
    RecordDecision {
        request,
        outcome,
        evaluation: Some(RecordEvaluation {
            trust_tier,
            trust_basis,
            earned_tier,
            grant: facts.grant,
            recording_minimum_tier,
            role_minimum_tier,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::types::{
        Floors, NamespacePolicy, PrincipalRecord, PrincipalType, Sensitivity,
    };
    use TrustTier::{Corroborated, Established, Unverified};
    use uuid::Uuid;

    fn claim() -> Claim {
        Claim {
            principal_type: PrincipalType::Agent,
            principal_id: "agent-1".to_owned(),
            role_class: "reader".to_owned(),
            declared_task: Some("test".to_owned()),
            namespace: "incidents".to_owned(),
        }
    }

    fn facts(earned: TrustTier, recording: TrustTier, role: TrustTier) -> RegistryFacts {
        RegistryFacts {
            // Reading rules must make no difference, so these allow nothing.
            namespace: Some(NamespacePolicy {
                sensitivity: Sensitivity::High,
                floors: Floors {
                    episodic: 1.0,
                    semantic: 1.0,
                    procedural: 1.0,
                },
            }),
            recording_minimum_tier: Some(recording),
            role_minimum_tier: Some(role),
            principal: Some(PrincipalRecord {
                principal_type: PrincipalType::Agent,
                trust_tier: earned,
            }),
            grant: None,
        }
    }

    #[test]
    fn a_principal_needs_the_tier_of_both_the_namespace_and_the_role() {
        for &earned in TrustTier::ALL {
            for &recording in TrustTier::ALL {
                for &role in TrustTier::ALL {
                    let decision = decide_recording(claim(), &facts(earned, recording, role));
                    let expected = if earned >= recording.max(role) {
                        RecordOutcome::Pass
                    } else {
                        RecordOutcome::Reject {
                            reason: RejectReason::RecordingNotAllowed,
                        }
                    };
                    assert_eq!(
                        decision.outcome, expected,
                        "{earned:?} {recording:?} {role:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_grant_counts_as_corroborated_and_no_more() {
        for (recording, expected) in [(Corroborated, true), (Established, false)] {
            let granted = RegistryFacts {
                grant: Some(Grant { id: Uuid::nil() }),
                ..facts(Unverified, recording, Unverified)
            };
            let decision = decide_recording(claim(), &granted);
            assert_eq!(decision.outcome == RecordOutcome::Pass, expected);
            let evaluation = decision.evaluation.expect("evaluated");
            assert_eq!(evaluation.trust_basis, TrustBasis::Granted);
            assert_eq!(evaluation.earned_tier, Unverified);
        }
    }

    #[test]
    fn incomplete_or_unknown_requests_are_rejected_with_the_reason() {
        let good = facts(Established, Unverified, Unverified);
        let cases = [
            (
                Claim {
                    principal_id: " ".to_owned(),
                    ..claim()
                },
                good,
                RejectReason::MissingPrincipalId,
            ),
            (
                Claim {
                    declared_task: None,
                    ..claim()
                },
                good,
                RejectReason::MissingDeclaredTask,
            ),
            (
                claim(),
                RegistryFacts {
                    namespace: None,
                    recording_minimum_tier: None,
                    ..good
                },
                RejectReason::UndeclaredNamespace,
            ),
            (
                claim(),
                RegistryFacts {
                    role_minimum_tier: None,
                    ..good
                },
                RejectReason::UnknownRoleClass,
            ),
            (
                Claim {
                    principal_type: PrincipalType::Human,
                    ..claim()
                },
                good,
                RejectReason::PrincipalTypeMismatch,
            ),
        ];
        for (claim, facts, reason) in cases {
            let decision = decide_recording(claim, &facts);
            assert_eq!(decision.outcome, RecordOutcome::Reject { reason });
            assert_eq!(decision.evaluation, None);
        }
    }
}
