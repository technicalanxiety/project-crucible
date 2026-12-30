//! Everything recorded in one namespace, as calibration needs it.

use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
};

use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

/// A fact as stated. Two are the same fact only if all of it matches exactly.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Key {
    pub subject: String,
    pub predicate: String,
    pub object: Object,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Object {
    Entity(String),
    Value(String),
}

impl Object {
    fn new(entity: Option<String>, value: Option<String>) -> Self {
        // The database guarantees exactly one.
        entity.map_or_else(|| Self::Value(value.unwrap_or_default()), Self::Entity)
    }

    pub fn text(&self) -> &str {
        match self {
            Self::Entity(text) | Self::Value(text) => text,
        }
    }
}

/// Where evidence comes from. Sources with the same principal are one source.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Source {
    Principal(String),
    System(String),
}

impl Source {
    pub fn name(&self) -> &str {
        match self {
            Self::Principal(name) | Self::System(name) => name,
        }
    }
}

/// Stands for a [`Key`], which is slow to compare.
pub(super) type KeyId = usize;
/// Stands for a [`Source`].
pub(super) type SourceId = usize;

/// Gives each distinct value a number.
#[derive(Debug)]
pub(super) struct Numbered<T> {
    all: Vec<T>,
    ids: HashMap<T, usize>,
}

impl<T> Default for Numbered<T> {
    fn default() -> Self {
        Self {
            all: Vec::new(),
            ids: HashMap::new(),
        }
    }
}

impl<T: Clone + Eq + Hash> Numbered<T> {
    pub fn id(&mut self, value: T) -> usize {
        *self.ids.entry(value).or_insert_with_key(|value| {
            self.all.push(value.clone());
            self.all.len() - 1
        })
    }

    pub fn get(&self, id: usize) -> &T {
        &self.all[id]
    }
}

/// An accepted fact.
#[derive(Debug, Clone)]
pub(super) struct Fact {
    pub id: Uuid,
    pub key: KeyId,
    /// When it was superseded, if it was.
    pub settled: Option<Settled>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Settled {
    pub at: DateTime<Utc>,
    /// It was never true, rather than having changed since.
    pub wrong: bool,
}

/// Something a principal recorded.
#[derive(Debug, Clone)]
pub(super) struct Record {
    pub episode: Uuid,
    pub at: DateTime<Utc>,
    pub occurred_at: DateTime<Utc>,
    pub principal: SourceId,
    pub principal_type: String,
    pub statements: Vec<Statement>,
    /// As calibration last left them.
    pub trusted: bool,
    pub processed: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Statement {
    pub key: KeyId,
    pub subject_type: String,
    pub object_type: Option<String>,
}

/// Evidence for a fact that an operator seeded.
#[derive(Debug, Clone)]
pub(super) struct Seeded {
    pub at: DateTime<Utc>,
    /// Its position in [`History::facts`].
    pub fact: usize,
    pub source: SourceId,
}

/// A time during which a principal held a grant.
#[derive(Debug, Clone)]
pub(super) struct Grant {
    pub id: Uuid,
    pub principal: SourceId,
    pub from: DateTime<Utc>,
    pub until: DateTime<Utc>,
}

#[derive(Debug, Default)]
pub(super) struct History {
    /// The moment it was read.
    pub now: DateTime<Utc>,
    pub pack: String,
    pub keys: Numbered<Key>,
    pub sources: Numbered<Source>,
    /// Predicates that allow a subject only one value.
    pub single_valued: HashSet<String>,
    pub facts: Vec<Fact>,
    pub records: Vec<Record>,
    pub seeded: Vec<Seeded>,
    pub grants: Vec<Grant>,
    /// Everything a principal recorded until then is void.
    pub distrusted: HashMap<SourceId, DateTime<Utc>>,
    /// When a principal was first given each fact.
    pub given: HashMap<(SourceId, KeyId), DateTime<Utc>>,
    /// Facts and the records that support them, as calibration last left them.
    pub links: Vec<(Uuid, Uuid)>,
}

impl History {
    /// Reads a namespace. Needs a transaction that sees one moment throughout.
    pub async fn load(connection: &mut PgConnection, namespace: &str) -> Result<Self, sqlx::Error> {
        let declared = sqlx::query!(
            r#"SELECT governing_pack, now() AS "now!",
                      ARRAY(SELECT predicate FROM crucible_predicates p
                            WHERE p.pack = n.governing_pack AND single_valued)
                          AS "single_valued!"
               FROM crucible_namespaces n WHERE namespace = $1"#,
            namespace
        )
        .fetch_one(&mut *connection)
        .await?;
        let mut history = Self {
            now: declared.now,
            pack: declared.governing_pack,
            single_valued: declared.single_valued.into_iter().collect(),
            ..Self::default()
        };
        history.load_facts(connection, namespace).await?;
        history.load_records(connection, namespace).await?;
        history.load_trust(connection, namespace).await?;
        let sources = history.load_sources(connection, namespace).await?;
        history.load_given(connection, namespace, &sources).await?;
        Ok(history)
    }

