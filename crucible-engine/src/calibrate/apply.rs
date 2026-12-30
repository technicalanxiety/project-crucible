//! Writes what a replay found, changing only what differs.

use std::collections::{BTreeMap, HashMap, HashSet};

use sqlx::PgConnection;
use uuid::Uuid;

use super::{
    Changes,
    history::{History, KeyId, Object},
    replay::{Evidence, Replay},
};
use crate::operator::seed::fact_statement;

pub(super) async fn apply(
    connection: &mut PgConnection,
    namespace: &str,
    history: &History,
    replay: &Replay,
) -> Result<Changes, sqlx::Error> {
    let mut changes = Changes::default();

    let mut facts: HashMap<KeyId, Uuid> = history
        .facts
        .iter()
        .filter(|fact| fact.current)
        .map(|fact| (fact.key, fact.id))
        .collect();
    let mut new: Vec<(KeyId, &Vec<Evidence>)> = replay
        .support
        .iter()
        .filter(|(key, _)| !facts.contains_key(key))
        .map(|(&key, evidence)| (key, evidence))
        .collect();
    new.sort_unstable_by_key(|(key, _)| *key);
    facts.extend(add_facts(connection, namespace, history, &new).await?);
    changes.facts_accepted = new.len();

    let wanted: HashSet<(Uuid, Uuid)> = replay
        .support
        .iter()
        .flat_map(|(key, evidence)| {
            let fact = facts[key];
            evidence
                .iter()
                .map(move |evidence| (fact, evidence.record(history).episode))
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
    Ok(changes)
}

/// Adds facts, and any entity they name that is not known yet. An entity that
/// is known keeps its type.
async fn add_facts(
    connection: &mut PgConnection,
    namespace: &str,
    history: &History,
    new: &[(KeyId, &Vec<Evidence>)],
) -> Result<Vec<(KeyId, Uuid)>, sqlx::Error> {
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
    for (key, evidence) in new {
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
    Ok(new.iter().map(|(key, _)| *key).zip(ids).collect())
}
