## Project Crucible Implementation Plan

This plan covers the five phases that follow the [Crucible specification](README.md). Each phase gets its own working plan before it is built: [Phase 0](docs/phase-0-plan.md), [Phase 1](docs/phase-1-plan.md) and [Phase 2](docs/phase-2-plan.md).

Crucible is a standalone system. It is not a fork or extension of Loom, and it does not copy or depend on Loom's code, schema or migrations.

> **Phases 3–5 below need replanning.** They were written as changes to an existing engine, so they describe ingestion, extraction, a scheduler and the dashboard as if they already existed. Crucible has none of these yet, and the time estimates leave them out. Replan each phase before starting it.

---

## Executive Summary

Project Crucible is built around three ideas:
1. **Multi-principal isolation** via Row-Level Security and principal identity tracking
2. **Stage 0 Confidence Gate** that evaluates trust before retrieval proceeds
3. **Principal Trust Ledger** that empirically calibrates confidence over time through corroboration

The spec intentionally defers identity verification (handled by external IAM) while building an evidence-based trust system inside Project Crucible. All five phases have been designed for incremental delivery with clear gating criteria.

---

## Phase Architecture & Critical Path

```
Phase 0: Workspace Scaffolding (CI, migration runner, test harness)
  ↓ (must complete before Phase 1)
Phase 1: Schema + Stage 0 Skeleton
  ↓ (must complete before Phase 2)
Phase 2: Operator Trust, Compiled Memory and Receipts ← GATE GATING MILESTONE
  ↓ (must complete before Phase 3)
Phase 3: Agent Observation + Trust Calibration
  ↓ (can run in parallel with Phase 4)
Phase 4: Inference Routing
  ↓ (can run in parallel with Phase 5)
Phase 5: Dashboard
```

**Critical dependencies:**
- Phase 1 schema must exist before any online pipeline changes (Phase 2)
- Stage 0 gate must be a real working gate by end of Phase 2 (not a pass-through)
- Principal trust ledger must exist before agent observation ingestion can work (Phase 3)
- Inference routing requires completed online pipeline (Phase 2 prerequisite)

---

## Phase 1: Schema + Stage 0 Gate

Crucible's schema for namespaces, roles, principals and episodes, and a working gate enforced by the database. Its steps, decisions and status are in [docs/phase-1-plan.md](docs/phase-1-plan.md).

---

## Phase 2: Operator Trust, Compiled Memory and Receipts

Operator commands, the facts and procedures that can be read, and `crucible_think` over MCP with receipts and an audit log. Its steps, decisions and status are in [docs/phase-2-plan.md](docs/phase-2-plan.md).

---

## Phase 3: Agent Observation Ingestion + Trust Calibration

**Timeline estimate:** 3-4 weeks  
**Prerequisite:** Phase 2 gate is working and actually filtering

### Milestones

#### 3.1 Agent Observation Ingestion Mode

Extend `src/types/ingestion.rs`:

```rust
pub enum IngestionMode {
    UserAuthoredSeed,
    VendorImport,
    LiveMcpCapture,
    AgentObservation,  // ← NEW
}
```

Modify `src/api/mcp.rs::handle_crucible_learn()` to accept agent-formatted payloads:

**Agent observation payload (new request variant):**
```json
{
  "content": "{\"tool_call\": \"query_database\", \"result\": {...}}",
  "source": "agent-id-xyz",
  "namespace": "production_incidents",
  "ingestion_mode": "agent_observation",
  "principal_id": "agent-id-xyz",
  "occurred_at": "2025-06-24T10:15:00Z",
  "metadata": {
    "agent_instance": "incident-responder-v2",
    "confidence": 0.95
  }
}
```

**Validation:**
- `principal_id` is required for agent_observation (reject if missing)
- `content` must be non-empty (cannot be LLM summarization, but this is trust-based)
- Payload shape validated against agent-specific schema if available

**Completion criteria:**
- `crucible_learn` accepts agent_observation mode
- Principal_id is required and validated
- Ingestion mode is enforced in database constraint
- Integration test: POST agent observation, verify episode enters table with `ingestion_mode='agent_observation'` and `principal_id` set

