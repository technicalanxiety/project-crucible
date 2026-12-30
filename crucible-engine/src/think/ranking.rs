//! Loads and checks `config/ranking.toml`, and scores candidates with it.

use std::{fs, path::Path};

use serde::Deserialize;
use thiserror::Error;

/// Reasons the ranking configuration cannot be used.
#[derive(Debug, Error)]
pub enum RankingConfigError {
    #[error("could not read ranking configuration {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("ranking configuration is not valid: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("ranking configuration is not valid: {0}")]
    Range(&'static str),
}

/// Validated limits and weights.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RankingConfig {
    pub(super) candidates_per_kind: u16,
    pub(super) max_items: u16,
    pub(super) max_characters: u32,
    pub(super) max_item_characters: u32,
    independent_source_bonus: f64,
    max_counted_sources: u16,
    contradiction_factor: f64,
}

impl RankingConfig {
    /// Reads and validates a configuration file.
    pub fn load(path: &Path) -> Result<Self, RankingConfigError> {
        let text = fs::read_to_string(path).map_err(|source| RankingConfigError::Read {
            path: path.display().to_string(),
            source,
        })?;
        Self::parse(&text)
    }

    /// Parses and validates configuration text.
    pub fn parse(text: &str) -> Result<Self, RankingConfigError> {
        let config: Self = toml::from_str(text)?;
        let rules = [
            (
                (1..=1_000).contains(&config.candidates_per_kind),
                "candidates_per_kind must be between 1 and 1000",
            ),
            (
                (1..=100).contains(&config.max_items),
                "max_items must be between 1 and 100",
            ),
            (
                (1..=1_000_000).contains(&config.max_characters),
                "max_characters must be between 1 and 1000000",
            ),
            (
                (1..=config.max_characters).contains(&config.max_item_characters),
                "max_item_characters must be between 1 and max_characters",
            ),
            // More support must never lower a score, nor contradiction raise it.
            (
                (0.0..=10.0).contains(&config.independent_source_bonus),
                "independent_source_bonus must be between 0 and 10",
            ),
            (
                (1..=1_000).contains(&config.max_counted_sources),
                "max_counted_sources must be between 1 and 1000",
            ),
            (
                (0.0..=1.0).contains(&config.contradiction_factor),
                "contradiction_factor must be between 0 and 1",
            ),
        ];
        match rules.iter().find(|(met, _)| !met) {
            Some((_, rule)) => Err(RankingConfigError::Range(rule)),
            None => Ok(config),
        }
    }

    /// Scores a fact from its text match and its evidence.
    pub(super) fn fact_score(&self, text_match: f64, sources: i32, contradicted: bool) -> f64 {
        let counted = sources.clamp(1, i32::from(self.max_counted_sources));
        let support = f64::from(counted - 1).mul_add(self.independent_source_bonus, 1.0);
        let agreement = if contradicted {
            self.contradiction_factor
        } else {
            1.0
        };
        text_match * support * agreement
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIPPED: &str = include_str!("../../../config/ranking.toml");

    #[test]
    fn each_kind_of_bad_configuration_is_refused_and_named() {
        RankingConfig::parse(SHIPPED).expect("shipped configuration is valid");
        for (from, to, message) in [
            ("max_items = 20", "", "missing field `max_items`"),
            (
                "max_items = 20",
                "max_items = 20\nextra = 1",
                "unknown field `extra`",
            ),
            ("max_items = 20", "max_items = 0", "max_items must be"),
            (
                "max_item_characters = 8000",
                "max_item_characters = 24001",
                "max_item_characters must be",
            ),
            (
                "bonus = 0.25",
                "bonus = -0.1",
                "independent_source_bonus must be",
            ),
            (
                "bonus = 0.25",
                "bonus = nan",
                "independent_source_bonus must be",
            ),
            (
                "factor = 0.5",
                "factor = 1.1",
                "contradiction_factor must be",
            ),
        ] {
            assert!(SHIPPED.contains(from), "{from}");
            let error = RankingConfig::parse(&SHIPPED.replacen(from, to, 1))
                .expect_err(message)
                .to_string();
            assert!(error.contains(message), "expected {message:?} in: {error}");
        }
    }

    #[test]
    fn support_raises_a_score_up_to_a_limit_and_contradiction_lowers_it() {
        let config = RankingConfig::parse(SHIPPED).expect("valid");
        let score = |sources, contradicted| config.fact_score(0.1, sources, contradicted);

        assert!((score(1, false) - 0.1).abs() < 1e-12);
        for sources in 1..5 {
            assert!(score(sources, false) < score(sources + 1, false));
        }
        assert!((score(5, false) - score(50, false)).abs() < 1e-12);
        for sources in 1..6 {
            assert!(score(sources, true) < score(sources, false));
        }
    }
}
