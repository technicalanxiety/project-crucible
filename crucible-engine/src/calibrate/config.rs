//! Loads and checks the trust rules in `config/trust.toml`.

use std::{fs, path::Path};

use chrono::{DateTime, TimeDelta, Utc};
use serde::Deserialize;
use thiserror::Error;

use crate::gate::TrustTier;

/// Most sources that are counted for one fact, and so the most a tier can need.
pub(super) const COUNTED_SOURCES: usize = 100;

/// Reasons the trust configuration cannot be used.
#[derive(Debug, Error)]
pub enum TrustConfigError {
    #[error("could not read trust configuration {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("trust configuration is not valid: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("trust configuration is not valid: {tier}.{field} must be between {low} and {high}")]
    Range {
        tier: &'static str,
        field: &'static str,
        low: u32,
        high: u32,
    },
    #[error("trust configuration is not valid: established.{0} must not be below corroborated.{0}")]
    Order(&'static str),
}

/// Validated trust rules. Can only be created through [`TrustConfig::load`] or
/// [`TrustConfig::parse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustConfig {
    corroborated: Needs,
    established: Needs,
}

/// What one tier needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Needs {
    pub confirmed_facts: u32,
    pub independent_sources: u32,
    pub confirmed_per_contradicted: u32,
    pub minimum_days: u32,
}

/// What a principal has to show for itself in one namespace.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Merit {
    pub confirmed: usize,
    pub sources: usize,
    pub contradicted: usize,
    pub first_confirmed_at: Option<DateTime<Utc>>,
}

impl Needs {
    fn met_by(&self, merit: &Merit, at: DateTime<Utc>) -> bool {
        let count = |needed: u32| needed as usize;
        merit.confirmed >= count(self.confirmed_facts)
            && merit.sources >= count(self.independent_sources)
            && merit.confirmed
                >= merit
                    .contradicted
                    .saturating_mul(count(self.confirmed_per_contradicted))
            && merit
                .first_confirmed_at
                .is_some_and(|first| at - first >= TimeDelta::days(self.minimum_days.into()))
    }

    /// Each value with its name and allowed range.
    const fn fields(&self) -> [(&'static str, u32, u32, u32); 4] {
        [
            ("confirmed_facts", self.confirmed_facts, 1, 1_000_000),
            (
                "independent_sources",
                self.independent_sources,
                1,
                COUNTED_SOURCES as u32,
            ),
            (
                "confirmed_per_contradicted",
                self.confirmed_per_contradicted,
                1,
                1_000_000,
            ),
            ("minimum_days", self.minimum_days, 0, 3_650),
        ]
    }
}

impl TrustConfig {
    /// Reads and validates a configuration file.
    pub fn load(path: &Path) -> Result<Self, TrustConfigError> {
        let text = fs::read_to_string(path).map_err(|source| TrustConfigError::Read {
            path: path.display().to_string(),
            source,
        })?;
        Self::parse(&text)
    }

    /// Parses and validates configuration text.
    pub fn parse(text: &str) -> Result<Self, TrustConfigError> {
        let config: Self = toml::from_str(text)?;
        let tiers = [
            ("corroborated", config.corroborated.fields()),
            ("established", config.established.fields()),
        ];
        for (tier, fields) in tiers {
            for (field, value, low, high) in fields {
                if !(low..=high).contains(&value) {
                    return Err(TrustConfigError::Range {
                        tier,
                        field,
                        low,
                        high,
                    });
                }
            }
        }
        for (lower, upper) in tiers[0].1.into_iter().zip(tiers[1].1) {
            if upper.1 < lower.1 {
                return Err(TrustConfigError::Order(upper.0));
            }
        }
        Ok(config)
    }

    /// What a tier needs. Nothing for unverified.
    #[must_use]
    pub const fn needs(&self, tier: TrustTier) -> Option<Needs> {
        match tier {
            TrustTier::Unverified => None,
            TrustTier::Corroborated => Some(self.corroborated),
            TrustTier::Established => Some(self.established),
        }
    }

    /// The highest tier a principal has earned.
    #[must_use]
    pub fn tier(&self, merit: &Merit, at: DateTime<Utc>) -> TrustTier {
        if self.established.met_by(merit, at) {
            TrustTier::Established
        } else if self.corroborated.met_by(merit, at) {
            TrustTier::Corroborated
        } else {
            TrustTier::Unverified
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIPPED: &str = include_str!("../../../config/trust.toml");

    fn earned(confirmed: usize, sources: usize, contradicted: usize, seconds: i64) -> TrustTier {
        let now = Utc::now();
        let merit = Merit {
            confirmed,
            sources,
            contradicted,
            first_confirmed_at: (confirmed > 0).then(|| now - TimeDelta::seconds(seconds)),
        };
        TrustConfig::parse(SHIPPED)
            .expect("the shipped file is valid")
            .tier(&merit, now)
    }

    #[test]
    fn every_threshold_counts_from_its_limit() {
        use TrustTier::{Corroborated, Established, Unverified};
        const MONTH: i64 = 30 * 24 * 60 * 60;
        for (confirmed, sources, contradicted, seconds, tier) in [
            (0, 0, 0, 0, Unverified),
            (2, 9, 0, MONTH, Unverified),
            (3, 1, 0, MONTH, Unverified),
            (3, 2, 0, 0, Corroborated),
            (4, 2, 1, 0, Unverified),
            (5, 2, 1, 0, Corroborated),
            (9, 3, 0, MONTH, Corroborated),
            (10, 2, 0, MONTH, Corroborated),
            (10, 3, 0, MONTH - 1, Corroborated),
            (10, 3, 0, MONTH, Established),
            (10, 3, 1, MONTH, Established),
            (19, 3, 2, MONTH, Corroborated),
            (20, 3, 2, MONTH, Established),
            (9, 3, 2, MONTH, Unverified),
        ] {
            assert_eq!(
                earned(confirmed, sources, contradicted, seconds),
                tier,
                "{confirmed} {sources} {contradicted} {seconds}"
            );
        }
    }

    #[test]
    fn incomplete_or_contradictory_rules_are_refused() {
        for (old, new, message) in [
            ("confirmed_facts = 3", "", "missing field"),
            ("minimum_days = 0", "minimum_days = -1", "invalid value"),
            (
                "minimum_days = 0",
                "minimum_days = 0\nextra = 1",
                "unknown field",
            ),
            (
                "confirmed_facts = 3",
                "confirmed_facts = 0",
                "corroborated.confirmed_facts must be between 1",
            ),
            (
                "independent_sources = 3",
                "independent_sources = 101",
                "established.independent_sources must be between 1 and 100",
            ),
            (
                "confirmed_per_contradicted = 10",
                "confirmed_per_contradicted = 4",
                "established.confirmed_per_contradicted must not be below",
            ),
            (
                "minimum_days = 0",
                "minimum_days = 31",
                "established.minimum_days must not be below",
            ),
        ] {
            let text = SHIPPED.replacen(old, new, 1);
            assert_ne!(text, SHIPPED, "{old}");
            let error = TrustConfig::parse(&text).expect_err(message).to_string();
            assert!(error.contains(message), "expected {message:?} in: {error}");
        }
    }
}
