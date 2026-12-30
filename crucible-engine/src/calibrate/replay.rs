//! Works through a namespace's history in the order it was recorded. README.md,
//! "How Trust Is Earned", gives the rules. No side effects, and the same
//! history always gives the same result.

use std::collections::HashMap;

use chrono::{DateTime, Utc};

use super::history::{Grant, History, KeyId, Record, Statement};

/// What follows from a history.
#[derive(Debug, Default)]
pub(super) struct Replay {
    /// Whether each record came from a trusted source, in the history's order.
    pub trusted: Vec<bool>,
    /// The evidence for each fact that has any from a trusted principal, in the
    /// order it was recorded.
    pub support: HashMap<KeyId, Vec<Evidence>>,
}

/// One statement in one record, by their positions in the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Evidence {
    pub record: usize,
    pub statement: usize,
}

impl Evidence {
    pub fn record<'a>(&self, history: &'a History) -> &'a Record {
        &history.records[self.record]
    }

    pub fn statement<'a>(&self, history: &'a History) -> &'a Statement {
        &self.record(history).statements[self.statement]
    }
}

pub(super) fn replay(history: &History) -> Replay {
    let mut order: Vec<usize> = (0..history.records.len()).collect();
    // The ID settles records of the same moment, always in the same way.
    order.sort_by_key(|&index| {
        let record = &history.records[index];
        (record.at, record.episode)
    });

    let grants = by_principal(&history.grants);
    let mut replay = Replay {
        trusted: vec![false; history.records.len()],
        ..Replay::default()
    };
    for index in order {
        let record = &history.records[index];
        if !granted(&grants, &record.principal, record.at) {
            continue;
        }
        replay.trusted[index] = true;
        for (position, statement) in record.statements.iter().enumerate() {
            if !repeats(history, record, statement.key) {
                replay
                    .support
                    .entry(statement.key)
                    .or_default()
                    .push(Evidence {
                        record: index,
                        statement: position,
                    });
            }
        }
    }
    replay
}

/// Whether the principal was already given the fact when it stated it.
fn repeats(history: &History, record: &Record, key: KeyId) -> bool {
    history
        .given
        .get(&(record.principal.clone(), key))
        .is_some_and(|&given| given <= record.at)
}

fn by_principal(grants: &[Grant]) -> HashMap<&str, Vec<&Grant>> {
    let mut found: HashMap<&str, Vec<&Grant>> = HashMap::new();
    for grant in grants {
        found.entry(&grant.principal).or_default().push(grant);
    }
    found
}

fn granted(grants: &HashMap<&str, Vec<&Grant>>, principal: &str, at: DateTime<Utc>) -> bool {
    grants
        .get(principal)
        .into_iter()
        .flatten()
        .any(|grant| grant.from <= at && at < grant.until)
}
