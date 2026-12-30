# Implementation Plan: Phase 0 Workspace Scaffolding

## Overview

This plan completes the existing partial Project Crucible scaffold without replacing its established two-crate architecture. The root `Cargo.toml` already declares resolver 2 and exactly the `crucible-engine` and `crucible-cli` members; both package manifests already declare Rust 2024 but currently use non-exact dependency ranges. The crate `src` directories, engine `migrations` and `tests` directories, `.github/workflows`, and `config` directory already exist but are empty. The remaining toolchain, lockfile, Compose, Docker, script, source, migration, fixture, and CI artifacts must be created.

Each numbered leaf task is a self-contained prompt for the spec-task-execution agent. The dependency graph orders shared foundations before consumers, separates tasks that could contend for the same files, and exposes parallel work only where artifacts are independent. Tests are required rather than optional because each test task supplies acceptance evidence for Phase 0. Property-based tests are omitted because the approved design determined that infrastructure, configuration, orchestration, and bounded smoke behavior are better validated with unit, integration, configuration, and smoke tests.

## Tasks

- [ ] 1. Establish reproducible Rust workspace foundations
  - [ ] 1.1 Complete the existing toolchain and Cargo dependency baseline
    - Preserve the existing root resolver-2 workspace and its exact two-member list.
    - Add `rust-toolchain.toml` selecting stable Rust with the minimal profile, Clippy, and rustfmt.
    - Replace every direct registry dependency and development dependency in both existing crate manifests with researched, mutually compatible exact `=major.minor.patch` constraints; retain Rust edition 2024 and the features required by the approved design.
    - Generate and retain the root `Cargo.lock`, and verify locked metadata reports exactly `crucible-engine` and `crucible-cli` without manifest errors.
    - _Requirements: 1.1, 1.2, 1.3, 1.4, 1.5, 1.8, 1.10, 2.1, 2.2, 2.3, 2.4, 2.6_

  - [x] 1.2 Implement and test exact dependency-policy validation
    - Create `scripts/phase0/check-exact-dependencies.py` to discover workspace manifests and validate ordinary, development, build, target-specific, and workspace dependency tables using the standard-library TOML parser.
    - Accept exact registry versions only; classify path and Git dependencies separately; report every violation as `path:table:dependency: reason` and return nonzero when violations exist.
    - Add table-driven automated tests using temporary manifests for accepted exact forms, every rejected range form, omitted versions, renamed packages, path/Git classification, target-specific tables, and accumulated diagnostic locations.
    - Add a locked metadata check that fails when manifests and `Cargo.lock` diverge.
    - _Requirements: 2.1, 2.3, 2.5, 2.6, 9.1, 9.2, 9.3, 9.13_

