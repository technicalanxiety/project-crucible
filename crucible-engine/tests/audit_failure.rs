//! Tests the audit log while part of the database is unavailable. In its own
//! file because it locks tables that other tests use. Run with
//! `scripts/phase0/integration-test.sh`.

mod support;

use chrono::Utc;
use crucible_engine::{
    gate::{Depth, Gate},
    learn::{Conversation, Event, LearnRequest, Record, Recorder},
    operator::audit::show,
    think::{CallerReason, RankingConfig, ThinkError, Thinker},
};
use sqlx::{Connection, Executor};
use support::{
    gate::{app_pool, config, patient_gate},
    operator, owner, record_agent,
    think::{Example, QUESTION, RANKING, think, thinker_with},
};

#[tokio::test]
#[ignore = "needs scripts/phase0/integration-test.sh"]
async fn nothing_happens_without_a_record_of_it() {
    let example = Example::load().await;
    let mut owner = owner().await;
    let agent = record_agent(&mut owner, &example.namespace, "established").await;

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

    // The same goes for recording.
    let request = LearnRequest {
        claim: example.ask(&agent, Depth::Episodic, QUESTION).gate.claim(),
        event: Event::new(
            "event".to_owned(),
            Utc::now(),
            Record::Conversation(Conversation {
                text: "hello".to_owned(),
            }),
            Vec::new(),
            Utc::now(),
        )
        .expect("valid event"),
    };
    let recorder = Recorder::new(patient_gate(), app_pool());
    for (locked, expected) in [(true, 0), (false, 1)] {
        let mut lock = owner.begin().await.expect("begin");
        if locked {
            lock.execute("LOCK TABLE crucible_audit_log IN ACCESS EXCLUSIVE MODE")
                .await
                .expect("lock");
        }
        let result = recorder.record(request.clone()).await;
        lock.rollback().await.expect("unlock");
        assert_eq!(result.is_ok(), !locked, "{result:?}");
        let recorded: i64 =
            sqlx::query_scalar("SELECT count(*) FROM crucible_episodes WHERE principal_id = $1")
                .bind(&agent)
                .fetch_one(&mut owner)
                .await
                .expect("count");
        assert_eq!(recorded, expected);
    }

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