    async fn load_facts(
        &mut self,
        connection: &mut PgConnection,
        namespace: &str,
    ) -> Result<(), sqlx::Error> {
        let facts = sqlx::query!(
            r#"SELECT f.id, s.name AS subject, f.predicate, o.name AS "object?", f.object_value,
                      d.settled_at AS "settled_at?", d.verdict AS "verdict?"
               FROM crucible_facts f
               JOIN crucible_entities s ON s.id = f.subject_id
               LEFT JOIN crucible_entities o ON o.id = f.object_id
               LEFT JOIN crucible_settlements d ON d.fact_id = f.id
               WHERE f.namespace = $1"#,
            namespace,
        )
        .fetch_all(connection)
        .await?;
        for fact in facts {
            let key = self.keys.id(Key {
                subject: fact.subject,
                predicate: fact.predicate,
                object: Object::new(fact.object, fact.object_value),
            });
            self.facts.push(Fact {
                id: fact.id,
                key,
                settled: fact.settled_at.map(|at| Settled {
                    at,
                    wrong: fact.verdict.as_deref() == Some("wrong"),
                }),
            });
        }
        Ok(())
    }

    async fn load_records(
        &mut self,
        connection: &mut PgConnection,
        namespace: &str,
    ) -> Result<(), sqlx::Error> {
        let mut statements: HashMap<Uuid, Vec<Statement>> = HashMap::new();
        let stated = sqlx::query!(
            "SELECT episode_id, subject, subject_type, predicate, object, object_type, object_value
             FROM crucible_stated_facts WHERE namespace = $1 ORDER BY id",
            namespace,
        )
        .fetch_all(&mut *connection)
        .await?;
        for fact in stated {
            let key = self.keys.id(Key {
                subject: fact.subject,
                predicate: fact.predicate,
                object: Object::new(fact.object, fact.object_value),
            });
            statements
                .entry(fact.episode_id)
                .or_default()
                .push(Statement {
                    key,
                    subject_type: fact.subject_type,
                    object_type: fact.object_type,
                });
        }

        let records = sqlx::query!(
            r#"SELECT id, ingested_at, occurred_at, principal_id AS "principal_id!",
                      principal_type AS "principal_type!", trusted, processed
               FROM crucible_episodes
               WHERE namespace = $1 AND deleted_at IS NULL
                   AND ingestion_mode IN ('live_mcp_capture', 'agent_observation')"#,
            namespace,
        )
        .fetch_all(connection)
        .await?;
        for record in records {
            self.records.push(Record {
                episode: record.id,
                at: record.ingested_at,
                occurred_at: record.occurred_at,
                principal: self.sources.id(Source::Principal(record.principal_id)),
                principal_type: record.principal_type,
                statements: statements.remove(&record.id).unwrap_or_default(),
                trusted: record.trusted,
                processed: record.processed,
            });
        }
        Ok(())
    }

