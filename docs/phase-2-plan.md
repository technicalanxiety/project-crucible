# Phase 2 Plan: Operator Trust, Compiled Memory and Receipts

**Status: complete, 2026-12-30.**

This is the working plan for Phase 2 and the only place its status is tracked. The specification is [README.md](../README.md). Earlier phases are recorded in [phase-0-plan.md](phase-0-plan.md) and [phase-1-plan.md](phase-1-plan.md).

**Goal:** a caller can ask Crucible a question over MCP and get back only the memory it is trusted to read, with a receipt saying how far to trust it. An operator can declare namespaces and grant a principal its first trust, and every grant and decision is on record.

**Phase 3 does not start until the gate is shown to narrow and reject real requests** against real declarations. That is the specification's own condition, and Step 8 tests it.

**Out of scope:**
- `crucible_learn`, agent observations, extracting facts from text, and calculating earned trust (Phase 3).
- Any use of a language model, including embeddings and intent classification (Phase 4). See decision 9.
- `crucible_recall`. The specification names it but never says how it differs from `crucible_think`. It needs a definition first.
- The dashboard (Phase 5).

## Status

| Step | Delivers | State |
|---|---|---|
| 1 | Specification matches these decisions | Done |
| 2 | Operator role and declaration commands | Done |
| 3 | Trust grants | Done |
| 4 | Facts and procedures, with a seed command | Done |
| 5 | Search, ranking, package and receipt | Done |
| 6 | Audit log | Done |
| 7 | MCP endpoint | Done |
| 8 | Proof that the gate filters, and measurements | Done |

Steps run as before: in order, each ending with its checks passing, this table updated and one commit to `main`.

## How an operator grants trust

Everyone starts unverified, and trust is earned only when independent principals corroborate each other. On a new system there is nobody to do that, so high-sensitivity namespaces would stay closed forever. A grant is the deliberate way in.

```text
crucible-cli trust grant incident-bot \
    --type agent --namespace incidents --days 30 \
    --operator jason --reason "Runs the on-call summary; reviewed 2027-01-04"

crucible-cli trust revoke incident-bot --namespace incidents --operator jason --reason "Retired"
crucible-cli trust list
```

Before saving, `grant` shows the deepest read the principal has in that namespace now and what it would have afterwards, then asks for confirmation. `--yes` skips the question for scripts.

| Rule | Reason |
|---|---|
| A grant raises a principal to **corroborated**, never established | Established means independent evidence exists. No one can declare that. Corroborated already opens semantic reads of high-sensitivity namespaces |
| A grant covers **one namespace** | A mistake, or a stolen principal ID, exposes one namespace rather than all of them |
| A grant **expires**: 30 days by default, 90 at most | It is a start, not a replacement for earning trust |
| A grant never changes the **trust ledger's tier** | Earned and granted trust stay separate, so Phase 3 can recalculate one without touching the other |
| All other gate limits **still apply** | Sensitivity, namespace floors and role minimums are checked as for any corroborated principal |
| Receipts and audit entries say the trust was **granted** | Anyone relying on the result can tell a person's decision from evidence |
| Grants are **never edited or deleted**, only revoked | The history stays complete |

The gate uses the higher of the earned tier and an active grant for the requested namespace. The database enforces the tier cap, the 90-day limit and the append-only rule, so they hold even if the command has a bug.

**What this can't protect against:**
- Crucible doesn't verify identity. Anyone who can reach the engine and send a granted principal ID gets that grant. Decisions 5 and 6 limit who can do that, but don't remove the risk.
- Whoever holds the operator's database password can grant trust. The `--operator` name is a claim. Crucible records it with the database role and time.

## Decisions

Decisions marked **†** change or fill a gap in the current specification. Step 1 updates it to match.

### Operators

