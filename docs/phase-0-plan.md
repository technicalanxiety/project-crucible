# Phase 0 Plan: Workspace Scaffolding

This is the working plan for Phase 0 and the only place its status is tracked. [IMPLEMENTATION_PLAN.md](../IMPLEMENTATION_PLAN.md) covers Phases 1–5.

**Goal:** a workspace that builds, tests, migrates a real database and runs the full local stack, all proven by one command, so Phase 1 can start on schema and gate work.

**Out of scope:** Phase 1 schema, gate, ingestion, retrieval, dashboard, TLS, production secrets, and downloading an Ollama model.

## Status

| Step | Delivers | State |
|---|---|---|
| 0 | Workspace, library modules, CLI stub, dependency checker | Done |
| 1 | Foundation fixes | Done |
| 2 | Runnable engine | Done |
| 3 | Database image, roles and migrations | Done |
| 4 | Isolated database tests | Done |
| 5 | Full local stack | Done |
| 6 | One validation command and CI | Done |

## How the work runs

- Steps run in order. Each one ends with its "Done when" checks passing, this table updated, and one commit to `main`. There are no branches before MVP.
- A step that fails its checks is fixed before the next one starts.
- If a decision below proves wrong, update this file in the same commit as the change.

## Decisions

1. **Two crates only:** `crucible-engine` and `crucible-cli`. Tooling is scripts, not a third crate.
2. **Exact versions everywhere.** Direct dependencies use `=x.y.z`, `Cargo.lock` is committed, and every Cargo command that supports it uses `--locked`. The Rust toolchain is pinned to a specific release too: with warnings treated as errors, a floating `stable` can break an unchanged commit when new lints ship.
3. **One TLS stack: rustls.** `reqwest` currently pulls in OpenSSL through its default features while `sqlx` uses rustls. Dropping OpenSSL removes a system library from the engine image.
4. **Logs go to stderr as JSON.** Stdout is reserved for command output.
5. **One engine binary, four modes:** `serve` (default), `migrate`, `healthcheck --url`, `ollama-smoke --url`. Containers use these modes, so the engine image needs no shell, curl or SQLx CLI.
6. **One migration history.** `crucible-engine/migrations` is the only source. The engine's `migrate` mode embeds and applies it. Developers use a pinned `sqlx-cli` through `migrate.sh` to create, inspect and revert migrations.
7. **Migrations own extensions.** The database image installs pgvector and pgAudit and preloads pgAudit. A migration runs `CREATE EXTENSION`.
8. **Two database roles.** The owner role runs migrations. The engine connects as `crucible_app`, which is neither a superuser nor a table owner and has no `BYPASSRLS`. PostgreSQL superusers skip row-level security, so an engine connected as the default user would silently ignore Phase 1's isolation policies.
9. **Database tests run from the host** against a throwaway PostgreSQL container on a random loopback port. This reuses the local Cargo cache and avoids a second Rust build inside a container.
10. **Use stock images where they suffice.** The official Caddy image already includes curl for its health check. Only PostgreSQL and the engine need Dockerfiles. Images are pinned by tag and digest.

## Steps

### Step 1: Foundation fixes

- Pin `rust-toolchain.toml` to the current release (1.97.1).
- Set `reqwest` to `default-features = false` with `json` and `rustls-tls`, then refresh the lockfile.
- Send logs to stderr in both crates.
- Have the CLI validate arguments, `--help` and `--version` without mixing in log lines.

**Done when**
- `cargo tree -i openssl-sys` finds nothing.
- `crucible-cli --version` prints only the version on stdout.
- The dependency checker, formatting, Clippy and all tests pass.

### Step 2: Runnable engine

- Add `crucible-engine/src/main.rs` with `serve`, `healthcheck` and `ollama-smoke`. `migrate` arrives with the first migration in step 3.
- Initialize tracing first, then emit one startup event with the executable name and version.
- Shut down cleanly on SIGTERM and Ctrl-C.
- Give each probe failure (connection, timeout, HTTP status, bad payload) a clear message and a nonzero exit.
- Add process-level tests for both executables: default `info` filter, invalid `RUST_LOG`, startup fields, exit codes, and a running server answering its own `healthcheck`. Add the missing engine test for initializing tracing twice.

**Done when**
- `serve` answers `GET /health` and `healthcheck` against it exits 0.
- Every failure case exits nonzero with its own message, and no message contains credentials or response bodies.

### Step 3: Database image, roles and migrations