---

#### 3.2 Corroboration/Contradiction Detection

Create `src/pipeline/offline/trust_calibration.rs`:

**New module functions:**
```rust
pub async fn detect_corroboration_or_contradiction(
    newly_ingested_episode_id: Uuid,
    pools: &DbPools,
) -> Result<TrustDelta, TrustCalibrationError> {
    // 1. Extract facts from the new episode
    // 2. Search for existing facts that match these entities/relationships
    // 3. For each match:
    //    - Same fact (entities + predicate + object) = CORROBORATION
    //    - Contradicting fact (superseded_by set) = CONTRADICTION
    // 4. Return TrustDelta { corroboration_count, contradiction_count }
}

pub struct TrustDelta {
    pub corroboration_count: i32,
    pub contradiction_count: i32,
}
```

**Integration into offline pipeline (in `src/pipeline/offline/ingest.rs`):**
- After extraction, if episode is agent_observation mode, call `detect_corroboration_or_contradiction`
- Do NOT update trust tier synchronously; queue for batch recalculation

**Completion criteria:**
- Unit test: ingest episode corroborating existing fact, verify corroboration_count increments
- Unit test: ingest episode contradicting existing fact, verify contradiction_count increments
- Integration test: agent observation corroborates human-seeded fact, trust delta captured in audit

---

#### 3.3 Scheduled Trust Tier Recalculation

Create scheduled offline task in `src/worker/scheduler.rs`:

**Scheduled task (runs every 6 hours, configurable):**
```rust
pub async fn recalculate_trust_tiers(pools: &DbPools) -> Result<TrustRecalcResult, WorkerError> {
    // For each principal in crucible_principal_trust:
    //   1. Sum corroboration_count and contradiction_count from all episodes
    //   2. Compute trust_tier:
    //      - unverified: 0 corroborations
    //      - corroborated: 1+ corroborations, no contradictions (or ratio > 5:1)
    //      - established: 5+ corroborations, multiple independent sources, ratio > 10:1
    //   3. Update crucible_principal_trust with new tier and last_recalculated_at
    //   4. Log to crucible_audit_log
}

pub struct TrustRecalcResult {
    pub principals_processed: i32,
    pub tier_promotions: i32,
    pub tier_demotions: i32,
}
```

**Recalculation logic:**
- Trust tier is NOT a single function of counts. Thresholds are:
  - `unverified`: 0 total corroborations (default for new principals)
  - `corroborated`: ≥1 corroboration, corroboration:contradiction ratio ≥ 5:1
  - `established`: ≥5 corroborations, ≥2 independent sources, ratio ≥ 10:1
- Recalculation is offline, not synchronous, so gate uses trust tier as of last sweep
- New tier is available at next gate evaluation after sweep completes

**Dormancy & Drift Sweep (bonus):**
- Scan namespaces for fact staleness (no updates in 90 days)
- Scan principals for activity staleness (no new observations in 180 days)
- Log dormancy alerts to dashboard
- (Optional for v1, but mentioned in spec; flag as "defer if time-constrained")

**Completion criteria:**
- Scheduled task runs every 6 hours by default
- Test: create 6 agent observations from same principal, alternating corroboration/contradiction, verify trust tier progression
- Audit log captures recalculation results per principal
- Dashboard can view trust tier timeline for a given principal

---

### Test Strategy for Phase 3

**Unit tests:**
- Corroboration detection: same fact, contradicting fact, unrelated fact
- Trust tier recalculation: all three tier transitions
- Dormancy sweep: namespace staleness threshold

**Integration tests:**
- Agent observation ingestion through full offline pipeline
- Corroboration increments trust tier over time
- Contradiction prevents tier advancement
- Dormancy sweep flags stale namespaces

**Manual acceptance criteria:**
- Deploy Phases 1-3 to Docker Compose
- Create agent principal, submit 10 agent observations
- Half corroborate human-seeded facts, half contradict them
- Wait for scheduled trust recalculation (or trigger manually)
- Verify trust tier reflects corroboration/contradiction ratio
- Dashboard shows trust tier history with decision rationale

---

