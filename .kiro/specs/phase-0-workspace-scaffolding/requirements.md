# Requirements Document

## Introduction

Project Crucible Phase 0 establishes the reproducible development, validation, and local-service foundation required before Phase 1 schema and gate work begins. The repository already contains a root Cargo workspace manifest, `crucible-engine` and `crucible-cli` package manifests declaring Rust 2024, and planned engine module directories. The inspected baseline does not yet contain Rust source targets, a Cargo lockfile, exact dependency constraints, CI workflows, migrations, integration tests, Docker Compose or Caddy configuration, tracing initialization, or Ollama connectivity validation. These requirements preserve the useful partial scaffolding while defining the verifiable completion state for Phase 0.

## Glossary

- **Phase_0_System**: The complete Project Crucible workspace scaffolding, automation, local service stack, and validation capability delivered by this feature.
- **Rust_Toolchain**: The compiler, Cargo package manager, Clippy linter, and Rust standard-library components selected for Project Crucible.
- **Stable_Channel**: The most recent generally available Rust release exposed through the official `stable` release channel at toolchain installation or update time.
- **Rust_Workspace**: The root Cargo workspace in the Project Crucible repository.
- **Workspace_Package**: A Rust package registered as a member of the Rust_Workspace.
- **Engine_Crate**: The `crucible-engine` Workspace_Package, which provides the Project Crucible runtime library and executable.
- **CLI_Crate**: The `crucible-cli` Workspace_Package, which provides the Project Crucible command-line executable.
- **Dependency_Policy**: The rules governing direct Rust dependency declarations and resolution reproducibility.
- **Exact_Version_Constraint**: A Cargo dependency requirement that permits one complete package version and no compatible version range.
- **Cargo_Lockfile**: The repository-tracked `Cargo.lock` file containing the resolved transitive Rust dependency graph.
- **CI_Pipeline**: The GitHub Actions workflow that validates Project Crucible changes.
- **Migration_Workflow**: The developer and CI procedure for inspecting, creating, applying, and reverting database migrations with `sqlx-cli`.
- **Migration_Directory**: The `crucible-engine/migrations` directory containing ordered SQL migration files.
- **Integration_Test_Harness**: The automated test setup that provisions an isolated database, applies migrations, loads fixtures, executes integration tests, and removes test resources.
- **Test_Fixture**: Deterministic test data or setup used by integration tests.
- **Compose_Stack**: The Docker Compose application used for local Project Crucible service orchestration and smoke validation.
- **Engine_Service**: The containerized Engine_Crate executable in the Compose_Stack.
- **Database_Service**: The PostgreSQL 16 service in the Compose_Stack.
- **Vector_Extension**: The `vector` PostgreSQL extension supplied by pgvector.
- **Audit_Extension**: The `pgaudit` PostgreSQL extension loaded through PostgreSQL shared preload configuration.
- **Inference_Service**: The Ollama service in the Compose_Stack.
- **Reverse_Proxy_Service**: The Caddy service in the Compose_Stack.
- **Service_Health_Check**: A machine-executable probe that reports whether a Compose_Stack service is ready for dependent operations.
- **Tracing_Subsystem**: The `tracing` and `tracing-subscriber` initialization used by Rust executables to emit diagnostic events.
- **Structured_Log_Event**: A log record containing machine-readable timestamp, severity level, target, and message fields.
- **Connectivity_Smoke_Test**: The automated validation that sends an HTTP request from the Engine_Service to the Inference_Service and verifies the response.
- **Phase_0_Validation_Suite**: The aggregate, non-interactive validation commands that establish whether the Phase_0_System satisfies the build, lint, test, migration, service, and connectivity requirements.

## Requirements

### Requirement 1: Rust 2024 Workspace and Crate Targets

**User Story:** As a Project Crucible developer, I want a stable Rust 2024 workspace with explicit engine and CLI targets, so that subsequent phases can add code to a compiling foundation.

