//! Finds memory that matches a query, using PostgreSQL full-text search.
//!
//! Row-level security already limits these queries. They name the namespace
//! anyway, so that a mistake in one of the two is not enough to leak anything.
//!
//! PostgreSQL cannot use a text-search index here: it does not trust the match
//! operator to run before row-level security. It reads the whole namespace
//! instead. docs/phase-2-plan.md records the cost and the alternative.
//!
//! Each query therefore does as little as possible for each match: it converts
//! the search text once, in a subquery, and fetches names and text only for the
//! best matches.

use chrono::{DateTime, Utc};

use super::{
    package::{Candidate, Candidates, Content, Item, Support},
    ranking::RankingConfig,
};
use crate::gate::{AuthorizedRead, Depth};

pub(super) async fn search(
    access: &mut AuthorizedRead,
    namespace: &str,
    query: &str,
    config: &RankingConfig,
) -> Result<Candidates, sqlx::Error> {
    // One more than needed shows whether anything was left out.
    let limit = i64::from(config.candidates_per_kind) + 1;
    let characters = i32::try_from(config.max_item_characters).unwrap_or(i32::MAX);
    let query = any_word(access, query).await?;

    let mut candidates = Candidates::default();
    let mut add = |mut found: Vec<Candidate>| {
        if found.len() > usize::from(config.candidates_per_kind) {
            found.truncate(usize::from(config.candidates_per_kind));
            candidates.more = true;
        }
        candidates.found.append(&mut found);
    };

    add(procedures(access, namespace, &query, limit, characters).await?);
    if access.depth() >= Depth::Semantic {
        add(facts(access, namespace, &query, limit, config).await?);
    }
    if access.depth() >= Depth::Episodic {
        add(episodes(access, namespace, &query, limit, characters).await?);
    }
    Ok(candidates)
}

/// Turns a question into a search for any of its words. Requiring every word,
/// as PostgreSQL does by default, would find almost nothing for a sentence.
async fn any_word(access: &mut AuthorizedRead, query: &str) -> Result<String, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT replace(plainto_tsquery('english', $1)::text, '&', '|') AS "query!""#,
        query
    )
    .fetch_one(access.connection())
    .await
}

async fn procedures(
    access: &mut AuthorizedRead,
    namespace: &str,
    query: &str,
    limit: i64,
    characters: i32,
) -> Result<Vec<Candidate>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"WITH best AS MATERIALIZED (
               SELECT id, ts_rank(search, (SELECT $2::text::tsquery))::float8 AS score
               FROM crucible_procedures
               WHERE namespace = $1 AND search @@ (SELECT $2::text::tsquery)
               ORDER BY score DESC, created_at DESC, id
               LIMIT $3
           )
           SELECT id, name, created_at, left(body, $4) AS "text!",
                  length(body) > $4 AS "shortened!", best.score AS "score!"
           FROM best JOIN crucible_procedures USING (id)
           ORDER BY best.score DESC, created_at DESC, id"#,
        namespace,
        query,
        limit,
        characters,
    )
    .fetch_all(access.connection())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Candidate {
            score: row.score,
            time: row.created_at,
            item: Item {
                id: row.id,
                depth: Depth::Procedural,
                content: Content::Procedure {
                    name: row.name,
                    text: row.text,
                    shortened: row.shortened,
                },
            },
        })
        .collect())
}

async fn facts(
    access: &mut AuthorizedRead,
    namespace: &str,
    query: &str,
    limit: i64,
    config: &RankingConfig,
) -> Result<Vec<Candidate>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"WITH best AS MATERIALIZED (
               SELECT id, subject_id, predicate, object_id, object_value, statement, valid_from,
                      supporting_episode_count, independent_source_count, last_supported_at, pack,
                      ts_rank(search, (SELECT $2::text::tsquery))::float8 AS text_match
               FROM crucible_facts
               WHERE namespace = $1 AND superseded_by IS NULL
                   AND search @@ (SELECT $2::text::tsquery)
               ORDER BY text_match DESC, independent_source_count DESC, valid_from DESC, id
               LIMIT $3
           )
           SELECT best.id, best.statement, best.predicate, best.valid_from,
                  best.supporting_episode_count, best.independent_source_count,
                  best.last_supported_at,
                  best.text_match AS "text_match!",
                  subject.name AS subject,
                  coalesce(object.name, best.object_value) AS "object!",
                  (predicate.single_valued AND EXISTS (
                      SELECT 1 FROM crucible_facts other
                      WHERE other.namespace = $1 AND other.superseded_by IS NULL
                          AND other.subject_id = best.subject_id
                          AND other.predicate = best.predicate
                          AND other.id <> best.id
                  )) AS "contradicted!"
           FROM best
           JOIN crucible_predicates predicate
               ON predicate.pack = best.pack AND predicate.predicate = best.predicate
           JOIN crucible_entities subject
               ON subject.namespace = $1 AND subject.id = best.subject_id
           LEFT JOIN crucible_entities object
               ON object.namespace = $1 AND object.id = best.object_id
           ORDER BY best.text_match DESC, best.independent_source_count DESC,
                    best.valid_from DESC, best.id"#,
        namespace,
        query,
        limit,
    )
    .fetch_all(access.connection())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Candidate {
            score: config.fact_score(
                row.text_match,
                row.independent_source_count,
                row.contradicted,
            ),
            time: row.valid_from,
            item: Item {
                id: row.id,
                depth: Depth::Semantic,
                content: Content::Fact {
                    text: row.statement,
                    subject: row.subject,
                    predicate: row.predicate,
                    object: row.object,
                    valid_from: row.valid_from,
                    support: Support {
                        episodes: row.supporting_episode_count,
                        independent_sources: row.independent_source_count,
                        newest: row.last_supported_at,
                        contradicted: row.contradicted,
                    },
                },
            },
        })
        .collect())
}

async fn episodes(
    access: &mut AuthorizedRead,
    namespace: &str,
    query: &str,
    limit: i64,
    characters: i32,
) -> Result<Vec<Candidate>, sqlx::Error> {
    struct Row {
        id: uuid::Uuid,
        source: String,
        occurred_at: DateTime<Utc>,
        text: String,
        shortened: bool,
        score: f64,
    }
    let rows = sqlx::query_as!(
        Row,
        r#"WITH best AS MATERIALIZED (
               SELECT id, ts_rank(search, (SELECT $2::text::tsquery))::float8 AS score
               FROM crucible_episodes
               WHERE namespace = $1 AND deleted_at IS NULL
                   AND search @@ (SELECT $2::text::tsquery)
               ORDER BY score DESC, occurred_at DESC, id
               LIMIT $3
           )
           SELECT id, source, occurred_at, left(content, $4) AS "text!",
                  length(content) > $4 AS "shortened!", best.score AS "score!"
           FROM best JOIN crucible_episodes USING (id)
           ORDER BY best.score DESC, occurred_at DESC, id"#,
        namespace,
        query,
        limit,
        characters,
    )
    .fetch_all(access.connection())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Candidate {
            score: row.score,
            time: row.occurred_at,
            item: Item {
                id: row.id,
                depth: Depth::Episodic,
                content: Content::Episode {
                    source: row.source,
                    occurred_at: row.occurred_at,
                    text: row.text,
                    shortened: row.shortened,
                },
            },
        })
        .collect())
}