## Phase 4: Inference Routing (Local-First, Frontier Escalation)

**Timeline estimate:** 2-3 weeks  
**Prerequisite:** Phase 2 (must have working online pipeline)

### Milestones

#### 4.1 Local-First Inference Default

Modify `src/llm/client.rs` and extraction/classification logic:

**Starting point (not built yet):**
- All classification and extraction runs via Ollama (local)
- Only frontier fallback is hardcoded for specific models

**Project Crucible change:**
- Explicitly route all classification and extraction requests to Ollama
- Log every classification/extraction attempt with model name and outcome
- Capture confidence scores from local model

**Implementation:**
- In `src/llm/client.rs`, add routing decision enum:
  ```rust
  enum InferenceRoute {
      Local { model: String },
      Frontier { model: String, reason: EscalationReason },
  }
  
  enum EscalationReason {
      ConfidenceBelowThreshold { confidence: f32, threshold: f32 },
      PolicyDecision,
      // others as needed
  }
  ```
- Classification and extraction always route to Local first
- If local confidence is below a namespace-configured threshold, then evaluate frontier escalation

**Completion criteria:**
- All classification/extraction routes to Ollama by default
- Logging captures route decision for every inference
- No changes to local model behavior, just explicit routing

---

#### 4.2 Frontier Escalation Policy (Compiled Package Only)

Create `src/inference/escalation_policy.rs`:

**Escalation decision:**
```rust
pub async fn should_escalate_to_frontier(
    namespace: &str,
    task_type: TaskType,  // classification or extraction
    local_confidence: f32,
    policy_db: &PgPool,
) -> Result<EscalationDecision, PolicyError> {
    // 1. Query namespace's escalation_threshold for this task_type
    // 2. Compare local_confidence against threshold
    // 3. Return Allow (with compiled package) or Deny (route to human review)
}

pub enum EscalationDecision {
    Allow { model: String, payload: CompiledPackage },
    Deny { reason: String },
}
```

**Payload restriction:**
- If escalation is approved, ONLY send the compiled context package (never raw episodes)
- Compiled package has already been filtered by Stage 0 gate and depth narrowing
- Log the escalation with package size, namespace sensitivity, and principal trust tier

**Policy storage (new database table):**
```sql
CREATE TABLE crucible_inference_escalation_policy (
  namespace TEXT,
  task_type TEXT CHECK (task_type IN ('classification', 'extraction')),
  escalation_threshold_confidence FLOAT,
  frontier_model_allowed TEXT[],  -- e.g. ['gpt-4-turbo', 'claude-opus']
  created_at TIMESTAMPTZ DEFAULT now(),
  PRIMARY KEY (namespace, task_type)
);
```

**Hard boundary enforcement:**
- Code inspection: verify no call path sends raw `episodes.content` to frontier models
- Every escalation request must include `compiled_package` parameter, never raw fields
- Test fails if raw content is detected in any frontier request

**Completion criteria:**
- Escalation policy queryable from database
- Escalation decision logged to audit trail
- Test: low local confidence + high threshold = Deny escalation, flag for human review
- Test: low local confidence + low threshold = Allow escalation with compiled package only
- Code review verifies no raw episode content can reach frontier model

---

#### 4.3 Ollama Embedding Consistency

Ensure embeddings remain local-only:

**Current behavior:**
- Embeddings via Ollama's nomic-embed-text (or similar local model)
- Used for cosine similarity search in retrieval

**Project Crucible requirement:**
- No embedding content ever crosses to frontier model
- Document this as an immutable invariant (not changeable per policy)
- Test: verify embedding route is always local, audit logs confirm

**Completion criteria:**
- Embeddings always route to Ollama
- Audit log captures embedding model name and latency
- Test covers the embedding path (cannot be overridden by config)

---

### Test Strategy for Phase 4

**Unit tests:**
- Escalation policy evaluation: all threshold scenarios
- Inference route selection: local vs. frontier logic

**Integration tests:**
- Classification with various confidence scores, verify escalation decision
- Escalation payload contains compiled package only, never raw content
- Audit log captures escalation decision + reason + payload model

