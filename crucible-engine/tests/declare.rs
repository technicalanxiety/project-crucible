//! Tests for declarations and the operator role. Run with
//! `scripts/phase0/integration-test.sh`.

mod support;

use crucible_engine::operator::{
    OperatorError,
    declare::{Declaration, declare},
};
use sqlx::{Executor, PgConnection};
use support::{app, declare_namespace, declare_pack, denied, operator, owner, unique};

/// The shipped example under names no other test uses.
fn example() -> Declaration {
    let mut declaration: Declaration =
        toml::from_str(include_str!("../../config/examples/incident-response.toml"))
            .expect("valid example");
    declaration.pack.name = unique("pack");
    for namespace in &mut declaration.namespaces {
        namespace.name = unique("namespace");
    }
    declaration
}

async fn count_namespaces(connection: &mut PgConnection, pack: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM crucible_namespaces WHERE governing_pack = $1")
        .bind(pack)
        .fetch_one(connection)
        .await
        .expect("count")
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn applying_a_file_twice_changes_nothing() {
    let mut operator = operator().await;
    let declaration = example();

    let added = declare(&mut operator, &declaration, "ana")
        .await
        .expect("declare");
    assert_eq!(added.len(), 7, "{added:?}");
    // Someone else repeating it does not take over the declaration.
    let added = declare(&mut operator, &declaration, "ben")
        .await
        .expect("repeat");
    assert_eq!(added, Vec::<String>::new());

    let declared_by: Vec<String> =
        sqlx::query_scalar("SELECT declared_by FROM crucible_namespaces WHERE governing_pack = $1")
            .bind(&declaration.pack.name)
            .fetch_all(&mut operator)
            .await
            .expect("read");
    assert_eq!(declared_by, ["ana", "ana"]);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn a_changed_declaration_is_refused_as_a_whole() {
    let mut operator = operator().await;
    let original = example();
    let pack = &original.pack.name;
    declare(&mut operator, &original, "ana")
        .await
        .expect("declare");

    type Change = fn(&mut Declaration);
    let changes: [(&str, Change); 6] = [
        (
            "sensitivity is \"low\", but the file says \"medium\"",
            |file| {
                file.namespaces[1].sensitivity = crucible_engine::gate::Sensitivity::Medium;
            },
        ),
        (
            "episodic floor is \"0.8\", but the file says \"0.9\"",
            |file| {
                file.namespaces[1].floors.episodic.minimum = 0.9;
            },
        ),
        ("reasons is", |file| {
            file.namespaces[1].floors.episodic.reason = "changed".to_owned();
        }),
        (
            "single_valued is \"true\", but the file says \"false\"",
            |file| {
                file.predicates[1].single_valued = false;
            },
        ),
        (
            "minimum_trust_tier is \"corroborated\", but the file says \"unverified\"",
            |file| {
                file.role_classes[1].minimum_trust_tier =
                    crucible_engine::gate::TrustTier::Unverified;
            },
        ),
        ("description is", |file| {
            file.pack.description = "changed".to_owned()
        }),
    ];
    for (message, change) in changes {
        let mut changed = original.clone();
        // Listed first, so it is added before the conflict is found.
        let mut extra = original.namespaces[0].clone();
        extra.name = unique("namespace");
        change(&mut changed);
        changed.namespaces.insert(0, extra);

        let error = declare(&mut operator, &changed, "ana")
            .await
            .expect_err(message);
        assert!(matches!(error, OperatorError::Conflict(_)), "{error}");
        assert!(
            error.to_string().contains(message),
            "expected {message:?} in: {error}"
        );
        assert_eq!(count_namespaces(&mut operator, pack).await, 2);
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn a_namespace_cannot_move_to_another_pack() {
    let mut operator = operator().await;
    let first = example();
    declare(&mut operator, &first, "ana")
        .await
        .expect("declare");

    let mut second = first.clone();
    second.pack.name = unique("pack");
    let error = declare(&mut operator, &second, "ana")
        .await
        .expect_err("conflict");
    assert!(error.to_string().contains("pack is"), "{error}");
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_operator_can_declare_but_not_change_or_escalate() {
    let mut owner = owner().await;
    let pack = declare_pack(&mut owner).await;
    declare_namespace(&mut owner, &pack, "high", [0.8, 0.6, 0.4]).await;
    let mut operator = operator().await;

    for statement in [
        "UPDATE crucible_namespaces SET sensitivity_class = 'low'",
        "DELETE FROM crucible_namespaces",
        "UPDATE crucible_role_classes SET default_min_trust_tier = 'unverified'",
        "UPDATE crucible_predicates SET single_valued = false",
        "UPDATE crucible_principal_trust SET trust_tier = 'established'",
        "INSERT INTO crucible_principal_trust (principal_id, namespace, trust_tier, confirmed_facts,
             independent_sources, contradicted_facts, evidence)
         VALUES ('p', 'n', 'established', 9, 9, 0, '{}')",
        "INSERT INTO crucible_predicate_packs (pack, description, created_at)
         VALUES ('backdated', 'd', '2000-01-01')",
        "SELECT content FROM crucible_episodes",
        "CREATE TABLE crucible_extra (id int)",
        "ALTER TABLE crucible_namespaces DISABLE ROW LEVEL SECURITY",
        "SET ROLE crucible_owner",
    ] {
        assert!(denied(&mut operator, statement).await, "{statement}");
    }

    let powers: (bool, bool, bool) = sqlx::query_as(
        "SELECT rolsuper, rolbypassrls, rolcreaterole FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&mut operator)
    .await
    .expect("role");
    assert_eq!(powers, (false, false, false));
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_engine_cannot_declare() {
    let mut app = app().await;
    let error = declare(&mut app, &example(), "engine")
        .await
        .expect_err("refused");
    assert!(error.to_string().contains("permission denied"), "{error}");

    app.execute("SELECT * FROM crucible_predicates")
        .await
        .expect("read predicates");
    assert!(
        denied(
            &mut app,
            "INSERT INTO crucible_predicates VALUES ('p', 'p', 'd', true, 'e')"
        )
        .await
    );
    assert!(denied(&mut app, "SET ROLE crucible_operator").await);
}
