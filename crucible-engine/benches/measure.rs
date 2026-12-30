//! Measures the gate, row-level security, both tools and calibration against a
//! real database. Run with `scripts/phase0/measure.sh`. Fails if a target is missed.

#[path = "../tests/support/mod.rs"]
mod support;

use std::{
    num::NonZeroU32,
    process::ExitCode,
    time::{Duration, Instant},
};

use crucible_engine::{
    api::Limits,
    calibrate::{Changes, calibrate},
    db::create_pool,
    gate::{Depth, Gate, GateRequest, Outcome, PrincipalType, RejectReason, Sensitivity},
    migrate::{MIGRATOR, apply_migrations},
};
use serde_json::json;
use sqlx::{Executor, PgConnection};
use support::{
    authorize,
    calibrate::{PATIENCE, trust_config},
    calibrator, declare_example,
    gate::config,
    grant_trust,
    mcp::{Engine, result},
    owner, record_agent, url,
};

const NAMESPACES: i32 = 10;
/// Of facts and of episodes, over all namespaces.
const ROWS: i32 = 100_000;

/// Each measurement is repeated this often, and the middle result counts.
const RUNS: usize = 3;
const WARM_UP: usize = 200;
const SAMPLES: usize = 1_000;
const THINK_SAMPLES: usize = 300;

/// Stated in one namespace, by this many principals of whom every tenth holds
/// a grant. Each fact is stated by 20 of them.
const STATED: i32 = 100_000;
const STATED_BY: i32 = 200;

/// Common words, so that it matches most facts in the namespace.
const QUESTION: &str = "What does service-42 depend on?";

struct Times(Vec<Duration>);

impl Times {
    fn percentile(&self, percent: usize) -> Duration {
        self.0[(self.0.len() - 1) * percent / 100]
    }
}

/// The middle of several runs.
fn middle<T: Copy>(mut values: Vec<T>, order: impl Fn(&T, &T) -> std::cmp::Ordering) -> T {
    values.sort_by(order);
    values[values.len() / 2]
}

fn sorted(mut samples: Vec<Duration>) -> Times {
    samples.sort();
    Times(samples)
}

/// Reports every run and returns the middle median and 99th percentile.
fn summarize(name: &str, runs: &[Times]) -> (Duration, Duration) {
    println!("{name}:");
    for run in runs {
        println!(
            "  median {:?}, p95 {:?}, p99 {:?}, slowest {:?}",
            run.percentile(50),
            run.percentile(95),
            run.percentile(99),
            run.percentile(100)
        );
    }
    let at = |percent| {
        middle(
            runs.iter().map(|run| run.percentile(percent)).collect(),
            Duration::cmp,
        )
    };
    (at(50), at(99))
}

/// Fills ten namespaces with facts and episodes and returns the first.
async fn add_memory(owner: &mut PgConnection) -> String {
    let mut names = Vec::new();
    for _ in 0..NAMESPACES {
        let declaration = declare_example(Sensitivity::High).await;
        names.push(declaration.namespaces[0].name.clone());
    }
    // The counts are set directly, because the triggers would take minutes.
    for statement in [
        "INSERT INTO crucible_entities (namespace, name, entity_type)
         SELECT namespace, 'service-' || n, 'service'
         FROM unnest($1::text[]) AS namespace, generate_series(1, 1000) AS n",
        "INSERT INTO crucible_facts
             (namespace, pack, subject_id, predicate, object_id, statement, valid_from,
              supporting_episode_count, independent_source_count, last_supported_at)
         SELECT s.namespace, n.governing_pack, s.id, 'depends_on', o.id,
                s.name || ' depends on ' || o.name, now() - i * interval '1 hour', 1 + i % 4,
                1 + i % 3, now()
         FROM crucible_entities s
         JOIN crucible_namespaces n ON n.namespace = s.namespace
         CROSS JOIN generate_series(1, 10) AS i
         JOIN crucible_entities o ON o.namespace = s.namespace
             AND o.name = 'service-' || (1 + (substr(s.name, 9)::int + i * 7) % 1000)
         WHERE s.namespace = ANY ($1)",
        "INSERT INTO crucible_episodes
             (namespace, source, source_event_id, content, content_hash, occurred_at,
              ingestion_mode)
         SELECT ($1::text[])[1 + n % 10], 'bench', n::text,
                'service-' || n % 1000 || ' ' || repeat('episode ', 50), n::text,
                now() - n * interval '1 minute', 'user_authored_seed'
         FROM generate_series(1, 100000) AS n",
    ] {
        sqlx::query(statement)
            .bind(&names)
            .execute(&mut *owner)
            .await
            .expect("add memory");
    }
    for table in ["entities", "facts", "episodes", "episode_search"] {
        owner
            .execute(format!("VACUUM ANALYZE crucible_{table}").as_str())
            .await
            .expect("vacuum");
    }
    for table in ["crucible_facts", "crucible_episodes"] {
        let rows: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&mut *owner)
            .await
            .expect("count");
        assert_eq!(rows, i64::from(ROWS), "{table}");
    }
    names.swap_remove(0)
}