- [ ] 2. Implement executable observability, health, and connectivity behavior
  - [x] 2.1 Implement the engine tracing subsystem
    - Create the engine telemetry module with typed installed/already-installed outcomes and typed invalid-filter errors.
    - Read `RUST_LOG`, default to `info`, configure JSON events with timestamp, level, target, and message fields, and use a non-panicking global initialization path.
    - Keep startup-event emission available to the engine entry point without starting application work in this module.
    - _Requirements: 7.1, 7.3, 7.4, 7.5, 7.6_

  - [x] 2.2 Implement the engine health interface
    - Create the engine health module with the stable `status`, `service`, and package-version payload and an Axum `GET /health` handler.
    - Implement a bounded local health probe that distinguishes connection, timeout, HTTP-status, and payload-validation failures and returns process-usable success/failure results.
    - _Requirements: 6.10, 6.13, 9.13_

  - [x] 2.3 Implement typed Ollama connectivity validation
    - Create the engine Ollama module with transport separated from model-list response validation.
    - Request `/api/tags` through a supplied base URL, enforce connection and overall attempt bounds of at most 10 seconds, accept empty model arrays, and return the model count for valid responses.
    - Categorize resolution/connection, timeout, non-success status, and malformed/missing/wrong-type JSON failures without exposing credentials or arbitrary response bodies.
    - _Requirements: 8.1, 8.2, 8.3, 8.4, 8.5, 8.6, 8.7_

  - [ ] 2.4 Wire the engine library and executable targets
    - Create `crucible-engine/src/lib.rs` to export the health, Ollama, and telemetry interfaces without introducing another workspace package.
    - Create `crucible-engine/src/main.rs` with `serve`, `healthcheck --url`, and `ollama-smoke --url` modes.
    - Initialize tracing before mode-specific work, emit one structured startup event containing executable name and package version, serve `/health`, and map probe error categories to actionable diagnostics and nonzero exits.
    - Confirm the conventional files provide both the compilable `crucible_engine` library target and `crucible-engine` executable target.
    - _Requirements: 1.6, 1.7, 1.10, 1.11, 6.10, 6.13, 7.1, 7.3, 7.4, 7.5, 7.7, 8.1, 8.2, 8.3, 8.4, 8.5, 8.6, 8.7_

  - [x] 2.5 Implement the CLI executable and tracing startup contract
    - Create the CLI telemetry module with the same environment-filter, structured-output, typed-error, and duplicate-initialization behavior as the engine contract.
    - Create `crucible-cli/src/main.rs` with command parsing, version/help or successful no-op behavior, tracing initialization before command work, and one structured startup event containing executable name and package version.
    - Confirm the conventional source file provides the compilable `crucible-cli` executable target.
    - _Requirements: 1.8, 1.9, 1.10, 1.11, 7.2, 7.4, 7.5, 7.6, 7.7_

  - [ ] 2.6 Add targeted Rust tests for tracing, health, and Ollama behavior
    - Add engine tests for the stable health payload, successful non-empty and empty Ollama model lists, HTTP status preservation, malformed/missing/wrong-type JSON, connection failures, and bounded timeout behavior using local mocks rather than external Ollama calls.
    - Test tracing filter parsing independently and duplicate global initialization in isolated test processes for both executables; verify absent `RUST_LOG` selects `info` and invalid syntax returns a controlled error.
    - Assert startup events expose executable and version fields without relying on log presentation order.
    - Run locked targeted tests for both crates and correct any implementation defects found.
    - _Requirements: 7.3, 7.4, 7.5, 7.6, 7.7, 8.2, 8.3, 8.4, 8.5, 8.6, 8.7, 9.6_

- [ ] 3. Checkpoint - Ensure all tests pass
  - Ensure all tests pass, ask the user if questions arise.

- [ ] 4. Implement database lifecycle artifacts and service images
  - [ ] 4.1 Create the PostgreSQL 16 pgvector and pgAudit image
    - Create the database Dockerfile from a researched immutable pgvector image tied to PostgreSQL major version 16 and install the matching explicitly versioned PostgreSQL 16 pgAudit package.
    - Keep extension creation out of the image so migrations own database state; make image-build failures explicit rather than silently upgrading extension packages.
    - _Requirements: 4.9, 6.2, 6.3, 6.4, 6.5, 9.8, 9.9, 9.10_

  - [ ] 4.2 Create Caddy proxy configuration and its probe-capable image
    - Create `config/Caddyfile` listening on `:8080` and reverse proxying `/health` and application requests to `engine:8080` without rewriting the health path.
    - Create the pinned Caddy image with a fixed HTTP probe utility so container health validates Caddy and the upstream engine without assuming shell tools in the engine image.
    - Add a non-interactive Caddy configuration-validation command suitable for CI and aggregate validation.
    - _Requirements: 6.9, 6.10, 6.14, 9.7, 9.13_

  - [ ] 4.3 Create reversible extension migrations and deterministic fixtures
    - Add one ordered reversible Phase 0 migration pair under the existing engine migration directory that creates `vector` and `pgaudit` on apply and drops them in dependency-safe order on revert.
    - Add deterministic transactional SQL fixture data under the existing engine test directory with fixed identifiers and values suitable for repeatable fixture-backed queries.
    - Keep Phase 1 domain schema out of the migration and fixture.
    - _Requirements: 4.2, 4.5, 4.6, 4.7, 4.8, 6.6, 6.7, 9.9, 9.10, 9.11_

  - [ ] 4.4 Implement the pinned SQLx migration workflow
    - Create `scripts/phase0/common.sh` with strict execution, named-stage reporting, prerequisite checks, bounded waits, cleanup registration, and original-exit-status preservation helpers for all later scripts.
    - Create `scripts/phase0/migrate.sh` as the supported `new`, `info`, `run`, `revert`, and `verify` interface, using one exact `sqlx-cli` version compatible with the pinned `sqlx` dependency and always selecting `crucible-engine/migrations`.
    - Make `verify` apply migrations, inspect status, revert the latest migration, prove the migration is pending, reapply, rerun with no pending work, and compare schema-only fingerprints for idempotency against PostgreSQL 16.
    - Validate migration names, require `DATABASE_URL` for database operations, identify failed stages/migrations, and print the exact install command when the required CLI is missing or mismatched.
    - _Requirements: 4.1, 4.2, 4.3, 4.4, 4.5, 4.6, 4.7, 4.8, 4.9, 9.11, 9.13_

  - [ ] 4.5 Add fixture-backed database integration tests
    - Create the engine database harness tests to assert PostgreSQL major version 16, installed `vector` and `pgaudit`, pgAudit preload and `ddl,write` classes, and deterministic fixture visibility.
    - Add migration-state assertions needed to distinguish unavailable extension binaries, unapplied migrations, and incorrect preload configuration.
    - Ensure tests consume `DATABASE_URL` and fail clearly when provisioning, migration, or fixture preconditions are absent.
    - _Requirements: 5.3, 5.4, 5.6, 6.2, 6.3, 6.4, 6.5, 6.6, 6.7, 9.8, 9.9, 9.10, 9.11_

  - [ ] 4.6 Create the reproducible engine runtime image
    - Create a pinned multi-stage engine Dockerfile that performs a locked release build and copies only the runtime artifacts required for `serve`, `healthcheck`, and `ollama-smoke` modes.
    - Use the engine binary itself for readiness and smoke probes so the runtime image does not depend on shell, curl, or jq.
    - Preserve startup diagnostics and nonzero probe exits in container execution.
    - _Requirements: 2.4, 6.13, 7.1, 7.3, 7.7, 8.1, 8.2, 8.3_

