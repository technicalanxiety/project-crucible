//! Writes what a replay found, changing only what differs.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{
    Changes,
    history::{History, Object},
    replay::{Evidenced, FactId, Replay},
};
use crate::{gate::TrustTier, operator::seed::fact_statement};

pub(super) async fn apply(
    connection: &mut PgConnection,
    namespace: &str,
    history: &History,
    replay: &Replay,
) -> Result<Changes, sqlx::Error> {
    let mut changes = Changes::default();

    let new: Vec<&Evidenced> = replay.facts[history.facts.len()..]
        .iter()
        .filter(|fact| !fact.evidence.is_empty())
        .collect();
    let added = add_facts(connection, namespace, history, &new).await?;
    changes.facts_accepted = new.len();
    // None for a fact that nobody trusted supports, which is not recorded.
    let mut added = added.into_iter();
    let ids: Vec<Option<Uuid>> = replay
        .facts
        .iter()
        .enumerate()
        .map(|(position, fact)| match history.facts.get(position) {
            Some(recorded) => Some(recorded.id),
            None if fact.evidence.is_empty() => None,
            None => added.next(),
        })
        .collect();

    let wanted: HashSet<(Uuid, Uuid)> = replay
        .facts
        .iter()
        .zip(&ids)
        .filter_map(|(fact, id)| Some((fact, (*id)?)))
        .flat_map(|(fact, id)| {
            fact.evidence
                .iter()
                .map(move |evidence| (id, evidence.record(history).episode))
        })
        .collect();
    let recorded: HashSet<(Uuid, Uuid)> = history.links.iter().copied().collect();
    let mut missing: Vec<_> = wanted.difference(&recorded).copied().collect();
    let mut extra: Vec<_> = recorded.difference(&wanted).copied().collect();
    missing.sort_unstable();
    extra.sort_unstable();
    changes.evidence_added = missing.len();
    changes.evidence_removed = extra.len();
    if !missing.is_empty() {
        let (facts, episodes): (Vec<_>, Vec<_>) = missing.into_iter().unzip();
        sqlx::query!(
            "INSERT INTO crucible_fact_sources (namespace, fact_id, episode_id)
             SELECT $1, fact_id, episode_id FROM unnest($2::uuid[], $3::uuid[])
                 AS link (fact_id, episode_id)",
            namespace,
            &facts,
            &episodes,
        )
        .execute(&mut *connection)
        .await?;
    }
    if !extra.is_empty() {
        let (facts, episodes): (Vec<_>, Vec<_>) = extra.into_iter().unzip();
        sqlx::query!(
            "DELETE FROM crucible_fact_sources s
             USING unnest($1::uuid[], $2::uuid[]) AS link (fact_id, episode_id)
             WHERE s.fact_id = link.fact_id AND s.episode_id = link.episode_id",
            &facts,
            &episodes,
        )
        .execute(&mut *connection)
        .await?;
    }

    for trusted in [true, false] {
        let changed: Vec<Uuid> = history
            .records
            .iter()
            .zip(&replay.trusted)
            .filter(|(record, now)| record.trusted != **now && **now == trusted)
            .map(|(record, _)| record.episode)
            .collect();
        if !changed.is_empty() {
            sqlx::query!(
                "UPDATE crucible_episodes SET trusted = $2 WHERE id = ANY($1)",
                &changed,
                trusted,
            )
            .execute(&mut *connection)
            .await?;
        }
    }
    let waiting: Vec<Uuid> = history
        .records
        .iter()
        .filter(|record| !record.processed)
        .map(|record| record.episode)
        .collect();
    changes.records = waiting.len();
    if !waiting.is_empty() {
        sqlx::query!(
            "UPDATE crucible_episodes SET processed = true WHERE id = ANY($1)",
            &waiting,
        )
        .execute(&mut *connection)
        .await?;
    }
    changes.tiers_changed = record_trust(connection, namespace, history, replay, &ids).await?;
    Ok(changes)
}

/// How many facts of each kind the ledger names as evidence.
const EVIDENCE: usize = 100;

