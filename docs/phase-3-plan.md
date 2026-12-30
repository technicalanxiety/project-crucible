# Phase 3 Plan: Recording and Earned Trust

**Status: complete, 2026-12-30.**

This is the working plan for Phase 3 and the only place its status is tracked. The specification is [README.md](../README.md). Phase 2, which this builds on, is recorded in [phase-2-plan.md](phase-2-plan.md). This plan replaces the Phase 3 section of the [implementation plan](../IMPLEMENTATION_PLAN.md).

**Goal:** agents can record what they did and what they found. Crucible turns that into facts others can read only when someone trusted supports it. Principals whose statements are confirmed earn trust, and lose it when they are shown to be wrong.

**Out of scope:**
- Any use of a language model, including extracting facts from text (Phase 4). See decision 5.
- The dashboard (Phase 5).
- A command for vendor imports. Build it when there is a real export to import.
- Lowering trust because a principal has been quiet. There is no data yet to say how long is too long.

## Status

| Step | Delivers | State |
|---|---|---|
| 1 | Specification matches these decisions | Done |
| 2 | Permission to record, enforced by the database | Done |
| 3 | `crucible_learn` | Done |
| 4 | Calibration: accepting facts | Done |
| 5 | Earned trust | Done |
| 6 | Disputes | Done |
| 7 | Proof and measurements | Done |

Steps run as before: in order, each ending with its checks passing, this table updated and one commit to `main`.

## The problem this phase has to solve

Crucible doesn't verify identity. Anyone with the access token can use any number of principal IDs. If agreement alone earned trust, one caller could invent ten agents, have them agree with each other, and gain access to sensitive memory. It could also plant false facts for others to act on.

So trust has to come from somewhere real. In this plan it starts with an operator and spreads only from there:

1. An operator seeds facts or grants a principal trust. These are the **trusted sources**.
2. An unverified agent records an observation and states a fact. Nobody else sees that fact yet.
3. A trusted source independently states the same fact. The fact becomes visible, and the agent gets credit.
4. With enough credit from enough different trusted sources, the agent earns trust in that namespace and becomes a trusted source there.

Ten invented agents agreeing with each other have no trusted source among them, so they gain nothing.

## Decisions

Decisions marked **†** change or fill a gap in the current specification. Step 1 updates it to match.

### Recording

1. **† Each namespace declares who may record in it,** as a minimum trust tier with a reason, like its reading floors. If it says nothing, the minimum is corroborated. A namespace has to open itself to strangers deliberately. The gate also makes its usual checks on the namespace, role, task and principal type.
2. **A recorded answer says only that it was recorded.** It never says whether the statement matched, was new or disagreed with something. Otherwise a caller could find out what is in memory by guessing.
3. **† An event ID belongs to the principal that sent it.** Sending the same event twice records it once. The same ID with different content is refused. Principals can't block or detect each other's events.
4. **The engine can add records but not read them back** outside an authorized read. The database allows a new record only in the namespace and for the principal that the gate approved.
5. **† Callers state facts explicitly.** Along with the raw record, a caller may list facts as subject, predicate and value, using the predicates its pack declares. Nothing is extracted from text. A record without stated facts is kept as an episode and earns nothing. Phase 4 can add extraction as another way to propose facts.

### Accepting facts

6. **† A stated fact stays hidden until a trusted source supports it.** Trusted sources are content an operator seeded, and principals that held a grant or earned trust in that namespace when they recorded it.
7. **† Only trusted sources count as evidence.** Receipts and ranking ignore support from unverified principals. Otherwise invented agents could make a real fact look better supported than it is.
8. **† Repeating what Crucible told you isn't evidence.** The audit log shows which facts each principal was given. If it states one of those afterwards, that counts as neither support nor credit. This also loses some honest confirmations, which is the safer mistake.

### Earning trust

9. **† Trust is earned per namespace.** The specification has one tier per principal, so agreement about a public service catalog would open high-sensitivity incident records. Grants already cover one namespace, and earned trust should too.
10. **† These thresholds, in `config/trust.toml`:**

    | Tier | Confirmed facts | Independent trusted sources | Confirmed for each contradicted | Since the first confirmation |
    |---|---|---|---|---|
    | Corroborated | 3 | 2 | 5 | no minimum |
    | Established | 10 | 3 | 10 | 30 days |

    They are starting points, not measured values. Each different fact counts once, however often it is repeated.
