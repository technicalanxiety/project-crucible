# Project Crucible
## A Multi-Principal Memory Infrastructure for Agent, Orchestrator, and Human Operation
### Confidence-Gated · Provenance-Calibrated · Signal-Only at the Trust Boundary

---

## What This Document Is

This is the implementation specification for Project Crucible, a standalone memory system for humans, orchestrators and agents that share it.

It is not a fork, branch or extension of Project Loom, a separate personal memory system by the same author. The two share no code, schema or migrations and will never merge. Loom serves one trusted person. Crucible serves many principals whose claims have to be weighed. Everything Crucible needs is defined here in full.

The central principle:

> **Many of Crucible's principals are software, which cannot make up for imprecise retrieval with human judgment. Crucible must therefore decide how much each caller may read, and state how far each result can be trusted.**

---

## What Project Crucible Is Not

Stated up front because the boundary is load-bearing and gets eroded by drift if left implicit.

Project Crucible is not a routing or action-authorization system. It does not decide whether a unit of agent work ships without human review. That decision belongs to Confidence Routing Gates (CRG), a separate system governed by Confidence Engineering. Project Crucible's only output to that decision is a signal: a structured confidence receipt describing what was compiled and how much it can be trusted. **Project Crucible produces signals. It never produces routing decisions.** If a future integration need ever pressures this boundary, the answer is a cleaner interface contract between Project Crucible and CRG, not a routing function grown inside Project Crucible.

Project Crucible is not an identity or access management system. It does not authenticate principals, issue credentials, or maintain a registry of who is allowed to claim a given identity. It accepts identity claims at face value and builds empirical trust in those claims over time through provenance, exactly as it does for every other kind of evidence in the system. A shared access token controls who can reach Crucible at all. It says nothing about which principal is calling.

Project Crucible is not a classifier of sensitivity or risk. It does not infer how sensitive a namespace is by reading its contents. Sensitivity is declared by whoever defines the namespace's governing skill or solutioning artifact, and Project Crucible only consumes that declaration.

---

## Running It Locally

You need Docker. This starts the engine, its database, Ollama and a proxy at `http://127.0.0.1:8080`:

```bash
cp .env.example .env
```

```bash
docker compose up --build --detach --wait
```

A new system holds nothing and trusts nobody. These commands declare the example namespaces, load some content and grant one agent its first trust. Put your own name after `--operator`:

```bash
docker compose run --rm -T operator declare - --operator you < config/examples/incident-response.toml
```

```bash
docker compose run --rm -T operator seed - --operator you < config/examples/incidents-seed.toml
```

```bash
docker compose run --rm operator trust grant my-agent --type agent --namespace incidents --reason "Trying it out" --operator you
```