/// A row of the trust ledger.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    tier: String,
    confirmed: i32,
    sources: i32,
    contradicted: i32,
    first_confirmed_at: Option<DateTime<Utc>>,
    evidence: Value,
}

/// Brings the ledger up to date and ends the grants of those who lost a tier.
/// Returns how many tiers changed.
async fn record_trust(
    connection: &mut PgConnection,
    namespace: &str,
    history: &History,
    replay: &Replay,
    ids: &[Option<Uuid>],
) -> Result<usize, sqlx::Error> {
    let recorded: BTreeMap<String, Row> = sqlx::query!(
        "SELECT principal_id, trust_tier, confirmed_facts, independent_sources,
                contradicted_facts, first_confirmed_at, evidence
         FROM crucible_principal_trust WHERE namespace = $1",
        namespace,
    )
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|row| {
        let recorded = Row {
            tier: row.trust_tier,
            confirmed: row.confirmed_facts,
            sources: row.independent_sources,
            contradicted: row.contradicted_facts,
            first_confirmed_at: row.first_confirmed_at,
            evidence: row.evidence,
        };
        (row.principal_id, recorded)
    })
    .collect();

    let evidence = |facts: &[(DateTime<Utc>, FactId)]| {
        let mut facts: Vec<_> = facts
            .iter()
            .filter_map(|&(at, fact)| Some((at, ids[fact]?)))
            .collect();
        // The ID settles the order of facts confirmed at the same moment.
        facts.sort_unstable();
        facts.truncate(EVIDENCE);
        facts.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
    };
    // Sorted by name, and whoever is no longer in the replay has nothing left.
    let nothing = Row {
        tier: TrustTier::Unverified.as_str().to_owned(),
        confirmed: 0,
        sources: 0,
        contradicted: 0,
        first_confirmed_at: None,
        evidence: json!({"confirmed": [], "contradicted": []}),
    };
    let mut wanted: BTreeMap<&str, (Option<&str>, Row)> = recorded
        .keys()
        .map(|principal| (principal.as_str(), (None, nothing.clone())))
        .collect();
    for (&principal, standing) in &replay.standings {
        let row = Row {
            tier: standing.tier.as_str().to_owned(),
            confirmed: count(standing.merit.confirmed),
            sources: count(standing.merit.sources),
            contradicted: count(standing.merit.contradicted),
            first_confirmed_at: standing.merit.first_confirmed_at,
            evidence: json!({
                "confirmed": evidence(&standing.confirmed),
                "contradicted": evidence(&standing.contradicted),
            }),
        };
        let name = history.sources.get(principal).name();
        wanted.insert(name, (Some(&standing.principal_type), row));
    }

    let mut tiers_changed = 0;
    for (principal, (principal_type, row)) in wanted {
        let before = recorded.get(principal);
        if before == Some(&row) {
            continue;
        }
        if let Some(principal_type) = principal_type {
            sqlx::query!(
                "INSERT INTO crucible_principals (principal_id, principal_type) VALUES ($1, $2)
                 ON CONFLICT DO NOTHING",
                principal,
                principal_type,
            )
            .execute(&mut *connection)
            .await?;
        }
        sqlx::query!(
            "INSERT INTO crucible_principal_trust
                 (principal_id, namespace, trust_tier, confirmed_facts, independent_sources,
                  contradicted_facts, first_confirmed_at, evidence)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (principal_id, namespace) DO UPDATE
             SET trust_tier = $3, confirmed_facts = $4, independent_sources = $5,
                 contradicted_facts = $6, first_confirmed_at = $7, evidence = $8,
                 calculated_at = now()",
            principal,
            namespace,
            row.tier,
            row.confirmed,
            row.sources,
            row.contradicted,
            row.first_confirmed_at,
            row.evidence,
        )
        .execute(&mut *connection)
        .await?;
        let previous = before.map_or(nothing.tier.as_str(), |before| before.tier.as_str());
        if previous != row.tier {
            sqlx::query!(
                "INSERT INTO crucible_trust_changes
                     (principal_id, namespace, previous_tier, new_tier, confirmed_facts,
                      independent_sources, contradicted_facts, evidence)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                principal,
                namespace,
                previous,
                row.tier,
                row.confirmed,
                row.sources,
                row.contradicted,
                row.evidence,
            )
            .execute(&mut *connection)
            .await?;
            tiers_changed += 1;
        }
    }

    if !replay.ended.is_empty() {
        sqlx::query!(
            "UPDATE crucible_trust_grants
             SET revoked_by = 'calibration',
                 revoke_reason = 'Stated something settled as wrong, and lost a trust tier'
             WHERE id = ANY($1) AND revoked_at IS NULL",
            &replay.ended,
        )
        .execute(connection)
        .await?;
    }
    Ok(tiers_changed)
}