#### Acceptance Criteria

1. THE Rust_Toolchain SHALL select the Stable_Channel.
2. THE Rust_Toolchain SHALL provide the Clippy component.
3. THE Rust_Workspace SHALL use Cargo feature resolver version 2.
4. THE Rust_Workspace SHALL register the Engine_Crate and CLI_Crate as the complete set of Workspace_Packages.
5. THE Engine_Crate SHALL declare Rust edition 2024.
6. THE Engine_Crate SHALL provide a compilable library target.
7. THE Engine_Crate SHALL provide a compilable executable target.
8. THE CLI_Crate SHALL declare Rust edition 2024.
9. THE CLI_Crate SHALL provide a compilable executable target.
10. WHEN Cargo metadata is requested from the repository root, THE Rust_Workspace SHALL return metadata for the Engine_Crate and CLI_Crate without manifest errors.
11. WHEN the Rust_Workspace is built from the repository root, THE Rust_Workspace SHALL compile every Workspace_Package successfully.

### Requirement 2: Reproducible Dependency Resolution

**User Story:** As a Project Crucible maintainer, I want exact dependency declarations and a committed resolution, so that local and CI builds use the same dependency graph.

#### Acceptance Criteria

1. THE Dependency_Policy SHALL require an Exact_Version_Constraint for every direct registry dependency in dependency, development-dependency, and build-dependency sections.
2. THE Cargo_Lockfile SHALL record the complete resolved dependency graph for the Rust_Workspace.
3. WHEN a direct Rust dependency changes, THE Dependency_Policy SHALL require the Cargo_Lockfile update in the same change set.
4. WHEN CI_Pipeline Cargo commands consume dependencies, THE CI_Pipeline SHALL enforce the Cargo_Lockfile with Cargo locked mode.
5. IF a direct registry dependency uses a range, wildcard, or omitted version, THEN THE Phase_0_Validation_Suite SHALL report the manifest location and return a nonzero status.
6. IF the Cargo_Lockfile differs from the workspace manifests, THEN THE Phase_0_Validation_Suite SHALL return a nonzero status.

### Requirement 3: GitHub Actions Quality Gates

**User Story:** As a Project Crucible maintainer, I want automated build, lint, and test checks on repository changes, so that regressions are detected before integration.

#### Acceptance Criteria

1. WHEN a pull request targets a repository branch, THE CI_Pipeline SHALL execute the Phase 0 quality gates.
2. WHEN a commit is pushed to a repository branch, THE CI_Pipeline SHALL execute the Phase 0 quality gates.
3. THE CI_Pipeline SHALL build all Workspace_Packages and all Cargo targets in locked mode.
4. THE CI_Pipeline SHALL run Clippy for all Workspace_Packages and all Cargo targets in locked mode.
5. THE CI_Pipeline SHALL treat each Clippy warning as a CI_Pipeline failure.
6. THE CI_Pipeline SHALL run all Rust_Workspace tests in locked mode.
7. THE CI_Pipeline SHALL use the Stable_Channel.
8. IF a build, Clippy, or test command returns a nonzero status, THEN THE CI_Pipeline SHALL report a failed quality gate.

### Requirement 4: sqlx-cli Migration Workflow

**User Story:** As a Project Crucible developer, I want a reproducible `sqlx-cli` migration workflow, so that database changes can be created and validated consistently before Phase 1.

#### Acceptance Criteria

