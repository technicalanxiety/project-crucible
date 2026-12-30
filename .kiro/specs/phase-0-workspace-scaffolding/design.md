# Design Document: Phase 0 Workspace Scaffolding

## Overview

Phase 0 turns the existing partial Project Crucible repository into a compiling, reproducible, and automatically validated foundation for Phase 1. The existing root workspace manifest, crate manifests, and empty `src`, `tests`, `migrations`, and workflow directories remain the starting point. Implementation fills those locations rather than replacing the two-crate architecture.

The design has five cooperating layers:

1. **Rust workspace foundation** — stable Rust, edition 2024, explicit library and binary targets, exact direct dependency constraints, and a committed lockfile.
2. **Executable observability and health** — shared behavior for structured tracing, startup events, engine readiness, and Ollama connectivity diagnostics.
3. **Database lifecycle tooling** — a pinned `sqlx-cli` wrapper, reversible migrations, deterministic fixtures, and an isolated integration-test runner.
4. **Local service topology** — Docker Compose for PostgreSQL 16 with pgvector and pgAudit, Ollama, the engine, and Caddy, with readiness-based startup ordering and persistent development volumes.
5. **Automation and evidence** — GitHub Actions and a single aggregate validation command that identify the failing check and return a nonzero status.

Phase 0 does not implement Phase 1 domain schema, confidence gates, ingestion, retrieval, or dashboard behavior. The only HTTP application endpoint introduced here is a readiness endpoint needed to validate the service topology.

### Design Goals

- Preserve the existing `crucible-engine` and `crucible-cli` workspace membership and Rust 2024 declarations.
- Make dependency and tool resolution deterministic enough that stale manifests or lockfiles fail before compilation.
- Use the same PostgreSQL image, migration directory, and migration wrapper in development, CI, and integration tests.
- Distinguish container startup from service readiness and gate dependent operations on health.
- Keep all workflows non-interactive and cleanup-safe.
- Produce actionable failures that name the stage, component, or migration that failed.

### Non-Goals

- Production orchestration, TLS certificates, or production secret management.
- A Phase 1 application schema beyond a reversible Phase 0 migration used to establish required extensions and validate migration mechanics.
- Downloading an Ollama model; connectivity succeeds when the model-list response is valid but empty.
- Building a general task runner or adding a third Rust workspace package.

### Research Findings and Design Consequences