    /// Reads what operators granted and withdrew.
    async fn load_trust(
        &mut self,
        connection: &mut PgConnection,
        namespace: &str,
    ) -> Result<(), sqlx::Error> {
        let grants = sqlx::query!(
            r#"SELECT id, principal_id, granted_at, least(expires_at, revoked_at) AS "until!"
               FROM crucible_trust_grants WHERE namespace = $1"#,
            namespace,
        )
        .fetch_all(&mut *connection)
        .await?;
        for grant in grants {
            self.grants.push(Grant {
                id: grant.id,
                principal: self.sources.id(Source::Principal(grant.principal_id)),
                from: grant.granted_at,
                until: grant.until,
            });
        }
        let distrusts = sqlx::query!(
            r#"SELECT principal_id, max(distrusted_at) AS "at!"
               FROM crucible_distrusts WHERE namespace = $1 GROUP BY principal_id"#,
            namespace,
        )
        .fetch_all(connection)
        .await?;
        for distrust in distrusts {
            let principal = self.sources.id(Source::Principal(distrust.principal_id));
            self.distrusted.insert(principal, distrust.at);
        }
        Ok(())
    }

    /// Reads what supports the accepted facts. Returns every link between a
    /// fact and an episode.
    async fn load_sources(
        &mut self,
        connection: &mut PgConnection,
        namespace: &str,
    ) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
        let links = sqlx::query!(
            r#"SELECT s.fact_id, s.episode_id, s.created_at, e.principal_id, e.source,
                      e.ingestion_mode IN ('live_mcp_capture', 'agent_observation') AS "recorded!"
               FROM crucible_fact_sources s
               JOIN crucible_episodes e ON e.id = s.episode_id
               WHERE s.namespace = $1 AND e.deleted_at IS NULL"#,
            namespace,
        )
        .fetch_all(connection)
        .await?;
        let positions: HashMap<Uuid, usize> = self
            .facts
            .iter()
            .enumerate()
            .map(|(position, fact)| (fact.id, position))
            .collect();
        let mut all = Vec::with_capacity(links.len());
        for link in links {
            all.push((link.fact_id, link.episode_id));
            if link.recorded {
                self.links.push((link.fact_id, link.episode_id));
            } else if let Some(&fact) = positions.get(&link.fact_id) {
                let source = link
                    .principal_id
                    .map_or(Source::System(link.source), Source::Principal);
                self.seeded.push(Seeded {
                    at: link.created_at,
                    fact,
                    source: self.sources.id(source),
                });
            }
        }
        Ok(all)
    }

    /// Works out from the audit log which facts each principal was given,
    /// directly or in an episode.
    async fn load_given(
        &mut self,
        connection: &mut PgConnection,
        namespace: &str,
        sources: &[(Uuid, Uuid)],
    ) -> Result<(), sqlx::Error> {
        // What each fact or episode tells whoever is given it.
        let mut tells: HashMap<Uuid, Vec<KeyId>> = HashMap::new();
        for fact in &self.facts {
            tells.entry(fact.id).or_default().push(fact.key);
        }
        for (fact, episode) in sources {
            if let Some(keys) = tells.get(fact).cloned() {
                tells.entry(*episode).or_default().extend(keys);
            }
        }
        for record in &self.records {
            tells
                .entry(record.episode)
                .or_default()
                .extend(record.statements.iter().map(|statement| statement.key));
        }

        let mut principals: Vec<String> = self
            .records
            .iter()
            .map(|record| record.principal)
            .collect::<HashSet<_>>()
            .into_iter()
            .map(|id| self.sources.get(id).name().to_owned())
            .collect();
        principals.sort_unstable();
        let given = sqlx::query!(
            r#"SELECT a.principal_id, (item ->> 'id')::uuid AS "item!", min(a.occurred_at) AS "at!"
               FROM crucible_audit_log a CROSS JOIN LATERAL jsonb_array_elements(a.items) AS item
               WHERE a.principal_id = ANY($2) AND a.namespace = $1 AND a.action = 'read'
               GROUP BY 1, 2"#,
            namespace,
            &principals,
        )
        .fetch_all(connection)
        .await?;
        for row in given {
            let principal = self.sources.id(Source::Principal(row.principal_id));
            for &key in tells.get(&row.item).into_iter().flatten() {
                self.given
                    .entry((principal, key))
                    .and_modify(|at| *at = row.at.min(*at))
                    .or_insert(row.at);
            }
        }
        Ok(())
    }
}