1. THE Migration_Workflow SHALL use `sqlx-cli` at one Exact_Version_Constraint compatible with the Rust_Workspace `sqlx` dependency.
2. THE Migration_Workflow SHALL use the Migration_Directory as the source of ordered SQL migrations.
3. WHEN a developer requests a named migration, THE Migration_Workflow SHALL create a new ordered migration file in the Migration_Directory.
4. WHEN the Database_Service reports healthy, THE Migration_Workflow SHALL display applied and pending migration status.
5. WHEN pending migrations exist and the Database_Service reports healthy, THE Migration_Workflow SHALL apply every pending migration in order.
6. WHEN the latest applied migration is reverted, THE Migration_Workflow SHALL update migration status to identify the reverted migration as pending.
7. WHEN all migrations are applied a second time, THE Migration_Workflow SHALL report no pending migrations without changing the database schema.
8. IF a migration cannot be applied, THEN THE Migration_Workflow SHALL return a nonzero status and identify the failed migration.
9. WHEN migration validation executes, THE Migration_Workflow SHALL use PostgreSQL major version 16.

### Requirement 5: Isolated Integration-Test Harness

**User Story:** As a Project Crucible developer, I want an automated integration-test harness, so that database-dependent behavior can be validated without a manually provisioned database.

#### Acceptance Criteria

1. THE Integration_Test_Harness SHALL provide one non-interactive command that executes database-dependent Rust tests.
2. WHEN the Integration_Test_Harness starts, THE Integration_Test_Harness SHALL provision a PostgreSQL 16 test database isolated from persistent development data.
3. WHEN the test database reports healthy, THE Integration_Test_Harness SHALL apply the Migration_Workflow before executing database-dependent tests.
4. WHEN migrations complete, THE Integration_Test_Harness SHALL load deterministic Test_Fixtures before executing tests that require fixture data.
5. WHEN database-dependent tests finish, THE Integration_Test_Harness SHALL remove resources created for the test run.
6. IF database provisioning, migration, or fixture loading fails, THEN THE Integration_Test_Harness SHALL return a nonzero status before reporting test success.
7. WHEN two test runs use distinct generated project identifiers, THE Integration_Test_Harness SHALL isolate each run's containers, network, volume, and database state.

### Requirement 6: Full Local Docker Compose Stack

**User Story:** As a Project Crucible developer, I want the complete local service topology in Docker Compose, so that service integration matches the documented Project Crucible architecture.

#### Acceptance Criteria

1. THE Compose_Stack SHALL define the Engine_Service, Database_Service, Inference_Service, and Reverse_Proxy_Service.
2. THE Database_Service SHALL run PostgreSQL major version 16.
3. THE Database_Service SHALL provide the Vector_Extension.
4. THE Database_Service SHALL preload the Audit_Extension at PostgreSQL startup.
5. THE Database_Service SHALL configure the Audit_Extension to emit data-definition and write audit classes to PostgreSQL logs.
6. WHEN the Database_Service initializes a new development database, THE Database_Service SHALL make the Vector_Extension available in that database.
7. WHEN the Database_Service initializes a new development database, THE Database_Service SHALL make the Audit_Extension available in that database.
8. THE Inference_Service SHALL expose the Ollama HTTP API to the Engine_Service through the Compose_Stack network.
9. THE Reverse_Proxy_Service SHALL proxy application requests to the Engine_Service through the Compose_Stack network.
10. WHEN a client requests the configured health path from the Reverse_Proxy_Service, THE Reverse_Proxy_Service SHALL return the Engine_Service health response.
11. THE Compose_Stack SHALL define a Service_Health_Check for the Database_Service.
12. THE Compose_Stack SHALL define a Service_Health_Check for the Inference_Service.
13. THE Compose_Stack SHALL define a Service_Health_Check for the Engine_Service.
14. THE Compose_Stack SHALL define a Service_Health_Check for the Reverse_Proxy_Service.
15. WHILE the Database_Service is not healthy, THE Compose_Stack SHALL delay Engine_Service startup.
16. WHILE the Inference_Service is not healthy, THE Compose_Stack SHALL delay Connectivity_Smoke_Test execution.
17. WHEN persistent development services restart, THE Compose_Stack SHALL retain PostgreSQL and Ollama data in named volumes.
18. IF required Compose_Stack configuration is absent, THEN THE Phase_0_Validation_Suite SHALL return a nonzero status identifying the absent configuration.