**Manual acceptance criteria:**
- Deploy Phases 1-4 to Docker Compose
- Configure escalation threshold for a namespace
- Run classification against boundary condition (confidence just below threshold)
- Verify escalation decision appears in audit and is logged correctly
- Inspect network requests (via tcpdump or proxy): no raw episode content reaches frontier model

---

## Phase 5: Dashboard

**Timeline estimate:** 3-4 weeks  
**Prerequisite:** Phases 1-4 complete

### Milestones

Declaration commands moved to Phase 2.

#### 5.2 Dashboard Views (Minimal Web UI)

Create `crucible-dashboard` (React + Vite):

**Views to implement:**

1. **Gate Decision Log**
   - Timeline of pass/narrow/reject decisions
   - Filter by principal, namespace, outcome
   - Show gate inputs (principal_type, role_class, declared_task)
   - Show gate outcome + specific threshold that was applied

2. **Principal Trust History**
   - Per principal_id, show trust tier progression
   - Corroboration/contradiction count timeline
   - Last seen, first seen, activity pattern
   - Confidence receipt inspector (drill into specific compilation)

3. **Namespace Registry Browser**
   - List all declared namespaces
   - Show sensitivity_class, declared by, declared at
   - Show confidence thresholds per depth
   - Show governing pack
   - List role classes associated with pack

4. **Confidence Receipt Inspector**
   - View full receipt for a given compilation_id
   - Show per-fact corroboration data
   - Highlight sole sources, active contradictions
   - Show gate decision that led to this receipt

5. **Policy Viewer** (stretch, optional)
   - Current inference escalation policies
   - Threshold matrix (sensitivity × trust_tier → depth)
   - Declaration artifacts (namespace & role class history)

**Technical approach:**
- React, Vite, TypeScript
- API endpoints feed data from `crucible_audit_log` and related tables
- No real-time SSE yet (Phase 1 can do this; not critical for v1)
- Static file serving via caddy

**Completion criteria:**
- Gate Decision Log shows real decisions from Phase 2 testing
- Principal Trust History shows trust tier progression from Phase 3
- Namespace Registry Browser lists declared namespaces
- All views render without errors
- Basic filtering/sorting works

---

#### 5.3 Dashboard API Endpoints

Create REST endpoints in `src/api/dashboard.rs` :

```rust
GET /dashboard/gate-decisions?principal_id=&namespace=&outcome=&limit=100
GET /dashboard/principal/:principal_id/trust-history
GET /dashboard/namespaces
GET /dashboard/namespace/:namespace
GET /dashboard/role-classes
GET /dashboard/compilation/:compilation_id/receipt
GET /dashboard/inference-policies
```

**Each endpoint:**
- Queries audit log or related tables
- Returns JSON
- Includes pagination/sorting
- Requires bearer token (same as crucible_think)

**Completion criteria:**
- All endpoints return 200 OK with expected schema
- Integration test: POST gate decision, query via endpoint, verify data
- Performance: queries complete in <500ms for reasonable data sizes

---

### Test Strategy for Phase 5

**Unit tests:**
- CLI argument parsing and validation
- Declaration artifact generation

**Integration tests:**
- CLI declares namespace, query dashboard API, verify data appears
- Gate decision appears in dashboard within 1 second
- Dashboard queries return correct data for various filters

**Manual acceptance criteria:**
- Deploy full Phases 1-5 to Docker Compose
- CLI declare namespace, verify in dashboard
- Run crucible_think queries, gate decisions appear in timeline
- Create agent principal, submit observations, trust tier increments, appears in dashboard
- Confidence Receipt Inspector shows per-fact corroboration
- Navigate through all dashboard views, all data renders correctly

---

## Architectural Decision Points Requiring Early Validation

### 3. **Trust Tier Thresholds (Phase 3, Week 1)**
- **Decision:** Hardcode thresholds (1 corroboration → corroborated, 5 → established) vs. configurable
- **Risk:** Wrong thresholds make gate useless (too permissive) or paralyzing (too strict)
- **Validation:** During Phase 3, collect metrics on actual corroboration/contradiction rates in test data
- **Exit criteria:** Adjust thresholds based on observed distributions before Phase 4