1. **† Operator grants,** as described above. The specification says trust rises only from corroboration. Earned trust still does.
2. **A separate database role, `crucible_operator`.** The engine never has its password. The operator can declare, grant, revoke and seed, but can't change the schema or alter recorded decisions.
3. **Declaration commands move here from Phase 5.** The gate can't be tested against real declarations if the only way to make one is hand-written SQL. The dashboard stays in Phase 5.
4. **† Contradictions end a grant.** When Phase 3 finds evidence that would lower a principal's trust, its active grants are revoked too. Otherwise a grant would shield a principal that has been shown to be wrong.

### Callers

5. **† Principal type and ID come from HTTP headers,** set in the client's connection settings or by a gateway. Role class and declared task are tool arguments. If the ID were an argument, a model could be talked into sending a different one.
6. **† Every request needs a shared access token.** It shows that a caller may reach Crucible, not who the caller is, so identity stays outside Crucible. The engine doesn't start without a token. The port stays bound to localhost.
7. **† The caller states the depth it wants,** and semantic is the default. The specification derives depth from the query. A wrong guess there would change what gets read.
8. **† A rejected caller gets a general reason and an audit ID.** The specific reason goes in the audit log. Otherwise anyone could find out which namespaces exist by trying names.

### Memory

9. **† No models in Phase 2.** Search uses PostgreSQL full-text search and ranking is plain arithmetic. This phase proves the gate, and results have to be repeatable to do that. Semantic search joins in Phase 4 as another source of candidates.
10. **† Procedures are a table of their own.** The gate can narrow a request to procedural depth, but the specification never defines what is stored there. A procedure is a named, written way of doing something.
11. **Depths are cumulative.** Semantic reads include procedures. Episodic reads include both facts and procedures.
12. **† Facts keep their evidence behind the episodic boundary.** Which episodes and principals support a fact is visible only at episodic depth. The fact itself carries the counts a receipt needs, kept correct by the database.
13. **† What counts as independent.** Sources are independent if they come from different principals, or from different source systems when no principal is recorded. The same principal repeating itself adds nothing.
14. **† When facts contradict.** A pack marks some predicates as single-valued. Two current facts with the same subject and single-valued predicate but different values contradict each other. Both are returned and flagged. Crucible doesn't pick a winner.
15. **No materialized view for corroboration,** as the old plan proposed. PostgreSQL can't apply row-level security to one, so it could leak counts between namespaces.

### Records

16. **No audit record, no answer.** If the audit entry can't be written, the caller gets an error instead of the package.
17. **The audit log holds IDs, not content.** It records the gate's inputs and comparisons, the receipt, which items were returned and the timings. It doesn't record the query or any memory text. The engine can add entries but not read, change or delete them.

### Protocol

18. **MCP revision 2026-07-28,** through the official Rust SDK, `rmcp`. That revision has no sessions, so each request carries everything the gate needs. Step 7 checks which clients still need an older revision.

## Known risk: text search under row-level security

I tested this on 2026-12-30 with 100,000 rows. PostgreSQL won't use a text-search index under row-level security, because it can't prove that the search operator doesn't reveal hidden rows. It reads every row in the namespace instead:

| Search in | Plain query | Through a restricted function |
|---|---|---|
| A namespace of 50,000 rows | 6.3 ms | 0.9 ms |
| A namespace of 1,000 rows | 0.9 ms | not measured |

The time grows with the size of the namespace. Phase 2 starts with the plain query, because the database then enforces access with no extra code to trust. If Step 5 misses its target, search moves into a database function that applies the same authorization check itself. The prototype of that function returned nothing at procedural depth or with nothing authorized.

**What happened in Step 5.** The first version missed the target: 13 ms for a semantic request and 49 ms for an episodic one, where the question's common words matched almost every row. The missing index wasn't the reason, because an index doesn't help when everything matches. The queries converted the search text again for every row, and prepared the text of every match instead of only the best. Fixing both brought the medians to 7.4 ms and 18 ms, so the restricted function isn't needed. Step 8 made both faster again.

## Steps

### Step 1: Specification matches these decisions

- Update the README for each decision marked †, including full definitions of the new tables and the receipt.
- Replace the Phase 2 section of the implementation plan with a link to this one, and remove what this plan overrules elsewhere in it.

**Done when** the README defines every Phase 2 table, header, argument and receipt field, and agrees with this plan.