11. **† Trust is recalculated from the full history, in the order things were recorded.** The same history always gives the same result, and two principals can't keep each other's trust alive in a circle.
12. **† Revoking a grant ends access. `--distrust` also cancels what the principal vouched for.** Retiring a good agent shouldn't hide facts it confirmed. Finding out that an agent was compromised should.
13. **Every change of tier is recorded** with the counts and facts behind it, and is never edited or deleted.

### Disputes

14. **† A disagreement counts against nobody until an operator settles it.** The specification lowers trust on contradiction. Done automatically, that would let one trusted but faulty agent take trust away from good ones by disagreeing with them. Until it is settled, both values stay visible and flagged if a trusted source supports each, and neither earns credit.
15. **An operator settles a dispute in one of two ways:** one value was wrong, or it was true and has since changed. Only a wrong statement counts against whoever made it. If that lowers a principal's tier, its grant in that namespace is revoked, as decided in Phase 2.

### Running it

16. **† Calibration is a separate process with its own database role.** Accepting facts and calculating trust run in `crucible-engine calibrate`, a Compose service that runs every 5 minutes. The engine that answers callers never has the right to change facts or trust.

## What `crucible_learn` accepts

The headers and checks before the gate are the same as for `crucible_think`.

| Argument | Required | Meaning |
|---|---|---|
| `namespace`, `role_class`, `declared_task` | As for `crucible_think` | |
| `kind` | Yes | `agent_observation` or `conversation` (stored as live capture) |
| `event_id` | Yes | The caller's own ID for this event |
| `occurred_at` | Yes | When it happened, with an offset. Not in the future |
| `record` | Yes | For an observation: the tool, its output and the outcome. For a conversation: the text |
| `facts` | No | Up to 20, each a subject, predicate and value, with the type of each entity |

## What this can't protect against

- **Generated records.** The specification allows only records of what really happened, never a model's account of it. Crucible can't tell the difference. The agent's own software should call `crucible_learn` with the real tool output, not leave it to the model. The tool's description and the README will say so.
- **One caller earning trust under many names.** Found while building Step 7. Anyone who knows a few facts that trusted sources will confirm can state them under any number of IDs, and each earns trust in that namespace. It only affects namespaces that let unverified principals record. The README describes it.
- **A stolen trusted identity.** Whoever sends a trusted principal's ID is trusted. `--distrust` is the remedy once it is noticed.
- **Copying through a second identity.** One ID could read facts and another repeat them. The first needs trust to read any, so this takes a principal that is already trusted.
- **Secrets in tool output.** Crucible stores what it is sent. Records are visible only at episodic depth, but callers should remove secrets first.

## Steps

### Step 1: Specification matches these decisions

- Update the README for each decision marked †, including full definitions of the new tables and of `crucible_learn`.
- Replace the Phase 3 section of the implementation plan with a link to this one.

**Done when** the README defines every Phase 3 table, argument and setting, and agrees with this plan.

**What happened.** Writing the full definitions closed three gaps:

- **Records follow the same rule as facts.** Hiding a stranger's stated fact is pointless if its record, which says the same thing, can be read. Nobody sees a record unless a trusted principal made it.
- **Types are always required.** Asking for a type only when an entity is new would tell callers which entities exist.
- **Recorded events and seeds have separate event IDs.** Otherwise a stranger could use an ID first and block an operator from seeding it.

### Step 2: Permission to record, enforced by the database

- Add the minimum recording tier to namespace declarations, `declare` and the example files.
- Add a table for stated facts, linked to the record they came from.
- Extend the gate to decide on recording, and open a transaction that can write only for the approved namespace and principal.

**Done when**
- Tests show who can record at each tier, and that existing namespaces stay closed to strangers.
- The database refuses a record for another namespace or principal, even when the engine asks for it.
- A stated fact can't be read by any caller at any depth.

### Step 3: `crucible_learn`

- Serve the tool and validate its arguments. Accept only predicates that the namespace's pack declares.
- Record every attempt in the audit log before answering, without the content.
- Limit how many unprocessed records one principal can have waiting, in addition to the existing rate limits.

**Done when**
- An independent MCP client records an observation.
- Sending an event twice records it once, and changed content under the same ID is refused.
- Answers are the same whether a statement matches, disagrees or is new.
- If the audit entry can't be written, nothing is recorded.

### Step 4: Calibration: accepting facts

