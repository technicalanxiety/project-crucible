//! The gate rules, as one function without side effects.

use serde::Serialize;

use super::{
    config::GateConfig,
    types::{
        Claim, Depth, Floors, GateRequest, Grant, NamespacePolicy, PrincipalType, RegistryFacts,
        Sensitivity, TrustTier,
    },
};

/// What the gate decided, with everything needed to explain it later.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GateDecision {
    pub request: GateRequest,
    pub outcome: Outcome,
    /// The comparisons behind the outcome. `None` if the request was rejected
    /// before they were made.
    pub evaluation: Option<Evaluation>,
}

impl GateDecision {
    /// A rejection made before any comparison.
    #[must_use]
    pub const fn rejected(request: GateRequest, reason: RejectReason) -> Self {
        Self {
            request,
            outcome: Outcome::Reject { reason },
            evaluation: None,
        }
    }

    /// The depth the caller may read at, or `None` if rejected.
    #[must_use]
    pub const fn authorized_depth(&self) -> Option<Depth> {
        match self.outcome {
            Outcome::Pass { depth } | Outcome::Narrow { depth } => Some(depth),
            Outcome::Reject { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Outcome {
    /// The requested depth is authorized.
    Pass { depth: Depth },
    /// Only this lower depth is authorized.
    Narrow { depth: Depth },
    /// Nothing may be read.
    Reject { reason: RejectReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    MissingPrincipalId,
    /// An agent or orchestrator did not say what it is doing.
    MissingDeclaredTask,
    UndeclaredNamespace,
    /// The namespace's governing pack does not define the role class.
    UnknownRoleClass,
    /// The trust ledger records this principal as a different type.
    PrincipalTypeMismatch,
    /// The limits leave no depth to read at.
    NoDepthAllowed,
    /// The principal's trust is too low to record here or in this role.
    RecordingNotAllowed,
    /// The registry could not be read.
    LookupFailed,
    /// The registry could not be read in time.
    LookupTimedOut,
}

/// Where a principal's trust tier came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustBasis {
    /// Unverified: no trust from any source.
    None,
    Earned,
    /// An operator granted more than the principal had earned.
    Granted,
}

/// The values compared and the limit each rule set.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Evaluation {
    pub sensitivity: Sensitivity,
    /// The tier used: the higher of earned and granted.
    pub trust_tier: TrustTier,
    pub trust_basis: TrustBasis,
    pub earned_tier: TrustTier,
    /// The active grant for this namespace, whether or not it made a difference.
    pub grant: Option<Grant>,
    pub tier_confidence: f64,
    pub floors: Floors,
    pub role_minimum_tier: TrustTier,
    /// Deepest read allowed for this sensitivity and tier.
    pub sensitivity_limit: Option<Depth>,
    /// Deepest read whose floor the tier's confidence meets.
    pub floor_limit: Option<Depth>,
    /// Deepest read allowed for the role class.
    pub role_limit: Depth,
}

/// Checks the parts of a request that need no lookup.
#[must_use]
pub fn incomplete(request: &Claim) -> Option<RejectReason> {
    let blank = |text: &str| text.trim().is_empty();

    if blank(&request.principal_id) {
        return Some(RejectReason::MissingPrincipalId);
    }
    if request.principal_type != PrincipalType::Human
        && request.declared_task.as_deref().is_none_or(blank)
    {
        return Some(RejectReason::MissingDeclaredTask);
    }
    None
}

/// What the registry says about a principal in a namespace it may use.
#[derive(Debug, Clone, Copy)]
pub(super) struct Standing {
    pub namespace: NamespacePolicy,
    pub role_minimum_tier: TrustTier,
    pub earned_tier: TrustTier,
    /// The higher of earned and granted.
    pub trust_tier: TrustTier,
    pub trust_basis: TrustBasis,
}

/// Checks that the namespace, role class and principal type are known.
pub(super) fn standing(
    principal_type: PrincipalType,
    facts: &RegistryFacts,
) -> Result<Standing, RejectReason> {
    let namespace = facts.namespace.ok_or(RejectReason::UndeclaredNamespace)?;
    let role_minimum_tier = facts
        .role_minimum_tier
        .ok_or(RejectReason::UnknownRoleClass)?;
    let earned_tier = match facts.principal {
        Some(principal) if principal.principal_type != principal_type => {
            return Err(RejectReason::PrincipalTypeMismatch);
        }
        Some(principal) => principal.trust_tier,
        None => TrustTier::Unverified,
    };
    let trust_tier = match facts.grant {
        Some(_) => earned_tier.max(Grant::TIER),
        None => earned_tier,
    };
    let trust_basis = if trust_tier > earned_tier {
        TrustBasis::Granted
    } else if earned_tier > TrustTier::Unverified {
        TrustBasis::Earned
    } else {
        TrustBasis::None
    };
    Ok(Standing {
        namespace,
        role_minimum_tier,
        earned_tier,
        trust_tier,
        trust_basis,
    })
}

/// The deepest read whose floor a confidence value meets.
fn floor_limit(floors: &Floors, confidence: f64) -> Option<Depth> {
    Depth::ALL
        .iter()
        .copied()
        .rfind(|&depth| confidence >= floors.for_depth(depth))
}

/// The deepest read a trust tier allows in a namespace, before the role class's
/// own limit.
#[must_use]
pub fn namespace_limit(
    policy: &NamespacePolicy,
    tier: TrustTier,
    config: &GateConfig,
) -> Option<Depth> {
    // `None` sorts below every depth, so the strictest limit is the minimum.
    config
        .max_depth(policy.sensitivity, tier)
        .min(floor_limit(&policy.floors, config.tier_confidence(tier)))
}

/// Decides how deeply a request may read.
#[must_use]
pub fn decide(request: GateRequest, facts: &RegistryFacts, config: &GateConfig) -> GateDecision {
    if let Some(reason) = incomplete(&request.claim()) {
        return GateDecision::rejected(request, reason);
    }
    let Standing {
        namespace,
        role_minimum_tier,
        earned_tier,
        trust_tier,
        trust_basis,
    } = match standing(request.principal_type, facts) {
        Ok(standing) => standing,
        Err(reason) => return GateDecision::rejected(request, reason),
    };
    let tier_confidence = config.tier_confidence(trust_tier);
    let sensitivity_limit = config.max_depth(namespace.sensitivity, trust_tier);
    let floor_limit = floor_limit(&namespace.floors, tier_confidence);
    let role_limit = if trust_tier < role_minimum_tier {
        Depth::Procedural
    } else {
        Depth::Episodic
    };

    let allowed = namespace_limit(&namespace, trust_tier, config).min(Some(role_limit));
    let outcome = match allowed {
        None => Outcome::Reject {
            reason: RejectReason::NoDepthAllowed,
        },
        Some(allowed) if allowed >= request.requested_depth => Outcome::Pass {
            depth: request.requested_depth,
        },
        Some(allowed) => Outcome::Narrow { depth: allowed },
    };

    GateDecision {
        request,
        outcome,
        evaluation: Some(Evaluation {
            sensitivity: namespace.sensitivity,
            trust_tier,
            trust_basis,
            earned_tier,
            grant: facts.grant,
            tier_confidence,
            floors: namespace.floors,
            role_minimum_tier,
            sensitivity_limit,
            floor_limit,
            role_limit,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::types::{NamespacePolicy, PrincipalRecord};
    use Depth::{Episodic, Procedural, Semantic};
    use Sensitivity::{High, Low, Medium};
    use TrustTier::{Corroborated, Established, Unverified};
    use uuid::Uuid;

    const NO_FLOORS: Floors = Floors {
        episodic: 0.0,
        semantic: 0.0,
        procedural: 0.0,
    };
    /// The floors used as an example in the specification.
    const EXAMPLE_FLOORS: Floors = Floors {
        episodic: 0.85,
        semantic: 0.65,
        procedural: 0.40,
    };

    fn config() -> GateConfig {
        GateConfig::parse(include_str!("../../../config/gate.toml")).expect("valid configuration")
    }

    fn request(requested_depth: Depth) -> GateRequest {
        GateRequest {
            principal_type: PrincipalType::Agent,
            principal_id: "agent-1".to_owned(),
            role_class: "reviewer".to_owned(),
            declared_task: Some("review".to_owned()),
            namespace: "incidents".to_owned(),
            requested_depth,
        }
    }

    fn facts(sensitivity: Sensitivity, floors: Floors, tier: TrustTier) -> RegistryFacts {
        RegistryFacts {
            namespace: Some(NamespacePolicy {
                sensitivity,
                floors,
            }),
            recording_minimum_tier: Some(Unverified),
            role_minimum_tier: Some(Unverified),
            principal: Some(PrincipalRecord {
                principal_type: PrincipalType::Agent,
                trust_tier: tier,
            }),
            grant: None,
        }
    }

    fn outcome(requested: Depth, facts: &RegistryFacts) -> Outcome {
        decide(request(requested), facts, &config()).outcome
    }

    fn reason(request: GateRequest, facts: &RegistryFacts) -> RejectReason {
        let decision = decide(request, facts, &config());
        assert_eq!(decision.evaluation, None);
        match decision.outcome {
            Outcome::Reject { reason } => reason,
            other => panic!("expected a rejection, got {other:?}"),
        }
    }

    #[test]
    fn every_combination_of_sensitivity_tier_and_depth() {
        let pass = |depth| Outcome::Pass { depth };
        let narrow = |depth| Outcome::Narrow { depth };
        let reject = Outcome::Reject {
            reason: RejectReason::NoDepthAllowed,
        };

        // Outcomes for procedural, semantic and episodic requests.
        let cases = [
            (High, Unverified, [reject, reject, reject]),
            (
                High,
                Corroborated,
                [pass(Procedural), pass(Semantic), narrow(Semantic)],
            ),
            (
                High,
                Established,
                [pass(Procedural), pass(Semantic), pass(Episodic)],
            ),
            (
                Medium,
                Unverified,
                [pass(Procedural), narrow(Procedural), narrow(Procedural)],
            ),
            (
                Medium,
                Corroborated,
                [pass(Procedural), pass(Semantic), narrow(Semantic)],
            ),
            (
                Medium,
                Established,
                [pass(Procedural), pass(Semantic), pass(Episodic)],
            ),
            (
                Low,
                Unverified,
                [pass(Procedural), narrow(Procedural), narrow(Procedural)],
            ),
            (
                Low,
                Corroborated,
                [pass(Procedural), pass(Semantic), pass(Episodic)],
            ),
            (
                Low,
                Established,
                [pass(Procedural), pass(Semantic), pass(Episodic)],
            ),
        ];
        for (sensitivity, tier, expected) in cases {
            for (&depth, expected) in Depth::ALL.iter().zip(expected) {
                assert_eq!(
                    outcome(depth, &facts(sensitivity, NO_FLOORS, tier)),
                    expected,
                    "{sensitivity:?} {tier:?} {depth:?}"
                );
            }
        }
    }

    #[test]
    fn floors_limit_depth_and_are_met_by_an_equal_value() {
        let floors = |episodic, semantic, procedural| Floors {
            episodic,
            semantic,
            procedural,
        };
        for (floors, expected) in [
            (floors(0.80, 0.80, 0.80), Outcome::Pass { depth: Episodic }),
            (floors(0.81, 0.80, 0.0), Outcome::Narrow { depth: Semantic }),
            (
                floors(0.81, 0.81, 0.80),
                Outcome::Narrow { depth: Procedural },
            ),
            (
                floors(0.81, 0.81, 0.81),
                Outcome::Reject {
                    reason: RejectReason::NoDepthAllowed,
                },
            ),
        ] {
            assert_eq!(
                outcome(Episodic, &facts(Low, floors, Corroborated)),
                expected,
                "{floors:?}"
            );
        }
    }

    #[test]
    fn a_principal_below_the_role_minimum_gets_procedural_at_most() {
        let mut facts = facts(Low, NO_FLOORS, Corroborated);

        facts.role_minimum_tier = Some(Corroborated);
        assert_eq!(outcome(Episodic, &facts), Outcome::Pass { depth: Episodic });

        facts.role_minimum_tier = Some(Established);
        assert_eq!(
            outcome(Episodic, &facts),
            Outcome::Narrow { depth: Procedural }
        );
        assert_eq!(
            outcome(Procedural, &facts),
            Outcome::Pass { depth: Procedural }
        );
    }

    #[test]
    fn the_specification_example_is_narrowed_and_explained() {
        let decision = decide(
            request(Episodic),
            &facts(High, EXAMPLE_FLOORS, Corroborated),
            &config(),
        );

        assert_eq!(decision.authorized_depth(), Some(Semantic));
        let json = serde_json::to_value(&decision).expect("serializable");
        assert_eq!(
            json["outcome"],
            serde_json::json!({"result": "narrow", "depth": "semantic"})
        );
        assert_eq!(json["request"]["principal_id"], "agent-1");
        assert_eq!(
            json["evaluation"],
            serde_json::json!({
                "sensitivity": "high",
                "trust_tier": "corroborated",
                "trust_basis": "earned",
                "earned_tier": "corroborated",
                "grant": null,
                "tier_confidence": 0.80,
                "floors": {"episodic": 0.85, "semantic": 0.65, "procedural": 0.40},
                "role_minimum_tier": "unverified",
                "sensitivity_limit": "semantic",
                "floor_limit": "semantic",
                "role_limit": "episodic",
            })
        );
    }

    #[test]
    fn a_grant_raises_trust_to_corroborated_and_no_further() {
        let grant = Some(Grant { id: Uuid::nil() });
        for (earned, trust_tier, basis) in [
            (Unverified, Corroborated, TrustBasis::Granted),
            (Corroborated, Corroborated, TrustBasis::Earned),
            (Established, Established, TrustBasis::Earned),
        ] {
            for &sensitivity in Sensitivity::ALL {
                for &depth in Depth::ALL {
                    let granted = RegistryFacts {
                        grant,
                        ..facts(sensitivity, EXAMPLE_FLOORS, earned)
                    };
                    let decision = decide(request(depth), &granted, &config());
                    assert_eq!(
                        decision.outcome,
                        outcome(depth, &facts(sensitivity, EXAMPLE_FLOORS, trust_tier))
                    );
                    let evaluation = decision.evaluation.expect("evaluated");
                    assert_eq!(evaluation.trust_basis, basis);
                    assert_eq!(evaluation.earned_tier, earned);
                    assert_eq!(evaluation.grant, grant);
                }
            }
        }
        let none = decide(
            request(Procedural),
            &facts(Low, NO_FLOORS, Unverified),
            &config(),
        );
        assert_eq!(
            none.evaluation.expect("evaluated").trust_basis,
            TrustBasis::None
        );
    }

    #[test]
    fn a_grant_does_not_pass_a_higher_floor_or_role_minimum() {
        let high_floors = Floors {
            episodic: 0.9,
            semantic: 0.81,
            procedural: 0.4,
        };
        let mut granted = facts(High, high_floors, Unverified);
        granted.grant = Some(Grant { id: Uuid::nil() });
        assert_eq!(
            outcome(Semantic, &granted),
            Outcome::Narrow { depth: Procedural }
        );

        granted = facts(High, NO_FLOORS, Unverified);
        granted.grant = Some(Grant { id: Uuid::nil() });
        granted.role_minimum_tier = Some(Established);
        assert_eq!(
            outcome(Semantic, &granted),
            Outcome::Narrow { depth: Procedural }
        );
    }

    #[test]
    fn a_principal_not_in_the_ledger_is_unverified() {
        let known = facts(Medium, NO_FLOORS, Unverified);
        let unknown = RegistryFacts {
            principal: None,
            ..known
        };
        for &depth in Depth::ALL {
            assert_eq!(
                decide(request(depth), &unknown, &config()),
                decide(request(depth), &known, &config())
            );
        }
    }

    #[test]
    fn claiming_another_principal_type_never_increases_access() {
        let mut facts = facts(Medium, NO_FLOORS, Established);
        facts.principal = None;
        let depths = PrincipalType::ALL.iter().map(|&principal_type| {
            let request = GateRequest {
                principal_type,
                ..request(Episodic)
            };
            decide(request, &facts, &config()).authorized_depth()
        });
        assert!(depths.into_iter().all(|depth| depth == Some(Procedural)));
    }

    #[test]
    fn requests_that_break_a_rule_are_rejected_with_the_reason() {
        let good = facts(Low, NO_FLOORS, Established);

        for principal_id in ["", "  "] {
            let request = GateRequest {
                principal_id: principal_id.to_owned(),
                ..request(Procedural)
            };
            assert_eq!(reason(request, &good), RejectReason::MissingPrincipalId);
        }

        for principal_type in [PrincipalType::Agent, PrincipalType::Orchestrator] {
            for declared_task in [None, Some(String::new()), Some(" ".to_owned())] {
                let request = GateRequest {
                    principal_type,
                    declared_task,
                    ..request(Procedural)
                };
                assert_eq!(reason(request, &good), RejectReason::MissingDeclaredTask);
            }
        }

        let undeclared = RegistryFacts {
            namespace: None,
            ..good
        };
        assert_eq!(
            reason(request(Procedural), &undeclared),
            RejectReason::UndeclaredNamespace
        );

        let unknown_role = RegistryFacts {
            role_minimum_tier: None,
            ..good
        };
        assert_eq!(
            reason(request(Procedural), &unknown_role),
            RejectReason::UnknownRoleClass
        );

        let human = GateRequest {
            principal_type: PrincipalType::Human,
            ..request(Procedural)
        };
        assert_eq!(reason(human, &good), RejectReason::PrincipalTypeMismatch);
    }

    #[test]
    fn a_human_may_leave_out_the_task() {
        let human = GateRequest {
            principal_type: PrincipalType::Human,
            declared_task: None,
            ..request(Procedural)
        };
        let facts = RegistryFacts {
            principal: None,
            ..facts(Low, NO_FLOORS, Unverified)
        };
        assert_eq!(
            decide(human, &facts, &config()).outcome,
            Outcome::Pass { depth: Procedural }
        );
    }

    #[test]
    fn trust_never_reduces_access_and_sensitivity_never_increases_it() {
        let config = config();
        for floors in [NO_FLOORS, EXAMPLE_FLOORS] {
            for &role_minimum in TrustTier::ALL {
                for &requested in Depth::ALL {
                    let depth = |sensitivity, tier| {
                        let facts = RegistryFacts {
                            role_minimum_tier: Some(role_minimum),
                            ..facts(sensitivity, floors, tier)
                        };
                        let depth = decide(request(requested), &facts, &config).authorized_depth();
                        assert!(depth <= Some(requested), "authorized more than requested");
                        depth
                    };
                    for &sensitivity in Sensitivity::ALL {
                        for tiers in TrustTier::ALL.windows(2) {
                            assert!(depth(sensitivity, tiers[0]) <= depth(sensitivity, tiers[1]));
                        }
                    }
                    for &tier in TrustTier::ALL {
                        for classes in Sensitivity::ALL.windows(2) {
                            assert!(depth(classes[0], tier) >= depth(classes[1], tier));
                        }
                    }
                }
            }
        }
    }
}