### Step 2: Operator role and declaration commands

- Create the `crucible_predicates` table, since a pack declares its predicates.
- Create `crucible_operator` with only the access it needs. Its password is set the same way as the engine's.
- Add `crucible-cli declare <file>`, which reads a pack, its role classes, its predicates and its namespaces from one TOML file and applies all of it or none.
- Ship the CLI in the engine's image and add a Compose service to run it, because the database isn't reachable from the host.
- Commit an example declaration file with one high- and one low-sensitivity namespace.

**Done when**
- Applying the same file twice changes nothing the second time.
- A file that would change an existing declaration is refused, and the message names the difference.
- Tests show what the operator role can't do, and that the engine role can't declare anything.

### Step 3: Trust grants

- Add `crucible_trust_grants` and the `trust grant`, `revoke` and `list` commands.
- Include grants in the gate's single lookup. Decisions state the earned tier, the granted tier and which one applied.
- Granting to an unknown principal adds it to the ledger as unverified. Granting again replaces the active grant, and both remain on record.

**Done when**
- A grant turns a reject on a high-sensitivity namespace into a semantic read. Revoking or expiring it turns the read back into a reject on the next request.
- A grant for one namespace changes nothing in another.
- The database refuses an established grant, one longer than 90 days, an edit and a delete, even when sent directly by the operator role.
- A grant doesn't get past a namespace floor above 0.80 or a role that requires established.

### Step 4: Facts and procedures, with a seed command

| Table | Holds | Visible at |
|---|---|---|
| `crucible_entities` | Named things in a namespace | Semantic and deeper |
| `crucible_facts` | Subject, predicate, value, when it held, what replaced it, and its evidence counts | Semantic and deeper |
| `crucible_fact_sources` | Which episode and principal support a fact | Episodic only |
| `crucible_procedures` | Named, written procedures | Any authorized depth |

- Every table here gets a row-level security policy that follows the pattern from Phase 1.
- Add `crucible-cli seed <file>`, which loads episodes, the facts a person states they support, and procedures. Nothing is generated by a model.

**Done when**
- For each table, tests show the rows visible at each depth, in the wrong namespace and with nothing authorized.
- Evidence counts are right when sources are added, repeated by the same principal or added by independent ones.
- Loading the same seed file twice adds nothing the second time.
- A fact can't link to an entity, episode or replacement fact in another namespace.

### Step 5: Search, ranking, package and receipt

- Search facts, procedures and, when authorized, episodes. Everything runs inside the gate's read-only transaction.
- Rank by text match, then raise independently supported facts and lower contradicted ones. The weights live in `config/ranking.toml`, checked at startup as the gate's rules are.
- Limit the package to a fixed number of items and size. Say so when something was left out.
- Mark every item with its depth, so Phase 4 can keep episode content away from outside models.
- Build the receipt from the specification, plus whether trust was earned or granted.

**Done when**
- With equal text matches, a fact with two independent sources ranks above a fact with one, and a contradicted fact ranks lower.
- The same request against the same data gives the same package and receipt.
- Every fact in the package has matching evidence in the receipt.
- A search of 100,000 facts in 10 namespaces has a median under 10 ms on Linux. If not, use the restricted function described above.

### Step 6: Audit log

- Add `crucible_audit_log`, written before any answer is returned, for passes, narrows and rejects alike.
- Add `crucible-cli audit list` and `audit show <id>` for operators, since the dashboard doesn't exist yet.

**Done when**
- Each result, including lookup failures while the database still accepts writes, has exactly one entry containing the inputs, comparisons and receipt.
- If the entry can't be written, the caller gets an error and no memory.
- A test finds no query text or memory content in the log.
- The engine role can't read, change or delete entries.

### Step 7: MCP endpoint

- Serve `/mcp` with one tool, `crucible_think`. Check, in order: access token, browser origin, principal headers, rate limit, gate.
- A gate rejection is a normal result with a receipt, not a protocol error.
- Limit each principal to 100 requests a minute, with a separate limit for all callers together. A caller could otherwise avoid the first by changing its ID. Memory used to track callers is bounded.
- Limit request size and total time.