/// Adds records that nobody has calibrated yet, with five stated facts each.
async fn add_stated_facts(owner: &mut PgConnection) {
    let declaration = declare_example(Sensitivity::Low).await;
    let namespace = &declaration.namespaces[0].name;
    for number in (0..STATED_BY).step_by(10) {
        grant_trust(&format!("bench-{number}"), namespace).await;
    }
    for statement in [
        "INSERT INTO crucible_episodes
             (namespace, source, source_event_id, content, content_hash, occurred_at,
              principal_id, principal_type, ingestion_mode)
         SELECT $1, 'bench', n::text, 'observation ' || n, n::text, now(),
                'bench-' || n % $3, 'agent', 'agent_observation'
         FROM generate_series(0, $2 / 5 - 1) AS n",
        // Principal p states the facts of group p / 20, over and over.
        "INSERT INTO crucible_stated_facts
             (id, namespace, episode_id, principal_id, pack, subject, subject_type, predicate,
              object, object_type)
         SELECT gen_random_uuid(), e.namespace, e.id, e.principal_id, n.governing_pack,
                'group-' || (e.source_event_id::int % $3) / 20 || '-service-'
                    || (e.source_event_id::int / $3) * 5 + i,
                'service', 'depends_on', 'database-' || i, 'database'
         FROM crucible_episodes e
         JOIN crucible_namespaces n USING (namespace)
         CROSS JOIN generate_series(0, 4) AS i
         WHERE e.namespace = $1 AND $2 > 0",
    ] {
        sqlx::query(statement)
            .bind(namespace)
            .bind(STATED)
            .bind(STATED_BY)
            .execute(&mut *owner)
            .await
            .expect("add stated facts");
    }
    for table in ["episodes", "stated_facts"] {
        owner
            .execute(format!("VACUUM ANALYZE crucible_{table}").as_str())
            .await
            .expect("vacuum");
    }
}

/// Reads 50 rows through an index. The queries name the namespace, as engine
/// code does, so both roles run the same one.
async fn read(connection: &mut PgConnection, query: &str, namespace: &str) -> Duration {
    let started = Instant::now();
    let rows = sqlx::query(query)
        .bind(namespace)
        .fetch_all(connection)
        .await
        .expect("read");
    let elapsed = started.elapsed();
    assert_eq!(rows.len(), 50);
    elapsed
}