### Requirement 7: Rust Tracing Initialization

**User Story:** As a Project Crucible operator, I want consistent tracing initialization in Rust executables, so that startup and service behavior produce actionable diagnostics.

#### Acceptance Criteria

1. WHEN the Engine_Crate executable starts, THE Tracing_Subsystem SHALL initialize before application work begins.
2. WHEN the CLI_Crate executable starts, THE Tracing_Subsystem SHALL initialize before command work begins.
3. THE Engine_Crate SHALL emit Structured_Log_Events.
4. THE Tracing_Subsystem SHALL read the active severity filter from an environment variable.
5. WHEN the severity-filter environment variable is absent, THE Tracing_Subsystem SHALL use `info` severity as the default filter.
6. IF tracing initialization is attempted more than once in one process, THEN THE Tracing_Subsystem SHALL return a controlled initialization result without terminating the process unexpectedly.
7. WHEN either Rust executable starts successfully, THE Tracing_Subsystem SHALL emit one startup event identifying the executable name and version.

### Requirement 8: Ollama Connectivity Smoke Validation

**User Story:** As a Project Crucible developer, I want automated proof that the engine container can reach Ollama, so that local inference networking failures are detected during Phase 0 validation.

#### Acceptance Criteria

1. WHEN the Engine_Service and Inference_Service report healthy, THE Connectivity_Smoke_Test SHALL send an HTTP request from the Engine_Service network context to the Ollama model-list endpoint by Compose_Stack service name.
2. WHEN Ollama returns a successful HTTP status and valid JSON, THE Connectivity_Smoke_Test SHALL return a zero status.
3. THE Connectivity_Smoke_Test SHALL complete each connection attempt within 10 seconds.
4. IF the Inference_Service cannot be resolved or reached, THEN THE Connectivity_Smoke_Test SHALL return a nonzero status with a connectivity diagnostic.
5. IF Ollama returns a non-success HTTP status, THEN THE Connectivity_Smoke_Test SHALL return a nonzero status containing the HTTP status.
6. IF Ollama returns malformed JSON, THEN THE Connectivity_Smoke_Test SHALL return a nonzero status identifying response validation failure.
7. WHEN no Ollama model is installed, THE Connectivity_Smoke_Test SHALL accept a valid empty model list as a successful connectivity result.

### Requirement 9: Aggregate Phase 0 Validation

**User Story:** As a Project Crucible maintainer, I want a deterministic Phase 0 validation suite, so that Phase 1 begins only after the foundation is demonstrably operational.

#### Acceptance Criteria

1. THE Phase_0_Validation_Suite SHALL validate Rust_Workspace metadata.
2. THE Phase_0_Validation_Suite SHALL validate exact direct dependency declarations.
3. THE Phase_0_Validation_Suite SHALL validate the Cargo_Lockfile.
4. THE Phase_0_Validation_Suite SHALL build all Workspace_Packages.
5. THE Phase_0_Validation_Suite SHALL run Clippy with warnings treated as errors.
6. THE Phase_0_Validation_Suite SHALL execute all Rust_Workspace tests.
7. THE Phase_0_Validation_Suite SHALL validate the rendered Docker Compose configuration.
8. THE Phase_0_Validation_Suite SHALL verify the Database_Service major version.
9. THE Phase_0_Validation_Suite SHALL verify Vector_Extension availability.
10. THE Phase_0_Validation_Suite SHALL verify Audit_Extension preload and availability.
11. THE Phase_0_Validation_Suite SHALL execute the Migration_Workflow against an isolated database.
12. THE Phase_0_Validation_Suite SHALL execute the Connectivity_Smoke_Test.
13. IF any Phase_0_Validation_Suite check fails, THEN THE Phase_0_Validation_Suite SHALL return a nonzero status identifying the failed check.
