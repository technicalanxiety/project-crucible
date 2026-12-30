//! What a request claims, and what the registry knows about it.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Declares an enum whose text form is the same in the database, the
/// configuration file and logs.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$variant_meta:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum $name {
            $($(#[$variant_meta])* #[serde(rename = $text)] $variant),+
        }

        impl $name {
            /// Every value, in ascending order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }

            /// Returns `None` for text that is not one of the values.
            #[must_use]
            pub fn parse(text: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|value| value.as_str() == text)
            }
        }
    };
}

text_enum! {
    /// What kind of caller a principal claims to be. Never increases access.
    PrincipalType {
        Human = "human",
        Orchestrator = "orchestrator",
        Agent = "agent",
    }
}

text_enum! {
    /// Trust earned through independent corroboration, lowest first.
    TrustTier {
        Unverified = "unverified",
        Corroborated = "corroborated",
        Established = "established",
    }
}

text_enum! {
    /// Declared sensitivity of a namespace, lowest first.
    Sensitivity {
        Low = "low",
        Medium = "medium",
        High = "high",
    }
}

text_enum! {
    /// How much a read may reveal, least sensitive first.
    Depth {
        Procedural = "procedural",
        Semantic = "semantic",
        Episodic = "episodic",
    }
}

/// A request to read a namespace. Everything here is an unverified claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GateRequest {
    pub principal_type: PrincipalType,
    pub principal_id: String,
    pub role_class: String,
    /// Required from agents and orchestrators.
    pub declared_task: Option<String>,
    pub namespace: String,
    pub requested_depth: Depth,
}

impl GateRequest {
    /// Who is asking, without what they want to read.
    #[must_use]
    pub fn claim(&self) -> Claim {
        Claim {
            principal_type: self.principal_type,
            principal_id: self.principal_id.clone(),
            role_class: self.role_class.clone(),
            declared_task: self.declared_task.clone(),
            namespace: self.namespace.clone(),
        }
    }
}

/// Who a request says it comes from, and for which namespace. All that a
/// request to record needs. Everything here is an unverified claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Claim {
    pub principal_type: PrincipalType,
    pub principal_id: String,
    pub role_class: String,
    /// Required from agents and orchestrators.
    pub declared_task: Option<String>,
    pub namespace: String,
}

/// The confidence a namespace requires for each depth.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Floors {
    pub episodic: f64,
    pub semantic: f64,
    pub procedural: f64,
}

impl Floors {
    #[must_use]
    pub const fn for_depth(&self, depth: Depth) -> f64 {
        match depth {
            Depth::Episodic => self.episodic,
            Depth::Semantic => self.semantic,
            Depth::Procedural => self.procedural,
        }
    }
}

/// What a declared namespace requires.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NamespacePolicy {
    pub sensitivity: Sensitivity,
    pub floors: Floors,
}

/// What the trust ledger records about a principal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrincipalRecord {
    pub principal_type: PrincipalType,
    pub trust_tier: TrustTier,
}

/// An operator's active grant for a principal in the requested namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Grant {
    pub id: Uuid,
}

impl Grant {
    /// The tier every grant gives. The database allows no other.
    pub const TIER: TrustTier = TrustTier::Corroborated;
}

/// Everything the registry and trust ledger say about a request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegistryFacts {
    /// `None` if the namespace is not declared.
    pub namespace: Option<NamespacePolicy>,
    /// Lowest tier that may record. `None` if the namespace is not declared.
    pub recording_minimum_tier: Option<TrustTier>,
    /// `None` if the namespace's governing pack does not define the role class.
    pub role_minimum_tier: Option<TrustTier>,
    /// `None` if the principal is not in the ledger, which means unverified.
    pub principal: Option<PrincipalRecord>,
    pub grant: Option<Grant>,
}
