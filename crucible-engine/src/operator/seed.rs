//! Loads seed files: episodes, facts and procedures that a person wrote. No
//! model is involved, and every fact names the episodes that support it.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, de::Error};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use super::{
    OperatorError, check_length, check_name,
    disputes::{Settlement, Verdict, supersede},
};

/// Longest accepted episode or procedure, in bytes. Below the point where text
/// search would stop indexing it.
pub const MAX_CONTENT: usize = 100_000;

/// Everything to load into one namespace.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seed {
    pub namespace: String,
    #[serde(default, rename = "entity")]
    pub entities: Vec<Entity>,
    #[serde(default, rename = "episode")]
    pub episodes: Vec<Episode>,
    #[serde(default, rename = "fact")]
    pub facts: Vec<Fact>,
    #[serde(default, rename = "procedure")]
    pub procedures: Vec<Procedure>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entity {
    pub name: String,
    #[serde(rename = "type")]
    pub entity_type: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Episode {
    /// Identifies the episode within its source.
    pub id: String,
    pub source: String,
    /// Who it came from, if that has a stable identifier.
    pub principal_id: Option<String>,
    #[serde(deserialize_with = "time")]
    pub occurred_at: DateTime<Utc>,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fact {
    pub subject: String,
    pub predicate: String,
    /// The name of another entity. Exactly one of this and `value` is needed.
    pub object: Option<String>,
    pub value: Option<String>,
    /// IDs of episodes in this file.
    pub supported_by: Vec<String>,
    /// When it became true. Defaults to the earliest supporting episode.
    #[serde(default, deserialize_with = "optional_time")]
    pub valid_from: Option<DateTime<Utc>>,
    /// The object or value this fact replaces, for the same subject and predicate.
    pub replaces: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Procedure {
    pub name: String,
    pub body: String,
}

/// Reads a TOML date and time. A time without an offset is refused, because it
/// means different moments in different places.
fn time<'de, D: Deserializer<'de>>(deserializer: D) -> Result<DateTime<Utc>, D::Error> {
    let time = toml::value::Datetime::deserialize(deserializer)?.to_string();
    DateTime::parse_from_rfc3339(&time)
        .map(|time| time.with_timezone(&Utc))
        .map_err(|_| {
            D::Error::custom(format!(
                "{time} needs a date, a time and an offset, such as 2026-11-03T09:20:00Z"
            ))
        })
}

fn optional_time<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<DateTime<Utc>>, D::Error> {
    time(deserializer).map(Some)
}

/// How many of each were new.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Loaded {
    pub entities: u64,
    pub episodes: u64,
    pub facts: u64,
    /// Links between facts and the episodes that support them.
    pub evidence: u64,
    pub replaced: u64,
    pub procedures: u64,
}

impl Fact {
    fn text(&self) -> &str {
        self.object
            .as_deref()
            .or(self.value.as_deref())
            .unwrap_or_default()
    }

    /// The fact in words, for search and display.
    fn statement(&self) -> String {
        fact_statement(&self.subject, &self.predicate, self.text())
    }
}

/// A fact in words, the same wherever it came from.
pub(crate) fn fact_statement(subject: &str, predicate: &str, object: &str) -> String {
    format!("{subject} {} {object}", predicate.replace('_', " "))
}

impl Seed {
    /// Checks everything that does not need the database.
    fn validate(&self) -> Result<(), OperatorError> {
        let invalid = |message: String| Err(OperatorError::Invalid(message));

        let mut names = HashSet::new();
        for entity in &self.entities {
            check_name("an entity name", &entity.name)?;
            check_name(
                &format!("the type of \"{}\"", entity.name),
                &entity.entity_type,
            )?;
            if !names.insert(&entity.name) {
                return invalid(format!("entity \"{}\" appears twice", entity.name));
            }
        }

        let mut episodes = HashSet::new();
        for episode in &self.episodes {
            let id = &episode.id;
            check_name("an episode ID", id)?;
            check_name(&format!("the source of episode \"{id}\""), &episode.source)?;
            if let Some(principal) = &episode.principal_id {
                check_name(&format!("the principal ID of episode \"{id}\""), principal)?;
            }
            check_length(
                &format!("the content of episode \"{id}\""),
                &episode.content,
                MAX_CONTENT,
            )?;
            // Per file rather than per source, so that facts can refer to it.
            if !episodes.insert(id.as_str()) {
                return invalid(format!("episode \"{id}\" appears twice"));
            }
        }

        for fact in &self.facts {
            let statement = fact.statement();
            if fact.object.is_some() == fact.value.is_some() {
                return invalid(format!(
                    "the fact \"{statement}\" needs either an object or a value"
                ));
            }
            check_name(&format!("the value of \"{statement}\""), fact.text())?;
            if fact.supported_by.is_empty() {
                return invalid(format!(
                    "the fact \"{statement}\" has no supporting episode"
                ));
            }
            for id in &fact.supported_by {
                if !episodes.contains(id.as_str()) {
                    return invalid(format!(
                        "the fact \"{statement}\" is supported by episode \"{id}\", \
                         which is not in the file"
                    ));
                }
            }
            if fact.replaces.as_deref() == Some(fact.text()) {
                return invalid(format!("the fact \"{statement}\" replaces itself"));
            }
        }

        let mut procedures = HashSet::new();
        for procedure in &self.procedures {
            check_name("a procedure name", &procedure.name)?;
            check_length(
                &format!("the body of procedure \"{}\"", procedure.name),
                &procedure.body,
                MAX_CONTENT,
            )?;
            if !procedures.insert(&procedure.name) {
                return invalid(format!("procedure \"{}\" appears twice", procedure.name));
            }
        }
        Ok(())
    }
}

/// Loads a whole seed file or none of it. Loading it again adds nothing.
pub async fn seed(
    connection: &mut PgConnection,
    seed: &Seed,
    operator: &str,
) -> Result<Loaded, OperatorError> {
    check_name("the operator name", operator)?;
    seed.validate()?;

    let mut loaded = Loaded::default();
    let mut transaction = connection.begin().await?;
    let pack = sqlx::query_scalar!(
        "SELECT governing_pack FROM crucible_namespaces WHERE namespace = $1",
        seed.namespace
    )
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or_else(|| {
        OperatorError::Invalid(format!("namespace \"{}\" is not declared", seed.namespace))
    })?;

    for entity in &seed.entities {
        loaded.entities += add_entity(&mut transaction, &seed.namespace, entity).await?;
    }
    let mut episodes = HashMap::new();
    for episode in &seed.episodes {
        let (id, added) = add_episode(&mut transaction, &seed.namespace, episode).await?;
        loaded.episodes += added;
        episodes.insert(episode.id.as_str(), (id, episode.occurred_at));
    }
    for fact in &seed.facts {
        add_fact(
            &mut transaction,
            &seed.namespace,
            &pack,
            fact,
            &episodes,
            &mut loaded,
            operator,
        )
        .await?;
    }
    for procedure in &seed.procedures {
        loaded.procedures +=
            add_procedure(&mut transaction, &seed.namespace, procedure, operator).await?;
    }

    transaction.commit().await?;
    Ok(loaded)
}

async fn add_entity(
    connection: &mut PgConnection,
    namespace: &str,
    entity: &Entity,
) -> Result<u64, OperatorError> {
    let added = sqlx::query!(
        "INSERT INTO crucible_entities (namespace, name, entity_type) VALUES ($1, $2, $3)
         ON CONFLICT DO NOTHING",
        namespace,
        entity.name,
        entity.entity_type,
    )
    .execute(&mut *connection)
    .await?
    .rows_affected();
    if added == 0 {
        let recorded = sqlx::query_scalar!(
            "SELECT entity_type FROM crucible_entities WHERE namespace = $1 AND name = $2",
            namespace,
            entity.name,
        )
        .fetch_one(connection)
        .await?;
        if recorded != entity.entity_type {
            return Err(OperatorError::Conflict(format!(
                "\"{}\" is recorded as type \"{recorded}\", not \"{}\"",
                entity.name, entity.entity_type
            )));
        }
    }
    Ok(added)
}

async fn add_episode(
    connection: &mut PgConnection,
    namespace: &str,
    episode: &Episode,
) -> Result<(Uuid, u64), OperatorError> {
    let hash = format!("{:x}", Sha256::digest(&episode.content));
    let added = sqlx::query!(
        "INSERT INTO crucible_episodes
             (namespace, source, source_event_id, content, content_hash, occurred_at,
              principal_id, ingestion_mode)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'user_authored_seed')
         ON CONFLICT DO NOTHING",
        namespace,
        episode.source,
        episode.id,
        episode.content,
        hash,
        episode.occurred_at,
        episode.principal_id,
    )
    .execute(&mut *connection)
    .await?
    .rows_affected();
    let recorded = sqlx::query!(
        "SELECT id, content_hash, occurred_at, principal_id FROM crucible_episodes
         WHERE namespace = $1 AND source = $2 AND source_event_id = $3
             AND ingestion_mode = 'user_authored_seed'",
        namespace,
        episode.source,
        episode.id,
    )
    .fetch_one(connection)
    .await?;
    if recorded.content_hash != hash
        || recorded.occurred_at != episode.occurred_at
        || recorded.principal_id != episode.principal_id
    {
        return Err(OperatorError::Conflict(format!(
            "episode \"{}\" from \"{}\" is already recorded with a different content, time or principal",
            episode.id, episode.source
        )));
    }
    Ok((recorded.id, added))
}

async fn entity_id(
    connection: &mut PgConnection,
    namespace: &str,
    name: &str,
) -> Result<Uuid, OperatorError> {
    sqlx::query_scalar!(
        "SELECT id FROM crucible_entities WHERE namespace = $1 AND name = $2",
        namespace,
        name,
    )
    .fetch_optional(connection)
    .await?
    .ok_or_else(|| OperatorError::Invalid(format!("entity \"{name}\" is not declared")))
}

#[allow(clippy::too_many_arguments)]
async fn add_fact(
    connection: &mut PgConnection,
    namespace: &str,
    pack: &str,
    fact: &Fact,
    episodes: &HashMap<&str, (Uuid, DateTime<Utc>)>,
    loaded: &mut Loaded,
    operator: &str,
) -> Result<(), OperatorError> {
    let statement = fact.statement();
    let known = sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM crucible_predicates WHERE pack = $1 AND predicate = $2
           ) AS "exists!""#,
        pack,
        fact.predicate,
    )
    .fetch_one(&mut *connection)
    .await?;
    if !known {
        return Err(OperatorError::Invalid(format!(
            "pack \"{pack}\" does not declare the predicate \"{}\"",
            fact.predicate
        )));
    }
    let subject = entity_id(connection, namespace, &fact.subject).await?;
    let object = match &fact.object {
        Some(name) => Some(entity_id(connection, namespace, name).await?),
        None => None,
    };
    let sources: Vec<_> = fact
        .supported_by
        .iter()
        .filter_map(|id| episodes.get(id.as_str()))
        .collect();
    let valid_from = fact
        .valid_from
        .or_else(|| sources.iter().map(|(_, at)| *at).min())
        .ok_or_else(|| OperatorError::Invalid(format!("the fact \"{statement}\" has no date")))?;

    // The same fact replaced at or after this one's date, or with all of this
    // one's evidence, is this fact's own history. Without this, loading an old
    // file again would bring it back and reopen settled disputes.
    let evidence: Vec<Uuid> = sources.iter().map(|(id, _)| *id).collect();
    let replaced = sqlx::query_scalar!(
        "SELECT f.id FROM crucible_facts f
         JOIN crucible_facts newer ON newer.id = f.superseded_by
         WHERE f.namespace = $1 AND f.subject_id = $2 AND f.predicate = $3
             AND f.object_id IS NOT DISTINCT FROM $4
             AND f.object_value IS NOT DISTINCT FROM $5
             AND (newer.valid_from >= $6 OR NOT EXISTS (
                 SELECT 1 FROM unnest($7::uuid[]) AS evidence (id)
                 WHERE NOT EXISTS (
                     SELECT 1 FROM crucible_fact_sources s
                     WHERE s.fact_id = f.id AND s.episode_id = evidence.id
                 )
             ))
         ORDER BY newer.valid_from, f.id LIMIT 1",
        namespace,
        subject,
        fact.predicate,
        object,
        fact.value,
        valid_from,
        &evidence,
    )
    .fetch_optional(&mut *connection)
    .await?;

    let id = match replaced {
        Some(id) => id,
        None => {
            let (id, added) = current_fact(
                connection, namespace, pack, fact, subject, object, &statement, valid_from,
            )
            .await?;
            loaded.facts += added;
            if let Some(old) = &fact.replaces {
                loaded.replaced += replace_fact(
                    connection, namespace, fact, subject, old, id, valid_from, operator,
                )
                .await?;
            }
            id
        }
    };

    for (episode, _) in sources {
        loaded.evidence += sqlx::query!(
            "INSERT INTO crucible_fact_sources (namespace, fact_id, episode_id)
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
            namespace,
            id,
            episode,
        )
        .execute(&mut *connection)
        .await?
        .rows_affected();
    }
    Ok(())
}

