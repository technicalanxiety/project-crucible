//! Works through a namespace's history in the order it was recorded. README.md,
//! "How Trust Is Earned" and "Disputes", gives the rules. No side effects, and
//! the same history always gives the same result.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{
    config::{COUNTED_SOURCES, Merit, TrustConfig},
    history::{Grant, History, KeyId, Record, Settled, SourceId, Statement},
};
use crate::gate::TrustTier;

/// Position of a fact: first those in [`History::facts`], in that order, then
/// those that are not accepted yet.
pub(super) type FactId = usize;

/// What follows from a history.
#[derive(Debug, Default)]
pub(super) struct Replay {
    /// Whether each record came from a trusted source, in the history's order.
    pub trusted: Vec<bool>,
    pub facts: Vec<Evidenced>,
    /// Everyone who ever had a fact confirmed or contradicted.
    pub standings: BTreeMap<SourceId, Standing>,
    /// Grants to end, because a contradiction cost the principal its tier.
    pub ended: Vec<Uuid>,
}

/// A fact and the statements by trusted principals that support it, in the
/// order they were recorded.
#[derive(Debug)]
pub(super) struct Evidenced {
    pub key: KeyId,
    pub evidence: Vec<Evidence>,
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

/// What a principal earned.
#[derive(Debug)]
pub(super) struct Standing {
    pub principal_type: String,
    pub tier: TrustTier,
    pub merit: Merit,
    /// Confirmed facts and when they were, oldest first.
    pub confirmed: Vec<(DateTime<Utc>, FactId)>,
    pub contradicted: Vec<(DateTime<Utc>, FactId)>,
}

pub(super) fn replay(history: &History, config: &TrustConfig) -> Replay {
    let mut run = Run::new(history, config);
    for event in events(history) {
        match event.what {
            What::Settled(fact, settled) => run.settle(fact, settled),
            What::Seeded(index) => {
                let seeded = &history.seeded[index];
                run.support(seeded.fact, seeded.source, seeded.at);
            }
            What::Recorded(index) => run.record(index),
        }
    }
    run.finish()
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Event {
    at: DateTime<Utc>,
    /// Settles the order of things that happened at the same moment.
    order: (u8, Uuid),
    what: What,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum What {
    Settled(FactId, OrderedSettled),
    Seeded(usize),
    Recorded(usize),
}

type OrderedSettled = (DateTime<Utc>, bool);

fn events(history: &History) -> Vec<Event> {
    let settled = history.facts.iter().enumerate().filter_map(|(id, fact)| {
        fact.settled.map(|settled| Event {
            at: settled.at,
            order: (0, fact.id),
            what: What::Settled(id, (settled.at, settled.wrong)),
        })
    });
    let seeded = history
        .seeded
        .iter()
        .enumerate()
        .map(|(index, seeded)| Event {
            at: seeded.at,
            order: (1, history.facts[seeded.fact].id),
            what: What::Seeded(index),
        });
    let recorded = history
        .records
        .iter()
        .enumerate()
        .map(|(index, record)| Event {
            at: record.at,
            order: (2, record.episode),
            what: What::Recorded(index),
        });
    let mut events: Vec<Event> = settled.chain(seeded).chain(recorded).collect();
    events.sort_unstable();
    events
}

/// A fact as the replay sees it so far.
#[derive(Debug)]
struct FactState {
    key: KeyId,
    evidence: Vec<Evidence>,
    /// Everyone who stated it without having been given it.
    stated_by: InOrder,
    /// Trusted sources that support it.
    supported_by: InOrder,
    /// Set once the replay reaches the moment it was superseded.
    settled: Option<Settled>,
}

/// Distinct sources, in the order they were added.
#[derive(Debug, Default)]
struct InOrder {
    list: Vec<SourceId>,
    known: HashSet<SourceId>,
}

impl InOrder {
    /// Returns whether it is new.
    fn add(&mut self, source: SourceId) -> bool {
        let new = self.known.insert(source);
        if new {
            self.list.push(source);
        }
        new
    }

    fn all(&self) -> Vec<SourceId> {
        self.list.clone()
    }

    /// As many as can count for one fact, and one more, because nobody counts
    /// for itself.
    fn counted(&self) -> Vec<SourceId> {
        self.list
            .iter()
            .take(COUNTED_SOURCES + 1)
            .copied()
            .collect()
    }
}

#[derive(Debug, Default)]
struct Person {
    principal_type: String,
    confirmed: HashMap<FactId, Credit>,
    contradicted: BTreeMap<FactId, DateTime<Utc>>,
    /// How many confirmed facts each source confirmed.
    sources: HashMap<SourceId, usize>,
    first_confirmed_at: Option<DateTime<Utc>>,
    /// Grants made until then are over.
    grants_ended: Option<DateTime<Utc>>,
}

#[derive(Debug)]
struct Credit {
    at: DateTime<Utc>,
    /// At most [`COUNTED_SOURCES`].
    sources: Vec<SourceId>,
}

impl Person {
    fn merit(&self) -> Merit {
        Merit {
            confirmed: self.confirmed.len(),
            sources: self.sources.len(),
            contradicted: self.contradicted.len(),
            first_confirmed_at: self.first_confirmed_at,
        }
    }

    fn confirm(&mut self, fact: FactId, source: SourceId, at: DateTime<Utc>) {
        let credit = self.confirmed.entry(fact).or_insert_with(|| Credit {
            at,
            sources: Vec::new(),
        });
        if credit.sources.len() < COUNTED_SOURCES && !credit.sources.contains(&source) {
            credit.sources.push(source);
            *self.sources.entry(source).or_default() += 1;
        }
        // Events come in order, so an earlier one is already recorded.
        self.first_confirmed_at.get_or_insert(at);
    }

    fn contradict(&mut self, fact: FactId, at: DateTime<Utc>) {
        self.contradicted.entry(fact).or_insert(at);
        if let Some(credit) = self.confirmed.remove(&fact) {
            for source in credit.sources {
                if let Some(count) = self.sources.get_mut(&source) {
                    *count -= 1;
                    if *count == 0 {
                        self.sources.remove(&source);
                    }
                }
            }
            self.first_confirmed_at = self.confirmed.values().map(|credit| credit.at).min();
        }
    }
}

struct Run<'a> {
    history: &'a History,
    config: &'a TrustConfig,
    facts: Vec<FactState>,
    /// Every fact with a key, superseded ones first and in that order. Only the
    /// last can be current.
    by_key: HashMap<KeyId, Vec<FactId>>,
    /// Current, supported facts by subject and single-valued predicate. More
    /// than one is a dispute.
    rivals: HashMap<(&'a str, &'a str), BTreeSet<FactId>>,
    grants: HashMap<SourceId, Vec<&'a Grant>>,
    people: HashMap<SourceId, Person>,
    trusted: Vec<bool>,
}

impl<'a> Run<'a> {
    fn new(history: &'a History, config: &'a TrustConfig) -> Self {
        let mut by_key: HashMap<KeyId, Vec<FactId>> = HashMap::new();
        for (id, fact) in history.facts.iter().enumerate() {
            by_key.entry(fact.key).or_default().push(id);
        }
        for facts in by_key.values_mut() {
            facts.sort_by_key(|&id| {
                let fact = &history.facts[id];
                let settled = fact.settled.map(|settled| settled.at);
                (settled.is_none(), settled, fact.id)
            });
        }
        let mut grants: HashMap<SourceId, Vec<&Grant>> = HashMap::new();
        for grant in &history.grants {
            grants.entry(grant.principal).or_default().push(grant);
        }
        Self {
            history,
            config,
            facts: history
                .facts
                .iter()
                .map(|fact| FactState::new(fact.key))
                .collect(),
            by_key,
            rivals: HashMap::new(),
            grants,
            people: HashMap::new(),
            trusted: vec![false; history.records.len()],
        }
    }

    fn record(&mut self, index: usize) {
        let history = self.history;
        let record = &history.records[index];
        let principal = record.principal;
        if history
            .distrusted
            .get(&principal)
            .is_some_and(|&at| record.at <= at)
        {
            return;
        }
        // Decided once, before the record itself can change anything.
        let trusted = self.is_trusted(principal, record.at);
        self.trusted[index] = trusted;
        for (statement, Statement { key, .. }) in record.statements.iter().enumerate() {
            let repeats = history
                .given
                .get(&(principal, *key))
                .is_some_and(|&given| given <= record.at);
            if repeats {
                continue;
            }
            let fact = self.fact(*key, record);
            self.state(fact, record);
            if trusted {
                self.facts[fact].evidence.push(Evidence {
                    record: index,
                    statement,
                });
                self.support(fact, principal, record.at);
            }
        }
    }

    fn is_trusted(&self, principal: SourceId, at: DateTime<Utc>) -> bool {
        let person = self.people.get(&principal);
        let ended = person.and_then(|person| person.grants_ended);
        let granted = self
            .grants
            .get(&principal)
            .into_iter()
            .flatten()
            .any(|grant| {
                grant.from <= at && at < grant.until && ended.is_none_or(|ended| grant.from > ended)
            });
        granted
            || person.is_some_and(|person| {
                self.config.tier(&person.merit(), at) >= TrustTier::Corroborated
            })
    }

    /// Finds the fact that a statement is about. A settlement covers everything
    /// observed until then, so only a later observation of the same value makes
    /// it current again.
    fn fact(&mut self, key: KeyId, record: &Record) -> FactId {
        let observed = record.at.min(record.occurred_at);
        let known = self.by_key.entry(key).or_default();
        for &id in known.iter() {
            let settled = self.history.facts.get(id).and_then(|fact| fact.settled);
            if settled.is_none_or(|settled| observed <= settled.at) {
                return id;
            }
        }
        self.facts.push(FactState::new(key));
        known.push(self.facts.len() - 1);
        self.facts.len() - 1
    }

    /// A principal states a fact that it was not given.
    fn state(&mut self, fact: FactId, record: &Record) {
        let principal = record.principal;
        self.people.entry(principal).or_insert_with(|| Person {
            principal_type: record.principal_type.clone(),
            ..Person::default()
        });
        if !self.facts[fact].stated_by.add(principal) {
            return;
        }
        if let Some(settled) = self.facts[fact].settled {
            if settled.wrong {
                self.contradict(principal, fact, record.at);
            }
        } else if !self.is_disputed(fact) {
            for source in self.facts[fact].supported_by.counted() {
                self.confirm(principal, fact, source, record.at);
            }
        }
    }

    /// A trusted source supports a fact.
    fn support(&mut self, fact: FactId, source: SourceId, at: DateTime<Utc>) {
        if !self.facts[fact].supported_by.add(source) || self.facts[fact].settled.is_some() {
            return;
        }
        if let Some(rivals) = self.rivals(fact) {
            rivals.insert(fact);
        }
        if !self.is_disputed(fact) {
            for principal in self.facts[fact].stated_by.all() {
                self.confirm(principal, fact, source, at);
            }
        }
    }

    /// An operator supersedes a fact.
    fn settle(&mut self, fact: FactId, (at, wrong): OrderedSettled) {
        self.facts[fact].settled = Some(Settled { at, wrong });
        if wrong {
            for principal in self.facts[fact].stated_by.all() {
                self.contradict(principal, fact, at);
            }
        }
        // The dispute may be over, and then the remaining value earns what it
        // could not while it lasted.
        let Some(rivals) = self.rivals(fact) else {
            return;
        };
        rivals.remove(&fact);
        if rivals.len() != 1 {
            return;
        }
        let Some(winner) = rivals.first().copied() else {
            return;
        };
        for principal in self.facts[winner].stated_by.all() {
            for source in self.facts[winner].supported_by.counted() {
                self.confirm(principal, winner, source, at);
            }
        }
    }

    fn confirm(&mut self, principal: SourceId, fact: FactId, source: SourceId, at: DateTime<Utc>) {
        // Nobody confirms itself.
        if principal != source
            && let Some(person) = self.people.get_mut(&principal)
        {
            person.confirm(fact, source, at);
        }
    }

    fn contradict(&mut self, principal: SourceId, fact: FactId, at: DateTime<Utc>) {
        if let Some(person) = self.people.get_mut(&principal) {
            let before = self.config.tier(&person.merit(), at);
            person.contradict(fact, at);
            if self.config.tier(&person.merit(), at) < before {
                person.grants_ended = Some(at);
            }
        }
    }

    /// The facts that rule each other out with this one, if its predicate allows
    /// only one value.
    fn rivals(&mut self, fact: FactId) -> Option<&mut BTreeSet<FactId>> {
        let key = self.history.keys.get(self.facts[fact].key);
        self.history
            .single_valued
            .contains(&key.predicate)
            .then(|| {
                self.rivals
                    .entry((&key.subject, &key.predicate))
                    .or_default()
            })
    }

    fn is_disputed(&mut self, fact: FactId) -> bool {
        self.rivals(fact)
            .is_some_and(|rivals| rivals.iter().any(|&rival| rival != fact))
    }

    fn finish(self) -> Replay {
        let now = self.history.now;
        let ended = self
            .people
            .iter()
            .filter_map(|(id, person)| Some((id, person.grants_ended?)))
            .flat_map(|(id, ended)| {
                self.grants
                    .get(id)
                    .into_iter()
                    .flatten()
                    .filter(move |grant| grant.from <= ended && grant.until > now)
                    .map(|grant| grant.id)
            })
            .collect();
        let standings = self
            .people
            .into_iter()
            .filter(|(_, person)| !person.confirmed.is_empty() || !person.contradicted.is_empty())
            .map(|(id, person)| {
                let merit = person.merit();
                let mut confirmed: Vec<_> = person
                    .confirmed
                    .iter()
                    .map(|(&fact, credit)| (credit.at, fact))
                    .collect();
                confirmed.sort_unstable();
                let mut contradicted: Vec<_> = person
                    .contradicted
                    .iter()
                    .map(|(&fact, &at)| (at, fact))
                    .collect();
                contradicted.sort_unstable();
                let standing = Standing {
                    principal_type: person.principal_type,
                    tier: self.config.tier(&merit, now),
                    merit,
                    confirmed,
                    contradicted,
                };
                (id, standing)
            })
            .collect();
        Replay {
            trusted: self.trusted,
            facts: self
                .facts
                .into_iter()
                .map(|fact| Evidenced {
                    key: fact.key,
                    evidence: fact.evidence,
                })
                .collect(),
            standings,
            ended,
        }
    }
}

impl FactState {
    fn new(key: KeyId) -> Self {
        Self {
            key,
            evidence: Vec::new(),
            stated_by: InOrder::default(),
            supported_by: InOrder::default(),
            settled: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;

    use super::*;
    use crate::calibrate::history::{Fact, Key, Object, Seeded, Source};

    /// Builds a history one minute at a time. Facts are written as
    /// "subject predicate value"; the predicate `is` allows only one value.
    struct World {
        history: History,
        config: TrustConfig,
    }

    impl World {
        fn new() -> Self {
            Self {
                history: History {
                    now: DateTime::UNIX_EPOCH,
                    single_valued: HashSet::from(["is".to_owned()]),
                    ..History::default()
                },
                config: TrustConfig::parse(include_str!("../../../config/trust.toml"))
                    .expect("valid configuration"),
            }
        }

        fn tick(&mut self) -> DateTime<Utc> {
            self.history.now += TimeDelta::minutes(1);
            self.history.now
        }

        fn who(&mut self, name: &str) -> SourceId {
            self.history.sources.id(Source::Principal(name.to_owned()))
        }

        fn key(&mut self, fact: &str) -> KeyId {
            let mut parts = fact.splitn(3, ' ').map(str::to_owned);
            let mut part = || parts.next().expect("three parts");
            self.history.keys.id(Key {
                subject: part(),
                predicate: part(),
                object: Object::Value(part()),
            })
        }

        /// The current accepted fact, added if there is none.
        fn accepted(&mut self, fact: &str) -> usize {
            let key = self.key(fact);
            let current = |fact: &Fact| fact.key == key && fact.settled.is_none();
            if let Some(position) = self.history.facts.iter().position(current) {
                return position;
            }
            self.history.facts.push(Fact {
                id: Uuid::new_v4(),
                key,
                settled: None,
            });
            self.history.facts.len() - 1
        }

        fn state(&mut self, principal: &str, facts: &[&str]) -> usize {
            self.observe(principal, facts, TimeDelta::zero())
        }

        /// States facts about something that happened `earlier`.
        fn observe(&mut self, principal: &str, facts: &[&str], earlier: TimeDelta) -> usize {
            let at = self.tick();
            let statements = facts
                .iter()
                .map(|fact| Statement {
                    key: self.key(fact),
                    subject_type: "thing".to_owned(),
                    object_type: None,
                })
                .collect();
            let principal = self.who(principal);
            self.history.records.push(Record {
                episode: Uuid::new_v4(),
                at,
                occurred_at: at - earlier,
                principal,
                principal_type: "agent".to_owned(),
                statements,
                trusted: false,
                processed: false,
            });
            self.history.records.len() - 1
        }

        fn seed(&mut self, source: &str, facts: &[&str]) {
            let at = self.tick();
            let source = self.history.sources.id(Source::System(source.to_owned()));
            for fact in facts {
                let fact = self.accepted(fact);
                self.history.seeded.push(Seeded { at, fact, source });
            }
        }

        fn grant(&mut self, principal: &str) -> Uuid {
            let from = self.tick();
            let id = Uuid::new_v4();
            let principal = self.who(principal);
            self.history.grants.push(Grant {
                id,
                principal,
                from,
                until: from + TimeDelta::days(90),
            });
            id
        }

        fn give(&mut self, principal: &str, fact: &str) {
            let at = self.tick();
            let entry = (self.who(principal), self.key(fact));
            self.history.given.entry(entry).or_insert(at);
        }

        fn distrust(&mut self, principal: &str) {
            let at = self.tick();
            let principal = self.who(principal);
            self.history.distrusted.insert(principal, at);
        }

        fn settle(&mut self, fact: &str, wrong: bool) {
            let at = self.tick();
            let fact = self.accepted(fact);
            self.history.facts[fact].settled = Some(Settled { at, wrong });
        }

        fn run(&self) -> Replay {
            replay(&self.history, &self.config)
        }

        fn tier(&mut self, principal: &str) -> TrustTier {
            let principal = self.who(principal);
            self.run()
                .standings
                .get(&principal)
                .map_or(TrustTier::Unverified, |standing| standing.tier)
        }

        /// Confirmed, sources, contradicted.
        fn merit(&mut self, principal: &str) -> (usize, usize, usize) {
            let principal = self.who(principal);
            self.run()
                .standings
                .get(&principal)
                .map_or((0, 0, 0), |standing| {
                    let merit = standing.merit;
                    (merit.confirmed, merit.sources, merit.contradicted)
                })
        }

        /// How many statements support each fact with this key.
        fn evidence(&mut self, fact: &str) -> Vec<usize> {
            let key = self.key(fact);
            let facts = self.run().facts;
            let same = facts.iter().filter(|fact| fact.key == key);
            same.map(|fact| fact.evidence.len()).collect()
        }

        /// Confirms three facts that `principal` states, from two sources.
        fn corroborate(&mut self, principal: &str) {
            self.state(principal, &["a has 1", "b has 2", "c has 3"]);
            self.seed("wiki", &["a has 1", "b has 2"]);
            self.seed("registry", &["c has 3"]);
        }
    }

    const FACTS: [&str; 12] = [
        "a has 1", "b has 2", "c has 3", "d has 4", "e has 5", "f has 6", "g has 7", "h has 8",
        "i has 9", "j has 10", "k has 11", "l has 12",
    ];

    #[test]
    fn strangers_gain_nothing_from_each_other() {
        let mut world = World::new();
        for round in 0..3 {
            for stranger in 0..40 {
                // A different order for each of them.
                let mut facts = FACTS.to_vec();
                facts.rotate_left((stranger + round) % FACTS.len());
                world.state(&format!("stranger-{stranger}"), &facts);
            }
        }
        let replay = world.run();
        assert!(replay.standings.is_empty());
        assert!(!replay.trusted.contains(&true));
        assert!(replay.facts.iter().all(|fact| fact.evidence.is_empty()));
    }

    #[test]
    fn trusted_sources_confirm_whichever_came_first() {
        for stated_first in [true, false] {
            let mut world = World::new();
            if stated_first {
                world.state("agent", &["a has 1", "b has 2", "c has 3"]);
            }
            world.seed("wiki", &["a has 1", "b has 2"]);
            world.seed("wiki", &["a has 1"]);
            assert_eq!(world.tier("agent"), TrustTier::Unverified);
            world.seed("registry", &["c has 3"]);
            if !stated_first {
                world.state("agent", &["a has 1", "b has 2", "c has 3"]);
            }
            assert_eq!(world.merit("agent"), (3, 2, 0));
            assert_eq!(world.tier("agent"), TrustTier::Corroborated);
        }
    }

    #[test]
    fn nobody_confirms_itself() {
        let mut world = World::new();
        world.grant("agent");
        let at = world.tick();
        for fact in FACTS {
            // Seeded by an operator from what the same principal wrote.
            let (fact, source) = (world.accepted(fact), world.who("agent"));
            world.history.seeded.push(Seeded { at, fact, source });
        }
        world.state("agent", &FACTS);
        assert_eq!(world.merit("agent"), (0, 0, 0));
        // It can confirm others, but is only one source however often it does.
        world.state("puppet", &FACTS);
        world.state("agent", &FACTS);
        assert_eq!(world.merit("puppet"), (12, 1, 0));
        assert_eq!(world.tier("puppet"), TrustTier::Unverified);
    }

    #[test]
    fn earned_trust_applies_from_then_on() {
        let mut world = World::new();
        let before = world.state("agent", &["x is 1"]);
        world.corroborate("agent");
        let after = world.state("agent", &["y is 1"]);
        let replay = world.run();
        assert!(!replay.trusted[before]);
        assert!(replay.trusted[after]);
        assert_eq!(world.evidence("x is 1"), [0]);
        assert_eq!(world.evidence("y is 1"), [1]);
        // What it says now confirms others.
        world.state("newcomer", &["y is 1", "x is 1"]);
        assert_eq!(world.merit("newcomer"), (1, 1, 0));
    }

    #[test]
    fn a_grant_counts_only_while_it_lasts() {
        let mut world = World::new();
        world.state("agent", &["a has 1"]);
        world.grant("agent");
        world.state("agent", &["b has 2"]);
        world.history.grants[0].until = world.tick();
        world.state("agent", &["c has 3"]);
        assert_eq!(world.run().trusted, [false, true, false]);
        assert_eq!(world.tier("agent"), TrustTier::Unverified);
    }

    #[test]
    fn repeating_crucible_supports_and_earns_nothing() {
        let mut world = World::new();
        world.grant("trusted");
        world.seed("wiki", &["a has 1", "b has 2"]);
        world.give("trusted", "a has 1");
        world.state("trusted", &["a has 1", "b has 2"]);
        // Being given something later takes nothing away.
        world.give("trusted", "b has 2");
        assert_eq!(world.merit("trusted"), (1, 1, 0));
        assert_eq!(world.evidence("a has 1"), [0]);
        assert_eq!(world.evidence("b has 2"), [1]);
    }

    #[test]
    fn distrust_undoes_everything_that_followed_from_it() {
        let mut world = World::new();
        world.grant("bad");
        world.state("bad", &["a has 1", "b has 2"]);
        world.state("friend", &["a has 1", "b has 2", "c has 3"]);
        world.seed("wiki", &["c has 3"]);
        world.state("friend", &["z has 26"]);
        world.state("friend-of-friend", &["z has 26"]);
        assert_eq!(world.tier("friend"), TrustTier::Corroborated);
        assert_eq!(world.merit("friend-of-friend"), (1, 1, 0));

        world.distrust("bad");
        assert_eq!(world.merit("friend"), (1, 1, 0));
        assert_eq!(world.merit("friend-of-friend"), (0, 0, 0));
        assert_eq!(world.evidence("a has 1"), [0]);
        assert_eq!(world.evidence("z has 26"), [0]);
        assert!(!world.run().trusted.contains(&true));

        // Only what it had recorded until then.
        world.grant("bad");
        world.state("bad", &["a has 1"]);
        assert_eq!(world.evidence("a has 1"), [1]);
    }

    #[test]
    fn a_dispute_is_worth_nothing_until_it_is_settled() {
        for wrong in [true, false] {
            let mut world = World::new();
            world.state("early", &["x is 1"]);
            world.seed("wiki", &["x is 1"]);
            // An untrusted principal disputes nothing.
            world.state("other", &["x is 2"]);
            world.state("late", &["x is 1"]);
            assert_eq!(world.merit("late"), (1, 1, 0));

            world.seed("registry", &["x is 2"]);
            world.state("later", &["x is 1", "x is 2"]);
            world.grant("trusted");
            world.state("trusted", &["x is 2"]);
            let contradicted = usize::from(wrong);
            for (principal, before, after) in [
                (
                    "early",
                    (1, 1, 0),
                    (1 - contradicted, 1 - contradicted, contradicted),
                ),
                ("other", (0, 0, 0), (1, 2, 0)),
                ("later", (0, 0, 0), (1, 2, contradicted)),
                ("trusted", (0, 0, 0), (1, 1, 0)),
            ] {
                assert_eq!(world.merit(principal), before, "{principal}");
                let mut settled = World {
                    history: std::mem::take(&mut world.history),
                    config: world.config,
                };
                settled.settle("x is 1", wrong);
                assert_eq!(settled.merit(principal), after, "{principal}, {wrong}");
                // Back to before the settlement.
                settled.history.facts[0].settled = None;
                world.history = settled.history;
            }
        }
    }

    #[test]
    fn a_settlement_covers_what_was_seen_before_it() {
        let hour = TimeDelta::hours(1);
        let mut world = World::new();
        world.seed("wiki", &["x is 1"]);
        world.seed("registry", &["x is 2"]);
        world.settle("x is 1", true);

        world.grant("trusted");
        world.observe("trusted", &["x is 1"], hour);
        world.state("agent", &["x is 2"]);
        // Late, and still wrong. The other value is not in dispute again.
        assert_eq!(world.merit("trusted"), (0, 0, 1));
        assert_eq!(world.merit("agent"), (1, 1, 0));
        assert_eq!(world.evidence("x is 1"), [1]);

        // Seen since: it may be true again, which is a new dispute.
        world.state("trusted", &["x is 1"]);
        world.state("newcomer", &["x is 2"]);
        assert_eq!(world.evidence("x is 1"), [1, 1]);
        assert_eq!(world.merit("trusted"), (0, 0, 1));
        assert_eq!(world.merit("newcomer"), (0, 0, 0));
    }

    #[test]
    fn losing_a_tier_ends_the_grant() {
        let mut world = World::new();
        world.corroborate("agent");
        let grant = world.grant("agent");
        let newcomer = world.grant("newcomer");
        world.state("agent", &["x is 1"]);
        world.state("newcomer", &["x is 1"]);
        world.seed("registry", &["x is 2"]);
        world.settle("x is 1", true);
        let after = world.state("agent", &["y is 1"]);
        assert_eq!(world.merit("agent"), (3, 2, 1));
        assert_eq!(world.tier("agent"), TrustTier::Unverified);
        let replay = world.run();
        assert_eq!(replay.ended, [grant]);
        assert!(!replay.trusted[after]);
        // Nothing to lose, so its grant is for the operator to judge.
        assert!(!replay.ended.contains(&newcomer));

        // An operator can decide to trust it again.
        world.grant("agent");
        let again = world.state("agent", &["y is 1"]);
        let replay = world.run();
        assert!(replay.trusted[again]);
        assert_eq!(replay.ended, [grant]);
    }

    #[test]
    fn many_confirmations_outweigh_one_mistake() {
        let mut world = World::new();
        world.state("agent", &FACTS[..5]);
        world.seed("wiki", &FACTS[..5]);
        world.seed("registry", &["a has 1", "x is 2"]);
        world.state("agent", &["x is 1"]);
        world.seed("wiki", &["x is 1"]);
        world.settle("x is 1", true);
        assert_eq!(world.merit("agent"), (5, 2, 1));
        assert_eq!(world.tier("agent"), TrustTier::Corroborated);
        assert!(world.run().ended.is_empty());
    }

    #[test]
    fn the_order_it_was_read_in_does_not_matter() {
        let mut world = World::new();
        world.grant("trusted");
        world.corroborate("agent");
        for (number, fact) in FACTS.iter().enumerate() {
            world.state(["agent", "trusted", "other"][number % 3], &[fact, "x is 1"]);
        }
        world.seed("registry", &["x is 2"]);
        world.settle("x is 1", true);
        let expected = ["agent", "trusted", "other"].map(|name| world.merit(name));
        world.history.records.reverse();
        world.history.grants.reverse();
        world.history.seeded.reverse();
        assert_eq!(
            ["agent", "trusted", "other"].map(|name| world.merit(name)),
            expected
        );
    }
}
