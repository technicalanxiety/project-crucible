//! Loads and checks the gate rules in `config/gate.toml`.

use std::{fs, path::Path};

use serde::Deserialize;
use thiserror::Error;

use super::types::{Depth, Sensitivity, TrustTier};

/// Reasons the gate configuration cannot be used.
#[derive(Debug, Error)]
pub enum GateConfigError {
    #[error("could not read gate configuration {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("gate configuration is not valid: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("gate configuration is not valid: tier_confidence.{0} must be between 0 and 1")]
    ConfidenceRange(&'static str),
    #[error("gate configuration is not valid: tier_confidence must not fall as trust rises")]
    ConfidenceOrder,
    #[error("gate configuration is not valid: max_depth.{0} must not fall as trust rises")]
    DepthFallsWithTrust(&'static str),
    #[error(
        "gate configuration is not valid: max_depth for {0} principals must not rise with sensitivity"
    )]
    DepthRisesWithSensitivity(&'static str),
}

/// Validated gate rules. Can only be created through [`GateConfig::load`] or
/// [`GateConfig::parse`], so the rules are always complete and consistent.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateConfig {
    tier_confidence: PerTier<f64>,
    max_depth: PerSensitivity,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct PerTier<T> {
    unverified: T,
    corroborated: T,
    established: T,
}

impl<T: Copy> PerTier<T> {
    const fn get(&self, tier: TrustTier) -> T {
        match tier {
            TrustTier::Unverified => self.unverified,
            TrustTier::Corroborated => self.corroborated,
            TrustTier::Established => self.established,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct PerSensitivity {
    high: PerTier<DepthLimit>,
    medium: PerTier<DepthLimit>,
    low: PerTier<DepthLimit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum DepthLimit {
    None,
    Procedural,
    Semantic,
    Episodic,
}

impl GateConfig {
    /// Reads and validates a configuration file.
    pub fn load(path: &Path) -> Result<Self, GateConfigError> {
        let text = fs::read_to_string(path).map_err(|source| GateConfigError::Read {
            path: path.display().to_string(),
            source,
        })?;
        Self::parse(&text)
    }

    /// Parses and validates configuration text.
    pub fn parse(text: &str) -> Result<Self, GateConfigError> {
        let config: Self = toml::from_str(text)?;
        config.validate()?;
        Ok(config)
    }

    /// The confidence a trust tier carries, from 0 to 1.
    #[must_use]
    pub const fn tier_confidence(&self, tier: TrustTier) -> f64 {
        self.tier_confidence.get(tier)
    }

    /// The deepest read allowed by sensitivity and trust, or `None` for no read.
    #[must_use]
    pub const fn max_depth(&self, sensitivity: Sensitivity, tier: TrustTier) -> Option<Depth> {
        let limits = match sensitivity {
            Sensitivity::High => &self.max_depth.high,
            Sensitivity::Medium => &self.max_depth.medium,
            Sensitivity::Low => &self.max_depth.low,
        };
        match limits.get(tier) {
            DepthLimit::None => None,
            DepthLimit::Procedural => Some(Depth::Procedural),
            DepthLimit::Semantic => Some(Depth::Semantic),
            DepthLimit::Episodic => Some(Depth::Episodic),
        }
    }

    /// More trust must never reduce access and more sensitivity must never
    /// increase it, whatever values are configured.
    fn validate(&self) -> Result<(), GateConfigError> {
        for &tier in TrustTier::ALL {
            // Also refuses NaN, which no range contains.
            if !(0.0..=1.0).contains(&self.tier_confidence(tier)) {
                return Err(GateConfigError::ConfidenceRange(tier.as_str()));
            }
        }
        for tiers in TrustTier::ALL.windows(2) {
            if self.tier_confidence(tiers[0]) > self.tier_confidence(tiers[1]) {
                return Err(GateConfigError::ConfidenceOrder);
            }
            for &sensitivity in Sensitivity::ALL {
                if self.max_depth(sensitivity, tiers[0]) > self.max_depth(sensitivity, tiers[1]) {
                    return Err(GateConfigError::DepthFallsWithTrust(sensitivity.as_str()));
                }
            }
        }
        for &tier in TrustTier::ALL {
            for classes in Sensitivity::ALL.windows(2) {
                if self.max_depth(classes[0], tier) < self.max_depth(classes[1], tier) {
                    return Err(GateConfigError::DepthRisesWithSensitivity(tier.as_str()));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIPPED: &str = include_str!("../../../config/gate.toml");

    #[test]
    fn the_shipped_configuration_matches_the_specification() {
        use Depth::{Episodic, Procedural, Semantic};
        let config = GateConfig::parse(SHIPPED).expect("shipped configuration is valid");

        let confidence: Vec<f64> = TrustTier::ALL
            .iter()
            .map(|&tier| config.tier_confidence(tier))
            .collect();
        assert_eq!(confidence, [0.40, 0.80, 0.95]);

        for (sensitivity, expected) in [
            (Sensitivity::High, [None, Some(Semantic), Some(Episodic)]),
            (
                Sensitivity::Medium,
                [Some(Procedural), Some(Semantic), Some(Episodic)],
            ),
            (
                Sensitivity::Low,
                [Some(Procedural), Some(Episodic), Some(Episodic)],
            ),
        ] {
            let actual: Vec<_> = TrustTier::ALL
                .iter()
                .map(|&tier| config.max_depth(sensitivity, tier))
                .collect();
            assert_eq!(actual, expected, "{sensitivity:?}");
        }
    }

    #[test]
    fn each_kind_of_bad_configuration_is_refused_and_named() {
        for (from, to, message) in [
            ("unverified = 0.40\n", "", "missing field `unverified`"),
            (
                "[tier_confidence]",
                "surprise = 1\n[tier_confidence]",
                "unknown field `surprise`",
            ),
            (
                "[max_depth.low]",
                "[max_depth.lowest]",
                "unknown field `lowest`",
            ),
            (
                "= \"semantic\"",
                "= \"everything\"",
                "unknown variant `everything`",
            ),
            (
                "0.95",
                "1.5",
                "tier_confidence.established must be between 0 and 1",
            ),
            (
                "0.40",
                "-0.1",
                "tier_confidence.unverified must be between 0 and 1",
            ),
            (
                "0.80",
                "nan",
                "tier_confidence.corroborated must be between 0 and 1",
            ),
            (
                "0.40",
                "0.90",
                "tier_confidence must not fall as trust rises",
            ),
            (
                "unverified = \"none\"\ncorroborated = \"semantic\"",
                "unverified = \"semantic\"\ncorroborated = \"none\"",
                "max_depth.high must not fall as trust rises",
            ),
            (
                "unverified = \"none\"",
                "unverified = \"semantic\"",
                "max_depth for unverified principals must not rise with sensitivity",
            ),
        ] {
            assert!(SHIPPED.contains(from), "{from}");
            let error = GateConfig::parse(&SHIPPED.replacen(from, to, 1))
                .expect_err(message)
                .to_string();
            assert!(error.contains(message), "expected {message:?} in: {error}");
        }
    }

    #[test]
    fn a_missing_file_is_named() {
        let error = GateConfig::load(Path::new("no/such/gate.toml")).expect_err("missing file");
        assert!(error.to_string().contains("no/such/gate.toml"), "{error}");
    }
}
