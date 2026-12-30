//! What a caller can report, and the checks that need no database.

use std::collections::HashSet;

use chrono::{DateTime, Duration, SubsecRound, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::operator::{OperatorError, check_length, check_name, seed::MAX_CONTENT};

/// Most facts one event can state.
pub const MAX_FACTS: usize = 20;

/// How far ahead of this computer's clock an event may be, for clocks that
/// differ a little.
const MAX_AHEAD: Duration = Duration::minutes(1);

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// The caller's own ID for it.
    pub id: String,
    pub occurred_at: DateTime<Utc>,
    pub record: Record,
    pub facts: Vec<StatedFact>,
}

/// What happened, in one of two shapes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Record {
    Observation(Observation),
    Conversation(Conversation),
}

/// What an agent did and what came of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    pub output: Value,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Conversation {
    pub text: String,
}

/// A fact in the caller's words. Entities are named, with their type, because
/// the caller is never told which ones already exist.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatedFact {
    pub subject: String,
    pub subject_type: String,
    pub predicate: String,
    /// The name of another entity. Exactly one of this and `value` is needed.
    pub object: Option<String>,
    pub object_type: Option<String>,
    pub value: Option<String>,
}

impl Record {
    /// Where the content came from.
    #[must_use]
    pub fn source(&self) -> &str {
        match self {
            Self::Observation(observation) => &observation.tool,
            Self::Conversation(_) => "conversation",
        }
    }

    /// The text that is stored and searched.
    #[must_use]
    pub fn content(&self) -> String {
        match self {
            Self::Observation(observation) => json!(observation).to_string(),
            Self::Conversation(conversation) => conversation.text.clone(),
        }
    }

    #[must_use]
    pub const fn ingestion_mode(&self) -> &'static str {
        match self {
            Self::Observation(_) => "agent_observation",
            Self::Conversation(_) => "live_mcp_capture",
        }
    }
}

impl Event {
    /// Checks an event. The time is cut to the precision the database keeps.
    pub fn new(
        id: String,
        occurred_at: DateTime<Utc>,
        record: Record,
        facts: Vec<StatedFact>,
        now: DateTime<Utc>,
    ) -> Result<Self, OperatorError> {
        let invalid = |message: String| Err(OperatorError::Invalid(message));

        check_name("event_id", &id)?;
        if occurred_at > now + MAX_AHEAD {
            return invalid("occurred_at is in the future".to_owned());
        }
        if let Record::Observation(observation) = &record {
            check_name("record.tool", &observation.tool)?;
        }
        check_length("record", &record.content(), MAX_CONTENT)?;

        if facts.len() > MAX_FACTS {
            return invalid(format!("facts has more than {MAX_FACTS} entries"));
        }
        let mut stated = HashSet::new();
        for (index, fact) in facts.iter().enumerate() {
            let what = |field: &str| format!("facts[{index}].{field}");
            check_name(&what("subject"), &fact.subject)?;
            check_name(&what("subject_type"), &fact.subject_type)?;
            check_name(&what("predicate"), &fact.predicate)?;
            match (&fact.object, &fact.object_type, &fact.value) {
                (Some(object), Some(object_type), None) => {
                    check_name(&what("object"), object)?;
                    check_name(&what("object_type"), object_type)?;
                }
                (None, None, Some(value)) => check_name(&what("value"), value)?,
                _ => {
                    return invalid(format!(
                        "facts[{index}] needs either an object with its object_type, or a value"
                    ));
                }
            }
            if !stated.insert((&fact.subject, &fact.predicate, &fact.object, &fact.value)) {
                return invalid(format!("facts[{index}] repeats an earlier one"));
            }
        }
        Ok(Self {
            id,
            occurred_at: occurred_at.trunc_subsecs(6),
            record,
            facts,
        })
    }

    /// Covers everything but the ID, so that using an ID twice for different
    /// events is noticed.
    #[must_use]
    pub fn hash(&self) -> String {
        let event = json!({
            "kind": self.record.ingestion_mode(),
            "occurred_at": self.occurred_at.timestamp_micros(),
            "record": self.record,
            "facts": self.facts,
        });
        format!("{:x}", Sha256::digest(event.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fact() -> StatedFact {
        StatedFact {
            subject: "payments-api".to_owned(),
            subject_type: "service".to_owned(),
            predicate: "depends_on".to_owned(),
            object: Some("orders-db".to_owned()),
            object_type: Some("database".to_owned()),
            value: None,
        }
    }

    fn observation() -> Record {
        Record::Observation(Observation {
            tool: "kubectl".to_owned(),
            input: None,
            output: json!({"ready": 3}),
            outcome: Outcome::Succeeded,
        })
    }

    fn event(facts: Vec<StatedFact>, ahead: Duration) -> Result<Event, String> {
        let now = Utc::now();
        Event::new("event-1".to_owned(), now + ahead, observation(), facts, now)
            .map_err(|error| error.to_string())
    }

    #[test]
    fn facts_that_are_unclear_are_refused() {
        let value = StatedFact {
            object: None,
            object_type: None,
            value: Some("3".to_owned()),
            ..fact()
        };
        assert!(event(vec![fact(), value.clone()], Duration::zero()).is_ok());

        let untyped = StatedFact {
            object_type: None,
            ..fact()
        };
        let both = StatedFact {
            value: Some("3".to_owned()),
            ..fact()
        };
        let neither = StatedFact {
            value: None,
            ..value
        };
        for fact in [untyped, both, neither] {
            let error = event(vec![fact], Duration::zero()).expect_err("unclear");
            assert!(error.contains("facts[0] needs either"), "{error}");
        }

        // Only the type differs, so it says the same thing twice.
        let mut repeated = fact();
        repeated.subject_type = "system".to_owned();
        let error = event(vec![fact(), repeated], Duration::zero()).expect_err("repeated");
        assert!(error.contains("facts[1] repeats"), "{error}");

        let many = (0..=MAX_FACTS)
            .map(|index| StatedFact {
                subject: index.to_string(),
                ..fact()
            })
            .collect();
        let error = event(many, Duration::zero()).expect_err("too many");
        assert!(error.contains("more than 20"), "{error}");
    }

    #[test]
    fn the_future_is_refused_beyond_a_small_clock_difference() {
        assert!(event(vec![], Duration::seconds(50)).is_ok());
        assert!(event(vec![], Duration::seconds(70)).is_err());
        assert!(event(vec![], Duration::days(-3650)).is_ok());
    }

    #[test]
    fn any_difference_changes_the_hash_but_the_id_does_not() {
        let base = event(vec![fact()], Duration::zero()).expect("valid");
        let mut other_id = base.clone();
        other_id.id = "event-2".to_owned();
        assert_eq!(base.hash(), other_id.hash());

        let mut later = base.clone();
        later.occurred_at += Duration::microseconds(1);
        let mut fewer = base.clone();
        fewer.facts.clear();
        let mut conversation = base.clone();
        conversation.record = Record::Conversation(Conversation {
            text: base.record.content(),
        });
        let mut failed = base.clone();
        if let Record::Observation(observation) = &mut failed.record {
            observation.outcome = Outcome::Failed;
        }
        for changed in [later, fewer, conversation, failed] {
            assert_ne!(base.hash(), changed.hash(), "{changed:?}");
        }
    }
}