fn count(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// Adds facts and returns their IDs. Also adds any entity they name that is
/// not known yet. An entity that is known keeps its type.
async fn add_facts(
    connection: &mut PgConnection,
    namespace: &str,
    history: &History,
    new: &[&Evidenced],
) -> Result<Vec<Uuid>, sqlx::Error> {
    if new.is_empty() {
        return Ok(Vec::new());
    }
    // Sorted, and the first mention decides the type.
    let mut entities: BTreeMap<&str, &str> = BTreeMap::new();
    let mut ids = Vec::new();
    let mut subjects = Vec::new();
    let mut predicates = Vec::new();
    let mut objects = Vec::new();
    let mut values = Vec::new();
    let mut statements = Vec::new();
    let mut valid_from = Vec::new();
    for Evidenced { key, evidence } in new {
        let fact = history.keys.get(*key);
        let first = evidence[0].statement(history);
        entities.entry(&fact.subject).or_insert(&first.subject_type);
        let (object, value) = match &fact.object {
            Object::Entity(name) => {
                if let Some(object_type) = &first.object_type {
                    entities.entry(name).or_insert(object_type);
                }
                (Some(name.clone()), None)
            }
            Object::Value(value) => (None, Some(value.clone())),
        };
        ids.push(Uuid::new_v4());
        subjects.push(fact.subject.clone());
        predicates.push(fact.predicate.clone());
        objects.push(object);
        values.push(value);
        statements.push(fact_statement(
            &fact.subject,
            &fact.predicate,
            fact.object.text(),
        ));
        valid_from.extend(
            evidence
                .iter()
                .map(|evidence| evidence.record(history).occurred_at)
                .min(),
        );
    }

    let (names, types): (Vec<String>, Vec<String>) = entities
        .into_iter()
        .map(|(name, entity_type)| (name.to_owned(), entity_type.to_owned()))
        .unzip();
    sqlx::query!(
        "INSERT INTO crucible_entities (namespace, name, entity_type)
         SELECT $1, name, entity_type FROM unnest($2::text[], $3::text[])
             AS entity (name, entity_type)
         ON CONFLICT DO NOTHING",
        namespace,
        &names,
        &types,
    )
    .execute(&mut *connection)
    .await?;
    let added = sqlx::query!(
        "INSERT INTO crucible_facts
             (id, namespace, pack, subject_id, predicate, object_id, object_value, statement,
              valid_from)
         SELECT f.id, $1, $2, s.id, f.predicate, o.id, f.value, f.statement, f.valid_from
         FROM unnest($3::uuid[], $4::text[], $5::text[], $6::text[], $7::text[], $8::text[],
                     $9::timestamptz[])
             AS f (id, subject, predicate, object, value, statement, valid_from)
         JOIN crucible_entities s ON s.namespace = $1 AND s.name = f.subject
         LEFT JOIN crucible_entities o ON o.namespace = $1 AND o.name = f.object",
        namespace,
        history.pack,
        &ids,
        &subjects,
        &predicates,
        &objects as &[Option<String>],
        &values as &[Option<String>],
        &statements,
        &valid_from,
    )
    .execute(connection)
    .await?
    .rows_affected();
    debug_assert_eq!(added, new.len() as u64);
    Ok(ids)
}