/// Finds the current identical fact or adds it.
#[allow(clippy::too_many_arguments)]
async fn current_fact(
    connection: &mut PgConnection,
    namespace: &str,
    pack: &str,
    fact: &Fact,
    subject: Uuid,
    object: Option<Uuid>,
    statement: &str,
    valid_from: DateTime<Utc>,
) -> Result<(Uuid, u64), OperatorError> {
    let added = sqlx::query!(
        "INSERT INTO crucible_facts
             (namespace, pack, subject_id, predicate, object_id, object_value, statement,
              valid_from)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT DO NOTHING",
        namespace,
        pack,
        subject,
        fact.predicate,
        object,
        fact.value,
        statement,
        valid_from,
    )
    .execute(&mut *connection)
    .await?
    .rows_affected();
    let id = sqlx::query_scalar!(
        "SELECT id FROM crucible_facts
         WHERE namespace = $1 AND subject_id = $2 AND predicate = $3
             AND object_id IS NOT DISTINCT FROM $4 AND object_value IS NOT DISTINCT FROM $5
             AND superseded_by IS NULL",
        namespace,
        subject,
        fact.predicate,
        object,
        fact.value,
    )
    .fetch_one(connection)
    .await?;
    Ok((id, added))
}

/// Marks the current fact with the old object or value as replaced by `new`.
#[allow(clippy::too_many_arguments)]
async fn replace_fact(
    connection: &mut PgConnection,
    namespace: &str,
    fact: &Fact,
    subject: Uuid,
    old: &str,
    new: Uuid,
    valid_from: DateTime<Utc>,
    operator: &str,
) -> Result<u64, OperatorError> {
    let (old_object, old_value) = if fact.object.is_some() {
        (Some(entity_id(connection, namespace, old).await?), None)
    } else {
        (None, Some(old))
    };
    let recorded = sqlx::query!(
        "SELECT id, valid_from, superseded_by FROM crucible_facts
         WHERE namespace = $1 AND subject_id = $2 AND predicate = $3
             AND object_id IS NOT DISTINCT FROM $4 AND object_value IS NOT DISTINCT FROM $5
             AND (superseded_by IS NULL OR superseded_by = $6)
         ORDER BY superseded_by NULLS LAST LIMIT 1",
        namespace,
        subject,
        fact.predicate,
        old_object,
        old_value,
        new,
    )
    .fetch_optional(&mut *connection)
    .await?
    .ok_or_else(|| {
        OperatorError::Conflict(format!(
            "\"{}\" replaces \"{old}\", which is not current",
            fact.statement()
        ))
    })?;
    if recorded.superseded_by.is_some() {
        return Ok(0);
    }
    if recorded.valid_from > valid_from {
        return Err(OperatorError::Conflict(format!(
            "\"{}\" is older than the fact it replaces",
            fact.statement()
        )));
    }
    supersede(
        connection,
        namespace,
        &Settlement {
            fact: recorded.id,
            replaced_by: new,
            verdict: Verdict::Outdated,
            reason: "Replaced by a seed file",
            operator,
        },
    )
    .await?;
    Ok(1)
}