Connect an MCP client to `http://127.0.0.1:8080/mcp` with the headers under [MCP Interface](#mcp-interface), sending `my-agent` as the principal ID. Ask it who owns payments-api in the `incidents` namespace, in the role `reader`. `docker compose run --rm operator audit list` then shows what was asked and allowed.

`scripts/phase0/validate.sh` runs every check. `scripts/phase0/acceptance.sh` runs only the end-to-end proof that the gate limits what callers get.

---

## Technology Stack

Each choice below is made for Crucible's own requirements: many concurrent principals, isolation enforced by the database, and inference that stays local by default.

### Application Platform

| Layer | Technology | Rationale |
|-------|-----------|-----------|
| **Engine** | Rust (tokio async runtime) | Compile-time checked SQL via sqlx, true concurrency, and predictable latency, which matters because software callers tolerate variance less than people do. |
| **Dashboard UI** | TypeScript + React (Vite) | Operational visibility for Decision Authority and solutioning teams, not for agents. Agents never consume the dashboard; it exists for the humans governing the system. |
| **Database** | PostgreSQL 16 + pgvector + pgAudit | Single system of record. Row-level security (RLS) enforces namespace boundaries in the database, so isolation does not depend on every query being written correctly. |
| **LLM Inference** | Ollama (local), frontier fallback under explicit policy | Local inference is default for cost, latency, and data locality. Frontier fallback is a routed escalation, never a default path, and operates only on the compiled context package, never on raw episodic content. See Section on Inference Routing. |
| **Operator Tooling** | Rust (crucible-cli) | Declarations, trust grants, seeding and the audit log. Single language across the project simplifies build and deployment. |
| **Build Tooling** | Claude Code | Implementation. Not load-bearing to this spec. |

### Key Rust Crates

Core set: `axum`, `rmcp`, `tokio`, `sqlx`, `pgvector`, `serde`/`serde_json`, `reqwest`, `sha2`, `uuid`, `chrono`, `tracing`, `tower`, `toml`. In addition:

| Crate | Purpose |
|-------|---------|
| `governor` or equivalent rate-limiting crate | Per-principal request shaping. A misbehaving or compromised agent principal should not be able to flood the gate the way a single human never could by hand. |

The gate needs no policy-engine crate. Its rules are a small table in `config/gate.toml`, evaluated by one pure function, so they can be read and tested apart from the pipeline that calls them.

### Deployment Topology

```
Docker Compose (or equivalent orchestration, see note below)
├── crucible-engine (Rust binary)
│   ├── MCP endpoint (:8080/mcp)
│   ├── REST endpoint (:8080/api)
│   ├── Dashboard API (:8080/dashboard)
│   ├── Stage 0 Gate (in-process, evaluated before any memory is read)
│   ├── Background worker (tokio spawned tasks)
│   └── Scheduled tasks (decay sweep, dormancy check, snapshot)
│
├── crucible-dashboard (Vite + React, static files)
│   ├── Pipeline health
│   ├── Gate decision log / audit trail viewer
│   ├── Namespace registry browser (sensitivity, ownership, declared scope)
│   ├── Principal trust history viewer
│   ├── Predicate / role-class pack browser
│   └── Confidence receipt inspector
│
├── postgres (PostgreSQL 16)
│   ├── pgvector, pgAudit, row-level security policies
│   └── crucible_* tables
│
├── ollama (local LLM inference)
│
└── caddy (reverse proxy + TLS + static file serving)
```

**Deployment note:** The deployment target is not assumed to be a single self-hosted machine. Docker Compose is the default for development and small-scale operation. Production deployment into a customer-controlled VPC or on-prem environment is the expected enterprise path; this spec does not assume SaaS hosting by a third party, consistent with the data-sovereignty premise carried over from the original framing of this project ("your data is your own").

---

## Scope: What Ships in v1

| Ships | Does Not Ship |
|-------|--------------|
| PostgreSQL schema: episodes, entities, facts, predicates, role classes, namespaces with declared sensitivity, principal trust ledger | Cross-namespace synthesis beyond the confidence-gated read path defined in Stage 0 |
| Stage 0 Confidence Gate (identity class, task confidence, compilation depth, namespace sensitivity) | A second, competing routing/action-authorization system (this is CRG's job, not Project Crucible's) |
| Three principal types as first-class callers: human, orchestrator, agent | Agent identity verification or credentialing (explicitly out of scope, owned by infrastructure outside Project Crucible) |
| Four ingestion modes: user-authored seed, vendor import, live capture, agent observation | LLM reconstruction as an ingestion path (prohibited without exception) |
| Confidence receipt as a structured output on every `crucible_think` call | A single-float confidence score (explicitly rejected, see Confidence Receipt section) |
| Role-class registry, pack-governed, sibling to predicate registry | Derived/inferred namespace sensitivity (explicitly rejected, sensitivity is always declared) |
| Principal trust ledger with empirical, evidence-based calibration per `principal_id`, and limited, recorded operator grants to start from | A registry of verified agent identities (this is IAM's job, not Project Crucible's) |
| Frontier inference routing with data-boundary enforcement at the compiled-package level | Raw episodic content ever crossing to a frontier model |
| MCP interface: `crucible_think` to read, `crucible_learn` to record. The caller's identity travels with every request | A routing decision returned from any of these calls; they return compiled context and a confidence receipt, nothing else |
| Declaration artifacts for namespace and role-class creation | Informal, undocumented namespace creation |

---

## Architecture

### System of Record

PostgreSQL is the single system of record, no second database, no external vector store, no graph database. Graph traversal via recursive CTEs, embeddings via pgvector, audit via pgAudit.

Row-level security is mandatory. Project Crucible has many principals whose access to a namespace must be enforced at the database layer, not just the application layer, because application-layer-only enforcement has a long history of privilege escalation failures and a multi-principal system is exactly the context where that history repeats.

### Three Pipelines

The first pipeline is the gate evaluation. It runs before the online pipeline and is itself fed by the same offline trust-calibration process that updates the principal trust ledger.

**Stage 0: Gate Evaluation** (runs before the online pipeline, on every request):
1. Read the principal's type and ID from the request headers, and `role_class`, `declared_task`, `namespace` and `requested_depth` from the tool arguments
2. Look up `principal_id` in the trust ledger, and any active operator grant for it in this namespace; unknown principals default to lowest trust tier
3. Validate `role_class` against the role-class registry for the requested namespace's governing pack; unrecognized role class is rejected outright, not defaulted
4. Read the namespace's declared `sensitivity_class` and `min_confidence_threshold` per requested compilation depth
5. Evaluate principal trust tier against namespace sensitivity and requested depth
6. Return one of: **pass** (proceed to online pipeline at requested depth), **narrow** (proceed at a reduced depth, e.g., semantic only, no episodic), or **reject** (no compilation, reason logged)

**Online pipeline** (serves queries that passed Stage 0, latency-sensitive). Every step runs inside the read-only transaction Stage 0 opened:
1. Search procedures, facts and episodes, as far as the authorized depth allows
2. Rank by text match, independent support and contradiction
3. Compile the package within its size limits
4. **Generate confidence receipt**
5. Write the audit entry, including the Stage 0 decision and its rationale. If it cannot be written, nothing is returned

Search uses PostgreSQL full-text search and no model, so results are repeatable. Phase 4 adds semantic search with locally computed embeddings, and intent classification, as further inputs to the same ranking.

**Offline pipeline** (learns from episodes, runs asynchronously):
1. Ingest episode, in one of four modes: user-authored seed, vendor import, live capture, agent observation
2. Enforce idempotency / deduplicate
3. Extract entities, resolve, extract facts
4. **Update principal trust ledger** if the episode's source is an agent observation: corroboration against existing facts raises trust for that `principal_id`; contradiction lowers it
5. Resolve supersession / currentness
6. Compute derived ranking state
7. **Run dormancy and drift sweep** against namespace and principal trust state (scheduled task; CRG's decay idea applied to memory freshness)
8. Snapshot hot-tier state periodically
9. Log extraction and trust-calibration metrics per episode

---

## The Confidence Gate (Stage 0), In Detail

### Why This Exists and Where the Boundary Sits

A namespace shared by human, orchestrator and agent callers has no single party whose presence vouches for a request. The gate makes that judgment explicit.

**The gate decides whether and how deeply to compile. It does not decide whether the compiled output may be acted upon.** That second decision, gating action rather than gating access to memory, belongs to CRG. A request that passes Stage 0 and receives a fully compiled context package with a low confidence receipt has still only received memory. What happens next, whether an agent acts on it autonomously or routes to human review, is CRG's evaluation, fed in part by the receipt Project Crucible produced, but decided elsewhere.

### Gate Inputs

| Field | Source | Purpose |
|---|---|---|
| `principal_type` | `Crucible-Principal-Type` header | human / orchestrator / agent. Recorded, and drives output format. It never increases access: it is an unverified claim, and a better floor for humans would reward any agent that claimed to be one. |
| `principal_id` | `Crucible-Principal-Id` header | Opaque, stable identifier. Never verified by Project Crucible. Used to look up accumulated trust in the ledger. |
| `role_class` | Tool argument | Validated against the role classes of the target namespace's governing pack. |
| `declared_task` | Tool argument | What the caller is trying to do. Agents and orchestrators must state it, and a request without it is rejected. Humans may leave it out. |
| `namespace.sensitivity_class` | Namespace registry, declared at creation | `high`, `medium` or `low`. Set by whoever defines the namespace's governing skill or solutioning artifact. Never inferred by Project Crucible. |
| `namespace.min_confidence_threshold[depth]` | Namespace registry, declared at creation | A threshold per compilation depth (episodic / semantic / procedural), since episodic access is higher trust than semantic, which is higher trust than procedural. |
| `requested_depth` | Tool argument, `semantic` if left out | What tier of memory the request is asking to read. Never guessed from the query, because a wrong guess would change what is read. |
| Operator grant | Trust grants, declared by an operator | Raises the principal to `corroborated` in one namespace for a limited time. |

### Gate Outputs

`pass`, `narrow`, or `reject`, each logged with the full input set and the specific threshold comparison that produced the outcome. A `narrow` result must specify exactly which depth was authorized, since "narrow" without a stated depth is not auditable.

A rejected caller is told only what it can act on: that its principal ID or declared task is missing, that Crucible is temporarily unavailable, or otherwise just `not_authorized`. The specific reason is in the audit log, under the ID the caller receives. Without this, a caller could learn which namespaces exist by trying names.

### Gate Rules

Depths run from least to most sensitive: procedural, semantic, episodic. They are cumulative: a semantic read includes procedures, and an episodic read includes facts and procedures.

A request is rejected outright if the principal ID is empty, an agent or orchestrator gives no declared task, the namespace is not declared, the role class is not registered in the namespace's governing pack, or the trust ledger records the principal ID as a different principal type.

The principal's trust tier is the higher of the tier it has earned and the tier of an active grant for the namespace.

The gate then finds the deepest allowed depth. All three limits apply and the strictest wins:

1. **Sensitivity.** The namespace's sensitivity class and the principal's trust tier give a maximum depth:

   | Sensitivity | Unverified | Corroborated | Established |
   |---|---|---|---|
   | High | reject | semantic | episodic |
   | Medium | procedural | semantic | episodic |
   | Low | procedural | episodic | episodic |

2. **Namespace floors.** Each trust tier has a confidence value: unverified 0.40, corroborated 0.80, established 0.95. A depth is allowed only if that value is at least the namespace's declared minimum for that depth.
3. **Role.** If the principal's tier is below the role class's minimum trust tier, procedural is the deepest allowed.

The request passes at the depth it asked for if that depth is allowed, is narrowed to the deepest allowed depth if that is lower, and is rejected if no depth is allowed. The gate never authorizes more than was requested.

The table and confidence values live in `config/gate.toml`. The engine does not start if that file is missing, incomplete or invalid. If the gate cannot read the registry or ledger in time, it rejects the request.

### How the Database Enforces the Decision

The engine connects as a role that cannot bypass row-level security. After a pass or narrow, it opens a transaction limited to the authorized namespace and depth, and row-level security returns only rows within them. With nothing authorized, nothing is visible.

This protects against engine queries that forget a filter. It does not protect against an attacker who fully controls the engine, because the engine sets those values.

### Identity Is a Claim, Trust Is Earned

This is the resolution of the identity question worked through at length before this document existed, restated here as binding spec language rather than left as conversational consensus:

Project Crucible never verifies that a `principal_id` is who it claims to be. That verification, if it happens at all, happens in infrastructure outside Project Crucible, an orchestration layer, an IAM system, a credential broker. Project Crucible's only obligation is to **never let an unverified claim borrow more trust than it has earned**.

Mechanically: the first time a `principal_id` is seen, its observations and its declared tasks are treated at the lowest trust tier, identical treatment to an unverified vendor import. As that `principal_id` accumulates observations that get corroborated by independent sources, other principals' observations, human confirmation, semantic facts derived from multiple episodes, its trust tier rises. Trust never rises from self-consistency alone; a principal that only ever corroborates itself does not earn trust, because that is indistinguishable from a principal fabricating a consistent but false narrative. Trust rises only from independent corroboration.

### Operator Grants

On a new system there is nobody to corroborate anyone, so trust that is only ever earned would leave high-sensitivity namespaces closed forever. An operator can therefore grant a principal its first trust, within limits the database enforces:

- A grant raises the principal to `corroborated`, never `established`. Established means independent evidence exists, and nobody can declare that.
- A grant covers one namespace and expires, after 90 days at most.
- A grant never changes the trust ledger. Earned and granted trust stay separate, and every receipt and audit entry says which one applied.
- Grants are never edited or deleted, only revoked.
- Evidence that would lower a principal's earned trust also revokes its active grants.

Operators use a database role of their own, `crucible_operator`, whose password the engine never has. The operator's name on a grant is a claim, recorded with the database role and time. Because Crucible does not verify identity, anyone who can reach the engine and claim a granted principal ID receives that grant.

### Shared Identifiers

`principal_id` collision or spoofing, where infrastructure outside Project Crucible allows two distinct actual agents to share one identifier, is explicitly named as a caller-side integrity requirement. Project Crucible cannot detect this and does not attempt to. The trust ledger will silently merge their histories, and that is a documented limitation, not a hidden one.

---

## Schema

The engine connects as `crucible_app`, which can read every table below except the audit log. Its only write access is adding audit entries. Operators connect as `crucible_operator`, which can declare, grant, revoke and seed, and read the audit log.

### Episodes

```sql
CREATE TABLE crucible_episodes (
  -- Canonical record
  id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  namespace       TEXT NOT NULL REFERENCES crucible_namespaces (namespace),
  source          TEXT NOT NULL,
  source_id       TEXT,
  source_event_id TEXT,
  content         TEXT NOT NULL,
  content_hash    TEXT NOT NULL,
  occurred_at     TIMESTAMPTZ NOT NULL,
  ingested_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
  metadata        JSONB NOT NULL DEFAULT '{}',
  participants    TEXT[] NOT NULL DEFAULT '{}',

  -- Who supplied it, distinct from where it came from
  principal_id    TEXT,
  ingestion_mode  TEXT NOT NULL CHECK (ingestion_mode IN (
                    'user_authored_seed', 'vendor_import',
                    'live_mcp_capture', 'agent_observation'
                  )),

  -- Extraction lineage
  extraction_model     TEXT,
  classification_model TEXT,
  extraction_metrics   JSONB,

  -- Derived
  embedding       vector(768),
  tags            TEXT[] NOT NULL DEFAULT '{}',
  processed       BOOLEAN NOT NULL DEFAULT false,

  -- Deletion
  deleted_at      TIMESTAMPTZ,
  deletion_reason TEXT,

  UNIQUE (namespace, source, source_event_id),
  UNIQUE (namespace, id),
  CHECK (ingestion_mode IN ('user_authored_seed', 'vendor_import')
         OR principal_id IS NOT NULL)
);
```

Live capture and agent observation require a `principal_id`, because those requests always state who is calling. Seeds and vendor imports may omit it, since their origin may have no stable identifier.

Duplicate detection is per namespace. A global key would let one namespace block, or reveal, an event in another.

Row-level security shows an episode only when its namespace is the authorized one, the authorized depth is episodic, and it is not deleted. pgAudit logs every read.

Search data lives in a table of its own, so that a search does not have to read past the raw text. A trigger keeps one row for each episode that is not deleted. The rows reveal the words in an episode, so the same access rule and logging apply to them.

```sql
CREATE TABLE crucible_episode_search (
  namespace    TEXT NOT NULL,
  episode_id   UUID NOT NULL,
  occurred_at  TIMESTAMPTZ NOT NULL,
  search       TSVECTOR NOT NULL,

  PRIMARY KEY (namespace, episode_id),
  FOREIGN KEY (namespace, episode_id) REFERENCES crucible_episodes (namespace, id) ON DELETE CASCADE
);
```

### Principal Trust Ledger

```sql
CREATE TABLE crucible_principal_trust (
  principal_id          TEXT PRIMARY KEY,
  principal_type        TEXT NOT NULL CHECK (principal_type IN ('human', 'orchestrator', 'agent')),
  first_seen_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
  last_seen_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
  trust_tier             TEXT NOT NULL DEFAULT 'unverified' CHECK (trust_tier IN (
                            'unverified', 'corroborated', 'established'
                          )),
  corroboration_count    INT NOT NULL DEFAULT 0 CHECK (corroboration_count >= 0),
  contradiction_count    INT NOT NULL DEFAULT 0 CHECK (contradiction_count >= 0),
  last_recalculated_at   TIMESTAMPTZ
);

CREATE INDEX idx_principal_trust_tier ON crucible_principal_trust (trust_tier);
```

Trust tier recalculation is a scheduled offline task, not a synchronous part of the online pipeline. A principal's tier at query time reflects its state as of the last sweep, not a live recompute, which keeps query latency predictable. A principal with no row is unverified.

### Trust Grants

```sql
CREATE TABLE crucible_trust_grants (
  id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  principal_id     TEXT NOT NULL REFERENCES crucible_principal_trust (principal_id),
  namespace        TEXT NOT NULL REFERENCES crucible_namespaces (namespace),
  trust_tier       TEXT NOT NULL DEFAULT 'corroborated' CHECK (trust_tier = 'corroborated'),
  reason           TEXT NOT NULL,
  granted_by       TEXT NOT NULL,
  granted_by_role  TEXT NOT NULL DEFAULT session_user,
  granted_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
  expires_at       TIMESTAMPTZ NOT NULL,

  revoked_at       TIMESTAMPTZ,
  revoked_by       TEXT,
  revoked_by_role  TEXT,
  revoke_reason    TEXT,

  CHECK (expires_at > granted_at AND expires_at <= granted_at + interval '2160 hours')
);

-- One unrevoked grant per principal and namespace. Granting again revokes the old one.
CREATE UNIQUE INDEX trust_grants_one_active
  ON crucible_trust_grants (principal_id, namespace) WHERE revoked_at IS NULL;
```

A grant is active while it is neither revoked nor expired. A trigger allows only one change to a row, its revocation, and fills in the time and database role itself.

### Predicate Packs

A pack is a named unit of governance. Namespaces, role classes and predicates belong to one.

```sql
CREATE TABLE crucible_predicate_packs (
  pack         TEXT PRIMARY KEY,
  description  TEXT NOT NULL,
  created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
```

### Namespaces

A namespace is a declared entity, not just a label, because its sensitivity and confidence floors must live somewhere durable and auditable.

```sql
CREATE TABLE crucible_namespaces (
  namespace                  TEXT PRIMARY KEY,
  sensitivity_class          TEXT NOT NULL CHECK (sensitivity_class IN ('high', 'medium', 'low')),
  min_confidence_episodic    DOUBLE PRECISION NOT NULL,
  min_confidence_semantic    DOUBLE PRECISION NOT NULL,
  min_confidence_procedural  DOUBLE PRECISION NOT NULL,
  governing_pack             TEXT NOT NULL REFERENCES crucible_predicate_packs (pack),
  declared_by                TEXT NOT NULL,
  declared_at                TIMESTAMPTZ NOT NULL DEFAULT now(),
  declaration_artifact       JSONB NOT NULL,  -- see Declaration Artifacts

  CHECK (0 <= min_confidence_procedural
         AND min_confidence_procedural <= min_confidence_semantic
         AND min_confidence_semantic <= min_confidence_episodic
         AND min_confidence_episodic <= 1),
  UNIQUE (namespace, governing_pack)
);
```

### Role Classes

Role classes classify principals. They are not relationships between entities, so they are separate from predicates and share only their governing pack. Two packs may define the same role class name.

```sql
CREATE TABLE crucible_role_classes (
  pack                    TEXT NOT NULL REFERENCES crucible_predicate_packs (pack),
  role_class              TEXT NOT NULL,
  default_min_trust_tier  TEXT NOT NULL DEFAULT 'corroborated' CHECK (default_min_trust_tier IN (
                            'unverified', 'corroborated', 'established'
                          )),
  declared_by             TEXT NOT NULL,
  declared_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
  declaration_artifact    JSONB NOT NULL,  -- see Declaration Artifacts

  PRIMARY KEY (pack, role_class)
);
```

### Predicates

The relationships a pack allows between a subject and a value.

```sql
CREATE TABLE crucible_predicates (
  pack           TEXT NOT NULL REFERENCES crucible_predicate_packs (pack),
  predicate      TEXT NOT NULL,
  description    TEXT NOT NULL,
  single_valued  BOOLEAN NOT NULL,  -- a subject can have only one current value
  declared_by    TEXT NOT NULL,
  declared_at    TIMESTAMPTZ NOT NULL DEFAULT now(),

  PRIMARY KEY (pack, predicate)
);
```

### Entities and Facts

```sql
CREATE TABLE crucible_entities (
  id           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  namespace    TEXT NOT NULL REFERENCES crucible_namespaces (namespace),
  name         TEXT NOT NULL,
  entity_type  TEXT NOT NULL,
  created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),

  UNIQUE (namespace, name),
  UNIQUE (namespace, id)
);

CREATE TABLE crucible_facts (
  id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  namespace      TEXT NOT NULL,
  pack           TEXT NOT NULL,
  subject_id     UUID NOT NULL,
  predicate      TEXT NOT NULL,
  object_id      UUID,              -- another entity, or
  object_value   TEXT,              -- a plain value
  statement      TEXT NOT NULL,     -- the fact in words, for search and display
  valid_from     TIMESTAMPTZ NOT NULL,
  created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
  superseded_by  UUID,

  -- Kept correct by triggers from the fact's sources
  supporting_episode_count  INT NOT NULL DEFAULT 0,
  independent_source_count  INT NOT NULL DEFAULT 0,
  last_supported_at         TIMESTAMPTZ,

  search         tsvector GENERATED ALWAYS AS (to_tsvector('english', statement)) STORED,

  CHECK (num_nonnulls(object_id, object_value) = 1),
  CHECK (superseded_by <> id),
  UNIQUE (namespace, id),
  FOREIGN KEY (namespace, pack) REFERENCES crucible_namespaces (namespace, governing_pack),
  FOREIGN KEY (pack, predicate) REFERENCES crucible_predicates (pack, predicate),
  FOREIGN KEY (namespace, subject_id) REFERENCES crucible_entities (namespace, id),
  FOREIGN KEY (namespace, object_id) REFERENCES crucible_entities (namespace, id),
  FOREIGN KEY (namespace, superseded_by) REFERENCES crucible_facts (namespace, id)
);

CREATE TABLE crucible_fact_sources (
  namespace   TEXT NOT NULL,
  fact_id     UUID NOT NULL,
  episode_id  UUID NOT NULL,
  created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),

  PRIMARY KEY (fact_id, episode_id),
  FOREIGN KEY (namespace, fact_id) REFERENCES crucible_facts (namespace, id),
  FOREIGN KEY (namespace, episode_id) REFERENCES crucible_episodes (namespace, id)
);
```

Every link includes the namespace, so nothing can refer to something in another namespace. A fact is current while nothing has superseded it, and only one identical fact can be current at a time.

**Support.** A fact's sources are the undeleted episodes linked to it. Two sources are independent if they come from different principals or, where no principal is recorded, from different source systems. The same principal repeating itself adds an episode but no independence. Source names are supplied by whoever recorded the episode, so this is only as reliable as they are.

**Contradiction.** Two current facts contradict each other if they share a subject and a single-valued predicate but have different values. Neither is hidden and both are flagged. Crucible does not pick a winner.

### Procedures

A procedure is a named, written way of doing something. It is the only kind of memory a procedural read returns.

```sql
CREATE TABLE crucible_procedures (
  id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  namespace   TEXT NOT NULL REFERENCES crucible_namespaces (namespace),
  name        TEXT NOT NULL,
  body        TEXT NOT NULL,
  written_by  TEXT NOT NULL,
  created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
  search      tsvector GENERATED ALWAYS AS (to_tsvector('english', name || ' ' || body)) STORED,

  UNIQUE (namespace, name)
);
```

### Who Can See What

| Table | Visible to the engine |
|---|---|
| Episodes and their search data, fact sources | Episodic depth |
| Entities, facts with at least one source | Semantic or episodic depth |
| Procedures | Any authorized depth |
| Packs, namespaces, role classes, predicates, trust ledger, trust grants | Always; the gate needs them |
| Audit log | Never |

Which episodes and principals support a fact stays behind the episodic boundary. The counts on the fact itself are enough for a receipt.

### Audit Log

```sql
CREATE TABLE crucible_audit_log (
  id                UUID PRIMARY KEY,
  occurred_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
  principal_type    TEXT NOT NULL,
  principal_id      TEXT NOT NULL,
  role_class        TEXT NOT NULL,
  declared_task     TEXT,
  namespace         TEXT NOT NULL,   -- as claimed; it may not exist
  requested_depth   TEXT NOT NULL,
  outcome           TEXT NOT NULL CHECK (outcome IN ('pass', 'narrow', 'reject')),
  authorized_depth  TEXT,
  reject_reason     TEXT,
  decision          JSONB NOT NULL,  -- every gate input and comparison
  receipt           JSONB NOT NULL,
  items             JSONB NOT NULL,  -- kind and ID of each item returned
  timings           JSONB NOT NULL
);
```

The engine can only add entries. Operators can only read them. An entry never contains the query or any memory text.

---

## MCP Interface

The engine serves MCP revision 2026-07-28 over Streamable HTTP at `/mcp`. Requests are independent of each other, so each one carries everything the gate needs. Many clients still use an older revision, so the engine accepts those too, back to 2024-11-05. They get no session either: every request needs the same headers and passes the same checks.

### Headers

| Header | Meaning |
|---|---|
| `Authorization: Bearer <token>` | The deployment's shared access token, at least 32 characters, set in `CRUCIBLE_API_TOKEN`. The engine does not start without one |
| `Crucible-Principal-Type` | `human`, `orchestrator` or `agent` |
| `Crucible-Principal-Id` | The caller's stable identifier, at most 256 bytes |

A header sent twice is refused. The principal is set in the client's connection settings or by a gateway. It is not a tool argument, because a model chooses those and could be talked into sending a different one.

Checks run in this order: access token, browser origin, principal headers, rate limit, gate. Any request with an `Origin` header is refused, because browsers add one and no browser client exists. Each principal may make 100 requests a minute on average, and up to 100 at once. All callers together may make 1,000, because a caller could avoid the first limit by changing its ID. A request may be 64 KiB and take 15 seconds.

### `crucible_think`

| Argument | Required | Meaning |
|---|---|---|
| `query` | Yes | What to search for |
| `namespace` | Yes | Where to search |
| `role_class` | Yes | The role the caller is acting in |
| `declared_task` | Agents and orchestrators | What the caller is trying to do |
| `requested_depth` | No | `procedural`, `semantic` (the default) or `episodic` |

It returns a package and a confidence receipt. A gate rejection is a normal result, with an empty package and a receipt, not a protocol error. Wrong arguments, and a failure to read memory or record the answer, give a tool error with no receipt.

Each item in the package has a `kind` (`procedure`, `fact` or `episode`), the `depth` it belongs to, its `id` and its text. Long procedures and episodes are cut and marked `shortened`. `truncated` says whether matching items were left out. The limits and ranking weights live in `config/ranking.toml`, which is checked at startup like the gate's rules.

`crucible_learn` arrives in Phase 3.

---

## Confidence Receipt

### Why Not a Single Float

A single float collapses several independent kinds of uncertainty into one number, and the action-class gate downstream (CRG, not Project Crucible) needs to know which dimension is weak in order to decide what to do about it. "Confidence is low because corroboration is thin" and "confidence is low because the namespace itself is barely past cold start" require different responses, and a single number cannot distinguish them.

### Receipt Structure

Returned as a structured object alongside the compiled context package on every `crucible_think` call:

```json
{
  "audit_id": "...",
  "gate_outcome": "narrow",
  "reject_reason": null,
  "compilation_depth_authorized": "semantic",
  "principal_trust_tier": "corroborated",
  "principal_trust_basis": "granted",
  "facts": [
    {
      "fact_id": "...",
      "corroboration_count": 3,
      "independent_source_count": 2,
      "most_recent_corroboration_age_days": 4,
      "active_contradiction": false,
      "sole_source_flag": false
    }
  ],
  "namespace_sensitivity_class": "high",
  "namespace_confidence_floor_for_depth": 0.65,
  "overall_compilation_note": "Episodic access was requested and denied; package compiled at semantic depth only."
}
```

| Field | Meaning |
|---|---|
| `principal_trust_basis` | `none` (unverified), `earned`, or `granted` by an operator |
| `corroboration_count` | Episodes that support the fact |
| `independent_source_count` | How many of those are independent of each other |
| `most_recent_corroboration_age_days` | Age of the newest supporting episode |
| `active_contradiction` | Another current fact disagrees with this one |
| `sole_source_flag` | There is only one independent source |

On a rejection, every field about the principal's trust or the namespace is null, and `facts` is empty.

Every fact in the package carries its own corroboration data. The package as a whole carries the gate's decision and the namespace context that decision was evaluated against. **This receipt is the only artifact Project Crucible hands to a downstream routing decision.** It is evidence, not a verdict.

---

## Ingestion: Four Modes

| Mode | What it is |
|---|---|
| User-authored seed | Content a person wrote and supplied deliberately |
| Vendor import | Records exported from another system. Treated as unverified |
| Live capture | Content recorded through the MCP interface as it happens |
| Agent observation | Structured records of what an agent did and what resulted |

### Agent Observation

Structured output from an agent operating in the environment: tool call results, decision rationale, action outcomes. Distinct from a conversational episode because it is typically structured data, not prose, and its evidentiary value depends entirely on the issuing `principal_id`'s trust tier.

**Treatment at ingestion:**

- Carries `principal_id` as a required field.
- Enters the system at the issuing principal's current trust tier. A first-time principal's observations enter at `unverified`, identical treatment to an unverified vendor import, and do not gain elevated authority merely by being machine-structured.
- Corroboration against this observation, by another independent principal, by a human, or by an existing well-corroborated semantic fact, raises the issuing principal's trust tier over time (see Principal Trust Ledger above). Contradiction lowers it.
- The `crucible_learn` MCP contract accepts agent-formatted payloads (structured tool-call and outcome records) in addition to conversational payloads. Payload shape is validated against a schema specific to `agent_observation`, distinct from the freer-form validation applied to human-authored content.

**The LLM reconstruction prohibition, without exception:** An agent observation must be a record of what actually happened: an actual tool call result, an actual logged outcome. It must never be an LLM's generated summary of what it believes happened. A confident-sounding generated account of an agent's own actions is not evidence, and treating it as such poisons the system. The same applies to generated summaries of human conversations. There is no `ingestion_mode` value for this. There is no official door for it.

---

## Inference Routing and the Data Boundary

### The Boundary Statement

Local inference via Ollama is the default path for every classification, extraction, and compilation operation. Frontier model escalation is a routed exception, evaluated under explicit policy, never a default.

**What may cross the boundary to a frontier model:** the compiled context package, after Stage 0 and the online pipeline have already run, after sensitivity-aware depth narrowing has already been applied. This package has already been filtered through Project Crucible's provenance and confidence system before it is eligible to leave the local boundary.

**What may never cross the boundary:** raw episodic content. An episode's `content` field, however sensitive its namespace, is local-inference-only. If a task genuinely requires frontier-level reasoning over episodic detail, the policy decision is to deny the escalation and route to mandatory human review, not to relax the boundary.

This is the literal mechanism behind "your data is your own": data sovereignty is enforced as a routing rule with a hard boundary, not as a promise about vendor behavior.

### Escalation Policy

A request escalates to a frontier model only when: local inference confidence on a classification or extraction task falls below a declared threshold, the escalation is logged with the reason, and the payload sent is the compiled package, never raw content. This is a policy enforced in code, at the inference-routing layer, not a convention left to implementer discipline.

---

## Declaration Artifacts

Every namespace and role-class creation event produces a structured, reviewable record. This is not optional documentation; it is the evidentiary basis for any later question about why a boundary was drawn where it was.

### Namespace Declaration Record

- **Sensitivity class** and the stated reasoning for that classification (declared by the namespace's governing skill or solutioning process, never inferred by Project Crucible)
- **Confidence floor per depth** (episodic, semantic, procedural) and the stated reasoning for each
- **Governing pack**
- **Declared by** and **declared at**

`declaration_artifact` holds the reasons as `sensitivity_reason` and `confidence_reasons.episodic`, `.semantic` and `.procedural`. The database refuses a namespace without them.

### Role Class Declaration Record

- **The authority or function this role class represents**, stated specifically enough to be recognized again
- **Default minimum trust tier** required for a principal claiming this role class to receive standard compilation depth
- **Pack** this role class belongs to
- **Declared by** and **declared at**

`declaration_artifact` holds the authority statement as `authority`. The database refuses a role class without it.

### Declaration Files

Operators declare one pack at a time, with its role classes, predicates and namespaces, in a TOML file that `crucible-cli declare` applies completely or not at all. Applying the same file again changes nothing. A file that would change an existing declaration is refused, so a declaration's reasons always describe the values in force. [`config/examples/incident-response.toml`](config/examples/incident-response.toml) is a complete example.

These records are read, not on a standing cadence, but when something downstream, a gate rejection pattern, a trust ledger anomaly, an audit request, suggests the original declaration needs revisiting. This mirrors the same exception-based review discipline established for Confidence Routing Gates: instrumentation watches continuously, humans are pulled in by evidence, not by patrol.

---

## Observability

Every decision is logged through the `tracing` crate and stored in `crucible_audit_log`.

### Per-Request (Online, Gate + Pipeline)
- Stage 0 inputs in full: `principal_type`, `principal_id`, `role_class`, `declared_task`, `requested_depth`
- Stage 0 outcome: pass / narrow / reject, with the specific threshold comparison
- The kind and ID of each item returned, with latency per stage
- The full confidence receipt returned with the compiled package

### Per-Ingestion (Offline)
- Episode metrics, extraction quality and supersession
- `ingestion_mode`, including `agent_observation`
- `principal_id` and the trust-tier delta this episode's corroboration or contradiction produced, if any

### Per-Trust-Recalculation (New, Scheduled)
- `principal_id`, prior tier, new tier, corroboration/contradiction counts driving the change
- Dormancy and drift sweep results: namespaces or principals whose trust state has decayed past a threshold

---

## Implementation Timeline

| Phase | Milestone | Deliverable |
|---|---|---|
| 1 | **Schema + Stage 0 Skeleton** | Migrations for episodes (with `principal_id`, `ingestion_mode` including `agent_observation`), principal trust ledger, namespace registry, role-class registry. Stage 0 gate implemented as a real function: takes a request, returns pass/narrow/reject against the rules in `config/gate.toml`. No frontier routing yet. |
| 2 | **Operator Trust, Compiled Memory and Receipts** | Operator commands for declarations, trust grants, seeding and the audit log. `crucible_think` over MCP returns a ranked package and a structured confidence receipt with corroboration per fact. Every decision is stored in the audit log. |
| 3 | **Agent Observation Ingestion** | `crucible_learn` accepts agent-formatted payloads. Trust ledger recalculation as a scheduled offline task. Corroboration/contradiction detection against existing facts. |
| 4 | **Inference Routing** | Local-default classification and extraction. Frontier escalation policy implemented as an explicit, logged routing decision operating only on compiled packages, never raw episodic content. |
| 5 | **Dashboard** | Views for gate decisions, trust, declarations and confidence receipts. |
| **Gate** | **End of Phase 2** | Stage 0 must demonstrably narrow or reject requests against real namespace sensitivity declarations, not just pass everything through. If the gate is a no-op in practice, do not proceed to Phase 3 until it is exercised by real policy. |

---

## What Is Explicitly Deferred

| Capability | Why Deferred | Trigger to Revisit |
|---|---|---|
| Direct interoperability contract with CRG | The boundary (Project Crucible produces signals, CRG produces routing decisions) is specified; the wire-level integration is not, since CRG itself is still being specified independently | When CRG and Project Crucible have a concrete shared deployment to integrate against |
| Cross-namespace synthesis for high-trust orchestrator principals | Namespace isolation is intentionally hard in v1 | After gate logs show a consistent, justified pattern of orchestrators needing synthesis across namespace boundaries they're otherwise entitled to read |
| Formal IAM integration pattern (SSO/OIDC claim mapping into the principal headers) | Out of scope per this project's own stance: identity verification belongs to infrastructure outside Project Crucible | When a concrete enterprise deployment defines its actual IAM stack |
| Variance-style monitoring of gate outcomes (a misconfigured namespace threshold producing inconsistent pass/reject patterns) | Conceptually borrowed from CRG's variance-within-bucket mechanism but not yet adapted to Project Crucible's gate; needs its own design pass rather than a hasty transplant | After Phase 2 produces enough gate decision volume to evaluate whether this is needed |
| A separate `crucible_recall` tool | It was named early on, but nothing says how it would differ from `crucible_think` | When a caller needs something `crucible_think` cannot do |
| Multi-region or multi-instance deployment | v1 targets a single deployment per organization, consistent with the customer-controlled VPC or on-prem model | If enterprise scale requires geographic distribution |
