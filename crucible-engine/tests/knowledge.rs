//! Tests for facts, their evidence, procedures and seeding. Run with
//! `scripts/phase0/integration-test.sh`.

mod support;

use chrono::{TimeDelta, Utc};
use crucible_engine::{
    gate::Sensitivity,
    operator::{
        OperatorError,
        seed::{Episode, Fact, Loaded, Seed, seed},
    },
};
use sqlx::{Connection, PgConnection};
use support::{app, authorize, declare_example, denied, example_seed, operator, owner};
use uuid::Uuid;

const TABLES: [&str; 6] = [
    "crucible_procedures",
    "crucible_entities",
    "crucible_facts",
    "crucible_fact_sources",
    "crucible_episodes",
    "crucible_episode_search",
];

/// Declares a namespace, loads the example into it and returns its name.
async fn loaded_namespace() -> String {
    let declaration = declare_example(Sensitivity::High).await;
    let namespace = declaration.namespaces[0].name.clone();
    seed(&mut operator().await, &example_seed(&namespace), "test")
        .await
        .expect("seed");
    namespace
}

async fn rows(connection: &mut PgConnection) -> Vec<i64> {
    let mut counts = Vec::new();
    for table in TABLES {
        let count = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&mut *connection)
            .await
            .unwrap_or_else(|error| panic!("{table}: {error}"));
        counts.push(count);
    }
    counts
}

/// Episodes, independent sources and value of each current fact about ownership.
async fn owners(connection: &mut PgConnection, namespace: &str) -> Vec<(i32, i32, String)> {
    sqlx::query_as(
        "SELECT supporting_episode_count, independent_source_count, statement
         FROM crucible_facts
         WHERE namespace = $1 AND predicate = 'owned_by' AND superseded_by IS NULL
         ORDER BY statement",
    )
    .bind(namespace)
    .fetch_all(connection)
    .await
    .expect("read facts")
}

fn episode(id: &str, source: &str, principal: Option<&str>, days: i64) -> Episode {
    Episode {
        id: id.to_owned(),
        source: source.to_owned(),
        principal_id: principal.map(str::to_owned),
        // Whole seconds, which PostgreSQL stores exactly.
        occurred_at: chrono::DateTime::from_timestamp(Utc::now().timestamp(), 0).expect("time")
            + TimeDelta::days(days),
        content: format!("content of {id}"),
    }
}

fn owned_by(owner: &str, supported_by: &[&str], replaces: Option<&str>) -> Fact {
    Fact {
        subject: "payments-api".to_owned(),
        predicate: "owned_by".to_owned(),
        object: Some(owner.to_owned()),
        value: None,
        supported_by: supported_by.iter().map(|&id| id.to_owned()).collect(),
        valid_from: None,
        replaces: replaces.map(str::to_owned),
    }
}

