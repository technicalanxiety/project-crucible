//! Everything recorded in one namespace, as calibration needs it.

use std::collections::HashMap;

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

/// Stands for a [`Key`], which is slow to compare.
pub(super) type KeyId = usize;

/// Gives each distinct key a number.
#[derive(Debug, Default)]
pub(super) struct Keys {
    all: Vec<Key>,
    ids: HashMap<Key, KeyId>,
}

impl Keys {
    pub fn id(&mut self, key: Key) -> KeyId {
        *self.ids.entry(key).or_insert_with_key(|key| {
            self.all.push(key.clone());
            self.all.len() - 1
        })
    }

    pub fn get(&self, id: KeyId) -> &Key {
        &self.all[id]
    }
}

/// An accepted fact.
#[derive(Debug, Clone)]
pub(super) struct Fact {
    pub id: Uuid,
    pub key: KeyId,
    pub current: bool,
}

/// Something a principal recorded.
#[derive(Debug, Clone)]
pub(super) struct Record {
    pub episode: Uuid,
    pub at: DateTime<Utc>,
    pub occurred_at: DateTime<Utc>,
    pub principal: String,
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

/// A time during which a principal held a grant.
#[derive(Debug, Clone)]
pub(super) struct Grant {
    pub principal: String,
    pub from: DateTime<Utc>,
    pub until: DateTime<Utc>,
}

#[derive(Debug, Default)]
pub(super) struct History {
    pub pack: String,
    pub keys: Keys,
    pub facts: Vec<Fact>,
    pub records: Vec<Record>,
    pub grants: Vec<Grant>,
    /// When a principal was first given each fact.
    pub given: HashMap<(String, KeyId), DateTime<Utc>>,
    /// Facts and the records that support them, as calibration last left them.
    pub links: Vec<(Uuid, Uuid)>,
}

impl History {
    /// Reads a namespace. Needs a transaction that sees one moment throughout.
    pub async fn load(connection: &mut PgConnection, namespace: &str) -> Result<Self, sqlx::Error> {
        let mut history = Self {
            pack: sqlx::query_scalar!(
                "SELECT governing_pack FROM crucible_namespaces WHERE namespace = $1",
                namespace
            )
            .fetch_one(&mut *connection)
            .await?,
            ..Self::default()
        };

        let facts = sqlx::query!(
            r#"SELECT f.id, s.name AS subject, f.predicate, o.name AS "object?", f.object_value,
                      f.superseded_by
               FROM crucible_facts f
               JOIN crucible_entities s ON s.id = f.subject_id
               LEFT JOIN crucible_entities o ON o.id = f.object_id
               WHERE f.namespace = $1"#,
            namespace,
        )
        .fetch_all(&mut *connection)
        .await?;
        for fact in facts {
            let key = history.keys.id(Key {
                subject: fact.subject,
                predicate: fact.predicate,
                object: Object::new(fact.object, fact.object_value),
            });
            history.facts.push(Fact {
                id: fact.id,
                key,
                current: fact.superseded_by.is_none(),
            });
        }

        let mut statements: HashMap<Uuid, Vec<Statement>> = HashMap::new();
        let stated = sqlx::query!(
            "SELECT episode_id, subject, subject_type, predicate, object, object_type, object_value
             FROM crucible_stated_facts WHERE namespace = $1 ORDER BY id",
            namespace,
        )
        .fetch_all(&mut *connection)
        .await?;
        for fact in stated {
            let key = history.keys.id(Key {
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

        history.records = sqlx::query!(
            r#"SELECT id, ingested_at, occurred_at, principal_id AS "principal_id!", trusted,
                      processed
               FROM crucible_episodes
               WHERE namespace = $1 AND deleted_at IS NULL
                   AND ingestion_mode IN ('live_mcp_capture', 'agent_observation')"#,
            namespace,
        )
        .fetch_all(&mut *connection)
        .await?
        .into_iter()
        .map(|record| Record {
            episode: record.id,
            at: record.ingested_at,
            occurred_at: record.occurred_at,
            principal: record.principal_id,
            statements: statements.remove(&record.id).unwrap_or_default(),
            trusted: record.trusted,
            processed: record.processed,
        })
        .collect();

        history.grants = sqlx::query!(
            r#"SELECT principal_id, granted_at, least(expires_at, revoked_at) AS "until!"
               FROM crucible_trust_grants WHERE namespace = $1"#,
            namespace,
        )
        .fetch_all(&mut *connection)
        .await?
        .into_iter()
        .map(|grant| Grant {
            principal: grant.principal_id,
            from: grant.granted_at,
            until: grant.until,
        })
        .collect();

        let links = sqlx::query!(
            r#"SELECT s.fact_id, s.episode_id,
                      e.ingestion_mode IN ('live_mcp_capture', 'agent_observation') AS "recorded!"
               FROM crucible_fact_sources s
               JOIN crucible_episodes e ON e.id = s.episode_id
               WHERE s.namespace = $1 AND e.deleted_at IS NULL"#,
            namespace,
        )
        .fetch_all(&mut *connection)
        .await?;
        history.links = links
            .iter()
            .filter(|link| link.recorded)
            .map(|link| (link.fact_id, link.episode_id))
            .collect();
        let sources: Vec<_> = links
            .iter()
            .map(|link| (link.fact_id, link.episode_id))
            .collect();
        history.load_given(connection, namespace, &sources).await?;
        Ok(history)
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
            .map(|record| record.principal.clone())
            .collect();
        principals.sort_unstable();
        principals.dedup();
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
            for &key in tells.get(&row.item).into_iter().flatten() {
                self.given
                    .entry((row.principal_id.clone(), key))
                    .and_modify(|at| *at = row.at.min(*at))
                    .or_insert(row.at);
            }
        }
        Ok(())
    }
}