- [ ] 5. Define and validate the local service topology
  - [ ] 5.1 Create canonical development and isolated-test Compose configurations
    - Create `.env.example` with explicit non-secret local defaults and required interpolation variables; avoid committing production secrets.
    - Create `compose.yaml` defining PostgreSQL 16, Ollama, engine, Caddy, and a one-shot migration service with all approved environment contracts, healthchecks, named development volumes, and readiness/completion-based dependency conditions.
    - Pin all third-party service images, including Ollama, to researched immutable tags and digests; configure PostgreSQL startup with `shared_preload_libraries=pgaudit`, `pgaudit.log=ddl,write`, relation logging, and logs on standard error; expose Ollama to engine by service name and expose only Caddy's configurable host port by default.
    - Create `compose.test.yaml` with a locked Rust test-runner service and no fixed container, network, volume, or project names so generated Compose project identifiers isolate all test resources from development data and concurrent runs.
    - _Requirements: 5.2, 5.7, 6.1, 6.2, 6.3, 6.4, 6.5, 6.8, 6.9, 6.10, 6.11, 6.12, 6.13, 6.14, 6.15, 6.16, 6.17, 9.7_

  - [ ] 5.2 Implement rendered-configuration and full-stack smoke validation
    - Create `scripts/phase0/stack-smoke.sh` to run Compose rendering and inspect the rendered configuration for all required services, healthchecks, dependency conditions, named volumes, environment contracts, proxy wiring, and pgAudit startup settings with logical-path diagnostics.
    - Start a generated validation project with bounded health waits, query PostgreSQL version and extension/preload settings, compare direct engine health with Caddy-proxied health, and execute `ollama-smoke` from the running engine service network context.
    - Accept an empty Ollama model list; categorize connectivity, status, JSON, and timeout failures; show bounded relevant service logs on readiness failure.
    - Tear down validation resources on success, failure, and interruption while preserving the original failure status and the default development project's persistent volumes.
    - _Requirements: 6.1, 6.2, 6.3, 6.4, 6.5, 6.6, 6.7, 6.8, 6.9, 6.10, 6.11, 6.12, 6.13, 6.14, 6.15, 6.16, 6.18, 8.1, 8.2, 8.3, 8.4, 8.5, 8.6, 8.7, 9.7, 9.8, 9.9, 9.10, 9.12, 9.13_

  - [ ] 5.3 Implement the isolated integration-test command
    - Create `scripts/phase0/integration-test.sh` as the one non-interactive database-test entry point, deriving a sanitized unique project identifier unless an explicit safe identifier is supplied.
    - Render the merged Compose files, provision only isolated PostgreSQL resources, wait for health, run migration verification, restore the final applied state, load deterministic fixtures exactly once, and run locked database-dependent Rust tests through the test-runner service.
    - Register cleanup before provisioning, remove project containers/network/volumes/orphans for every exit path, and preserve provisioning, migration, fixture, test, or cleanup failure semantics without reporting false success.
    - _Requirements: 5.1, 5.2, 5.3, 5.4, 5.5, 5.6, 5.7, 9.11, 9.13_

  - [ ] 5.4 Add automated isolation, cleanup, and persistence checks
    - Add a non-interactive harness-validation script that prepares two explicit safe project identifiers concurrently or sequentially, writes a marker in only one database, proves the other cannot observe it, and tears down both projects.
    - Verify each test project receives distinct containers, default network, named volume, and database state, and verify failure injection still triggers cleanup with the primary status preserved.
    - In a separate generated development validation project, write PostgreSQL and Ollama volume sentinels, restart the services, prove sentinel persistence, and then remove only that generated project's resources.
    - _Requirements: 5.2, 5.5, 5.6, 5.7, 6.17, 9.13_

