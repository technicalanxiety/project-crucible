# Phase 1 Plan: Schema and Confidence Gate

**Status: complete 2026-12-30.**

This is the working plan for Phase 1 and the only place its status is tracked. The specification is [README.md](../README.md). Phase 0 is recorded in [phase-0-plan.md](phase-0-plan.md).

**Goal:** Crucible's own schema for namespaces, roles, principals and episodes, and a gate that decides how deeply a principal may read a namespace. The database enforces that decision, and tests prove it.

**Crucible is its own system.** It isn't a fork or extension of Loom. No Loom code, schema or migration is copied, and nothing here needs Loom to be understood. Each table and rule has to be justified by Crucible's own requirements.

**Out of scope:**
- MCP or REST endpoints, rate limiting, confidence receipts and the audit table (Phase 2).
- Entities, facts and predicates. They are designed in Phase 2, with the pipeline that uses them.
- Ingestion and trust calculation (Phase 3), and declaration commands (Phase 5).

## Status

| Step | Delivers | State |
|---|---|---|
| 1 | Specification matches these decisions | Done |
| 2 | Registry tables | Done |
| 3 | Episodes with row-level security | Done |
| 4 | Gate rules | Done |
| 5 | Gate connected to the database | Done |
| 6 | End-to-end proof and measurements | Done |

Steps run as in Phase 0: in order, each ending with its checks passing, this table updated and one commit to `main`.

## How the gate decides

**Inputs:** principal type, principal ID, role class, declared task, namespace, and requested depth. Depths run from least to most sensitive: procedural, semantic, episodic.

**Reject immediately if:**
1. The principal ID is empty, or an agent or orchestrator gives no declared task.
2. The namespace is not declared.
3. The role class is not registered in the namespace's governing pack.
4. The trust ledger already records this principal ID as a different type.

**Otherwise find the deepest allowed depth.** All three limits apply, and the strictest wins:

| Limit | Rule |
|---|---|
| Sensitivity | The table below, from the namespace's sensitivity and the principal's trust tier |
| Namespace floors | Each tier has a confidence value. A depth is allowed only if that value meets the namespace's declared minimum for it |
| Role | If the principal's tier is below the role's minimum, procedural is the deepest allowed |

| Sensitivity | Unverified | Corroborated | Established |
|---|---|---|---|
| High | reject | semantic | episodic |
| Medium | procedural | semantic | episodic |
| Low | procedural | episodic | episodic |

Tier confidence values: unverified 0.40, corroborated 0.80, established 0.95. A principal not in the ledger is unverified.

**Result:**
- **Pass** if the requested depth is allowed. The gate authorizes exactly what was requested, never more.
- **Narrow** if only a lower depth is allowed. The result states that depth.
- **Reject** if no depth is allowed.

Every result carries the full inputs and each comparison that led to it.

**Example:** a corroborated agent asks for episodic access to a high-sensitivity namespace with floors 0.85, 0.65 and 0.40 for episodic, semantic and procedural. The sensitivity table allows semantic. Its 0.80 meets the 0.65 semantic floor but not the 0.85 episodic floor. The result is *narrow to semantic*.

## Decisions

Decisions marked **†** change or fill a gap in the current specification. Step 1 updates it to match.

1. **† Tier confidence values.** The specification compares trust tiers with numeric floors but never says how. The values above make that comparison possible and agree with the specification's own examples.
2. **† Three sensitivity classes:** high, medium and low. The specification lets each pack define its own names, but the gate can't evaluate a name it has no rule for.
3. **† Every namespace has a governing pack.** The specification allows none, but then no role class could ever be valid there.
4. **† Role classes belong to a pack.** The key is pack plus role class, so two packs can both define `reviewer`.
5. **† Principal type never increases access.** The type is an unverified claim. If claiming to be human gave a better floor, any agent could claim it.
6. **† Role classes store a declaration record,** as namespaces do. The specification requires one but its table has nowhere to put it.
7. **† Live capture requires a principal ID,** as agent observations do, because those requests always state who is calling. Seeds and vendor imports may omit it.
8. **† Duplicate detection is per namespace.** The current key is global, so one namespace could block, or reveal, an event in another.
9. **Gate rules live in `config/gate.toml`,** read at startup. A missing, incomplete or invalid file stops the engine. There is no policy-engine dependency: the rules are a small table evaluated by one pure function.
10. **The gate fails closed.** A database error or a lookup longer than 50 ms rejects the request.
11. **The gate's decision controls what the database returns.** The engine sets the authorized namespace and depth for one transaction, and row-level security reads them. With nothing set, no episodes are visible. The settings end with the transaction, so a pooled connection can't carry them into another request.
12. **What row-level security does not cover.** It protects against engine queries that forget a filter. It can't protect against an attacker who fully controls the engine, because the engine sets those values.
13. **The engine role is read-only in Phase 1.** It can't change namespaces, roles, trust or episodes. Later phases add only the write access they need.
14. **SQL is checked at compile time** against committed query metadata, so builds need no database. The database tests fail if the metadata is stale.

## Steps

### Step 1: Specification matches these decisions

- Update the README's schema and gate sections for the decisions marked †.
- Remove wording that defines Crucible in terms of Loom: "forks Loom's stack choices", the "identical to Loom" schema notes, and the instruction to copy Loom's tables. State what Crucible needs directly. Keep the short explanation of why the two are separate.
- Rename the planned tools `loom_think`, `loom_learn` and `loom_recall` to `crucible_think`, `crucible_learn` and `crucible_recall`. None of them exist in code yet.