### 4. **Frontier Escalation Scope (Phase 4, Week 1)**
- **Decision:** Allow escalation only for classification/extraction, never for compilation or retrieval
- **Risk:** Pressure to escalate retrieval or compilation to frontier models
- **Validation:** Code review checklist: every frontier callsite must be reviewed for raw content
- **Exit criteria:** Documented enforcement point, automated test that fails if raw content reaches frontier

### 5. **Audit Log Volume (All phases)**
- **Decision:** How much detail to log for every gate decision, every corroboration check, every escalation
- **Risk:** Audit table can grow to 100M+ rows (1 row per crucible_think call)
- **Validation:** Measure table size after 1 week of moderate load (100 crucible_think/min)
- **Exit criteria:** Implement table partitioning if >10GB, or add retention policy

---

## Testing Strategy by Phase

### Phase 3: Agent Observation + Trust Calibration
- **Unit:** Corroboration/contradiction detection, trust tier recalculation
- **Integration:** Agent observation ingestion, trust tier progression over time
- **Manual:** Dashboard shows trust tier history, trust ledger increments match expectations
- **Acceptance:** Trust system works end-to-end, tiers advance based on evidence

### Phase 4: Inference Routing
- **Unit:** Escalation policy evaluation, route selection
- **Integration:** Classification with various confidence levels, verify escalation decision
- **Manual:** Network inspection confirms no raw content to frontier model
- **Acceptance:** Escalation policy enforced, boundary is hard

### Phase 5: Dashboard
- **Integration:** CLI → database → dashboard API → UI
- **Manual:** Declare namespace, view in dashboard, data consistent
- **Acceptance:** All dashboard views render, data is accurate and auditable

---

## Completion Criteria & Gating

| Phase | Gating Criterion | What Must Be True |
|-------|------------------|------------------|
| **1** | Schema passes migrations, gate evaluates in <1ms | All tables exist, RLS policies in place, gate function callable |
| **2** | **Gate actually filters requests** | Real namespace sensitivity declarations, gate narrows/rejects low-trust principals for high-sensitivity namespaces, audit log confirms decisions |
| **3** | Trust system advances tiers based on evidence | Agent principals' trust tiers increment with corroboration, decrement with contradiction, recalculation runs on schedule |
| **4** | No raw content crosses to frontier | Code inspection + automated test prove only compiled packages escalate, embeddings remain local |
| **5** | Dashboard shows operational data | Gate timeline, trust history, namespace registry all visible and accurate |

**If gate is a pass-through (Phase 2 criterion fails):**
- Do NOT proceed to Phase 3 until gate is a real gate
- Investigate why gate is not filtering (common causes: threshold too low, test data missing, principal_id not flowing through)
- Phase 2 is the critical inflection point; fix before moving forward

---

## Prototyping vs. Incremental Build

| Component | Strategy |
|-----------|----------|
| **Corroboration Detection** | Prototype with simple string matching first (same subject/predicate/object), then add entity resolution |
| **Trust Tier Recalculation** | Prototype with manual trigger (CLI command), then add scheduler |
| **Inference Escalation** | Prototype by adding log statements first (no actual frontier calls), then route to real frontier model |
| **Dashboard** | Start with basic table views (no filtering), add filters/drill-down incrementally |

---

## Risk & Mitigation

| Risk | Impact | Mitigation |
|------|--------|-----------|
| **RLS adds unacceptable latency** | Online pipeline latency SLA breached | Benchmark Phase 1; redesign to app-layer if needed |
| **Gate thresholds are wrong** | System is either useless (passes everything) or paralyzing (rejects everything) | Validate thresholds during Phase 3 with real data; keep configurable |
| **Raw episode content leaks to frontier** | Data sovereignty compromise, catastrophic | Enforce at code-review gate; automated test in CI; code inspection checklist |
| **Audit table explodes** | Operational crisis (disk full, slow queries) | Implement table partitioning or retention policy from start |
| **Trust system is gamed by collusion** | Multiple agents claim same principal_id, earn trust together | Document as known limitation (IAM responsibility); log anomalies |
| **Gate decision latency is >10ms** | Online pipeline latency impact unacceptable | Profile gate evaluation; optimize or defer to background |

