//! Tests for the registry tables. Run with `scripts/phase0/integration-test.sh`.

mod support;

use sqlx::{Executor, PgConnection};
use support::{app, declare_namespace, declare_pack, owner, unique};

const REASONS: &str = r#"{"sensitivity_reason": "r", "confidence_reasons": {"episodic": "r", "semantic": "r", "procedural": "r"}}"#;

/// Runs a statement and returns the constraint or error that refused it.
async fn refusal(connection: &mut PgConnection, statement: &str) -> String {
    let error = connection
        .execute(statement)
        .await
        .expect_err(&format!("should be refused: {statement}"));
    let error = error.as_database_error().expect("database error");
    error
        .constraint()
        .map_or_else(|| error.message().to_owned(), str::to_owned)
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn invalid_namespaces_are_refused() {
    let mut owner = owner().await;
    let pack = declare_pack(&mut owner).await;
    let no_reason = REASONS.replace("sensitivity_reason", "other");
    let empty_reason = REASONS.replace(r#""semantic": "r""#, r#""semantic": """#);

    // Sensitivity, floors (episodic, semantic, procedural), pack, record, constraint.
    let cases = [
        (
            "secret",
            "0.8, 0.6, 0.4",
            pack.as_str(),
            REASONS,
            "sensitivity_class_check",
        ),
        (
            "high",
            "0.6, 0.8, 0.4",
            &pack,
            REASONS,
            "confidence_floors_ordered",
        ),
        (
            "high",
            "0.8, 0.4, 0.6",
            &pack,
            REASONS,
            "confidence_floors_ordered",
        ),
        (
            "high",
            "1.1, 0.6, 0.4",
            &pack,
            REASONS,
            "confidence_floors_ordered",
        ),
        (
            "high",
            "0.8, 0.6, -0.1",
            &pack,
            REASONS,
            "confidence_floors_ordered",
        ),
        (
            "high",
            "'NaN', 0.6, 0.4",
            &pack,
            REASONS,
            "confidence_floors_ordered",
        ),
        (
            "high",
            "0.8, 0.6, 0.4",
            "no-such-pack",
            REASONS,
            "governing_pack_fkey",
        ),
        (
            "high",
            "0.8, 0.6, 0.4",
            &pack,
            "{}",
            "declaration_gives_reasons",
        ),
        (
            "high",
            "0.8, 0.6, 0.4",
            &pack,
            &no_reason,
            "declaration_gives_reasons",
        ),
        (
            "high",
            "0.8, 0.6, 0.4",
            &pack,
            &empty_reason,
            "declaration_gives_reasons",
        ),
    ];
    for (sensitivity, floors, pack, record, constraint) in cases {
        let refused = refusal(
            &mut owner,
            &format!(
                "INSERT INTO crucible_namespaces (namespace, sensitivity_class,
                     min_confidence_episodic, min_confidence_semantic, min_confidence_procedural,
                     governing_pack, declared_by, declaration_artifact)
                 VALUES ('{}', '{sensitivity}', {floors}, '{pack}', 'test', '{record}')",
                unique("namespace")
            ),
        )
        .await;
        assert!(refused.contains(constraint), "{refused}, not {constraint}");
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn invalid_role_classes_are_refused() {
    let mut owner = owner().await;
    let pack = declare_pack(&mut owner).await;

    for (tier, record, constraint) in [
        (
            "trusted",
            r#"{"authority": "a"}"#,
            "default_min_trust_tier_check",
        ),
        ("corroborated", "{}", "declaration_gives_authority"),
    ] {
        let refused = refusal(
            &mut owner,
            &format!(
                "INSERT INTO crucible_role_classes
                     (pack, role_class, default_min_trust_tier, declared_by, declaration_artifact)
                 VALUES ('{pack}', 'reviewer', '{tier}', 'test', '{record}')"
            ),
        )
        .await;
        assert!(refused.contains(constraint), "{refused}, not {constraint}");
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn two_packs_can_define_the_same_role_class() {
    let mut owner = owner().await;

    for _ in 0..2 {
        let pack = declare_pack(&mut owner).await;
        let insert = format!(
            r#"INSERT INTO crucible_role_classes (pack, role_class, declared_by, declaration_artifact)
               VALUES ('{pack}', 'reviewer', 'test', '{{"authority": "a"}}')"#
        );
        owner.execute(insert.as_str()).await.expect("first");
        assert_eq!(
            refusal(&mut owner, &insert).await,
            "crucible_role_classes_pkey"
        );
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn invalid_trust_records_are_refused_and_new_ones_start_unverified() {
    let mut owner = owner().await;

    for (columns, values, constraint) in [
        ("principal_type", "'robot'", "principal_type_check"),
        (
            "principal_type, trust_tier",
            "'agent', 'trusted'",
            "trust_tier_check",
        ),
        (
            "principal_type, corroboration_count",
            "'agent', -1",
            "corroboration_count_check",
        ),
        (
            "principal_type, contradiction_count",
            "'agent', -1",
            "contradiction_count_check",
        ),
    ] {
        let refused = refusal(
            &mut owner,
            &format!(
                "INSERT INTO crucible_principal_trust (principal_id, {columns})
                 VALUES ('{}', {values})",
                unique("principal")
            ),
        )
        .await;
        assert!(refused.contains(constraint), "{refused}, not {constraint}");
    }

    let tier: String = sqlx::query_scalar(
        "INSERT INTO crucible_principal_trust (principal_id, principal_type)
         VALUES ($1, 'agent') RETURNING trust_tier",
    )
    .bind(unique("principal"))
    .fetch_one(&mut owner)
    .await
    .expect("insert principal");
    assert_eq!(tier, "unverified");
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_engine_role_can_read_but_not_change_registries() {
    let mut owner = owner().await;
    let pack = declare_pack(&mut owner).await;
    declare_namespace(&mut owner, &pack, "low", [0.8, 0.6, 0.4]).await;

    let mut app = app().await;
    for table in [
        "crucible_predicate_packs",
        "crucible_namespaces",
        "crucible_role_classes",
        "crucible_principal_trust",
    ] {
        app.execute(format!("SELECT * FROM {table}").as_str())
            .await
            .unwrap_or_else(|error| panic!("{table} should be readable: {error}"));

        for privilege in ["INSERT", "UPDATE", "DELETE", "TRUNCATE"] {
            let allowed: bool = sqlx::query_scalar("SELECT has_table_privilege($1, $2)")
                .bind(table)
                .bind(privilege)
                .fetch_one(&mut app)
                .await
                .expect("query privilege");
            assert!(!allowed, "{table} should not allow {privilege}");
        }
        let refused = refusal(&mut app, &format!("DELETE FROM {table}")).await;
        assert!(refused.contains("permission denied"), "{refused}");
    }
}