- Add the `crucible_calibrator` role and `crucible-engine calibrate`, with `--once` for tests and operators. Only one can run at a time.
- Turn supported statements into facts, and count only trusted evidence.

**Done when**
- A fact stated by any number of unverified principals stays hidden. One trusted source makes it visible.
- A principal repeating a fact it was given adds no support.
- Running calibration twice changes nothing the second time, and stopping it midway loses nothing.
- The engine's own role still can't change facts or trust.

### Step 5: Earned trust

- Store earned trust per principal and namespace, and use it in the gate's single lookup.
- Calculate tiers with the thresholds in `config/trust.toml`, checked at startup like the other rules.
- Add `crucible-cli trust show <principal>`, which explains each tier with its evidence, and `trust revoke --distrust`.

**Done when**
- Tests cover each threshold just below and at its limit.
- Trust earned in one namespace changes nothing in another.
- Principals that only agree with each other never gain trust, in any order or number.
- After `--distrust`, everything that depended on that principal is recalculated.
- Rebuilding from the full history gives the same tiers.

### Step 6: Disputes

- Add `crucible-cli dispute list` and `dispute settle`.

**Done when**
- An unsettled dispute changes nobody's trust.
- Settling a value as wrong lowers the trust of those who stated it, and revokes the grant of anyone whose tier falls. Settling it as changed lowers nobody's.
- The settled fact is the only current one, and the old one stays on record.

### Step 7: Proof and measurements

Extend the acceptance test, again using only the operator commands and the endpoint:

| Event | Expected result |
|---|---|
| An unverified agent states three facts in an open namespace | A trusted reader doesn't see them |
| Ten more invented agents state the same facts | Still hidden, and nobody has gained trust |
| Trusted sources independently state them | The facts appear, supported only by the trusted sources |
| The first agent asks again | It has earned corroborated trust there and can read facts |
| It asks in the high-sensitivity namespace | Still rejected |
| An operator settles enough disputes against it | It is back to procedures only |

**Done when**
- The table holds in CI.
- On Linux: the gate's median is still under 1 ms, `crucible_think` still meets its Phase 2 targets, `crucible_learn` has a median under 25 ms, and calibrating 100,000 stated facts from scratch takes under a minute. If a target is missed, stop and review the design.
- CI passes on GitHub.

**What happened in Step 7.** The table holds, both locally and in CI. Once trusted sources confirm the facts, the ten invented agents earn trust too, because they had stated the same ones. The rules allow this, and "What this can't protect against" now says so.

Upgrading a filled Phase 2 database showed that loading a seed file again could bring back a value that had been replaced, and so reopen a settled dispute. Loading it again now changes nothing.

## Measurements

Taken with `scripts/phase0/measure.sh` in [this GitHub run](https://github.com/technicalanxiety/project-crucible/actions/runs/52825476513) on Ubuntu 24.04: 100,000 facts and 100,000 episodes in 10 namespaces. Each number is the middle of three runs, except calibration, which ran once.

| Measurement | Result | Target |
|---|---|---|
| Gate decision with a grant, median | 0.45 ms | under 1 ms |
| Row-level security, reading 50 episodes | no measurable cost | under 5% |
| Row-level security, reading 50 facts | no measurable cost | under 5% |
| `crucible_think` with facts, median | 7.3 ms | under 25 ms |
| `crucible_think` with facts, 99th percentile | 8.5 ms | under 100 ms |
| `crucible_think` with episodes, median | 12.2 ms | under 25 ms |
| `crucible_think` with episodes, 99th percentile | 40 ms | under 100 ms |
| `crucible_learn` with three facts, median | 2.5 ms | under 25 ms |
| Calibrating 100,000 stated facts from scratch | 4.5 s | under 60 s |
| Calibrating them again with nothing new | 0.7 s | |

GitHub's computers vary: single runs of the row-level security comparison ranged from -3.6% to +7.4%, and one run of `crucible_think` with facts had a 99th percentile of 111 ms. Calibration reads a namespace's whole history every time, so its cost grows with the history even when little is new.

## New downloads

None were needed.

## Before real use

Two things grow without limit: the audit log, at about 3 to 4 KB for each request, and now the records themselves. A principal's audit entries have to be kept for as long as its records, because calibration uses them to tell which facts it was given. Both need a retention period, and that depends on what your organization has to keep. This phase measures the growth but doesn't delete anything.
