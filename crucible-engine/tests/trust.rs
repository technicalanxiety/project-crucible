//! Tests for earned trust. Run with `scripts/phase0/integration-test.sh`.

mod support;

use crucible_engine::{
    gate::{Depth, GateRequest, Outcome, RejectReason, TrustBasis, TrustTier},
    operator::trust::{Earned, distrust, show},
};
use sqlx::PgConnection;
use support::{
    calibrate::{calibrated, open_example, owned_by, pause_calibration, state},
    denied,
    gate::patient_gate,
    grant_trust, operator, owner,
    think::Example,
    unique,
};

fn request(example: &Example, principal: &str) -> GateRequest {
    example.ask(principal, Depth::Semantic, "").gate
}

/// What the gate decides, and on what basis.
async fn access(example: &Example, principal: &str) -> (Option<Depth>, TrustBasis) {
    let decision = patient_gate()
        .authorize(request(example, principal))
        .await
        .decision;
    let evaluation = decision.evaluation.as_ref().expect("evaluated");
    (decision.authorized_depth(), evaluation.trust_basis)
}

async fn earned(principal: &str) -> Vec<Earned> {
    show(&mut operator().await, principal)
        .await
        .expect("show")
        .earned
}

/// Two trusted principals and one that states what they later confirm.
async fn corroborate(example: &Example) -> (String, [String; 2]) {
    let agent = unique("agent");
    let trusted = [unique("trusted"), unique("trusted")];
    for principal in &trusted {
        grant_trust(principal, &example.namespace).await;
    }
    let facts = |names: &[&str]| {
        names
            .iter()
            .map(|name| owned_by(name, "search-team"))
            .collect::<Vec<_>>()
    };
    state(example, &agent, facts(&["one", "two", "three"])).await;
    state(example, &trusted[0], facts(&["one", "two"])).await;
    state(example, &trusted[1], facts(&["three"])).await;
    (agent, trusted)
}

const NARROWED: (Option<Depth>, TrustBasis) = (Some(Depth::Procedural), TrustBasis::None);
const EARNED: (Option<Depth>, TrustBasis) = (Some(Depth::Semantic), TrustBasis::Earned);

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn confirmed_facts_earn_trust_in_their_namespace_only() {
    let (example, other) = (open_example().await, open_example().await);
    let private = Example::load().await;
    let paused = pause_calibration().await;
    let (agent, _) = corroborate(&example).await;
    // Agreement in the other namespace, but only among strangers.
    for _ in 0..5 {
        let facts = vec![owned_by("one", "search-team"), owned_by("two", "x")];
        state(&other, &unique("agent"), facts).await;
    }
    assert_eq!(access(&example, &agent).await, NARROWED);
    drop(paused);

    calibrated().await;
    assert_eq!(access(&example, &agent).await, EARNED);
    assert_eq!(access(&other, &agent).await, NARROWED);
    assert_eq!(
        patient_gate()
            .authorize(request(&private, &agent))
            .await
            .decision
            .outcome,
        Outcome::Reject {
            reason: RejectReason::NoDepthAllowed
        }
    );

    let earned = earned(&agent).await;
    assert_eq!(earned.len(), 1);
    let earned = &earned[0];
    assert_eq!(earned.namespace, example.namespace);
    assert_eq!(earned.tier, TrustTier::Corroborated);
    assert_eq!((earned.merit.confirmed, earned.merit.sources), (3, 2));
    let mut confirmed: Vec<_> = earned
        .confirmed
        .iter()
        .map(|fact| fact.statement.as_str())
        .collect();
    confirmed.sort_unstable();
    assert_eq!(
        confirmed,
        [
            "one owned by search-team",
            "three owned by search-team",
            "two owned by search-team"
        ]
    );
    assert_eq!(earned.changes.len(), 1);
    assert_eq!(earned.changes[0].to, "corroborated");

    let strangers: i64 =
        sqlx::query_scalar("SELECT count(*) FROM crucible_principal_trust WHERE namespace = $1")
            .bind(&other.namespace)
            .fetch_one(&mut owner().await)
            .await
            .expect("count");
    assert_eq!(strangers, 0);
}