- [ ] 6. Checkpoint - Ensure all tests pass
  - Ensure all tests pass, ask the user if questions arise.

- [ ] 7. Add aggregate automation and continuous integration
  - [ ] 7.1 Implement the aggregate Phase 0 validation entry point
    - Create `scripts/phase0/validate.sh` using the shared stage runner to validate prerequisites, exact dependencies, locked metadata and membership, locked all-target build, Clippy with warnings denied, locked tests, rendered Compose/Caddy configuration, the isolated integration harness, PostgreSQL version/extensions/audit configuration, Caddy proxying, and engine-container Ollama connectivity.
    - Stop on the first failed stage, emit `FAILED [id] description`, preserve the original command status through cleanup, and identify cleanup-only failures when primary work succeeded.
    - Use generated validation project names so the suite cannot alter persistent resources belonging to the default development project.
    - _Requirements: 1.10, 1.11, 2.5, 2.6, 6.18, 9.1, 9.2, 9.3, 9.4, 9.5, 9.6, 9.7, 9.8, 9.9, 9.10, 9.11, 9.12, 9.13_

  - [ ] 7.2 Create the GitHub Actions Phase 0 quality pipeline
    - Create `.github/workflows/phase0.yml` for all push and pull-request events with read-only permissions and immutable commit pins for third-party actions.
    - Add a fast `rust-quality` job selecting the repository stable toolchain and running exact dependency validation, locked metadata, locked all-target build, locked all-target Clippy with `-D warnings`, and locked all-target tests as separately named steps.
    - Add a dependent `phase0-integration` job that installs the repository's exact PostgreSQL-enabled `sqlx-cli`, executes the isolated integration harness and stack smoke validation, and always cleans generated Compose resources.
    - Key dependency caches by operating system, toolchain identity, and lockfile hash without allowing cache state to bypass locked resolution.
    - _Requirements: 2.4, 3.1, 3.2, 3.3, 3.4, 3.5, 3.6, 3.7, 3.8, 4.1, 5.1, 9.13_

