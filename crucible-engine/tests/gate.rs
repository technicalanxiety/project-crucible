//! Tests for the gate against a real registry. Run with
//! `scripts/phase0/integration-test.sh`.

mod support;

use std::time::{Duration, Instant};

use crucible_engine::{
    db::create_pool,
    gate::{DECISION_TIMEOUT, Depth, Gate, GateRequest, Outcome, PrincipalType, RejectReason},
};
use support::{
    app,
    gate::{FLOORS, Setup, config, episodes, patient_gate},
    owner, record_agent, set_earned, unique, url, visible_episodes,
};
use uuid::Uuid;

fn rejected(reason: RejectReason) -> Outcome {
    Outcome::Reject { reason }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn trust_alone_changes_the_result_and_the_rows_returned() {
    let gate = patient_gate();
    let setup = Setup::new("high", FLOORS).await;
    // Another namespace's episode, which must never appear.
    Setup::new("low", FLOORS).await;

    for (tier, outcome, visible) in [
        ("unverified", rejected(RejectReason::NoDepthAllowed), vec![]),
        (
            "corroborated",
            Outcome::Narrow {
                depth: Depth::Semantic,
            },
            vec![],
        ),
        (
            "established",
            Outcome::Pass {
                depth: Depth::Episodic,
            },
            vec![setup.episode],
        ),
    ] {
        let agent = record_agent(&mut owner().await, &setup.namespace, tier).await;
        let authorization = gate.authorize(setup.request(&agent)).await;
        assert_eq!(authorization.decision.outcome, outcome, "{tier}");
        assert_eq!(episodes(authorization).await, visible, "{tier}");
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_declaration_alone_changes_the_result_and_the_rows_returned() {
    let gate = patient_gate();
    let agent = unique("agent");
    sqlx::query(
        "INSERT INTO crucible_principals (principal_id, principal_type) VALUES ($1, 'agent')",
    )
    .bind(&agent)
    .execute(&mut owner().await)
    .await
    .expect("record principal");

    for (sensitivity, floors, outcome, sees_episode) in [
        (
            "low",
            [0.8, 0.6, 0.4],
            Outcome::Pass {
                depth: Depth::Episodic,
            },
            true,
        ),
        (
            "low",
            FLOORS,
            Outcome::Narrow {
                depth: Depth::Semantic,
            },
            false,
        ),
        (
            "high",
            [0.8, 0.6, 0.4],
            Outcome::Narrow {
                depth: Depth::Semantic,
            },
            false,
        ),
        (
            "low",
            [0.9, 0.9, 0.7],
            Outcome::Narrow {
                depth: Depth::Procedural,
            },
            false,
        ),
        (
            "low",
            [0.9, 0.9, 0.9],
            rejected(RejectReason::NoDepthAllowed),
            false,
        ),
    ] {
        let setup = Setup::new(sensitivity, floors).await;
        set_earned(&mut owner().await, &agent, &setup.namespace, "corroborated").await;
        let authorization = gate.authorize(setup.request(&agent)).await;
        assert_eq!(
            authorization.decision.outcome, outcome,
            "{sensitivity} {floors:?}"
        );
        let expected = if sees_episode {
            vec![setup.episode]
        } else {
            vec![]
        };
        assert_eq!(
            episodes(authorization).await,
            expected,
            "{sensitivity} {floors:?}"
        );
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_registry_decides_rejections() {
    let gate = patient_gate();
    let setup = Setup::new("low", FLOORS).await;
    let other_pack = Setup::new("low", FLOORS).await;
    let agent = record_agent(&mut owner().await, &setup.namespace, "established").await;
    let request = setup.request(&agent);

    for (request, reason) in [
        (
            GateRequest {
                namespace: unique("undeclared"),
                ..request.clone()
            },
            RejectReason::UndeclaredNamespace,
        ),
        (
            GateRequest {
                role_class: unique("unknown"),
                ..request.clone()
            },
            RejectReason::UnknownRoleClass,
        ),
        (
            // Defined, but by a pack that does not govern this namespace.
            GateRequest {
                role_class: other_pack.role.clone(),
                ..request.clone()
            },
            RejectReason::UnknownRoleClass,
        ),
        (
            GateRequest {
                principal_type: PrincipalType::Human,
                ..request.clone()
            },
            RejectReason::PrincipalTypeMismatch,
        ),
        (
            GateRequest {
                declared_task: None,
                ..request.clone()
            },
            RejectReason::MissingDeclaredTask,
        ),
    ] {
        let authorization = gate.authorize(request).await;
        assert_eq!(authorization.decision.outcome, rejected(reason));
        assert_eq!(episodes(authorization).await, vec![]);
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn an_unknown_principal_is_unverified_and_is_not_recorded() {
    let gate = patient_gate();
    let setup = Setup::new("medium", FLOORS).await;
    let stranger = unique("stranger");

    let authorization = gate.authorize(setup.request(&stranger)).await;
    assert_eq!(
        authorization.decision.outcome,
        Outcome::Narrow {
            depth: Depth::Procedural
        }
    );
    assert_eq!(episodes(authorization).await, vec![]);

    let recorded: i64 =
        sqlx::query_scalar("SELECT count(*) FROM crucible_principals WHERE principal_id = $1")
            .bind(&stranger)
            .fetch_one(&mut app().await)
            .await
            .expect("count");
    assert_eq!(recorded, 0);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn access_is_read_only_and_ends_with_its_transaction() {
    let pool = create_pool(&url("CRUCIBLE_APP_DATABASE_URL"), 0).expect("valid URL");
    let gate = Gate::new(config(), pool.clone()).with_decision_timeout(Duration::from_secs(5));
    let setup = Setup::new("low", FLOORS).await;
    let agent = record_agent(&mut owner().await, &setup.namespace, "established").await;

    for finish in [true, false] {
        let authorization = gate.authorize(setup.request(&agent)).await;
        let mut access = authorization.access.expect("access");
        assert_eq!(
            visible_episodes(access.connection()).await,
            vec![setup.episode]
        );
        let read_only: String = sqlx::query_scalar("SHOW transaction_read_only")
            .fetch_one(access.connection())
            .await
            .expect("show");
        assert_eq!(read_only, "on");
        if finish {
            access.finish().await.expect("finish");
        } else {
            drop(access);
        }

        // Check every pooled connection, including the one just used.
        let mut connections = Vec::new();
        for _ in 0..pool.size() {
            connections.push(pool.acquire().await.expect("acquire"));
        }
        for connection in &mut connections {
            assert_eq!(visible_episodes(connection).await, Vec::<Uuid>::new());
        }
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn a_stopped_database_rejects() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("free port")
        .port();
    let pool = create_pool(&format!("postgres://app:hunter2@127.0.0.1:{port}/none"), 0)
        .expect("valid URL");
    let request = GateRequest {
        principal_type: PrincipalType::Agent,
        principal_id: "agent".to_owned(),
        role_class: "role".to_owned(),
        declared_task: Some("test".to_owned()),
        namespace: "namespace".to_owned(),
        requested_depth: Depth::Procedural,
    };

    let started = Instant::now();
    let authorization = Gate::new(config(), pool).authorize(request).await;

    assert!(matches!(
        authorization.decision.outcome,
        Outcome::Reject {
            reason: RejectReason::LookupFailed | RejectReason::LookupTimedOut
        }
    ));
    assert!(authorization.access.is_none());
    assert!(started.elapsed() < DECISION_TIMEOUT + Duration::from_millis(200));
}
