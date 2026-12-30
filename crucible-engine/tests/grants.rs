//! Tests for operator trust grants. Run with
//! `scripts/phase0/integration-test.sh`.

mod support;

use crucible_engine::{
    gate::{Depth, Gate, GateRequest, Outcome, PrincipalType, RejectReason, TrustBasis},
    operator::grants::{Effect, NewGrant, grant, list, preview, revoke},
};
use sqlx::PgConnection;
use support::{
    app, denied,
    gate::{FLOORS, Setup, config, episodes, patient_gate},
    grant_trust, operator, owner, record_agent, unique,
};

const REJECTED: Outcome = Outcome::Reject {
    reason: RejectReason::NoDepthAllowed,
};
const SEMANTIC: Outcome = Outcome::Narrow {
    depth: Depth::Semantic,
};

fn new_grant(principal: &str, namespace: &str) -> NewGrant {
    NewGrant {
        principal_id: principal.to_owned(),
        principal_type: PrincipalType::Agent,
        namespace: namespace.to_owned(),
        days: 30,
        reason: "test".to_owned(),
    }
}

async fn outcome(gate: &Gate, request: GateRequest) -> Outcome {
    let authorization = gate.authorize(request).await;
    let outcome = authorization.decision.outcome;
    // Granted trust never reaches episodes in these namespaces.
    assert_eq!(episodes(authorization).await, vec![]);
    outcome
}

