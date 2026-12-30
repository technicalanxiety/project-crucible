//! Orders candidates and fits the best of them into a package.

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use super::ranking::RankingConfig;
use crate::gate::Depth;

/// The memory returned to a caller, best match first.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Package {
    pub items: Vec<Item>,
    /// Whether matching memory was left out to stay within the limits.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Item {
    pub id: Uuid,
    /// The depth this item belongs to. Episodic items hold raw content, which
    /// must never reach a model outside this deployment.
    pub depth: Depth,
    #[serde(flatten)]
    pub content: Content,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Content {
    Procedure {
        name: String,
        text: String,
        shortened: bool,
    },
    Fact {
        text: String,
        subject: String,
        predicate: String,
        object: String,
        valid_from: DateTime<Utc>,
        /// Reported in the receipt instead.
        #[serde(skip)]
        support: Support,
    },
    Episode {
        source: String,
        occurred_at: DateTime<Utc>,
        text: String,
        shortened: bool,
    },
}

/// The evidence behind a fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Support {
    pub episodes: i32,
    pub independent_sources: i32,
    pub newest: Option<DateTime<Utc>>,
    pub contradicted: bool,
}

impl Content {
    /// The name of this kind of item.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Procedure { .. } => "procedure",
            Self::Fact { .. } => "fact",
            Self::Episode { .. } => "episode",
        }
    }

    fn characters(&self) -> usize {
        let count = |text: &str| text.chars().count();
        match self {
            Self::Procedure { name, text, .. } => count(name) + count(text),
            Self::Fact { text, .. } => count(text),
            Self::Episode { source, text, .. } => count(source) + count(text),
        }
    }
}

/// An item that matched, before the limits apply.
#[derive(Debug, Clone)]
pub(super) struct Candidate {
    pub item: Item,
    pub score: f64,
    /// Breaks ties, newest first.
    pub time: DateTime<Utc>,
}

/// Everything a search found.
#[derive(Debug, Default)]
pub(super) struct Candidates {
    pub found: Vec<Candidate>,
    /// Whether the search itself stopped at its limit.
    pub more: bool,
}

pub(super) fn compile(mut candidates: Candidates, config: &RankingConfig) -> Package {
    // The ID comes last so that equal items always have the same order.
    candidates.found.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.time.cmp(&a.time))
            .then_with(|| a.item.id.cmp(&b.item.id))
    });

    let mut package = Package {
        items: Vec::new(),
        truncated: candidates.more,
    };
    let mut room = usize::try_from(config.max_characters).unwrap_or(usize::MAX);
    for Candidate { item, .. } in candidates.found {
        let size = item.content.characters();
        // A smaller item further down may still fit.
        if package.items.len() < usize::from(config.max_items) && size <= room {
            room -= size;
            package.items.push(item);
        } else {
            package.truncated = true;
        }
    }
    package
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(max_items: u16, max_characters: u32) -> RankingConfig {
        let mut config = RankingConfig::parse(include_str!("../../../config/ranking.toml"))
            .expect("valid configuration");
        config.max_items = max_items;
        config.max_characters = max_characters;
        config
    }

    fn candidate(id: u128, score: f64, seconds: i64, characters: usize) -> Candidate {
        Candidate {
            item: Item {
                id: Uuid::from_u128(id),
                depth: Depth::Procedural,
                content: Content::Procedure {
                    name: String::new(),
                    text: "é".repeat(characters),
                    shortened: false,
                },
            },
            score,
            time: DateTime::from_timestamp(seconds, 0).expect("time"),
        }
    }

    fn ids(package: &Package) -> Vec<u128> {
        package.items.iter().map(|item| item.id.as_u128()).collect()
    }

    fn compiled(found: &[Candidate], more: bool, config: &RankingConfig) -> Package {
        compile(
            Candidates {
                found: found.to_vec(),
                more,
            },
            config,
        )
    }

    #[test]
    fn order_is_by_score_then_time_then_id_whatever_the_input_order() {
        let mut found = vec![
            candidate(4, 0.1, 9, 1),
            candidate(3, 0.5, 1, 1),
            candidate(2, 0.5, 1, 1),
            candidate(1, 0.5, 7, 1),
        ];
        for _ in 0..found.len() {
            found.rotate_left(1);
            let package = compiled(&found, false, &config(10, 100));
            assert_eq!(ids(&package), [1, 2, 3, 4]);
            assert!(!package.truncated);
        }
    }

    #[test]
    fn limits_leave_items_out_and_say_so() {
        let found = [
            candidate(1, 0.9, 0, 6),
            candidate(2, 0.8, 0, 5),
            candidate(3, 0.7, 0, 4),
        ];
        // The second does not fit, but the third does. Characters, not bytes.
        let package = compiled(&found, false, &config(10, 10));
        assert_eq!(ids(&package), [1, 3]);
        assert!(package.truncated);

        let package = compiled(&found, false, &config(1, 100));
        assert_eq!(ids(&package), [1]);
        assert!(package.truncated);

        assert!(!compiled(&found, false, &config(3, 15)).truncated);
        assert!(compiled(&found, true, &config(3, 15)).truncated);
    }
}