**Done when**
- No part of the README or implementation plan needs Loom's documents or code to be understood.
- Every Phase 1 table is fully defined in the README and agrees with this plan.

### Step 2: Registry tables

| Table | Holds | Key rules |
|---|---|---|
| `crucible_predicate_packs` | Governance packs | Name and description |
| `crucible_namespaces` | Declared namespaces | Sensitivity class, three floors, governing pack, declaration record |
| `crucible_role_classes` | Roles within a pack | Minimum trust tier, declaration record |
| `crucible_principal_trust` | Trust ledger | Type, tier, counts, first and last seen |

- Floors are between 0 and 1, and episodic ≥ semantic ≥ procedural.
- Declaration records must include the reasons the specification asks for.
- Every table comes with a working down migration.
- The engine role gets read access only.

**Done when**
- Tests show each invalid row is refused, and the engine role can read but not change every table.
- `migrate.sh verify` reverts and reapplies every migration, not only the latest.

### Step 3: Episodes with row-level security

- Create `crucible_episodes` as specified, with decisions 7 and 8 and a foreign key to its namespace.
- Row-level security shows an episode only when its namespace matches the authorized one, the authorized depth is episodic, and it is not deleted.
- Log reads of episodes with pgAudit, using a dedicated audit role. Phase 0 logs only schema changes and writes.

**Done when**
- As the engine role, tests see no episodes with nothing authorized, with the wrong namespace, or at semantic or procedural depth, and see only undeleted ones at episodic depth.
- A setting from one transaction is gone in the next on the same connection.
- The PostgreSQL log shows an audit entry for an episode read.

### Step 4: Gate rules

- `src/gate/`: types, the `config/gate.toml` loader and the pure decision function.
- The engine loads the file at startup, and Compose mounts it into the container.

**Done when**
- Tests cover all 27 combinations of sensitivity, tier and requested depth, plus each reject rule, floor and role limit.
- A test confirms that raising trust never reduces access and raising sensitivity never increases it.
- Each kind of bad configuration stops the engine with a message naming the problem.

### Step 5: Gate connected to the database

- Add the engine's connection pool.
- Read the namespace, role class and trust tier in one query, with the 50 ms limit.
- On pass or narrow, return a transaction already limited to the authorized namespace and depth. This is the only way engine code gets access to episodes.
- Log each decision as a structured event. The permanent audit table comes in Phase 2.
- Commit the query metadata and check it in `integration-test.sh`.

**Done when**
- An unknown principal is treated as unverified.
- A stopped or slow database gives a reject, not an error or a hang.
- Decision logs contain the inputs and comparisons, but no episode content.

### Step 6: End-to-end proof and measurements

- Test the whole path with real rows: declared namespaces, principals at each tier, and episodes in two namespaces.
- Measure gate time, and the cost of row-level security with 100,000 episodes. Record the results here.
- Run everything through `validate.sh` and CI.

**Done when**
- The same request passes, narrows or is rejected as only the trust tier or the namespace declaration changes, and the rows returned match each result.
- The gate's median time is under 1 ms with the database on the same Linux host, and row-level security adds less than 5% to an indexed episode query. If either target is missed, stop and review the design before Phase 2.
- CI passes on GitHub.

## Measurements

Taken with `scripts/phase0/measure.sh`: 100,000 episodes in 10 namespaces, 2,000 samples each. The GitHub row is the one that matches the target's conditions. The container row ran the same benchmark in a Linux container next to PostgreSQL, in Docker's virtual machine on a Mac.

| Where | Gate median | Gate p99 | Read 50 episodes, median | Same read without row-level security | Row-level security cost |
|---|---|---|---|---|---|
| [GitHub, Ubuntu 24.04](https://github.com/technicalanxiety/project-crucible/actions/runs/52706113637) | 0.40 ms | 0.53 ms | 0.139 ms | 0.134 ms | 3.9% |
| Linux container, 2 runs | 0.29 ms | 0.99 and 0.90 ms | 0.19 ms | 0.19 ms | none measurable |
| Mac host, database in Docker | 1.69 ms | 3.39 ms | 15.5 ms | 15.5 ms | none measurable |

Both targets are met. Row-level security is close to its 5% limit on GitHub: about 5 µs on a very short query, from a single run. Measure again when Phase 2 adds policies.

The targets apply to the engine and database on the same Linux host. On the Mac, every query also crosses into Docker's virtual machine, so `measure.sh` reports the gate target as missed there.

**What the measurement found.** The first version of the row-level security policy checked the authorized depth as a separate condition. PostgreSQL could not estimate it, assumed almost nothing would match, and read the whole namespace instead of using the index: 12.6 ms against 0.06 ms in the query plans. The policy now makes one comparison with the namespace, which has the same effect and uses the index. Later policies should follow the same pattern, and be measured.

## Open question for Phase 2

**How does the first principal earn trust?** Everyone starts unverified, and trust rises only through independent corroboration. On a new system nobody can corroborate anyone at a higher tier, and high-sensitivity namespaces reject everyone. Phase 1 tests set tiers directly as the database owner, which is enough for now. Before real use, Crucible needs a deliberate, audited way for an operator to grant initial trust, or a clear statement that a slow start is intended.
