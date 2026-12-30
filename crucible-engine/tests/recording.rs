//! Tests for permission to record and how the database enforces it. Run with
//! `scripts/phase0/integration-test.sh`.

mod support;

use crucible_engine::{
    gate::{Claim, Depth, PrincipalType, RecordOutcome, RejectReason, Sensitivity, TrustTier},
    operator::declare::{Declaration, Recording, declare},
};
use sqlx::{Connection, PgConnection};
use support::{
    app, authorize, declare_example, denied, gate::patient_gate, grant_trust, operator, owner,
    record_agent, set_earned, unique, visible_episodes,
};
use uuid::Uuid;

/// The example namespace, recording from the given tier.
async fn open_to(tier: TrustTier) -> Declaration {
    let mut declaration = declare_example(Sensitivity::High).await;
    declaration.pack.name = unique("pack");
    declaration.namespaces[0].name = unique("namespace");
    declaration.namespaces[0].recording = Some(Recording {
        minimum_trust_tier: tier,
        reason: "test".to_owned(),
    });
    declare(&mut operator().await, &declaration, "test")
        .await
        .expect("declare");
    declaration
}

fn claim(principal: &str, declaration: &Declaration) -> Claim {
    Claim {
        principal_type: PrincipalType::Agent,
        principal_id: principal.to_owned(),
        role_class: "reader".to_owned(),
        declared_task: Some("test".to_owned()),
        namespace: declaration.namespaces[0].name.clone(),
    }
}

/// Limits a transaction as the gate does for a recording.
async fn approve(connection: &mut PgConnection, namespace: &str, principal: &str) {
    sqlx::query(
        "SELECT set_config('crucible.recording_namespace', $1, true),
                set_config('crucible.recording_principal', $2, true),
                set_config('crucible.recording_principal_type', 'agent', true)",
    )
    .bind(namespace)
    .bind(principal)
    .execute(connection)
    .await
    .expect("approve");
}

fn record(id: Uuid, namespace: &str, principal: &str) -> String {
    format!(
        "INSERT INTO crucible_episodes (id, namespace, source, source_event_id, content,
             content_hash, occurred_at, principal_id, principal_type, ingestion_mode)
         VALUES ('{id}', '{namespace}', 'tool', '{id}', 'payments-api is down', 'hash', now(),
             '{principal}', 'agent', 'agent_observation')"
    )
}