/// The SQLSTATE a statement fails with.
async fn failure(connection: &mut PgConnection, statement: &str) -> String {
    let error = sqlx::raw_sql(statement)
        .execute(connection)
        .await
        .expect_err(statement);
    error
        .as_database_error()
        .and_then(|error| error.code())
        .expect("SQLSTATE")
        .into_owned()
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn a_grant_opens_one_namespace_until_it_is_revoked() {
    let gate = patient_gate();
    let setup = Setup::new("high", FLOORS).await;
    let other = Setup::new("high", FLOORS).await;
    let agent = unique("agent");
    let mut operator = operator().await;

    assert_eq!(outcome(&gate, setup.request(&agent)).await, REJECTED);

    grant_trust(&agent, &setup.namespace).await;
    let authorization = gate.authorize(setup.request(&agent)).await;
    assert_eq!(authorization.decision.outcome, SEMANTIC);
    let evaluation = authorization
        .decision
        .evaluation
        .as_ref()
        .expect("evaluated");
    assert_eq!(evaluation.trust_basis, TrustBasis::Granted);
    assert_eq!(evaluation.earned_tier.as_str(), "unverified");
    assert!(evaluation.grant.is_some());
    assert_eq!(episodes(authorization).await, vec![]);
    assert_eq!(outcome(&gate, other.request(&agent)).await, REJECTED);

    // The ledger still records only what was earned.
    let tier: String = sqlx::query_scalar(
        "SELECT coalesce(max(trust_tier), 'nothing') FROM crucible_principal_trust WHERE principal_id = $1",
    )
    .bind(&agent)
    .fetch_one(&mut operator)
    .await
    .expect("ledger");
    assert_eq!(tier, "nothing");

    revoke(&mut operator, &agent, &setup.namespace, "done", "ben")
        .await
        .expect("revoke");
    assert_eq!(outcome(&gate, setup.request(&agent)).await, REJECTED);
    let error = revoke(&mut operator, &agent, &setup.namespace, "again", "ben")
        .await
        .expect_err("already revoked");
    assert!(error.to_string().contains("no active grant"), "{error}");
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn an_expired_grant_gives_nothing() {
    let setup = Setup::new("high", FLOORS).await;
    let mut owner = owner().await;
    let agent = record_agent(&mut owner, &setup.namespace, "unverified").await;
    // Only the owner can set the time a grant was made.
    sqlx::query(
        "INSERT INTO crucible_trust_grants
             (principal_id, namespace, reason, granted_by, granted_at, expires_at)
         VALUES ($1, $2, 'test', 'test', now() - interval '2 days', now() - interval '1 second')",
    )
    .bind(&agent)
    .bind(&setup.namespace)
    .execute(&mut owner)
    .await
    .expect("expired grant");

    let gate = patient_gate();
    assert_eq!(outcome(&gate, setup.request(&agent)).await, REJECTED);
    // An expired grant does not get in the way of a new one.
    grant_trust(&agent, &setup.namespace).await;
    assert_eq!(outcome(&gate, setup.request(&agent)).await, SEMANTIC);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn granting_again_keeps_both_on_record() {
    let setup = Setup::new("high", FLOORS).await;
    let agent = unique("agent");
    grant_trust(&agent, &setup.namespace).await;
    grant_trust(&agent, &setup.namespace).await;

    let mut operator = operator().await;
    let mine = |grants: Vec<crucible_engine::operator::grants::RecordedGrant>| {
        grants
            .into_iter()
            .filter(|grant| grant.principal_id == agent)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        mine(list(&mut operator, false).await.expect("list")).len(),
        1
    );
    let all = mine(list(&mut operator, true).await.expect("list"));
    assert_eq!(all.len(), 2);
    let replaced = all
        .iter()
        .find(|grant| !grant.active)
        .expect("replaced grant");
    assert_eq!(
        replaced.revoke_reason.as_deref(),
        Some("Replaced by a new grant")
    );
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_preview_matches_what_the_gate_then_does() {
    let mut operator = operator().await;
    let agent = unique("agent");
    for (sensitivity, floors, before, after) in [
        ("high", FLOORS, None, Some(Depth::Semantic)),
        (
            "low",
            FLOORS,
            Some(Depth::Procedural),
            Some(Depth::Semantic),
        ),
        ("high", [0.9, 0.81, 0.4], None, Some(Depth::Procedural)),
        ("high", [0.9, 0.9, 0.9], None, None),
    ] {
        let setup = Setup::new(sensitivity, floors).await;
        let new = new_grant(&agent, &setup.namespace);
        let effect = preview(&mut operator, &config(), &new)
            .await
            .expect("preview");
        assert_eq!(effect, Effect { before, after });

        grant(&mut operator, &config(), &new, "ana")
            .await
            .expect("grant");
        let authorization = patient_gate().authorize(setup.request(&agent)).await;
        assert_eq!(authorization.decision.authorized_depth(), after);
        let again = preview(&mut operator, &config(), &new)
            .await
            .expect("preview");
        assert_eq!(
            again,
            Effect {
                before: after,
                after
            }
        );
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn mistaken_grants_are_refused_and_explained() {
    let setup = Setup::new("high", FLOORS).await;
    let agent = record_agent(&mut owner().await, &setup.namespace, "unverified").await;
    let good = new_grant(&agent, &setup.namespace);
    let mut operator = operator().await;

    for (bad, message) in [
        (
            NewGrant {
                namespace: unique("none"),
                ..good.clone()
            },
            "is not declared",
        ),
        (
            NewGrant {
                principal_type: PrincipalType::Human,
                ..good.clone()
            },
            "is recorded as type \"agent\"",
        ),
        (
            NewGrant {
                reason: " ".to_owned(),
                ..good.clone()
            },
            "the reason is empty",
        ),
        (
            NewGrant {
                principal_id: String::new(),
                ..good.clone()
            },
            "the principal ID is empty",
        ),
        (
            NewGrant {
                days: 91,
                ..good.clone()
            },
            "between 1 and 90 days",
        ),
    ] {
        let error = grant(&mut operator, &config(), &bad, "ana")
            .await
            .expect_err(message);
        assert!(
            error.to_string().contains(message),
            "expected {message:?} in: {error}"
        );
    }
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_database_enforces_the_limits_on_the_operator_role() {
    let setup = Setup::new("high", FLOORS).await;
    let agent = record_agent(&mut owner().await, &setup.namespace, "unverified").await;
    let mut operator = operator().await;
    let insert = |columns: &str, values: &str| {
        format!(
            "INSERT INTO crucible_trust_grants (principal_id, namespace, reason, granted_by, expires_at{columns})
             VALUES ('{agent}', '{}', 'r', 'g', {values})",
            setup.namespace
        )
    };

    // More trust, a false date or a false role.
    for (columns, values) in [
        (", trust_tier", "now() + interval '1 day', 'established'"),
        (", granted_at", "now() + interval '1 day', '2000-01-01'"),
        (", granted_by_role", "now() + interval '1 day', 'someone'"),
    ] {
        assert!(
            denied(&mut operator, &insert(columns, values)).await,
            "{columns}"
        );
    }
    const CHECK_VIOLATION: &str = "23514";
    for values in ["now() + interval '2161 hours'", "now() - interval '1 hour'"] {
        assert_eq!(
            failure(&mut operator, &insert("", values)).await,
            CHECK_VIOLATION
        );
    }
    // Not even the owner can grant established trust.
    let established = insert(", trust_tier", "now() + interval '1 day', 'established'");
    assert_eq!(
        failure(&mut owner().await, &established).await,
        CHECK_VIOLATION
    );

    grant_trust(&agent, &setup.namespace).await;
    for statement in [
        "UPDATE crucible_trust_grants SET expires_at = expires_at + interval '1 day'",
        "UPDATE crucible_trust_grants SET revoked_at = NULL",
        "DELETE FROM crucible_trust_grants",
    ] {
        assert!(denied(&mut operator, statement).await, "{statement}");
    }

    const RESTRICTED: &str = "23001";
    let mine = format!("WHERE principal_id = '{agent}'");
    for statement in [
        format!("UPDATE crucible_trust_grants SET reason = 'changed' {mine}"),
        format!("DELETE FROM crucible_trust_grants {mine}"),
    ] {
        assert_eq!(failure(&mut owner().await, &statement).await, RESTRICTED);
    }
    revoke(&mut operator, &agent, &setup.namespace, "done", "ben")
        .await
        .expect("revoke");
    let again = format!("UPDATE crucible_trust_grants SET revoke_reason = 'other' {mine}");
    assert_eq!(failure(&mut operator, &again).await, RESTRICTED);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_engine_can_see_grants_but_not_make_or_explain_them() {
    let mut app = app().await;
    for statement in [
        "INSERT INTO crucible_trust_grants (principal_id, namespace, reason, granted_by, expires_at)
         VALUES ('p', 'n', 'r', 'g', now())",
        "UPDATE crucible_trust_grants SET revoke_reason = 'r'",
        "SELECT reason FROM crucible_trust_grants",
        "INSERT INTO crucible_principals (principal_id, principal_type) VALUES ('p', 'agent')",
    ] {
        assert!(denied(&mut app, statement).await, "{statement}");
    }
}