**Done when**
- An independent MCP client lists and calls the tool.
- Missing or wrong tokens, foreign origins, bad headers, oversized requests and exceeded limits are each refused before the gate runs.
- Tokens never appear in logs or error messages.

**What happened in Step 7.** `rmcp` 3.17.1 works with the pinned `tokio` and `axum`. It added 19 crates, all under Apache-2.0, MIT or a choice that includes one of them. The independent client was the official TypeScript SDK, 1.30.0. It listed and called the tool, but only supports revisions up to 2025-11-25, so the engine accepts older revisions as well. They get no session, and every request passes the same checks.

### Step 8: Proof that the gate filters, and measurements

Run the whole system in Compose, using only the commands and the endpoint a real user would have. No test may set trust with SQL.

| Principal | High-sensitivity namespace | Low-sensitivity namespace |
|---|---|---|
| Unverified | Reject | Procedures only |
| Granted trust in the high-sensitivity namespace | Facts, no episodes | Procedures only |
| The same principal after revocation | Reject | Procedures only |

- Check that returned content matches the table, and that `audit list` shows the same decisions.
- Measure the gate with the grant lookup, the cost of the new policies, and `crucible_think` from request to response with 100,000 facts and 100,000 episodes. Take the median of three runs, because Phase 1's 3.9% for row-level security came from one.
- Record the size of an audit entry, to decide on retention before real use.

**Done when**
- The table holds in an automated test that runs in CI.
- On Linux, the gate's median is still under 1 ms, row-level security adds less than 5% to an indexed read, and `crucible_think` has a median under 25 ms and a 99th percentile under 100 ms. If a target is missed, stop and review the design.
- CI passes on GitHub.

Established principals aren't in the table, because nothing can earn that tier before Phase 3. Database tests cover them by setting the tier directly.

**What happened in Step 8.** The table holds, both locally and in CI. As a check on the test itself, a gate configured to trust unverified principals makes it fail.

GitHub's first measurement missed one target: 28 ms for a request that includes episodes, against a limit of 25 ms. The design review led to two changes. The search for facts now sorts only the columns that ranking needs, and episodes have their search data in a table of its own, under the same access rule and read logging. Results are the same.

## Measurements

Taken with `scripts/phase0/measure.sh`: 100,000 facts and 100,000 episodes in 10 namespaces. Each number is the middle of three runs. The question's words match every row in its namespace, which is the slowest case.

| Measurement | [GitHub, Ubuntu 24.04](https://github.com/technicalanxiety/project-crucible/actions/runs/52794655421) | [GitHub, before the fix](https://github.com/technicalanxiety/project-crucible/actions/runs/52790667458) | Target |
|---|---|---|---|
| Gate decision with a grant, median | 0.57 ms | 0.74 ms | under 1 ms |
| Row-level security, reading 50 episodes | 0.9% | 0.9% | under 5% |
| Row-level security, reading 50 facts | 2.9% | 1.9% | under 5% |
| `crucible_think` with facts, median | 10.3 ms | 12.8 ms | under 25 ms |
| `crucible_think` with facts, 99th percentile | 36 ms | 17 ms | under 100 ms |
| `crucible_think` with episodes, median | 18.7 ms | 28.0 ms | under 25 ms |
| `crucible_think` with episodes, 99th percentile | 31 ms | 38 ms | under 100 ms |

GitHub's computers vary from run to run, so compare rows loosely. Search time grows with the size of a namespace. One with far more than 10,000 facts or episodes needs measuring again.

**Audit log.** An entry takes about 4 KB with its indexes, and nothing deletes old ones. A million requests is about 4 GB. Choose a retention period before real use.

## New downloads

Only `rmcp` and the crates it needs, from crates.io, pinned to an exact version like every other dependency. Step 7 lists them with their licences before adding them. If `rmcp` can't work with the pinned versions of `tokio` and `axum`, stop and choose between updating those and implementing the small part of the protocol that Crucible uses.