/// The cost of row-level security for one query, in percent.
async fn rls_cost(owner: &mut PgConnection, name: &str, query: &str, namespace: &str) -> f64 {
    let mut costs = Vec::new();
    for _ in 0..RUNS {
        let mut app = support::app().await;
        app.execute("BEGIN READ ONLY").await.expect("begin");
        authorize(&mut app, namespace, "episodic").await;
        // Alternating, so that anything else on the computer affects both.
        let (mut limited, mut unlimited) = (Vec::new(), Vec::new());
        for round in 0..WARM_UP + SAMPLES {
            let with = read(&mut app, query, namespace).await;
            let without = read(owner, query, namespace).await;
            if round >= WARM_UP {
                limited.push(with);
                unlimited.push(without);
            }
        }
        let (limited, unlimited) = (sorted(limited), sorted(unlimited));
        let (with, without) = (limited.percentile(50), unlimited.percentile(50));
        let cost = (with.as_secs_f64() / without.as_secs_f64() - 1.0) * 100.0;
        println!("{name}: {with:?} with row-level security, {without:?} without, {cost:+.1}%");
        costs.push(cost);
    }
    middle(costs, f64::total_cmp)
}

#[tokio::main]
async fn main() -> ExitCode {
    apply_migrations(&MIGRATOR, &url("DATABASE_URL"))
        .await
        .expect("migrate");
    let mut owner = owner().await;
    let namespace = add_memory(&mut owner).await;
    let granted = record_agent(&mut owner, &namespace, "unverified").await;
    grant_trust(&granted, &namespace).await;
    let established = record_agent(&mut owner, &namespace, "established").await;

    let pool = create_pool(&url("CRUCIBLE_APP_DATABASE_URL"), 0).expect("valid URL");
    drop(pool.acquire().await.expect("connect"));
    let gate = Gate::new(config(), pool.clone());
    let unlimited = Limits {
        per_principal: NonZeroU32::MAX,
        overall: NonZeroU32::MAX,
    };
    let engine = Engine::serve(gate.clone(), pool, unlimited).await;
    let request = |principal: &str, requested_depth| GateRequest {
        principal_type: PrincipalType::Agent,
        principal_id: principal.to_owned(),
        role_class: "reader".to_owned(),
        declared_task: Some("measure".to_owned()),
        namespace: namespace.clone(),
        requested_depth,
    };

    println!("{ROWS} facts and {ROWS} episodes in {NAMESPACES} namespaces");
    let mut runs = Vec::new();
    let mut timed_out = 0;
    for _ in 0..RUNS {
        let mut samples = Vec::with_capacity(SAMPLES);
        for round in 0..WARM_UP + SAMPLES {
            let request = request(&granted, Depth::Semantic);
            let started = Instant::now();
            let authorization = gate.authorize(request).await;
            let elapsed = started.elapsed();
            match authorization.decision.outcome {
                Outcome::Pass { .. } => {
                    let access = authorization.access.expect("access");
                    access.finish().await.expect("finish");
                }
                Outcome::Reject {
                    reason: RejectReason::LookupTimedOut,
                } => timed_out += 1,
                other => panic!("unexpected outcome {other:?}"),
            }
            if round >= WARM_UP {
                samples.push(elapsed);
            }
        }
        runs.push(sorted(samples));
    }
    let (gate_median, _) = summarize("Gate decision with a grant", &runs);
    println!("  over the 50 ms limit, including warm-up: {timed_out}");

    let episodes_cost = rls_cost(
        &mut owner,
        "Read 50 episodes",
        "SELECT id, content FROM crucible_episodes
         WHERE namespace = $1 AND deleted_at IS NULL AND trusted
         ORDER BY occurred_at DESC LIMIT 50",
        &namespace,
    )
    .await;
    let facts_cost = rls_cost(
        &mut owner,
        "Read 50 facts",
        "SELECT id, statement FROM crucible_facts
         WHERE namespace = $1 AND superseded_by IS NULL ORDER BY subject_id LIMIT 50",
        &namespace,
    )
    .await;

    let mut thinks = Vec::new();
    for (principal, depth) in [(&granted, Depth::Semantic), (&established, Depth::Episodic)] {
        let mut runs = Vec::new();
        for _ in 0..RUNS {
            let mut samples = Vec::with_capacity(THINK_SAMPLES);
            for round in 0..20 + THINK_SAMPLES {
                let arguments = json!({
                    "query": QUESTION, "namespace": namespace, "role_class": "reader",
                    "declared_task": "measure", "requested_depth": depth,
                });
                let request = engine.think(principal, &arguments);
                let started = Instant::now();
                let answer = result(request).await;
                let elapsed = started.elapsed();
                let items = answer["structuredContent"]["package"]["items"].as_array();
                assert_eq!(items.map(Vec::len), Some(20));
                if round >= 20 {
                    samples.push(elapsed);
                }
            }
            runs.push(sorted(samples));
        }
        let name = format!("crucible_think over HTTP at {} depth", depth.as_str());
        thinks.push(summarize(&name, &runs));
    }

    let mut runs = Vec::new();
    for run in 0..RUNS {
        let mut samples = Vec::with_capacity(THINK_SAMPLES);
        for round in 0..20 + THINK_SAMPLES {
            let facts: Vec<_> = (0..3)
                .map(|n| {
                    json!({"subject": format!("service-{round}"), "subject_type": "service",
                           "predicate": "depends_on", "object": format!("service-{n}"),
                           "object_type": "service"})
                })
                .collect();
            let arguments = json!({
                "namespace": namespace, "role_class": "reader", "declared_task": "measure",
                "kind": "agent_observation", "event_id": format!("{run}-{round}"),
                "occurred_at": "2026-12-01T10:00:00Z",
                "record": {"tool": "measure", "output": "episode ".repeat(50),
                           "outcome": "succeeded"},
                "facts": facts,
            });
            let request = engine.learn(&established, &arguments);
            let started = Instant::now();
            let answer = result(request).await;
            let elapsed = started.elapsed();
            assert_eq!(answer["structuredContent"]["recorded"], true, "{answer}");
            if round >= 20 {
                samples.push(elapsed);
            }
        }
        runs.push(sorted(samples));
    }
    let (learn_median, _) = summarize("crucible_learn over HTTP with three facts", &runs);

    add_stated_facts(&mut owner).await;
    let mut calibrator = calibrator().await;
    let mut calibration = Vec::new();
    for name in ["from scratch", "again, with nothing new"] {
        let started = Instant::now();
        let changes = calibrate(&mut calibrator, &trust_config(), PATIENCE)
            .await
            .expect("calibrate");
        calibration.push(started.elapsed());
        println!(
            "Calibrating {STATED} stated facts {name}: {:?}",
            started.elapsed()
        );
        println!("  {changes:?}");
        assert_eq!(changes == Changes::default(), calibration.len() == 2);
    }

    let (entries, bytes): (i64, i64) = sqlx::query_as(
        "SELECT count(*), pg_total_relation_size('crucible_audit_log') FROM crucible_audit_log",
    )
    .fetch_one(&mut owner)
    .await
    .expect("audit log size");
    println!(
        "Audit log: {} bytes an entry with its indexes, over {entries} entries",
        bytes / entries
    );

    let mut met = true;
    for (target, ok) in [
        (
            "gate median under 1 ms",
            gate_median < Duration::from_millis(1),
        ),
        (
            "row-level security adds less than 5% to reading episodes",
            episodes_cost < 5.0,
        ),
        (
            "row-level security adds less than 5% to reading facts",
            facts_cost < 5.0,
        ),
        (
            "crucible_think median under 25 ms",
            thinks
                .iter()
                .all(|(median, _)| *median < Duration::from_millis(25)),
        ),
        (
            "crucible_think 99th percentile under 100 ms",
            thinks
                .iter()
                .all(|(_, p99)| *p99 < Duration::from_millis(100)),
        ),
        (
            "crucible_learn median under 25 ms",
            learn_median < Duration::from_millis(25),
        ),
        (
            "calibrating 100,000 stated facts from scratch under a minute",
            calibration[0] < Duration::from_secs(60),
        ),
    ] {
        println!("{}: {target}", if ok { "met" } else { "MISSED" });
        met &= ok;
    }
    if met {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
