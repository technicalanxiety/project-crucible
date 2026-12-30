//! Helpers for the tests that need PostgreSQL.

// Each test file uses a different part of this module.
#![allow(dead_code)]

pub mod calibrate;
pub mod gate;
pub mod mcp;
pub mod think;

use std::{
    env, process,
    sync::atomic::{AtomicU32, Ordering},
};

use crucible_engine::{
    gate::{PrincipalType, Sensitivity},
    operator::{
        declare::{Declaration, declare},
        grants::{self, NewGrant},
        seed::Seed,
    },
};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

pub fn url(variable: &str) -> String {
    env::var(variable)
        .unwrap_or_else(|_| panic!("{variable} is not set; run scripts/phase0/integration-test.sh"))
}

async fn connect(variable: &str) -> PgConnection {
    PgConnection::connect(&url(variable))
        .await
        .unwrap_or_else(|error| panic!("could not connect with {variable}: {error}"))
}

/// Connects as the schema owner, which row-level security does not limit.
pub async fn owner() -> PgConnection {
    connect("DATABASE_URL").await
}

/// Connects as the engine's restricted role.
pub async fn app() -> PgConnection {
    connect("CRUCIBLE_APP_DATABASE_URL").await
}

/// Connects as the operator's restricted role.
pub async fn operator() -> PgConnection {
    connect("CRUCIBLE_OPERATOR_DATABASE_URL").await
}

/// Connects as calibration's restricted role.
pub async fn calibrator() -> PgConnection {
    connect("CRUCIBLE_CALIBRATOR_DATABASE_URL").await
}

/// Runs a statement and returns whether PostgreSQL refused it for lack of
/// permission. Panics if it fails for another reason.
pub async fn denied(connection: &mut PgConnection, statement: &str) -> bool {
    match sqlx::raw_sql(statement).execute(connection).await {
        Ok(_) => false,
        Err(error) => {
            let code = error
                .as_database_error()
                .and_then(|error| error.code().map(|code| code.into_owned()));
            assert_eq!(code.as_deref(), Some("42501"), "{statement}: {error}");
            true
        }
    }
}

/// A name no other test uses, so tests can share one database.
pub fn unique(prefix: &str) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{number}", process::id())
}

/// Declares a pack and returns its name.
pub async fn declare_pack(owner: &mut PgConnection) -> String {
    let pack = unique("pack");
    sqlx::query("INSERT INTO crucible_predicate_packs (pack, description) VALUES ($1, 'test')")
        .bind(&pack)
        .execute(owner)
        .await
        .expect("declare pack");
    pack
}

/// Declares a namespace with floors ordered episodic, semantic, procedural.
pub async fn declare_namespace(
    owner: &mut PgConnection,
    pack: &str,
    sensitivity: &str,
    floors: [f64; 3],
) -> String {
    let namespace = unique("namespace");
    sqlx::query(
        r#"INSERT INTO crucible_namespaces (
               namespace, sensitivity_class, min_confidence_episodic,
               min_confidence_semantic, min_confidence_procedural,
               governing_pack, declared_by, declaration_artifact)
           VALUES ($1, $2, $3, $4, $5, $6, 'test', '{
               "sensitivity_reason": "test",
               "confidence_reasons": {"episodic": "t", "semantic": "t", "procedural": "t"}
           }')"#,
    )
    .bind(&namespace)
    .bind(sensitivity)
    .bind(floors[0])
    .bind(floors[1])
    .bind(floors[2])
    .bind(pack)
    .execute(owner)
    .await
    .expect("declare namespace");
    namespace
}

/// Adds an episode as the owner and returns its ID.
pub async fn add_episode(owner: &mut PgConnection, namespace: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO crucible_episodes
             (namespace, source, content, content_hash, occurred_at, ingestion_mode)
         VALUES ($1, 'test', 'test episode content', 'hash', now(), 'user_authored_seed')
         RETURNING id",
    )
    .bind(namespace)
    .fetch_one(owner)
    .await
    .expect("add episode")
}

/// Returns the IDs of every episode the connection can see, in order.
pub async fn visible_episodes(connection: &mut PgConnection) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT id FROM crucible_episodes ORDER BY id")
        .fetch_all(connection)
        .await
        .expect("read episodes")
}

/// Adds a role class to a pack and returns its name.
pub async fn declare_role(owner: &mut PgConnection, pack: &str, minimum_tier: &str) -> String {
    let role = unique("role");
    sqlx::query(
        r#"INSERT INTO crucible_role_classes
               (pack, role_class, default_min_trust_tier, declared_by, declaration_artifact)
           VALUES ($1, $2, $3, 'test', '{"authority": "test"}')"#,
    )
    .bind(pack)
    .bind(&role)
    .bind(minimum_tier)
    .execute(owner)
    .await
    .expect("declare role class");
    role
}

/// Records an agent in the trust ledger and returns its ID.
///
/// Calibrating a namespace that holds records replaces this with what the
/// principal really earned.
pub async fn record_agent(owner: &mut PgConnection, namespace: &str, tier: &str) -> String {
    let principal = unique("agent");
    sqlx::query(
        "INSERT INTO crucible_principals (principal_id, principal_type) VALUES ($1, 'agent')",
    )
    .bind(&principal)
    .execute(&mut *owner)
    .await
    .expect("record principal");
    set_earned(owner, &principal, namespace, tier).await;
    principal
}

/// Sets what a known principal has earned in a namespace.
pub async fn set_earned(owner: &mut PgConnection, principal: &str, namespace: &str, tier: &str) {
    sqlx::query(
        "INSERT INTO crucible_principal_trust
             (principal_id, namespace, trust_tier, confirmed_facts, independent_sources,
              contradicted_facts, evidence)
         VALUES ($1, $2, $3, 0, 0, 0, '{}')",
    )
    .bind(principal)
    .bind(namespace)
    .bind(tier)
    .execute(owner)
    .await
    .expect("set tier");
}

/// Grants a principal trust in a namespace, as an operator would.
pub async fn grant_trust(principal: &str, namespace: &str) {
    let new = NewGrant {
        principal_id: principal.to_owned(),
        principal_type: PrincipalType::Agent,
        namespace: namespace.to_owned(),
        days: 30,
        reason: "test".to_owned(),
    };
    grants::grant(&mut operator().await, &gate::config(), &new, "test")
        .await
        .expect("grant");
}

/// A namespace with the example predicates, declared as an operator would.
pub async fn declare_example(sensitivity: Sensitivity) -> Declaration {
    let mut declaration: Declaration = toml::from_str(include_str!(
        "../../../config/examples/incident-response.toml"
    ))
    .expect("valid example");
    declaration.pack.name = unique("pack");
    declaration.namespaces.truncate(1);
    declaration.namespaces[0].name = unique("namespace");
    declaration.namespaces[0].sensitivity = sensitivity;
    declare(&mut operator().await, &declaration, "test")
        .await
        .expect("declare");
    declaration
}

/// The shipped example content, for another namespace.
pub fn example_seed(namespace: &str) -> Seed {
    let mut seed: Seed =
        toml::from_str(include_str!("../../../config/examples/incidents-seed.toml"))
            .expect("valid example");
    seed.namespace = namespace.to_owned();
    seed
}

/// Limits a transaction as the gate would.
pub async fn authorize(connection: &mut PgConnection, namespace: &str, depth: &str) {
    sqlx::query(
        "SELECT set_config('crucible.authorized_namespace', $1, true),
                set_config('crucible.authorized_depth', $2, true)",
    )
    .bind(namespace)
    .bind(depth)
    .execute(connection)
    .await
    .expect("authorize");
}