- [ ] 8. Execute targeted validation gates
  - [ ] 8.1 Validate the Rust workspace and pure behavior gates
    - Run the dependency-policy test suite, exact dependency scan, locked metadata, locked all-target build, locked all-target Clippy with warnings denied, and locked all-target tests.
    - Confirm metadata contains exactly the engine and CLI packages and that engine exposes a library and executable while CLI exposes an executable.
    - Correct any source, manifest, test, lockfile, or diagnostic defects revealed by these targeted gates, then rerun the affected checks to success.
    - _Requirements: 1.1, 1.2, 1.3, 1.4, 1.5, 1.6, 1.7, 1.8, 1.9, 1.10, 1.11, 2.1, 2.2, 2.5, 2.6, 7.1, 7.2, 7.3, 7.4, 7.5, 7.6, 7.7, 8.2, 8.3, 8.5, 8.6, 8.7, 9.1, 9.2, 9.3, 9.4, 9.5, 9.6_

  - [ ] 8.2 Validate migration and isolated integration behavior
    - Run Compose rendering, Caddy validation, migration lifecycle verification, fixture-backed database tests, two-project isolation checks, cleanup failure injection, and persistence checks against generated project names.
    - Confirm PostgreSQL major version 16, extension availability and installation, pgAudit preload/classes, revert-to-pending behavior, repeat-apply schema stability, deterministic fixture loading, and resource cleanup.
    - Correct any migration, fixture, image, Compose, script, or database-test defects revealed by these targeted gates and rerun the affected checks to success.
    - _Requirements: 4.1, 4.2, 4.3, 4.4, 4.5, 4.6, 4.7, 4.8, 4.9, 5.1, 5.2, 5.3, 5.4, 5.5, 5.6, 5.7, 6.2, 6.3, 6.4, 6.5, 6.6, 6.7, 6.17, 9.7, 9.8, 9.9, 9.10, 9.11_

  - [ ] 8.3 Validate complete service topology and connectivity smoke behavior
    - Run the full-stack smoke script under a generated project name and require all four long-running services to become healthy with migrations completed before engine readiness.
    - Confirm direct and Caddy-proxied health payloads agree and execute Ollama model-list validation from the engine container by Compose service name.
    - Exercise representative automated failure cases for an omitted required Compose key, unreachable Ollama endpoint, non-success response, malformed JSON, and timeout; correct defects and rerun smoke validation to success.
    - _Requirements: 6.1, 6.8, 6.9, 6.10, 6.11, 6.12, 6.13, 6.14, 6.15, 6.16, 6.18, 8.1, 8.2, 8.3, 8.4, 8.5, 8.6, 8.7, 9.7, 9.12, 9.13_

- [ ] 9. Run final aggregate Phase 0 validation
  - [ ] 9.1 Execute the complete non-interactive validation suite and resolve failures
    - Run `scripts/phase0/validate.sh` from a clean generated validation project context and require every numbered stage to pass.
    - Verify the suite leaves no generated test/validation containers, networks, or volumes and leaves default development project data untouched.
    - If any stage fails, fix only the responsible implementation or validation artifact, rerun its targeted gate, and rerun the aggregate suite until it succeeds.
    - Record the successful command and stage summary in the task completion result without creating a separate documentation artifact.
    - _Requirements: 1.10, 1.11, 2.5, 2.6, 3.8, 4.8, 5.5, 5.6, 6.18, 8.4, 8.5, 8.6, 9.1, 9.2, 9.3, 9.4, 9.5, 9.6, 9.7, 9.8, 9.9, 9.10, 9.11, 9.12, 9.13_

## Notes

- No task is marked optional: every implementation and test leaf contributes required acceptance evidence for the approved Phase 0 requirements.
- Existing workspace/package declarations and empty directories are modified in place; no third workspace package is introduced.
- Each leaf task should inspect current file contents before editing because prior waves may have refined shared contracts.
- A task may fix defects in files it owns during its targeted checks. Cross-component failures should be reported against the producing predecessor task rather than worked around in a consumer.
- Validation tasks use generated Compose project names and must not remove or mutate persistent resources belonging to the default development project.
- This plan creates implementation prompts only; no feature implementation is part of spec creation.

## Task Dependency Graph

```json
{
  "waves": [
    { "id": 0, "tasks": ["1.1"] },
    { "id": 1, "tasks": ["1.2", "2.1", "2.2", "2.3", "2.5", "4.1", "4.2", "4.3"] },
    { "id": 2, "tasks": ["2.4", "4.4", "4.5"] },
    { "id": 3, "tasks": ["2.6", "4.6"] },
    { "id": 4, "tasks": ["5.1"] },
    { "id": 5, "tasks": ["5.2", "5.3"] },
    { "id": 6, "tasks": ["5.4"] },
    { "id": 7, "tasks": ["7.1"] },
    { "id": 8, "tasks": ["7.2"] },
    { "id": 9, "tasks": ["8.1"] },
    { "id": 10, "tasks": ["8.2"] },
    { "id": 11, "tasks": ["8.3"] },
    { "id": 12, "tasks": ["9.1"] }
  ]
}
```
