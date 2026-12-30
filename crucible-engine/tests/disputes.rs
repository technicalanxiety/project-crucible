//! Tests for disputes. Run with `scripts/phase0/integration-test.sh`.

mod support;

use chrono::{TimeDelta, Utc};
use crucible_engine::{
    gate::{Depth, TrustTier},
    operator::{
        disputes::{Dispute, Verdict, find, list, settle},
        seed::{Loaded, seed},
        trust::show,
    },
    think::Content,
};
use sqlx::PgConnection;
use support::{
    calibrate::{calibrated, observe, open_example, owned_by, state},
    denied, example_seed, grant_trust, operator, owner,
    think::{Example, think},
    unique,
};
use uuid::Uuid;

/// A namespace where one trusted principal disagrees with two others. The
/// first has earned its tier too.
struct Disagreement {
    example: Example,
    alone: String,
    others: [String; 2],
}

impl Disagreement {
    async fn new() -> Self {
        let example = open_example().await;
        let alone = unique("alone");
        let others = [unique("other"), unique("other")];
        for principal in [&alone, &others[0], &others[1]] {
            grant_trust(principal, &example.namespace).await;
        }
        let facts = |names: &[&str]| -> Vec<_> {
            names.iter().map(|name| owned_by(name, "a-team")).collect()
        };
        state(&example, &alone, facts(&["one", "two", "three"])).await;
        state(&example, &others[0], facts(&["one", "two"])).await;
        state(&example, &others[1], facts(&["three"])).await;
        state(&example, &alone, vec![owned_by("checkout", "red-team")]).await;
        for other in &others {
            state(&example, other, vec![owned_by("checkout", "blue-team")]).await;
        }
        calibrated().await;
        Self {
            example,
            alone,
            others,
        }
    }

    /// The dispute about `checkout`. The example has one of its own.
    async fn dispute(&self, connection: &mut PgConnection) -> Option<Dispute> {
        list(connection, Some(&self.example.namespace))
            .await
            .expect("list")
            .into_iter()
            .find(|dispute| dispute.subject == "checkout")
    }

    async fn settle(&self, others: Verdict) {
        let mut operator = operator().await;
        let dispute = self.dispute(&mut operator).await.expect("dispute");
        // Two sources come first.
        let right = dispute.values[0].fact;
        settle(&mut operator, &dispute, right, others, "checked", "ana")
            .await
            .expect("settle");
        calibrated().await;
    }

    /// What a reader is told about `checkout`, and whether it is disputed.
    async fn owners(&self) -> Vec<(String, bool)> {
        let reader = unique("reader");
        grant_trust(&reader, &self.example.namespace).await;
        let answer = think(self.example.ask(&reader, Depth::Semantic, "checkout")).await;
        let receipt = serde_json::to_value(&answer.receipt)
            .expect("JSON")
            .to_string();
        let mut owners: Vec<_> = answer
            .package
            .items
            .iter()
            .filter_map(|item| match &item.content {
                Content::Fact {
                    object, support, ..
                } => Some((object.clone(), support.contradicted, item.id)),
                _ => None,
            })
            .map(|(object, contradicted, id)| {
                assert!(receipt.contains(&id.to_string()));
                (object, contradicted)
            })
            .collect();
        owners.sort();
        owners
    }
}