---

## Deferred Capabilities (Not in v1)

Per spec, explicitly deferred to later phases:
1. **CRG integration** — Project Crucible produces signals (receipts), CRG produces routing decisions
2. **Cross-namespace synthesis** — Intentionally hard in v1; revisit after gate usage patterns emerge
3. **IAM integration** — Identity verification belongs to infrastructure outside Project Crucible
4. **Variance monitoring** — Gate decision anomaly detection (adapted from CRG's variance mechanics)
5. **Multi-region deployment** — v1 targets single deployment per organization

These are designed as future extensions, not as gaps to be filled in v1.

---

## Phase 0: Workspace Scaffolding

Phase 0 must be complete before Phase 1 begins writing schema. Its steps, decisions and status are in [docs/phase-0-plan.md](docs/phase-0-plan.md).

---

## Error Recovery & Partial Failure Modes

The happy-path phases above do not address what happens when components fail mid-operation. This section specifies recovery behavior.

### Trust Recalculation Job Crash Mid-Sweep

- The recalculation task must be **idempotent**: re-running it produces the same result as running it once.
- Track progress via a `last_processed_principal_id` cursor in a `crucible_job_state` table.
- On restart, resume from the cursor rather than reprocessing all principals.
- If a sweep crashes, the next scheduled run picks up where it left off. No principal is left in a partially-updated state because tier updates are written in a single transaction per principal.

### Gate Evaluation Timeout

- The gate targets <1ms, but if the database is slow (connection pool exhaustion, disk pressure), the gate must not block indefinitely.
- Set a hard timeout of 50ms on the gate database query. If exceeded, **default to reject** (fail-closed, not fail-open).
- Log the timeout as a critical operational alert. A sustained pattern of gate timeouts indicates a database health issue, not a gate logic issue.

### Agent Observation Passes Ingestion but Fails Extraction

- If extraction fails (LLM unavailable, malformed content, entity resolution error), the episode remains in the database with `processed = false`.
- The offline pipeline retries unprocessed episodes on its next sweep.
- After 3 failed extraction attempts, mark the episode as `extraction_failed` and log for manual review.
- A failed extraction does **not** affect the issuing principal's trust tier — trust is only calibrated on successfully extracted and corroborated/contradicted facts.

### Corroboration Detection Ambiguity

- If the system cannot determine whether an observation corroborates or contradicts an existing fact (entity resolution is uncertain, predicate match is fuzzy), it should **skip the trust update** rather than guess.
- Log the ambiguous case for later review. False corroboration (inflating trust) is worse than missed corroboration (leaving trust unchanged).

---

## Additional Implementation Guidance

### Migration Naming Convention

Create every migration with `scripts/phase0/migrate.sh new <name>`, which generates a full timestamp and a pair of up/down files:

```
20270104153000_crucible_principal_trust.up.sql
20270104153000_crucible_principal_trust.down.sql
```

SQLx reads everything before the first underscore as the migration's version, and versions must be unique. Names such as `20250624_001_...` and `20250624_002_...` would share version `20250624` and conflict. The numbered filenames elsewhere in this plan show order and purpose only.

---

## Summary: 5-Phase Roadmap

```
Week 0-1:   Phase 0  → Workspace Scaffolding (CI, test harness, migration runner)
Week 1-3:   Phase 1  → Schema + Gate Skeleton
Week 4-7:   Phase 2  → Operator Trust, Compiled Memory, Receipts [GATING: Gate must filter]
Week 8-11:  Phase 3  → Agent Observation + Trust Calibration
Week 12-14: Phase 4  → Inference Routing [GATING: No raw content to frontier]
Week 15-18: Phase 5  → Dashboard [SHIP v1]
```

**Total estimate:** 22-24 weeks (~5.5-6 months) for a team of 1 full-time engineer. The original 18-week estimate underweights Phase 3 complexity (entity resolution for corroboration detection) and Phase 5 frontend work. Consider scoping Phase 5 to CLI-only for v1 and deferring the React dashboard to reduce to ~20 weeks.