async fn ledger(owner: &mut PgConnection, namespace: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT (to_jsonb(t) - 'calculated_at')::text FROM crucible_principal_trust t
         WHERE namespace = $1 ORDER BY 1",
    )
    .bind(namespace)
    .fetch_all(owner)
    .await
    .expect("ledger")
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_ledger_can_be_rebuilt_from_history() {
    let example = open_example().await;
    let (agent, _) = corroborate(&example).await;
    calibrated().await;
    // Earned trust now counts, so this rests on the ledger's own result.
    state(&example, &agent, vec![owned_by("four", "agents")]).await;
    let newcomer = unique("newcomer");
    state(&example, &newcomer, vec![owned_by("four", "agents")]).await;
    calibrated().await;
    let mut owner = owner().await;
    let before = ledger(&mut owner, &example.namespace).await;
    assert!(before.iter().any(|row| row.contains(&newcomer)));

    sqlx::query("DELETE FROM crucible_principal_trust WHERE namespace = $1")
        .bind(&example.namespace)
        .execute(&mut owner)
        .await
        .expect("delete");
    calibrated().await;
    assert_eq!(before, ledger(&mut owner, &example.namespace).await);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn distrust_ends_access_at_once_and_recalculates_the_rest() {
    let example = open_example().await;
    let (agent, trusted) = corroborate(&example).await;
    calibrated().await;
    state(&example, &agent, vec![owned_by("four", "agents")]).await;
    calibrated().await;
    let mut operator = operator().await;

    // An earned tier ends before the next calibration.
    let revoked = distrust(&mut operator, &agent, &example.namespace, "stolen", "ana")
        .await
        .expect("distrust");
    assert!(!revoked, "it had no grant");
    assert_eq!(access(&example, &agent).await, NARROWED);
    calibrated().await;
    let record = show(&mut operator, &agent).await.expect("show");
    assert_eq!(record.distrusts.len(), 1);
    assert_eq!(record.distrusts[0].reason, "stolen");
    assert_eq!(record.earned[0].merit.confirmed, 0);
    let tiers: Vec<_> = record.earned[0]
        .changes
        .iter()
        .map(|change| change.to.as_str())
        .collect();
    assert_eq!(tiers, ["corroborated", "unverified"]);
    let visible = async || -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM crucible_facts f JOIN crucible_entities s ON s.id = f.subject_id
             WHERE f.namespace = $1 AND s.name IN ('one', 'two', 'three', 'four')
                 AND f.supporting_episode_count > 0",
        )
        .bind(&example.namespace)
        .fetch_one(&mut owner().await)
        .await
        .expect("count")
    };
    assert_eq!(visible().await, 3);

    // A grant ends with it, and so does what the principal vouched for.
    let revoked = distrust(&mut operator, &trusted[0], &example.namespace, "bad", "ana")
        .await
        .expect("distrust");
    assert!(revoked);
    assert_eq!(access(&example, &trusted[0]).await, NARROWED);
    calibrated().await;
    assert_eq!(visible().await, 1);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn withdrawals_and_changes_are_final() {
    let example = open_example().await;
    let (agent, _) = corroborate(&example).await;
    calibrated().await;
    let mut operator = operator().await;
    distrust(&mut operator, &agent, &example.namespace, "test", "ana")
        .await
        .expect("distrust");

    for statement in [
        "UPDATE crucible_distrusts SET reason = 'x'",
        "DELETE FROM crucible_distrusts",
        "UPDATE crucible_trust_changes SET new_tier = 'established'",
        "INSERT INTO crucible_distrusts (principal_id, namespace, reason, distrusted_by,
             distrusted_at)
         VALUES ('p', 'n', 'r', 'x', '2000-01-01')",
    ] {
        assert!(denied(&mut operator, statement).await, "{statement}");
    }
    let mut owner = owner().await;
    for statement in [
        "UPDATE crucible_distrusts SET reason = 'x' WHERE principal_id = $1",
        "DELETE FROM crucible_distrusts WHERE principal_id = $1",
        "UPDATE crucible_trust_changes SET new_tier = 'established' WHERE principal_id = $1",
        "DELETE FROM crucible_trust_changes WHERE principal_id = $1",
    ] {
        let error = sqlx::query(statement)
            .bind(&agent)
            .execute(&mut owner)
            .await
            .expect_err(statement);
        assert!(error.to_string().contains("cannot be edited"), "{error}");
    }

    let error = distrust(&mut operator, &agent, &unique("none"), "test", "ana")
        .await
        .expect_err("undeclared");
    assert!(error.to_string().contains("is not declared"), "{error}");
}