- Docker Compose supports waiting for declared dependencies to become healthy. The stack therefore uses long-form `depends_on` conditions instead of relying on container start order alone ([Docker Compose startup order](https://docs.docker.com/compose/how-tos/startup-order/)).
- SQLx CLI compares migration history with a migration source and supports applying pending migrations. The wrapper fixes `--source crucible-engine/migrations` for every migration operation ([sqlx-cli migration documentation](https://github.com/launchbadge/sqlx/blob/main/sqlx-cli/README.md)).
- pgAudit must be loaded at PostgreSQL startup before the extension is created. The database image and command therefore install pgAudit and set `shared_preload_libraries=pgaudit`; the migration creates the extension ([pgAudit documentation](https://github.com/pgaudit/pgaudit/blob/main/README.md)).
- pgvector publishes PostgreSQL Docker variants. The custom database image derives from a versioned PostgreSQL 16 pgvector image and adds the PostgreSQL 16 pgAudit package ([pgvector project](https://github.com/pgvector/pgvector)).
- Ollama exposes model discovery at `GET /api/tags`. Connectivity validation targets that endpoint and treats `{ "models": [] }` as valid ([Ollama list-models API](https://docs.ollama.com/api/tags)).
- Caddy's `reverse_proxy` directive is the direct mechanism for forwarding the public health path to the engine ([Caddy reverse proxy documentation](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy)).
- GitHub Actions has a standard Rust build-and-test workflow model; this design adds locked mode and warning denial to that model ([GitHub Rust automation guide](https://docs.github.com/en/actions/use-cases-and-examples/building-and-testing/building-and-testing-rust)).

Content derived from external sources was rephrased for compliance with licensing restrictions.

## Architecture

### System Context

```mermaid
flowchart LR
    Developer[Developer or CI] --> Validate[scripts/phase0/validate.sh]
    Validate --> Cargo[Cargo workspace checks]
    Validate --> IT[Isolated integration harness]
    Validate --> Stack[Development Compose smoke]

    Client[Local client] --> Caddy[Caddy :8080]
    Caddy -->|/health| Engine[crucible-engine :8080]
    Engine --> Postgres[(PostgreSQL 16)]
    Engine --> Ollama[Ollama :11434]

    IT --> TestProject[Unique Compose project]
    TestProject --> TestDB[(Ephemeral PostgreSQL 16)]
    TestProject --> TestRunner[Rust test runner]

    Migration[scripts/phase0/migrate.sh] --> SQLx[exact sqlx-cli]
    SQLx --> Postgres
    SQLx --> TestDB
```

### Architectural Decisions

#### AD-1: Keep exactly two workspace packages

The root `Cargo.toml` remains a resolver-2 workspace containing only `crucible-engine` and `crucible-cli`. Tooling is implemented with repository scripts and existing binaries rather than an `xtask` crate, because Requirement 1 defines the two crates as the complete workspace package set.

#### AD-2: Commit dependency resolutions, but follow the stable toolchain channel

`rust-toolchain.toml` declares channel `stable`, profile `minimal`, and components `clippy` and `rustfmt`. This deliberately follows the requirement's moving stable channel rather than pinning a Rust release. Reproducibility for package dependencies comes from exact direct constraints and committed `Cargo.lock`; CI always uses `--locked`.

Every direct registry dependency in ordinary, development, build, target-specific, and workspace dependency tables uses Cargo's exact requirement syntax, for example `version = "=x.y.z"`. Path and Git dependencies are not registry dependencies and are classified separately by the validator. Git dependencies, if introduced later, must pin a `rev`, but that is outside the exact registry-version rule.

#### AD-3: Use one canonical service topology and additive test configuration

`compose.yaml` defines the development services and named persistent volumes. `compose.test.yaml` adds a test-runner service, removes host-facing concerns, and is always launched under a generated Compose project name. Compose project scoping supplies unique container, network, and volume names without duplicating service definitions.

#### AD-4: Put probes in project-owned executables where possible

The engine image contains an engine healthcheck command and an Ollama smoke command implemented in Rust. This avoids assuming that the minimal runtime image contains `curl`, `jq`, or a shell. The Caddy image is a small project-owned derivative that includes a fixed HTTP probe utility for its container healthcheck. Ollama readiness uses the image's own CLI against its local API.

#### AD-5: Make migrations the owner of extension creation

The custom database image installs extension binaries and preloads pgAudit. The first reversible Phase 0 migration executes `CREATE EXTENSION IF NOT EXISTS vector` and `CREATE EXTENSION IF NOT EXISTS pgaudit`; its down migration drops those extensions. A one-shot migration service completes before normal engine startup. This keeps database state governed by the same migration history in development and tests.

#### AD-6: Use scripts as stable public workflow interfaces

Developers and CI call versioned repository scripts, not ad hoc Docker or SQLx commands. Scripts validate prerequisites, print a stage label before work, preserve the original exit code, and perform cleanup through exit traps.

### Runtime Topology

```mermaid
flowchart TD
    DB[postgres service] -->|service_healthy| Migrate[migrate one-shot service]
    DB -->|service_healthy| Engine[engine service]
    Migrate -->|service_completed_successfully| Engine
    Engine -->|service_healthy| Caddy[caddy service]
    Ollama[ollama service] -->|service_healthy| Smoke[Ollama smoke execution]
    Engine -->|service_healthy| Smoke
```

The required long-running services are:

| Compose service | Responsibility | Persistence | Readiness test |
|---|---|---|---|
| `postgres` | PostgreSQL 16 system of record with pgvector and pgAudit binaries | Project-scoped named `postgres-data` volume | `pg_isready` against the configured database and user |
| `ollama` | Local inference HTTP API | Project-scoped named `ollama-data` volume | `ollama list` succeeds against the local server |
| `engine` | Rust application process and `/health` endpoint | None | Engine binary probes `http://127.0.0.1:8080/health` |
| `caddy` | Local reverse proxy on host port 8080 | None | HTTP probe of Caddy's own `/health`, which must traverse to engine |

The stack also defines a one-shot `migrate` service using the Rust/tooling image. It waits for PostgreSQL health, applies migrations, and exits. The engine waits for both PostgreSQL health and successful migration completion. Migration failure therefore prevents the engine and Caddy from becoming ready.

### Planned File Layout

```text
project-crucible/
├── Cargo.toml                         # existing resolver-2, two-member workspace
├── Cargo.lock                         # committed resolved graph
├── rust-toolchain.toml                # stable + clippy + rustfmt
├── compose.yaml                       # canonical development topology
├── compose.test.yaml                  # isolated test-runner override
├── .env.example                       # non-secret local defaults
├── .github/workflows/
│   └── phase0.yml                     # push and pull-request validation
├── config/
│   └── Caddyfile                      # /health and application reverse proxy
├── docker/
│   ├── engine/Dockerfile              # reproducible multi-stage Rust image
│   ├── postgres/Dockerfile            # pgvector PostgreSQL 16 + pgAudit
│   └── caddy/Dockerfile               # pinned Caddy + health probe utility
├── scripts/phase0/
│   ├── common.sh                      # stage logging, prerequisites, cleanup helpers
│   ├── check-exact-dependencies.py    # stdlib TOML manifest validator
│   ├── migrate.sh                     # new/info/run/revert/verify interface
│   ├── integration-test.sh            # isolated DB test command
│   ├── stack-smoke.sh                 # service and extension checks
│   └── validate.sh                    # aggregate Phase 0 suite
├── crucible-engine/
│   ├── Cargo.toml                     # exact versions; lib + default bin
│   ├── migrations/
│   │   ├── <timestamp>_extensions.up.sql
│   │   └── <timestamp>_extensions.down.sql
│   ├── src/
│   │   ├── lib.rs                     # exports health, ollama, telemetry
│   │   ├── main.rs                    # server entry point and probe subcommands
│   │   ├── health.rs                  # health response and local probe
│   │   ├── ollama.rs                  # /api/tags client and response validation
│   │   └── telemetry.rs               # engine tracing initialization
│   └── tests/
│       ├── database_harness.rs        # DB version, extensions, fixture behavior
│       └── fixtures/phase0.sql        # deterministic fixture data
└── crucible-cli/
    ├── Cargo.toml                     # exact versions and tracing JSON feature
    └── src/
        ├── main.rs                    # CLI entry point and startup event
        └── telemetry.rs               # CLI tracing initialization
```

Timestamped migration names are created only by the migration wrapper. The exact timestamp is implementation-generated and is not prescribed by the design.

### Development Stack Startup Sequence

1. Compose creates the project network and persistent development volumes.
2. PostgreSQL starts with pgAudit in `shared_preload_libraries` and `pgaudit.log=ddl,write`.
3. PostgreSQL health succeeds only after accepting connections.
4. The one-shot migration service verifies the exact SQLx CLI version and applies ordered migrations from `crucible-engine/migrations`.
5. The engine starts only after database health and successful migrations, initializes tracing, emits its startup event, and binds the health endpoint.
6. Caddy starts only after the engine becomes healthy and proxies `/health` without rewriting the path.
7. Ollama starts independently and becomes healthy when its API responds through `ollama list`.
8. Smoke validation waits for engine and Ollama health, then executes the engine image's Ollama smoke command inside the running engine service network context.

## Components and Interfaces

### 1. Rust Workspace and Target Contracts

#### Root workspace

The root manifest retains:

```toml
[workspace]
resolver = "2"
members = ["crucible-engine", "crucible-cli"]
```

No wildcard member is used. `cargo metadata --locked --format-version 1` must report exactly those two package names.

#### Engine crate

The existing package declaration remains edition 2024. Conventional paths supply:

- `src/lib.rs` — a library target named `crucible_engine`.
- `src/main.rs` — an executable target named `crucible-engine`.

The executable supports three modes through one argument parser:

- no subcommand / `serve` — start the HTTP service;
- `healthcheck --url <url>` — bounded readiness probe used by the container healthcheck;
- `ollama-smoke --url <url>` — bounded model-list connectivity validation.

A single binary keeps the runtime image and probes aligned and avoids introducing an extra package.

#### CLI crate

`src/main.rs` supplies the `crucible-cli` executable. Phase 0 only establishes command parsing, tracing initialization, version reporting, and a successful no-op/help path; business commands remain out of scope.

### 2. Tracing Subsystem

Each executable owns a thin `telemetry` module with the same public contract:

```rust
pub enum TracingInit {
    Installed,
    AlreadyInstalled,
}

pub fn init_tracing(env_var: &str, default_filter: &str)
    -> Result<TracingInit, TracingError>;
```

Behavior:

1. Read `RUST_LOG` (the supplied `env_var`).
2. If absent, construct an `info` filter.
3. If present but syntactically invalid, return `TracingError::InvalidFilter` before application work.
4. Configure JSON output with timestamp, level, target, and message fields.
5. Install with a non-panicking `try_init` path.
6. Map an already-installed global subscriber to `TracingInit::AlreadyInstalled`; do not terminate or panic.
7. Immediately after a successful or controlled-already-installed result, each entry point emits a startup event with fields `event="startup"`, `executable`, and `version=env!("CARGO_PKG_VERSION")` before command or server work.

The duplicated modules are intentionally small because making the CLI depend on the engine library would couple bootstrap tooling to the full service dependency graph. Tests enforce equivalent behavior.

### 3. Engine Health Interface

`GET /health` returns HTTP 200 and JSON:

```json
{
  "status": "ok",
  "service": "crucible-engine",
  "version": "0.1.0"
}
```

The endpoint confirms that routing, tracing initialization, and the process event loop are operational. Database readiness is established before engine startup by Compose and migrations; Phase 1 may later deepen the endpoint.

The local `healthcheck` command uses a short request timeout and exits:

- `0` for HTTP 200 plus a valid payload with `status="ok"`;
- nonzero for connection, timeout, status, or payload errors.

### 4. Ollama Connectivity Interface

The library interface separates transport from validation:

```rust
pub async fn check_ollama(
    client: &reqwest::Client,
    base_url: &Url,
    timeout: Duration,
) -> Result<OllamaConnectivity, OllamaConnectivityError>;

pub struct OllamaConnectivity {
    pub model_count: usize,
}
```

The command constructs `http://ollama:11434/api/tags` from the service base URL, sets a 10-second overall request timeout and a connection timeout no greater than 10 seconds, requires a successful HTTP status, and deserializes a top-level object containing a `models` array. Array entries may contain additional fields. An empty array returns `Ok { model_count: 0 }`.

Errors are categorized and rendered without credentials or response bodies:

- `ResolutionOrConnection` — DNS, refused connection, or route failure;
- `Timeout` — bounded attempt exceeded;
- `HttpStatus { status }` — non-success response, including the status code;
- `InvalidJson` — malformed JSON or absent/wrong-type `models` field.

The smoke script runs `docker compose exec -T engine crucible-engine ollama-smoke --url http://ollama:11434`, which proves resolution and transport from the actual engine service container and Compose network.

### 5. Exact Dependency Validator

`scripts/phase0/check-exact-dependencies.py` uses Python's standard-library TOML parser and accepts repository root as its only optional argument. It scans:

- `[dependencies]`, `[dev-dependencies]`, and `[build-dependencies]`;
- target-specific forms of those tables;
- `[workspace.dependencies]` if introduced later;
- all workspace package manifests discovered from the root member list.

For each direct registry dependency:

- string form must match `=<major>.<minor>.<patch>` with an optional semver pre-release/build suffix;
- table form must contain a `version` value matching that exact form;
- renamed packages are reported under both the local key and `package` name;
- a dependency with `path` is classified as local and excluded from the registry rule;
- a dependency with `git` is classified as Git and excluded from the registry rule;
- a registry dependency with omitted version, wildcard, caret, tilde, comparison, range, or bare version fails.

Failure output uses `path:table:dependency: reason`, allowing CI annotations and local diagnosis. The command accumulates all violations and exits once with nonzero status.

Lockfile consistency is a separate check: `cargo metadata --workspace --locked --format-version 1`. Any manifest change that requires lockfile modification causes this command to fail, enforcing lockfile updates in the same change set.

### 6. GitHub Actions Pipeline

`.github/workflows/phase0.yml` triggers on all `push` and `pull_request` events. Permissions are read-only unless checkout requires the platform default. Third-party actions are pinned to immutable commit SHAs.

The workflow contains two jobs:

#### `rust-quality`

1. Check out the repository.
2. Install/select the stable toolchain from `rust-toolchain.toml`, including Clippy.
3. Restore a cache keyed by OS, toolchain identity, and `Cargo.lock` hash.
4. Run exact dependency validation.
5. Run `cargo metadata --workspace --locked --format-version 1`.
6. Run `cargo build --workspace --all-targets --locked`.
7. Run `cargo clippy --workspace --all-targets --locked -- -D warnings`.
8. Run `cargo test --workspace --all-targets --locked`.

Each is a separately named step, so GitHub identifies which gate returned nonzero.

#### `phase0-integration`

1. Depend on `rust-quality`.
2. Install the exact `sqlx-cli` release declared by the repository tooling with PostgreSQL support and locked installation dependencies.
3. Run the isolated integration-test harness.
4. Run Compose rendering and stack smoke validation, including PostgreSQL version/extensions, Caddy proxying, and Ollama connectivity.
5. Always run Compose cleanup for the generated CI project name.

The split gives fast Rust feedback while still exercising the full Phase 0 foundation.

### 7. SQLx CLI and Migration Workflow

`scripts/phase0/migrate.sh` is the only supported SQLx migration entry point. It defines one exact `SQLX_CLI_VERSION`, compatible with the exact `sqlx` crate release in the manifests, and checks `sqlx --version` before database operations. A missing or different version fails with the exact install command rather than silently using another executable.

All operations pass `--source "$REPO_ROOT/crucible-engine/migrations"` and require `DATABASE_URL` except `new`:

| Command | SQLx operation | Contract |
|---|---|---|
| `migrate.sh new <name>` | `sqlx migrate add -r` | Validate a non-empty safe name and create ordered up/down files |
| `migrate.sh info` | `sqlx migrate info` | Display applied and pending status |
| `migrate.sh run` | `sqlx migrate run` | Apply all pending migrations in order |
| `migrate.sh revert` | `sqlx migrate revert` | Revert the latest applied migration |
| `migrate.sh verify` | composed workflow | Run, inspect, revert, confirm pending, rerun, and prove idempotency |

`verify` performs:

1. Wait for PostgreSQL health.
2. Record migration status.
3. Apply pending migrations.
4. Revert the latest applied migration.
5. Record status and require the reverted migration to be pending.
6. Apply pending migrations again.
7. Capture a schema-only fingerprint.
8. Run migrations a second time, require no pending migrations, capture another fingerprint, and require equality.

SQLx's migration checksum/history errors flow through unchanged after the wrapper prints the failing stage. The extension migration up file creates `vector` and `pgaudit`; the down file drops them in dependency-safe order.

### 8. Isolated Integration-Test Harness

`scripts/phase0/integration-test.sh` is the single non-interactive database-test command. It:

1. Creates a sanitized project identifier from `CRUCIBLE_TEST_PROJECT` or a generated timestamp/process/random suffix.
2. Exports the identifier as `COMPOSE_PROJECT_NAME`.
3. Registers an exit trap that runs `docker compose -f compose.yaml -f compose.test.yaml down --volumes --remove-orphans` and preserves the original status.
4. Renders and validates the merged Compose configuration.
5. Starts only the PostgreSQL service and waits for health.
6. Runs migration `verify` against the project-scoped database.
7. Applies all migrations for the final test state.
8. Loads `crucible-engine/tests/fixtures/phase0.sql` exactly once into the isolated database.
9. Runs locked database-dependent Rust tests through the test-runner service on the project network.
10. Exits with the first failing stage's nonzero code; cleanup runs for success, failure, and interruption.

The test override does not assign global `name:` values to containers, networks, or volumes. Compose therefore prefixes every resource with the generated project identifier. Distinct identifiers cannot share containers, default networks, named volumes, or database state. Development volumes are never mounted into test projects.

Fixtures are deterministic SQL with fixed identifiers and values. The fixture loader executes only after migrations and before tests. Tests that do not need fixtures remain normal Rust unit tests and run in the fast quality job.

### 9. PostgreSQL 16 Image and Configuration

`docker/postgres/Dockerfile` derives from an immutable pgvector image variant tied to PostgreSQL major version 16 and adds the matching PostgreSQL 16 pgAudit package. The base image is pinned by release tag and digest; the pgAudit package version is an explicit build argument resolved to one package version. Build failure is preferable to silently upgrading either extension.

The Compose command supplies:

```text
-c shared_preload_libraries=pgaudit
-c pgaudit.log=ddl,write
-c pgaudit.log_relation=on
-c logging_collector=off
```

Logs remain on standard error for `docker compose logs`. Secrets come from environment variables or a local uncommitted `.env`, with documented non-production defaults in `.env.example`.

Post-migration verification queries:

- `SHOW server_version_num` and requires `160000 <= value < 170000`;
- `SHOW shared_preload_libraries` and requires the parsed list to contain `pgaudit`;
- `SHOW pgaudit.log` and requires both `ddl` and `write` classes;
- `pg_extension` and requires installed `vector` and `pgaudit` rows;
- `pg_available_extensions` to distinguish missing binaries from migration failure.

### 10. Compose and Caddy Configuration

`compose.yaml` contains no obsolete top-level version key. Service images and build bases use immutable tags/digests chosen during implementation. Environment variables include:

- `POSTGRES_DB`, `POSTGRES_USER`, `POSTGRES_PASSWORD`;
- `DATABASE_URL=postgres://...@postgres:5432/...` for engine and migration service;
- `OLLAMA_BASE_URL=http://ollama:11434`;
- `RUST_LOG`, defaulting to `info`.

`config/Caddyfile` listens on `:8080` and reverse proxies requests, including `/health`, to `engine:8080`. The Caddy container healthcheck requests `http://127.0.0.1:8080/health`; success proves both Caddy readiness and upstream engine routing. The host maps one configurable local port to Caddy. PostgreSQL and Ollama need not be host-published for engine communication; an optional loopback-only database port may be enabled through a development override if direct SQL access is needed.

Compose validation first runs `docker compose config --quiet`. A project-owned configuration check then inspects rendered JSON/YAML and requires:

- all four required services;
- all four healthchecks;
- PostgreSQL and Ollama health-gated engine/smoke dependencies;
- database and Ollama named volumes;
- engine and Caddy dependency relationships;
- required environment variables and pgAudit startup settings.

Missing keys are reported by logical name and document path.

### 11. Aggregate Phase 0 Validation

`scripts/phase0/validate.sh` is the aggregate non-interactive entry point. It uses strict shell settings, prints a numbered stage banner, and stops on the first failure:

1. Validate prerequisites and tool versions.
2. Validate exact direct dependency declarations.
3. Validate locked Cargo metadata and exact workspace membership.
4. Build all workspace packages and targets in locked mode.
5. Run Clippy for all packages and targets with warnings denied.
6. Run all locked Rust tests.
7. Render and structurally validate Compose configuration.
8. Run the isolated integration harness, including PostgreSQL 16, extension, migration, fixture, and isolation checks.
9. Start the complete local stack under a generated validation project.
10. Verify PostgreSQL major version, pgvector, pgAudit preload/configuration, and migration state.
11. Request Caddy's public health path and compare the service/version fields with the direct engine response.
12. Execute Ollama connectivity validation from the engine container.
13. Tear down validation resources while preserving the persistent default development project.

Every helper uses the same `run_stage <id> <description> <command>` convention. A failure prints `FAILED [<id>] <description>` to standard error and returns the original command status. Cleanup failure is also reported; it replaces the exit code only when the primary work succeeded.

## Data Models

Phase 0 data models are operational contracts rather than domain entities.

### Workspace Dependency Record

```text
DependencyRecord
- manifest_path: path
- table_path: string
- local_name: string
- package_name: optional string
- source_kind: Registry | Path | Git
- version_requirement: optional string
```

`source_kind=Registry` requires an exact complete semantic version. Validation emits one `DependencyViolation` per invalid record.

### Service Health Payload

```text
HealthResponse
- status: "ok"
- service: "crucible-engine"
- version: semantic-version string
```

The response is intentionally stable and minimal so Caddy and container probes can validate it without depending on future domain state.

### Ollama Model-List Payload

```text
OllamaTagsResponse
- models: list of model metadata values
```

Only the top-level object and list type are required for connectivity. Model metadata is not persisted, and an empty list is valid.

### Tracing Event Fields

Every structured event contains formatter-provided `timestamp`, `level`, and `target`, plus an event message. Startup events add:

```text
StartupEvent
- event: "startup"
- executable: "crucible-engine" | "crucible-cli"
- version: package version
```

### Migration State

SQLx owns the durable migration history table. Repository code treats each migration as:

```text
MigrationDescriptor
- version: ordered integer/timestamp
- description: string
- checksum: bytes
- applied: boolean
- reversible: boolean (up and down files present)
```

The wrapper does not create a second migration registry.

### Integration Run Context

```text
IntegrationRun
- project_id: sanitized unique string
- compose_files: [compose.yaml, compose.test.yaml]
- database_url: service-network URL
- cleanup_registered: boolean
- primary_exit_status: integer
```

No run context is persisted after cleanup.

### Configuration Variables

| Variable | Consumer | Default/constraint |
|---|---|---|
| `RUST_LOG` | Engine, CLI | `info` when absent; invalid syntax is an initialization error |
| `DATABASE_URL` | Engine, SQLx, tests | Required for DB operations; service hostname is `postgres` in Compose |
| `OLLAMA_BASE_URL` | Engine smoke | `http://ollama:11434` in Compose |
| `POSTGRES_DB` | PostgreSQL | Non-production local default in `.env.example` |
| `POSTGRES_USER` | PostgreSQL | Non-production local default in `.env.example` |
| `POSTGRES_PASSWORD` | PostgreSQL | Required by Compose interpolation; never logged |
| `COMPOSE_PROJECT_NAME` | Test/validation harness | Generated and sanitized; caller override allowed for reproducibility |
| `SQLX_CLI_VERSION` | Migration tooling | Repository-owned exact value; caller override is rejected |

## Error Handling

### Error-Handling Principles

- Fail before dependent work when prerequisites, configuration, migration, or fixtures are invalid.
- Preserve the original nonzero status through cleanup.
- Name the failed stage and component.
- Do not log database passwords, full database URLs, authorization headers, or arbitrary external response bodies.
- Bound network operations and health waits.
- Use controlled Rust `Result` values rather than panics for expected initialization and connectivity failures.

### Failure Matrix

| Failure | Detection | Response |
|---|---|---|
| Missing Rust target or manifest error | `cargo metadata --locked` | Stop and identify Cargo stage/package |
| Non-exact registry dependency | TOML validator | List every manifest/table/dependency violation; nonzero exit |
| Stale or absent lockfile | locked Cargo metadata/build | Stop before compilation or service work |
| Build, lint, or test failure | Cargo exit status | Preserve status; GitHub marks named step failed |
| Wrong/missing SQLx CLI | version preflight | Print required exact installation command; do not migrate |
| Unhealthy PostgreSQL | bounded Compose `--wait`/inspection | Print service status and recent database logs; cleanup |
| Migration failure | SQLx nonzero status | Print migration stage and SQLx migration identifier; block engine/tests |
| Revert/idempotency mismatch | status and schema fingerprint assertions | Report expected and actual migration state; nonzero exit |
| Fixture load failure | `psql` transactional execution | Roll back fixture transaction; skip tests; cleanup |
| Test project collision | generated/supplied project validation | Reject unsafe identifier; generated identifiers include uniqueness components |
| Missing extension binaries | `pg_available_extensions` query | Identify `vector` or `pgaudit` as unavailable |
| pgAudit not preloaded | `SHOW shared_preload_libraries` | Identify preload configuration failure and stop |
| Engine tracing filter invalid | telemetry initialization | Emit concise stderr diagnostic before application work; exit nonzero |
| Duplicate tracing initialization | `try_init` result | Return `AlreadyInstalled`; continue without panic |
| Engine readiness failure | binary health probe | Distinguish timeout, transport, HTTP status, and payload failure |
| Ollama DNS/connection failure | typed reqwest source | Emit connectivity diagnostic without response body |
| Ollama non-success status | status check | Include HTTP status; nonzero exit |
| Ollama malformed JSON | deserialization | Identify response validation failure; nonzero exit |
| Missing Compose configuration | rendered config validator | Print missing logical key and document path |
| Caddy proxy failure | Caddy health/public health request | Report proxy stage and show bounded Caddy/engine logs |
| Cleanup failure after success | trap finalization | Report cleanup and return nonzero |
| Cleanup failure after primary failure | trap finalization | Retain primary status and append cleanup diagnostic |

## Testing Strategy

### Property-Based Testing Assessment

Property-based testing is not included for Phase 0. The feature is predominantly workspace configuration, infrastructure wiring, external-process orchestration, and deterministic smoke behavior. Repeating Docker, PostgreSQL, GitHub Actions, or configuration checks across generated values would add cost without meaningful input-space coverage. Pure parsing and response logic is better covered by focused example and boundary tests. Accordingly, this design intentionally omits a Correctness Properties section and uses unit, integration, smoke, and configuration tests.

### Unit Tests

#### Exact dependency validator

Use table-driven temporary manifests to cover:

- exact string and table versions;
- bare, caret, tilde, wildcard, comparison, and range versions;
- omitted registry versions;
- path and Git classifications;
- development, build, target-specific, and workspace tables;
- multiple violations with precise locations.

#### Tracing

Because the global subscriber is process-wide, test filter parsing independently and run installation/duplicate-install scenarios in isolated test processes. Verify absent `RUST_LOG` maps to `info`, malformed filters return a typed error, and a second initialization is controlled.

#### Health and Ollama logic

- Health payload has the required stable fields.
- HTTP 200 plus non-empty models returns the correct count.
- HTTP 200 plus an empty models array succeeds.
- Non-success statuses preserve the status code.
- Malformed JSON, missing `models`, and wrong-type `models` return `InvalidJson`.
- Delayed mock responses exceed the configured timeout and return `Timeout`.

### Cargo and Configuration Tests

- `cargo metadata --workspace --locked` confirms manifests, two-package membership, and lock consistency.
- `cargo build --workspace --all-targets --locked` confirms library and binaries compile.
- `cargo clippy --workspace --all-targets --locked -- -D warnings` enforces lint cleanliness.
- `cargo test --workspace --all-targets --locked` executes all Rust tests.
- `docker compose config --quiet` confirms syntactic Compose validity.
- The rendered-config validator confirms required services, healthchecks, dependencies, volumes, and pgAudit settings.
- `caddy validate` confirms Caddyfile syntax before stack startup.

### Integration Tests

The isolated harness verifies with one project-scoped PostgreSQL 16 instance:

1. Database becomes healthy.
2. Migration status can be read.
3. Pending migrations apply in order.
4. Latest migration reverts and becomes pending.
5. Reapplication succeeds.
6. A second application reports no pending work and preserves the schema fingerprint.
7. Fixture data loads and can be queried by Rust tests.
8. PostgreSQL major version is 16.
9. `vector` and `pgaudit` are installed, and pgAudit is preloaded/configured.
10. Cleanup removes project containers, network, and volumes.

An isolation test launches two harness preparations with distinct explicit project identifiers, writes a marker only in one database, and verifies the second cannot observe it. The test then tears down both projects.

### Full-Stack Smoke Tests

- Start the complete stack with bounded readiness waits.
- Request the engine health endpoint directly inside the network.
- Request the same path through Caddy and require matching service/version data.
- Restart PostgreSQL and Ollama services within the development project and verify their named-volume sentinel data persists.
- Execute the Ollama model-list request from the engine container and accept zero or more models.
- Force representative failures in automated tests: unreachable Ollama host, mock non-success status, malformed JSON, omitted Compose key, and invalid direct dependency range.

### CI Test Allocation

| Test category | `rust-quality` | `phase0-integration` |
|---|---:|---:|
| Exact dependency and lock checks | Yes | Precondition |
| Build, Clippy, Rust unit tests | Yes | No duplicate run |
| Compose/Caddy syntax | Optional fast precheck | Yes |
| Migration lifecycle | No | Yes |
| PostgreSQL version/extensions | No | Yes |
| Fixture-backed Rust tests | No | Yes |
| Caddy and Ollama smoke | No | Yes |
| Cleanup/isolation | No | Yes |

## Requirements Traceability

| Requirement | Design coverage | Validation evidence |
|---|---|---|
| 1.1–1.11 Rust workspace and targets | AD-1, AD-2, file layout, Rust Workspace and Target Contracts | Toolchain inspection, metadata, locked all-target build |
| 2.1–2.6 reproducible dependencies | AD-2, Exact Dependency Validator, aggregate stages 2–3 | Validator fixtures, exact scan, `cargo metadata --locked` |
| 3.1–3.8 GitHub Actions gates | GitHub Actions Pipeline | Named push/PR workflow steps and nonzero job status |
| 4.1–4.9 migration workflow | AD-5, SQLx CLI and Migration Workflow | `migrate.sh verify` against PostgreSQL 16 |
| 5.1–5.7 integration harness | AD-3, Isolated Integration-Test Harness | One command, fixture-backed tests, cleanup and two-project isolation test |
| 6.1–6.18 local Compose stack | Runtime Topology, PostgreSQL Image, Compose and Caddy Configuration | Rendered config checks, health waits, extension queries, persistence smoke |
| 7.1–7.7 tracing initialization | Tracing Subsystem | Isolated tracing tests and structured startup log assertions |
| 8.1–8.7 Ollama connectivity | Ollama Connectivity Interface | Mock transport tests plus engine-container Compose smoke |
| 9.1–9.13 aggregate validation | Aggregate Phase 0 Validation | Single `validate.sh` result with stage-specific failure output |

## Design Review Notes

The design resolves Phase 0 without expanding workspace membership or implementing Phase 1 behavior. If review identifies a missing business requirement rather than a design defect, return to `requirements.md` before creating implementation tasks. After design approval, the next workflow phase will create `tasks.md`; no implementation is part of this design phase.