fn state(declaration: &Declaration, episode: Uuid, principal: &str) -> String {
    format!(
        "INSERT INTO crucible_stated_facts (id, namespace, episode_id, principal_id, pack, subject,
             subject_type, predicate, object, object_type)
         VALUES ('{}', '{}', '{episode}', '{principal}', '{}', 'payments-api', 'service',
             'depends_on', 'orders-db', 'database')",
        Uuid::new_v4(),
        declaration.namespaces[0].name,
        declaration.pack.name,
    )
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_namespace_decides_who_may_record() {
    let gate = patient_gate();
    let undeclared_tier = declare_example(Sensitivity::Low).await;
    let anyone = open_to(TrustTier::Unverified).await;
    let established = open_to(TrustTier::Established).await;
    let granted = unique("agent");
    for namespace in [&undeclared_tier, &anyone, &established] {
        grant_trust(&granted, &namespace.namespaces[0].name).await;
    }
    let mut owner = owner().await;
    let earned = record_agent(
        &mut owner,
        &undeclared_tier.namespaces[0].name,
        "established",
    )
    .await;
    for namespace in [&anyone, &established] {
        set_earned(
            &mut owner,
            &earned,
            &namespace.namespaces[0].name,
            "established",
        )
        .await;
    }
    let stranger = unique("stranger");

    // Stranger, granted, established.
    for (declaration, expected) in [
        (&undeclared_tier, [false, true, true]),
        (&anyone, [true, true, true]),
        (&established, [false, false, true]),
    ] {
        for (principal, passes) in [&stranger, &granted, &earned].into_iter().zip(expected) {
            let authorization = gate
                .authorize_recording(claim(principal, declaration))
                .await;
            let outcome = if passes {
                RecordOutcome::Pass
            } else {
                RecordOutcome::Reject {
                    reason: RejectReason::RecordingNotAllowed,
                }
            };
            assert_eq!(authorization.decision.outcome, outcome, "{principal}");
            assert_eq!(authorization.access.is_some(), passes);
        }
    }

    // A role class for trusted principals is out of reach, even here.
    let mut responder = claim(&stranger, &anyone);
    responder.role_class = "responder".to_owned();
    assert_eq!(
        gate.authorize_recording(responder).await.decision.outcome,
        RecordOutcome::Reject {
            reason: RejectReason::RecordingNotAllowed
        }
    );
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_database_refuses_records_the_gate_did_not_approve() {
    let declaration = open_to(TrustTier::Unverified).await;
    let other = open_to(TrustTier::Unverified).await;
    let namespace = &declaration.namespaces[0].name;
    let other_namespace = &other.namespaces[0].name;
    let (agent, somebody) = (unique("agent"), unique("agent"));
    let mut app = app().await;

    let fresh = || record(Uuid::new_v4(), namespace, &agent);
    assert!(denied(&mut app, &fresh()).await, "nothing approved");

    for statement in [
        record(Uuid::new_v4(), other_namespace, &agent),
        record(Uuid::new_v4(), namespace, &somebody),
        fresh().replace("'agent', 'agent_obs", "'human', 'agent_obs"),
        fresh().replace("agent_observation", "user_authored_seed"),
        fresh().replace("agent_observation", "vendor_import"),
        // The engine cannot say that a record is trusted.
        fresh()
            .replace("ingestion_mode)", "ingestion_mode, trusted)")
            .replace("'agent_observation')", "'agent_observation', true)"),
        state(&other, Uuid::new_v4(), &agent),
        state(&declaration, Uuid::new_v4(), &somebody),
        "UPDATE crucible_episodes SET content = 'x'".to_owned(),
        "DELETE FROM crucible_episodes".to_owned(),
        "SELECT * FROM crucible_stated_facts".to_owned(),
        "DELETE FROM crucible_stated_facts".to_owned(),
    ] {
        let mut transaction = app.begin().await.expect("begin");
        approve(&mut transaction, namespace, &agent).await;
        assert!(denied(&mut transaction, &statement).await, "{statement}");
    }

    // Approval ends with its transaction.
    let episode = Uuid::new_v4();
    let mut transaction = app.begin().await.expect("begin");
    approve(&mut transaction, namespace, &agent).await;
    for statement in [
        record(episode, namespace, &agent),
        state(&declaration, episode, &agent),
    ] {
        assert!(!denied(&mut transaction, &statement).await, "{statement}");
    }
    transaction.commit().await.expect("commit");
    assert!(denied(&mut app, &fresh()).await, "approval has ended");

    // Another principal cannot add a stated fact to that record.
    let mut transaction = app.begin().await.expect("begin");
    approve(&mut transaction, namespace, &somebody).await;
    let error = sqlx::raw_sql(&state(&declaration, episode, &somebody))
        .execute(&mut *transaction)
        .await
        .expect_err("refused")
        .to_string();
    assert!(error.contains("foreign key"), "{error}");
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn records_are_hidden_until_they_are_trusted() {
    let declaration = open_to(TrustTier::Unverified).await;
    let namespace = &declaration.namespaces[0].name;
    let agent = unique("agent");
    let mut app = app().await;
    let episode = Uuid::new_v4();
    let mut transaction = app.begin().await.expect("begin");
    approve(&mut transaction, namespace, &agent).await;
    assert!(!denied(&mut transaction, &record(episode, namespace, &agent)).await);
    assert!(!denied(&mut transaction, &state(&declaration, episode, &agent)).await);
    assert_eq!(visible_episodes(&mut transaction).await, Vec::<Uuid>::new());
    transaction.commit().await.expect("commit");

    let mut owner = owner().await;
    let visible = async |app: &mut PgConnection| {
        let mut transaction = app.begin().await.expect("begin");
        authorize(&mut transaction, namespace, "episodic").await;
        let found: i64 = sqlx::query_scalar("SELECT count(*) FROM crucible_episode_search")
            .fetch_one(&mut *transaction)
            .await
            .expect("search");
        assert!(denied(&mut transaction, "SELECT * FROM crucible_stated_facts").await);
        transaction.rollback().await.expect("rollback");

        let mut transaction = app.begin().await.expect("begin");
        authorize(&mut transaction, namespace, "episodic").await;
        let episodes = visible_episodes(&mut transaction).await;
        assert_eq!(found as usize, episodes.len());
        episodes
    };
    assert_eq!(visible(&mut app).await, vec![]);
    for (trusted, expected) in [(true, vec![episode]), (false, vec![])] {
        sqlx::query("UPDATE crucible_episodes SET trusted = $2 WHERE id = $1")
            .bind(episode)
            .bind(trusted)
            .execute(&mut owner)
            .await
            .expect("update");
        assert_eq!(visible(&mut app).await, expected);
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn an_event_belongs_to_its_principal_and_waiting_records_are_limited() {
    let declaration = open_to(TrustTier::Unverified).await;
    let namespace = &declaration.namespaces[0].name;
    let (agent, somebody) = (unique("agent"), unique("agent"));
    let mut app = app().await;
    let mut check = async |principal: &str, event: Uuid, hash: &str| -> String {
        let mut transaction = app.begin().await.expect("begin");
        approve(&mut transaction, namespace, principal).await;
        let result: String = sqlx::query_scalar("SELECT crucible_check_event($1, $2)")
            .bind(event.to_string())
            .bind(hash)
            .fetch_one(&mut *transaction)
            .await
            .expect("check");
        if result == "new" {
            assert!(!denied(&mut transaction, &record(event, namespace, principal)).await);
            transaction.commit().await.expect("commit");
        }
        result
    };

    let event = Uuid::new_v4();
    assert_eq!(check(&agent, event, "hash").await, "new");
    assert_eq!(check(&agent, event, "hash").await, "repeated");
    assert_eq!(check(&agent, event, "other").await, "conflict");

    let mut owner = owner().await;
    // The same ID from somebody else, and from an operator's seed.
    for mode in ["agent_observation", "user_authored_seed"] {
        sqlx::query(
            "INSERT INTO crucible_episodes (namespace, source, source_event_id, content,
                 content_hash, occurred_at, principal_id, principal_type, ingestion_mode)
             VALUES ($1, 'tool', $2, 'c', 'h', now(), $3, 'agent', $4)",
        )
        .bind(namespace)
        .bind(event.to_string())
        .bind(&somebody)
        .bind(mode)
        .execute(&mut owner)
        .await
        .expect("separate events");
    }

    let mut wait = async |count: i32| {
        sqlx::query(
            "INSERT INTO crucible_episodes (namespace, source, source_event_id, content,
                 content_hash, occurred_at, principal_id, principal_type, ingestion_mode)
             SELECT $1, 'tool', gen_random_uuid()::text, 'c', 'h', now(), $2, 'agent',
                 'agent_observation'
             FROM generate_series(1, $3)",
        )
        .bind(namespace)
        .bind(&agent)
        .bind(count)
        .execute(&mut owner)
        .await
        .expect("wait");
    };
    wait(998).await;
    assert_eq!(check(&agent, Uuid::new_v4(), "hash").await, "new");
    assert_eq!(check(&agent, Uuid::new_v4(), "hash").await, "full");
    assert_eq!(check(&agent, event, "hash").await, "repeated");
    assert_eq!(check(&somebody, Uuid::new_v4(), "hash").await, "new");
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn being_allowed_to_record_does_not_allow_reading() {
    let declaration = open_to(TrustTier::Unverified).await;
    let stranger = unique("stranger");
    let claim = claim(&stranger, &declaration);
    let gate = patient_gate();
    assert!(
        gate.authorize_recording(claim.clone())
            .await
            .access
            .is_some()
    );

    let request = crucible_engine::gate::GateRequest {
        principal_type: claim.principal_type,
        principal_id: claim.principal_id,
        role_class: claim.role_class,
        declared_task: claim.declared_task,
        namespace: claim.namespace,
        requested_depth: Depth::Procedural,
    };
    assert!(gate.authorize(request).await.access.is_none());
}