/// The example's entities with other episodes and facts.
fn history(namespace: &str, episodes: Vec<Episode>, facts: Vec<Fact>) -> Seed {
    Seed {
        episodes,
        facts,
        procedures: Vec::new(),
        ..example_seed(namespace)
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn each_depth_shows_its_own_tables_and_only_in_its_namespace() {
    let namespace = loaded_namespace().await;
    let empty = declare_example(Sensitivity::Low).await.namespaces[0]
        .name
        .clone();
    let mut app = app().await;

    // In the order of TABLES.
    for (namespace, depth, expected) in [
        (namespace.as_str(), "procedural", [1, 0, 0, 0, 0, 0]),
        (&namespace, "semantic", [1, 4, 3, 0, 0, 0]),
        (&namespace, "episodic", [1, 4, 3, 4, 3, 3]),
        (&namespace, "", [0; 6]),
        (&namespace, "everything", [0; 6]),
        (&empty, "episodic", [0; 6]),
        ("", "episodic", [0; 6]),
    ] {
        let mut transaction = app.begin().await.expect("begin");
        authorize(&mut transaction, namespace, depth).await;
        assert_eq!(rows(&mut transaction).await, expected, "{depth:?}");
        transaction.rollback().await.expect("rollback");
    }
    // With nothing authorized, before and after the settings have been used.
    assert_eq!(rows(&mut app).await, [0; 6]);
    let mut fresh = support::app().await;
    assert_eq!(rows(&mut fresh).await, [0; 6]);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn loading_the_same_file_again_adds_nothing() {
    let namespace = declare_example(Sensitivity::High).await.namespaces[0]
        .name
        .clone();
    let mut operator = operator().await;
    let example = example_seed(&namespace);

    let first = seed(&mut operator, &example, "ana").await.expect("seed");
    assert_eq!(
        first,
        Loaded {
            entities: 4,
            episodes: 3,
            facts: 3,
            evidence: 4,
            replaced: 0,
            procedures: 1
        }
    );
    let second = seed(&mut operator, &example, "ben")
        .await
        .expect("seed again");
    assert_eq!(second, Loaded::default());
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn support_counts_independent_sources_once() {
    let namespace = declare_example(Sensitivity::High).await.namespaces[0]
        .name
        .clone();
    let mut operator = operator().await;
    let support = "payments-api owned by payments-team".to_owned();

    // Each file adds one episode in support of the same fact.
    for (episode, episodes, independent) in [
        (episode("1", "tracker", Some("ana"), 0), 1, 1),
        // The same principal again, even through another source.
        (episode("2", "wiki", Some("ana"), 1), 2, 1),
        (episode("3", "tracker", Some("ben"), 2), 3, 2),
        // No principal: the source stands in for one.
        (episode("4", "export", None, 3), 4, 3),
        (episode("5", "export", None, 4), 5, 3),
        // A principal named like a source is still a different kind of thing.
        (episode("6", "tracker", Some("export"), 5), 6, 4),
    ] {
        let id = episode.id.clone();
        let file = history(
            &namespace,
            vec![episode],
            vec![owned_by("payments-team", &[&id], None)],
        );
        seed(&mut operator, &file, "ana").await.expect("seed");
        assert_eq!(
            owners(&mut operator, &namespace).await,
            [(episodes, independent, support.clone())],
            "after episode {id}"
        );
    }

    // Deleting evidence takes it away again, and in the end the fact with it.
    let mut owner = owner().await;
    let delete = |principal: &'static str| {
        sqlx::query(
            "UPDATE crucible_episodes SET deleted_at = now()
             WHERE namespace = $1 AND coalesce(principal_id, 'none') LIKE $2",
        )
        .bind(namespace.clone())
        .bind(principal)
    };
    delete("ana").execute(&mut owner).await.expect("delete");
    assert_eq!(
        owners(&mut operator, &namespace).await,
        [(4, 3, support.clone())]
    );
    delete("%").execute(&mut owner).await.expect("delete");
    assert_eq!(owners(&mut operator, &namespace).await, [(0, 0, support)]);

    let mut app = app().await;
    let mut transaction = app.begin().await.expect("begin");
    authorize(&mut transaction, &namespace, "semantic").await;
    assert_eq!(owners(&mut transaction, &namespace).await, []);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn replaced_facts_stay_replaced_when_old_files_are_loaded_again() {
    let namespace = declare_example(Sensitivity::High).await.namespaces[0]
        .name
        .clone();
    let mut operator = operator().await;
    let file = |id: &str, days, owner: &str, replaces| {
        history(
            &namespace,
            vec![episode(id, "tracker", Some("ana"), days)],
            vec![owned_by(owner, &[id], replaces)],
        )
    };
    // The owner changes and then changes back.
    let files = [
        file("1", 0, "platform-team", None),
        file("2", 1, "payments-team", Some("platform-team")),
        file("3", 2, "platform-team", Some("payments-team")),
    ];
    for (index, file) in files.iter().enumerate() {
        let loaded = seed(&mut operator, file, "ana").await.expect("seed");
        assert_eq!((loaded.facts, loaded.replaced), (1, u64::from(index > 0)));
    }
    let current = [(1, 1, "payments-api owned by platform-team".to_owned())];
    assert_eq!(owners(&mut operator, &namespace).await, current);

    for file in &files {
        let loaded = seed(&mut operator, file, "ana").await.expect("seed again");
        assert_eq!(loaded, Loaded::default());
    }
    assert_eq!(owners(&mut operator, &namespace).await, current);

    // Nothing current to replace, or replacing something newer.
    for (bad, message) in [
        (
            file("4", 3, "payments-team", Some("orders-db")),
            "which is not current",
        ),
        (
            file("5", -9, "orders-db", Some("platform-team")),
            "is older than the fact it replaces",
        ),
    ] {
        let error = seed(&mut operator, &bad, "ana").await.expect_err(message);
        assert!(
            error.to_string().contains(message),
            "expected {message:?} in: {error}"
        );
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn a_file_that_disagrees_with_what_is_recorded_is_refused_as_a_whole() {
    let namespace = loaded_namespace().await;
    let mut operator = operator().await;

    type Change = fn(&mut Seed);
    let changes: [(&str, Change); 5] = [
        ("already recorded with a different content", |file| {
            file.episodes[2].content.push('!');
        }),
        ("is recorded as type \"team\", not \"service\"", |file| {
            file.entities[3].entity_type = "service".to_owned();
        }),
        ("already recorded with a different body", |file| {
            file.procedures[0].body.push('!');
        }),
        ("does not declare the predicate \"likes\"", |file| {
            file.facts[2].predicate = "likes".to_owned();
        }),
        ("entity \"nobody\" is not declared", |file| {
            file.facts[2].subject = "nobody".to_owned();
        }),
    ];
    for (message, change) in changes {
        let mut file = example_seed(&namespace);
        change(&mut file);
        file.entities.insert(
            0,
            crucible_engine::operator::seed::Entity {
                name: "extra".to_owned(),
                entity_type: "service".to_owned(),
            },
        );
        let error = seed(&mut operator, &file, "ana").await.expect_err(message);
        assert!(
            error.to_string().contains(message),
            "expected {message:?} in: {error}"
        );
        let extra: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM crucible_entities WHERE namespace = $1 AND name = 'extra'",
        )
        .bind(&namespace)
        .fetch_one(&mut operator)
        .await
        .expect("count");
        assert_eq!(extra, 0, "{message}");
    }

    let undeclared = example_seed("no-such-namespace");
    let error = seed(&mut operator, &undeclared, "ana")
        .await
        .expect_err("undeclared");
    assert!(matches!(error, OperatorError::Invalid(_)), "{error}");
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn nothing_can_link_to_another_namespace() {
    let (here, there) = (loaded_namespace().await, loaded_namespace().await);
    // The owner, so that only the constraints are in the way.
    let mut owner = owner().await;
    let id = |table: &'static str, namespace: &str| {
        sqlx::query_scalar::<_, Uuid>(match table {
            "entity" => "SELECT id FROM crucible_entities WHERE namespace = $1 LIMIT 1",
            "fact" => "SELECT id FROM crucible_facts WHERE namespace = $1 LIMIT 1",
            _ => "SELECT id FROM crucible_episodes WHERE namespace = $1 LIMIT 1",
        })
        .bind(namespace.to_owned())
    };
    let local_entity = id("entity", &here).fetch_one(&mut owner).await.expect("id");
    let entity = id("entity", &there)
        .fetch_one(&mut owner)
        .await
        .expect("id");
    let local_fact = id("fact", &here).fetch_one(&mut owner).await.expect("id");
    let fact = id("fact", &there).fetch_one(&mut owner).await.expect("id");
    let local_episode = id("episode", &here)
        .fetch_one(&mut owner)
        .await
        .expect("id");
    let episode = id("episode", &there)
        .fetch_one(&mut owner)
        .await
        .expect("id");
    let insert = |subject: Uuid, object: Uuid| {
        format!(
            "INSERT INTO crucible_facts
                 (namespace, pack, subject_id, predicate, object_id, statement, valid_from)
             SELECT '{here}', governing_pack, '{subject}', 'depends_on', '{object}', 's', now()
             FROM crucible_namespaces WHERE namespace = '{here}'"
        )
    };

    for statement in [
        insert(entity, local_entity),
        insert(local_entity, entity),
        format!("UPDATE crucible_facts SET superseded_by = '{fact}' WHERE id = '{local_fact}'"),
        format!(
            "INSERT INTO crucible_fact_sources (namespace, fact_id, episode_id) VALUES ('{here}', '{local_fact}', '{episode}')"
        ),
        format!(
            "INSERT INTO crucible_fact_sources (namespace, fact_id, episode_id) VALUES ('{here}', '{fact}', '{local_episode}')"
        ),
        // A predicate from a pack that does not govern the namespace.
        format!(
            "UPDATE crucible_facts SET pack = (SELECT governing_pack FROM crucible_namespaces WHERE namespace = '{there}') WHERE id = '{local_fact}'"
        ),
    ] {
        let error = sqlx::raw_sql(&statement)
            .execute(&mut owner)
            .await
            .expect_err(&statement);
        let code = error
            .as_database_error()
            .and_then(|error| error.code().map(|c| c.into_owned()));
        assert_eq!(code.as_deref(), Some("23503"), "{statement}: {error}");
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn roles_can_only_do_their_own_work() {
    let namespace = loaded_namespace().await;
    let mut operator = operator().await;
    for statement in [
        "SELECT content FROM crucible_episodes",
        "SELECT search FROM crucible_episode_search",
        "UPDATE crucible_episodes SET deleted_at = now()",
        "UPDATE crucible_facts SET supporting_episode_count = 100",
        "UPDATE crucible_facts SET statement = 'changed'",
        "DELETE FROM crucible_fact_sources",
        "UPDATE crucible_procedures SET body = 'changed'",
        "SELECT crucible_recount_support(gen_random_uuid())",
        // Seeding must not pass for something an agent observed.
        &format!(
            "INSERT INTO crucible_episodes
                 (namespace, source, content, content_hash, occurred_at, principal_id, ingestion_mode)
             VALUES ('{namespace}', 's', 'c', 'h', now(), 'p', 'agent_observation')"
        ),
    ] {
        assert!(denied(&mut operator, statement).await, "{statement}");
    }

    let mut app = app().await;
    for table in TABLES {
        for statement in [
            format!("INSERT INTO {table} (namespace) VALUES ('{namespace}')"),
            format!("UPDATE {table} SET namespace = 'x'"),
            format!("DELETE FROM {table}"),
        ] {
            assert!(denied(&mut app, &statement).await, "{statement}");
        }
    }
    assert!(
        denied(
            &mut app,
            "SELECT crucible_recount_support(gen_random_uuid())"
        )
        .await
    );
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn search_data_follows_its_episode() {
    let namespace = loaded_namespace().await;
    let mut owner = owner().await;
    let mut found = async |change: &str, word: &str| -> i64 {
        sqlx::query(change)
            .bind(&namespace)
            .execute(&mut owner)
            .await
            .expect(change);
        sqlx::query_scalar(
            "SELECT count(*) FROM crucible_episode_search
             WHERE namespace = $1 AND search @@ plainto_tsquery('english', $2)",
        )
        .bind(&namespace)
        .bind(word)
        .fetch_one(&mut owner)
        .await
        .expect("search")
    };
    let nothing = "SELECT $1";
    assert_eq!(found(nothing, "Northwind").await, 1);

    let rewrite = "UPDATE crucible_episodes SET content = 'Southwind'
                   WHERE namespace = $1 AND source_event_id = 'INC-101'";
    assert_eq!(found(rewrite, "Northwind").await, 0);
    assert_eq!(found(nothing, "Southwind").await, 1);

    let delete = "UPDATE crucible_episodes SET deleted_at = now()
                  WHERE namespace = $1 AND source_event_id = 'INC-101'";
    assert_eq!(found(delete, "Southwind").await, 0);
    let restore = "UPDATE crucible_episodes SET deleted_at = NULL
                   WHERE namespace = $1 AND source_event_id = 'INC-101'";
    assert_eq!(found(restore, "Southwind").await, 1);
}