/// Tier, confirmed and contradicted facts, and whether it still has a grant.
async fn standing(principal: &str, namespace: &str) -> (TrustTier, usize, usize, bool) {
    let record = show(&mut operator().await, principal).await.expect("show");
    let granted = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM crucible_trust_grants
                        WHERE principal_id = $1 AND namespace = $2 AND revoked_at IS NULL)",
    )
    .bind(principal)
    .bind(namespace)
    .fetch_one(&mut owner().await)
    .await
    .expect("grant");
    record
        .earned
        .iter()
        .find(|earned| earned.namespace == namespace)
        .map_or((TrustTier::Unverified, 0, 0, granted), |earned| {
            (
                earned.tier,
                earned.merit.confirmed,
                earned.merit.contradicted,
                granted,
            )
        })
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn a_dispute_costs_nothing_until_it_is_settled() {
    let world = Disagreement::new().await;
    let dispute = world.dispute(&mut operator().await).await.expect("dispute");
    assert_eq!(dispute.predicate, "owned_by");
    let statements: Vec<_> = dispute
        .values
        .iter()
        .map(|value| (value.statement.as_str(), value.independent_sources))
        .collect();
    assert_eq!(
        statements,
        [
            ("checkout owned by blue-team", 2),
            ("checkout owned by red-team", 1)
        ]
    );
    assert_eq!(dispute.values[1].sources, [world.alone.as_str()]);
    let both = [
        ("blue-team".to_owned(), true),
        ("red-team".to_owned(), true),
    ];
    assert_eq!(world.owners().await, both);

    let namespace = &world.example.namespace;
    let alone = standing(&world.alone, namespace).await;
    assert_eq!(alone, (TrustTier::Corroborated, 3, 0, true));
    // They agree with each other, but not while it is disputed.
    assert_eq!(standing(&world.others[1], namespace).await.1, 1);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn the_wrong_value_costs_those_who_stated_it() {
    let world = Disagreement::new().await;
    let namespace = &world.example.namespace;
    world.settle(Verdict::Wrong).await;

    let alone = standing(&world.alone, namespace).await;
    assert_eq!(alone, (TrustTier::Unverified, 3, 1, false));
    let (_, confirmed, contradicted, granted) = standing(&world.others[1], namespace).await;
    assert_eq!((confirmed, contradicted, granted), (2, 0, true));
    assert_eq!(world.owners().await, [("blue-team".to_owned(), false)]);
    assert_eq!(world.dispute(&mut operator().await).await, None);

    // The old one stays on record, with the reason.
    let (superseded, verdict, reason, role): (bool, String, String, String) = sqlx::query_as(
        "SELECT f.superseded_by = d.replaced_by, d.verdict, d.reason, d.settled_by_role
         FROM crucible_facts f JOIN crucible_settlements d ON d.fact_id = f.id
         WHERE f.namespace = $1 AND f.statement = 'checkout owned by red-team'",
    )
    .bind(namespace)
    .fetch_one(&mut owner().await)
    .await
    .expect("settlement");
    assert!(superseded);
    assert_eq!(
        (verdict.as_str(), reason.as_str(), role.as_str()),
        ("wrong", "checked", "crucible_operator")
    );

    // Calibration revoked the grant, and running it again leaves it at that.
    let revoked_by: String = sqlx::query_scalar(
        "SELECT revoked_by || ' as ' || revoked_by_role FROM crucible_trust_grants
         WHERE principal_id = $1",
    )
    .bind(&world.alone)
    .fetch_one(&mut owner().await)
    .await
    .expect("grant");
    assert_eq!(revoked_by, "calibration as crucible_calibrator");
    calibrated().await;
    assert_eq!(
        standing(&world.alone, namespace).await,
        (TrustTier::Unverified, 3, 1, false)
    );
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn a_changed_value_costs_nobody_anything() {
    let world = Disagreement::new().await;
    let namespace = &world.example.namespace;
    world.settle(Verdict::Outdated).await;
    let alone = standing(&world.alone, namespace).await;
    assert_eq!(alone, (TrustTier::Corroborated, 3, 0, true));
    assert_eq!(world.owners().await, [("blue-team".to_owned(), false)]);

    // Something seen before the settlement does not reopen it.
    let old = || vec![owned_by("checkout", "red-team")];
    state(&world.example, &world.alone, old()).await;
    calibrated().await;
    assert_eq!(world.owners().await, [("blue-team".to_owned(), false)]);
    assert_eq!(world.dispute(&mut operator().await).await, None);

    // Seeing it again later does.
    // Allows for the database's clock being a little ahead.
    let later = Utc::now() + TimeDelta::seconds(2);
    observe(&world.example, &world.alone, old(), later).await;
    calibrated().await;
    let reopened = world.dispute(&mut operator().await).await.expect("dispute");
    assert_eq!(reopened.values.len(), 2);
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn only_what_the_operator_saw_is_settled_and_it_is_final() {
    let world = Disagreement::new().await;
    let mut operator = operator().await;
    let seen = world.dispute(&mut operator).await.expect("dispute");
    let right = seen.values[0].fact;

    // Another value turns up in the meantime.
    let late = vec![owned_by("checkout", "green-team")];
    state(&world.example, &world.others[0], late).await;
    calibrated().await;
    let error = settle(&mut operator, &seen, right, Verdict::Wrong, "r", "ana")
        .await
        .expect_err("changed");
    assert!(error.to_string().contains("has changed"), "{error}");
    let seen = world.dispute(&mut operator).await.expect("dispute");
    assert_eq!(seen.values.len(), 3);

    let error = settle(&mut operator, &seen, right, Verdict::Wrong, " ", "ana")
        .await
        .expect_err("no reason");
    assert!(error.to_string().contains("the reason is empty"), "{error}");
    settle(&mut operator, &seen, right, Verdict::Wrong, "r", "ana")
        .await
        .expect("settle");
    for fact in [right, seen.values[1].fact, Uuid::new_v4()] {
        let error = find(&mut operator, fact).await.expect_err("settled");
        assert!(error.to_string().contains("not part of"), "{error}");
    }

    for statement in [
        "UPDATE crucible_settlements SET verdict = 'outdated'",
        "DELETE FROM crucible_settlements",
        "UPDATE crucible_trust_changes SET new_tier = 'established'",
    ] {
        assert!(denied(&mut operator, statement).await, "{statement}");
    }
    let error =
        sqlx::query("UPDATE crucible_settlements SET verdict = 'outdated' WHERE fact_id = $1")
            .bind(seen.values[1].fact)
            .execute(&mut owner().await)
            .await
            .expect_err("final");
    assert!(error.to_string().contains("cannot be edited"), "{error}");
}

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn loading_a_seed_file_again_does_not_reopen_what_was_settled() {
    let example = Example::load().await;
    let mut operator = operator().await;
    // The example disagrees with itself about who owns payments-api. Either
    // value can win, whichever is older.
    for winner in [0, 1] {
        let example = if winner == 0 {
            &example
        } else {
            &Example::load().await
        };
        let open = list(&mut operator, Some(&example.namespace))
            .await
            .expect("list");
        assert_eq!(open.len(), 1);
        let mut facts: Vec<_> = open[0].values.iter().collect();
        facts.sort_by_key(|value| value.since);
        let right = facts[winner].fact;
        settle(
            &mut operator,
            &open[0],
            right,
            Verdict::Wrong,
            "asked",
            "ana",
        )
        .await
        .expect("settle");

        let loaded = seed(&mut operator, &example_seed(&example.namespace), "ana")
            .await
            .expect("load again");
        assert_eq!(loaded, Loaded::default(), "winner {winner}");
        let open = list(&mut operator, Some(&example.namespace))
            .await
            .expect("list");
        assert_eq!(open, []);
    }
}
