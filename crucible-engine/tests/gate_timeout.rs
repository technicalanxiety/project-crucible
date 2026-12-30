//! Tests the gate's time limit. In its own file because it locks a table that
//! other tests use. Run with `scripts/phase0/integration-test.sh`.

mod support;

use std::time::{Duration, Instant};

use crucible_engine::{
    db::create_pool,
    gate::{DECISION_TIMEOUT, Gate, Outcome, RejectReason},
};
use sqlx::{Connection, Executor};
use support::{
    gate::{FLOORS, Setup, config, episodes},
    owner, record_agent, url,
};

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn a_slow_database_rejects_in_time_and_the_gate_recovers() {
    let pool = create_pool(&url("CRUCIBLE_APP_DATABASE_URL"), 0).expect("valid URL");
    drop(pool.acquire().await.expect("connect"));
    let gate = Gate::new(config(), pool);
    let setup = Setup::new("low", FLOORS).await;
    let agent = record_agent(&mut owner().await, &setup.namespace, "established").await;

    let mut owner = owner().await;
    let mut lock = owner.begin().await.expect("begin");
    lock.execute("LOCK TABLE crucible_namespaces IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("lock");

    let started = Instant::now();
    let authorization = gate.authorize(setup.request(&agent)).await;
    let elapsed = started.elapsed();
    lock.rollback().await.expect("unlock");

    let rejected = Outcome::Reject {
        reason: RejectReason::LookupTimedOut,
    };
    assert_eq!(authorization.decision.outcome, rejected);
    assert!(authorization.access.is_none());
    assert!(elapsed >= DECISION_TIMEOUT, "{elapsed:?}");
    assert!(
        elapsed < DECISION_TIMEOUT + Duration::from_millis(200),
        "{elapsed:?}"
    );

    // The next attempts may need a new connection, so allow them a moment.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let authorization = gate.authorize(setup.request(&agent)).await;
        if authorization.decision.outcome != rejected {
            assert_eq!(episodes(authorization).await, vec![setup.episode]);
            break;
        }
        assert!(Instant::now() < deadline, "the gate did not recover");
    }
}
