//! Tests the audit log while part of the database is unavailable. In its own
//! file because it locks tables that other tests use. Run with
//! `scripts/phase0/integration-test.sh`.

mod support;

use crucible_engine::{
    gate::{Depth, Gate},
    operator::audit::show,
    think::{CallerReason, RankingConfig, ThinkError, Thinker},
};
use sqlx::{Connection, Executor};
use support::{
    gate::{app_pool, config},
    operator, owner, record_agent,
    think::{Example, QUESTION, RANKING, think, thinker_with},
};

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn there_is_a_record_for_every_answer_and_no_answer_without_one() {
    let example = Example::load().await;
    let mut owner = owner().await;
    let agent = record_agent(&mut owner, "established").await;

    let mut lock = owner.begin().await.expect("begin");
    lock.execute("LOCK TABLE crucible_audit_log IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("lock");
    let result = thinker_with(RANKING)
        .think(example.ask(&agent, Depth::Episodic, QUESTION))
        .await;
    lock.rollback().await.expect("unlock");

    let error = result.expect_err("no answer without a record");
    assert!(matches!(error, ThinkError::Audit(_)), "{error}");

    let answer = think(example.ask(&agent, Depth::Episodic, QUESTION)).await;
    assert!(!answer.package.items.is_empty());

    // A lookup that takes too long is a rejection, and is recorded as one.
    let pool = app_pool();
    drop(pool.acquire().await.expect("connect"));
    let ranking = RankingConfig::parse(RANKING).expect("valid configuration");
    let impatient = Thinker::new(Gate::new(config(), pool.clone()), ranking, pool);
    let mut lock = owner.begin().await.expect("begin");
    lock.execute("LOCK TABLE crucible_namespaces IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("lock");
    let answer = impatient
        .think(example.ask(&agent, Depth::Episodic, QUESTION))
        .await
        .expect("answer");
    lock.rollback().await.expect("unlock");

    assert_eq!(
        answer.receipt.reject_reason,
        Some(CallerReason::TemporarilyUnavailable)
    );
    let entry = show(&mut operator().await, answer.receipt.audit_id)
        .await
        .expect("show");
    assert_eq!(entry["reject_reason"], "lookup_timed_out");
}