async fn add_procedure(
    connection: &mut PgConnection,
    namespace: &str,
    procedure: &Procedure,
    operator: &str,
) -> Result<u64, OperatorError> {
    let added = sqlx::query!(
        "INSERT INTO crucible_procedures (namespace, name, body, written_by)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        namespace,
        procedure.name,
        procedure.body,
        operator,
    )
    .execute(&mut *connection)
    .await?
    .rows_affected();
    if added == 0 {
        let recorded = sqlx::query_scalar!(
            "SELECT body FROM crucible_procedures WHERE namespace = $1 AND name = $2",
            namespace,
            procedure.name,
        )
        .fetch_one(connection)
        .await?;
        if recorded != procedure.body {
            return Err(OperatorError::Conflict(format!(
                "procedure \"{}\" is already recorded with a different body",
                procedure.name
            )));
        }
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../../../config/examples/incidents-seed.toml");

    fn check(text: &str) -> Result<(), String> {
        toml::from_str::<Seed>(text)
            .map_err(|error| error.to_string())?
            .validate()
            .map_err(|error| error.to_string())
    }

    #[test]
    fn the_examples_are_valid() {
        check(EXAMPLE).expect("valid example");
        check(include_str!(
            "../../../config/examples/service-catalog-seed.toml"
        ))
        .expect("valid example");
    }

    #[test]
    fn mistakes_are_refused_and_named() {
        for (from, to, message) in [
            (
                "object = \"orders-db\"",
                "",
                "needs either an object or a value",
            ),
            (
                "object = \"orders-db\"",
                "object = \"orders-db\"\nvalue = \"x\"",
                "needs either an object or a value",
            ),
            (
                "[\"INC-101\"",
                "[\"INC-999\"",
                "episode \"INC-999\", which is not in the file",
            ),
            (
                "id = \"INC-102\"",
                "id = \"INC-101\"",
                "episode \"INC-101\" appears twice",
            ),
            (
                "occurred_at = 2026",
                "occurred_at = 2026-11-03 # 2026",
                "needs a date, a time and an offset",
            ),
            (
                "[[entity]]\n",
                "[[entity]]\nowner = \"x\"\n",
                "unknown field `owner`",
            ),
        ] {
            assert!(EXAMPLE.contains(from), "{from}");
            let error = check(&EXAMPLE.replacen(from, to, 1)).expect_err(message);
            assert!(error.contains(message), "expected {message:?} in: {error}");
        }
    }
}
