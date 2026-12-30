//! Measures the gate and the cost of row-level security against a real
//! database. Run with `scripts/phase0/measure.sh`. Fails if a target is missed.

#[path = "../tests/support/mod.rs"]
mod support;

use std::{
    process::ExitCode,
    time::{Duration, Instant},
};

use crucible_engine::{
    db::create_pool,
    gate::{Gate, Outcome, RejectReason},
    migrate::{MIGRATOR, apply_migrations},
};
use sqlx::{Executor, PgConnection};
use support::{
    declare_namespace, declare_pack,
    gate::{FLOORS, Setup, config},
    owner, record_agent, url,
};

const EPISODES: i32 = 100_000;
const NAMESPACES: i32 = 10;
const WARM_UP: usize = 500;
const SAMPLES: usize = 2_000;

const GATE_TARGET: Duration = Duration::from_millis(1);
const RLS_TARGET_PERCENT: f64 = 5.0;

struct Times(Vec<Duration>);

impl Times {
    fn new(mut samples: Vec<Duration>) -> Self {
        samples.sort();
        Self(samples)
    }

    fn percentile(&self, percent: usize) -> Duration {
        self.0[(self.0.len() - 1) * percent / 100]
    }

    fn report(&self, name: &str) {
        println!(
            "{name}: median {:?}, p95 {:?}, p99 {:?}, slowest {:?}",
            self.percentile(50),
            self.percentile(95),
            self.percentile(99),
            self.percentile(100)
        );
    }
}

/// Fills ten namespaces, including `namespace`, with 100,000 episodes in all.
async fn add_episodes(owner: &mut PgConnection, namespace: &str) {
    let pack = declare_pack(owner).await;
    let mut names = vec![namespace.to_owned()];
    for _ in 1..NAMESPACES {
        names.push(declare_namespace(owner, &pack, "low", FLOORS).await);
    }
    sqlx::query(
        "INSERT INTO crucible_episodes
             (namespace, source, source_event_id, content, content_hash, occurred_at,
              ingestion_mode)
         SELECT ($1::text[])[1 + n % $2], 'bench', n::text, repeat('episode ', 50), n::text,
                now() - n * interval '1 minute', 'vendor_import'
         FROM generate_series(1, $3) AS n",
    )
    .bind(&names)
    .bind(NAMESPACES)
    .bind(EPISODES)
    .execute(&mut *owner)
    .await
    .expect("add episodes");
    owner
        .execute("VACUUM ANALYZE crucible_episodes")
        .await
        .expect("vacuum");
}

/// Reads the newest episodes. Names the namespace explicitly, as engine code
/// should, so both roles run the same indexed query.
async fn read_recent(connection: &mut PgConnection, namespace: &str) -> Duration {
    let started = Instant::now();
    let rows = sqlx::query(
        "SELECT id, content FROM crucible_episodes
         WHERE namespace = $1 AND deleted_at IS NULL
         ORDER BY occurred_at DESC LIMIT 50",
    )
    .bind(namespace)
    .fetch_all(connection)
    .await
    .expect("read episodes");
    let elapsed = started.elapsed();
    assert_eq!(rows.len(), 50);
    elapsed
}

#[tokio::main]
async fn main() -> ExitCode {
    apply_migrations(&MIGRATOR, &url("DATABASE_URL"))
        .await
        .expect("migrate");
    let mut owner = owner().await;
    let setup = Setup::new("high", FLOORS).await;
    let agent = record_agent(&mut owner, "established").await;
    add_episodes(&mut owner, &setup.namespace).await;

    let pool = create_pool(&url("CRUCIBLE_APP_DATABASE_URL")).expect("valid URL");
    drop(pool.acquire().await.expect("connect"));
    let gate = Gate::new(config(), pool);

    let mut samples = Vec::with_capacity(SAMPLES);
    let mut timed_out = 0;
    for round in 0..WARM_UP + SAMPLES {
        let request = setup.request(&agent);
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
            } => {
                println!("request {round} timed out after {elapsed:?}");
                timed_out += 1;
            }
            other => panic!("unexpected outcome {other:?}"),
        }
        if round >= WARM_UP {
            samples.push(elapsed);
        }
    }
    let gate_times = Times::new(samples);

    // Alternates between the roles so that anything else happening on the
    // computer affects both equally.
    let mut access = gate
        .authorize(setup.request(&agent))
        .await
        .access
        .expect("access");
    let (mut limited, mut unlimited) = (Vec::new(), Vec::new());
    for round in 0..WARM_UP + SAMPLES {
        let with_rls = read_recent(access.connection(), &setup.namespace).await;
        let without_rls = read_recent(&mut owner, &setup.namespace).await;
        if round >= WARM_UP {
            limited.push(with_rls);
            unlimited.push(without_rls);
        }
    }
    let (limited, unlimited) = (Times::new(limited), Times::new(unlimited));
    let overhead = (limited.percentile(50).as_secs_f64() / unlimited.percentile(50).as_secs_f64()
        - 1.0)
        * 100.0;

    println!("{EPISODES} episodes in {NAMESPACES} namespaces, {SAMPLES} samples each");
    gate_times.report("Gate decision");
    println!("Gate decisions over the 50 ms limit, including warm-up: {timed_out}");
    limited.report("Read 50 episodes with row-level security");
    unlimited.report("Read 50 episodes without it");
    println!("Row-level security cost at the median: {overhead:.1}%");

    let mut met = true;
    for (target, ok) in [
        (
            "gate median under 1 ms",
            gate_times.percentile(50) < GATE_TARGET,
        ),
        ("row-level security under 5%", overhead < RLS_TARGET_PERCENT),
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
