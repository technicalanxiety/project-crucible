//! Tests that need PostgreSQL. Run them with `scripts/phase0/integration-test.sh`,
//! which starts a throwaway database, migrates it and loads the fixture.

use std::{env, fs, path::PathBuf, process, str::FromStr};

use crucible_engine::migrate::apply_migrations;
use sqlx::{
    Connection, Executor, PgConnection, Row,
    migrate::Migrator,
    postgres::{PgConnectOptions, PgRow},
};
use uuid::Uuid;

fn url(variable: &str) -> String {
    env::var(variable)
        .unwrap_or_else(|_| panic!("{variable} is not set; run scripts/phase0/integration-test.sh"))
}

async fn connect(variable: &str) -> PgConnection {
    PgConnection::connect(&url(variable))
        .await
        .unwrap_or_else(|error| panic!("could not connect with {variable}: {error}"))
}

async fn owner() -> PgConnection {
    connect("DATABASE_URL").await
}

async fn app() -> PgConnection {
    connect("CRUCIBLE_APP_DATABASE_URL").await
}

async fn text(connection: &mut PgConnection, query: &str) -> String {
    sqlx::query_scalar(query)
        .fetch_one(connection)
        .await
        .unwrap_or_else(|error| panic!("{query}: {error}"))
}

fn list(value: &str) -> Vec<&str> {
    value.split(',').map(str::trim).collect()
}

async fn visible_notes(connection: &mut PgConnection) -> Vec<Uuid> {
    connection
        .fetch_all("SELECT id FROM phase0_fixture.notes ORDER BY id")
        .await
        .expect("fixture should be loaded and readable")
        .iter()
        .map(|row: &PgRow| row.get("id"))
        .collect()
}

fn note(number: u128) -> Uuid {
    Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 + number)
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn server_is_postgresql_16() {
    let version = text(&mut owner().await, "SHOW server_version_num").await;
    let version: u32 = version.parse().expect("numeric version");

    assert_eq!(version / 10_000, 16);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn extensions_are_available_and_installed() {
    let mut connection = owner().await;

    for extension in ["vector", "pgaudit"] {
        let available: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_available_extensions WHERE name = $1)",
        )
        .bind(extension)
        .fetch_one(&mut connection)
        .await
        .expect("query extensions");
        assert!(available, "{extension} is missing from the database image");

        let installed: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_extension WHERE extname = $1)")
                .bind(extension)
                .fetch_one(&mut connection)
                .await
                .expect("query extensions");
        assert!(installed, "{extension} was not created by the migrations");
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn pgaudit_is_preloaded_and_logs_ddl_and_writes() {
    let mut connection = owner().await;

    let preloaded = text(&mut connection, "SHOW shared_preload_libraries").await;
    assert!(list(&preloaded).contains(&"pgaudit"), "{preloaded}");

    let classes = text(&mut connection, "SHOW pgaudit.log").await;
    for class in ["ddl", "write"] {
        assert!(list(&classes).contains(&class), "{classes}");
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn app_role_has_no_elevated_attributes() {
    let row = sqlx::query(
        "SELECT rolname::text AS name,
                rolsuper OR rolbypassrls OR rolcreatedb OR rolcreaterole OR rolreplication
                    AS elevated
         FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&mut app().await)
    .await
    .expect("query role");

    assert_eq!(row.get::<String, _>("name"), "crucible_app");
    assert!(!row.get::<bool, _>("elevated"));
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn row_level_security_limits_the_app_role() {
    let all = vec![note(1), note(2), note(3)];
    assert_eq!(visible_notes(&mut owner().await).await, all);

    let mut app = app().await;
    assert_eq!(visible_notes(&mut app).await, Vec::<Uuid>::new());

    app.execute("SELECT set_config('crucible.principal_id', 'agent-a', false)")
        .await
        .expect("set principal");
    assert_eq!(visible_notes(&mut app).await, vec![note(1), note(2)]);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn vector_search_orders_the_fixture_by_distance() {
    let nearest: Uuid = sqlx::query_scalar(
        "SELECT id FROM phase0_fixture.notes ORDER BY embedding <-> '[0,0.1,0.9]' LIMIT 1",
    )
    .fetch_one(&mut owner().await)
    .await
    .expect("vector search");

    assert_eq!(nearest, note(3));
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn a_broken_migration_is_named_and_later_ones_do_not_run() {
    let database = format!("broken_migration_{}", process::id());
    let mut owner = owner().await;
    owner
        .execute(format!("CREATE DATABASE {database}").as_str())
        .await
        .expect("create database");

    let folder: PathBuf = env::temp_dir().join(&database);
    fs::create_dir_all(&folder).expect("create folder");
    for (name, sql) in [
        ("1_first.sql", "CREATE TABLE first (id int);"),
        ("2_broken.sql", "CREATE TABLE broken (id no_such_type);"),
        ("3_later.sql", "CREATE TABLE later (id int);"),
    ] {
        fs::write(folder.join(name), sql).expect("write migration");
    }
    let migrator = Migrator::new(folder.as_path())
        .await
        .expect("load migrations");
    fs::remove_dir_all(&folder).expect("remove folder");

    let owner_url = url("DATABASE_URL");
    let (server, _) = owner_url.rsplit_once('/').expect("URL has a database");
    let error = apply_migrations(&migrator, &format!("{server}/{database}"))
        .await
        .expect_err("migration should fail")
        .to_string();
    assert!(error.contains("migration 2"), "{error}");
    assert!(error.contains("no_such_type"), "{error}");

    let options = PgConnectOptions::from_str(&owner_url)
        .expect("valid URL")
        .database(&database);
    let mut connection = PgConnection::connect_with(&options).await.expect("connect");
    let tables = text(
        &mut connection,
        "SELECT string_agg(tablename, ',' ORDER BY tablename) FROM pg_tables
         WHERE schemaname = 'public' AND tablename <> '_sqlx_migrations'",
    )
    .await;
    assert_eq!(tables, "first");
}