- `docker/postgres/Dockerfile`: PostgreSQL 16 pgvector base plus an exact `postgresql-16-pgaudit` package version. The build fails if that version is unavailable.
- An init script creates `crucible_app` from environment-supplied credentials.
- Server settings: `shared_preload_libraries=pgaudit`, `pgaudit.log=ddl,write`, `pgaudit.log_relation=on`, logs on stderr.
- First reversible migration creates `vector` and `pgaudit`. The down file drops them.
- Add the engine's `migrate` mode.
- `compose.yaml` with the `postgres` service, and `compose.test.yaml` for the loopback port. Neither sets fixed container, network or volume names.
- `scripts/phase0/common.sh`: named stages, bounded waits, the throwaway database, and cleanup that preserves the original exit code.
- `scripts/phase0/migrate.sh`: `new`, `info`, `run`, `revert` and `verify`. It requires `sqlx-cli` at the same version as the `sqlx` crate and prints the install command if it is missing or different.
- `verify` applies, reverts, confirms the migration is pending, reapplies, then applies again and compares schema dumps. It reverts real migrations, so it only runs against a throwaway database that the script created.

**Done when**
- `migrate.sh verify` passes on PostgreSQL 16.
- The engine's `migrate` mode and `sqlx-cli` agree on what is applied.
- A deliberately broken migration exits nonzero and is named in the output.

### Step 4: Isolated database tests

- `scripts/phase0/integration-test.sh`: start a uniquely named project, wait for health, run `verify`, load the fixture once, run the database tests, and always clean up.
- `scripts/phase0/harness-check.sh`: test the harness itself with simultaneous runs, a forced failure and a simulated Ctrl-C.
- `crucible-engine/tests/database_harness.rs` and `tests/fixtures/phase0.sql`.
- Without the harness, plain `cargo test` reports the database tests as ignored, never as passed.

**Done when**
- Tests confirm PostgreSQL 16, both extensions, pgAudit preload and log classes, fixture rows, and that `crucible_app` is neither a superuser nor able to bypass row-level security.
- Two runs at the same time cannot see each other's data.
- Success, a forced failure and Ctrl-C all leave no containers, networks or volumes, and the forced failure keeps its exit code.

### Step 5: Full local stack

- `docker/engine/Dockerfile`: multi-stage locked release build, running as a non-root user. Add `.dockerignore` so `target/` and `.env` stay out of the build.
- Extend `compose.yaml` with `ollama`, `migrate` (one-shot), `engine` and `caddy`. PostgreSQL and Ollama use named volumes.
- Startup order: healthy PostgreSQL, completed migration, healthy engine, then Caddy. All four long-running services have health checks.
- `config/Caddyfile` proxies `:8080` to the engine. Only Caddy is published, on a configurable loopback port.
- `.env.example` holds local defaults. Required variables use `${VAR:?message}`, so Compose itself names anything missing.
- `OLLAMA_BASE_URL` can be overridden, so the engine can use Ollama running natively on a Mac, where containers have no GPU access.
- `scripts/phase0/stack-smoke.sh` runs everything below under a throwaway project name.

**Done when**
- All services become healthy, and `/health` through Caddy matches the engine's direct response.
- `ollama-smoke` passes from inside the engine container with no models installed.
- A failed migration keeps the engine from starting.
- PostgreSQL and Ollama data survive a restart.
- A missing required variable fails with its name.
- The default development project and its volumes are untouched.

### Step 6: One validation command and CI

- `scripts/phase0/validate.sh` runs, in order: tool versions, dependency checker and its tests, formatting, locked build, Clippy, Rust tests, then the database harness check and the stack smoke test at the same time. The smoke test also validates the Compose file and Caddyfile. It stops at the first failure and prints `FAILED [stage]`.
- `.github/workflows/phase0.yml` runs on pushes to `main` and on pull requests, with read-only permissions and actions pinned to commit SHAs.
  - `rust-quality`: dependency checker and its tests, formatting, build, Clippy, tests.
  - `database`: `integration-test.sh`, after `rust-quality` passes.
  - `stack-smoke`: manual trigger only, because the Ollama image is about 3.5 GB compressed on x86-64.

**Done when**
- `validate.sh` passes from a clean checkout and leaves nothing behind.
- Breaking any one stage makes it exit nonzero and name that stage.
- `rust-quality` and `database` pass on GitHub, and `stack-smoke` passes once when triggered manually.

Phase 0 was completed on 2026-12-30. Phase 1 is next; see [IMPLEMENTATION_PLAN.md](../IMPLEMENTATION_PLAN.md).

## Rules for every step

- Network calls and health waits have time limits. Ollama and health probes stop within 10 seconds.
- Never log passwords, full database URLs or response bodies from other services.
- Scripts are non-interactive, name the stage that failed, and keep the original exit code through cleanup.
- Test and validation runs use generated project names and never touch development volumes.
