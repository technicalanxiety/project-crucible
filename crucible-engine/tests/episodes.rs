//! Tests for episodes and their row-level security. Run with
//! `scripts/phase0/integration-test.sh`.

mod support;

use sqlx::{Connection, Executor, PgConnection, Postgres, Transaction};
use support::{add_episode, app, declare_namespace, declare_pack, owner, visible_episodes};
use uuid::Uuid;

async fn namespace(owner: &mut PgConnection) -> String {
    let pack = declare_pack(owner).await;
    declare_namespace(owner, &pack, "low", [0.8, 0.6, 0.4]).await
}

/// Limits a transaction the way the engine does after a gate decision.
async fn authorize(transaction: &mut Transaction<'_, Postgres>, namespace: &str, depth: &str) {
    sqlx::query(
        "SELECT set_config('crucible.authorized_namespace', $1, true),
                set_config('crucible.authorized_depth', $2, true)",
    )
    .bind(namespace)
    .bind(depth)
    .execute(&mut **transaction)
    .await
    .expect("authorize");
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn only_the_authorized_namespace_is_visible_and_only_at_episodic_depth() {
    let mut owner = owner().await;
    let first = namespace(&mut owner).await;
    let second = namespace(&mut owner).await;
    let mut expected = vec![
        add_episode(&mut owner, &first).await,
        add_episode(&mut owner, &first).await,
    ];
    expected.sort();
    add_episode(&mut owner, &second).await;
    let none = Vec::<Uuid>::new();

    let mut app = app().await;
    assert_eq!(visible_episodes(&mut app).await, none, "nothing authorized");

    for (namespace, depth, visible) in [
        (first.as_str(), "episodic", &expected),
        (&first, "semantic", &none),
        (&first, "procedural", &none),
        (&first, "", &none),
        ("undeclared", "episodic", &none),
        ("", "episodic", &none),
    ] {
        let mut transaction = app.begin().await.expect("begin");
        authorize(&mut transaction, namespace, depth).await;
        assert_eq!(
            &visible_episodes(&mut transaction).await,
            visible,
            "{namespace:?} at {depth:?}"
        );
        transaction.commit().await.expect("commit");

        assert_eq!(
            visible_episodes(&mut app).await,
            none,
            "authorization must end with its transaction"
        );
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn deleted_episodes_are_hidden() {
    let mut owner = owner().await;
    let namespace = namespace(&mut owner).await;
    let kept = add_episode(&mut owner, &namespace).await;
    let deleted = add_episode(&mut owner, &namespace).await;
    sqlx::query("UPDATE crucible_episodes SET deleted_at = now() WHERE id = $1")
        .bind(deleted)
        .execute(&mut owner)
        .await
        .expect("delete episode");

    let mut app = app().await;
    let mut transaction = app.begin().await.expect("begin");
    authorize(&mut transaction, &namespace, "episodic").await;
    assert_eq!(visible_episodes(&mut transaction).await, vec![kept]);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_engine_role_cannot_change_episodes() {
    let mut app = app().await;
    for privilege in ["INSERT", "UPDATE", "DELETE", "TRUNCATE"] {
        let allowed: bool =
            sqlx::query_scalar("SELECT has_table_privilege('crucible_episodes', $1)")
                .bind(privilege)
                .fetch_one(&mut app)
                .await
                .expect("query privilege");
        assert!(!allowed, "{privilege}");
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn modes_that_know_the_caller_require_a_principal() {
    let mut owner = owner().await;
    let namespace = namespace(&mut owner).await;

    for (mode, principal, accepted) in [
        ("user_authored_seed", "NULL", true),
        ("vendor_import", "NULL", true),
        ("live_mcp_capture", "NULL", false),
        ("agent_observation", "NULL", false),
        ("live_mcp_capture", "'someone', 'human'", true),
        ("agent_observation", "'agent-1', 'agent'", true),
        ("agent_observation", "'agent-1', 'robot'", false),
        ("agent_observation", "'agent-1', NULL", false),
        ("agent_observation", "'', 'agent'", false),
        ("llm_reconstruction", "'agent-1', 'agent'", false),
    ] {
        let principal = if principal == "NULL" {
            "NULL, NULL"
        } else {
            principal
        };
        let result = owner
            .execute(
                format!(
                    "INSERT INTO crucible_episodes (namespace, source, content, content_hash,
                         occurred_at, ingestion_mode, principal_id, principal_type)
                     VALUES ('{namespace}', 'test', 'c', 'h', now(), '{mode}', {principal})"
                )
                .as_str(),
            )
            .await;
        assert_eq!(result.is_ok(), accepted, "{mode} with {principal}");
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn duplicate_events_are_refused_only_within_a_namespace() {
    let mut owner = owner().await;
    let first = namespace(&mut owner).await;
    let second = namespace(&mut owner).await;

    for (namespace, accepted) in [(&first, true), (&second, true), (&first, false)] {
        let result = owner
            .execute(
                format!(
                    "INSERT INTO crucible_episodes (namespace, source, source_event_id, content,
                         content_hash, occurred_at, ingestion_mode)
                     VALUES ('{namespace}', 'chat', 'event-1', 'c', 'h', now(), 'vendor_import')"
                )
                .as_str(),
            )
            .await;
        assert_eq!(result.is_ok(), accepted, "{namespace}");
    }
}
