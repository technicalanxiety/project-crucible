#!/usr/bin/env bash
# Proves that the gate filters what callers get, and that trust is earned only
# from trusted sources. Starts the stack as a throwaway project and uses only what a real user has: the operator commands and the MCP
# endpoint. Nothing here touches the database directly.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
cd "$REPO_ROOT"

QUESTION="Who owns payments-api, and what does it depend on?"
AGENT="triage-agent"

operator() {
    test_compose --progress quiet run --rm -T --no-deps operator "$@"
}

# Calls a tool as $AGENT and saves the answer.
call() {
    curl -sS --fail-with-body --max-time 20 "http://$address/mcp" \
        -H "Authorization: Bearer $CRUCIBLE_API_TOKEN" \
        -H "Crucible-Principal-Type: agent" -H "Crucible-Principal-Id: $AGENT" \
        -H "MCP-Protocol-Version: 2026-07-28" \
        -H "Mcp-Method: tools/call" -H "Mcp-Name: $1" \
        -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" \
        -d '{"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
              "name": "'"$1"'", "arguments": '"$2"',
              "_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28",
                        "io.modelcontextprotocol/clientInfo": {"name": "acceptance", "version": "1"},
                        "io.modelcontextprotocol/clientCapabilities": {}}}}' >"$WORK_DIR/answer.json" ||
        fail "the endpoint refused the request: $(cat "$WORK_DIR/answer.json")"
    cat "$WORK_DIR/answer.json" >>"$WORK_DIR/answers.json"
}

# Asks for everything in a namespace and prints what came back on one line:
# the outcome, the authorized depth and the kinds of item.
ask() {
    call crucible_think '{"query": "'"$QUESTION"'", "namespace": "'"$1"'", "role_class": "reader",
        "declared_task": "Triage an incident", "requested_depth": "episodic"}'
    python3 -c '
import json, sys
answer = json.load(sys.stdin)["result"]["structuredContent"]
receipt, items = answer["receipt"], answer["package"]["items"]
facts = [item["id"] for item in items if item["kind"] == "fact"]
if [fact["fact_id"] for fact in receipt["facts"]] != facts:
    sys.exit("error: the receipt does not cover exactly the facts in the package")
kinds = "+".join(sorted({item["kind"] for item in items})) or "nothing"
print(receipt["gate_outcome"], receipt["compilation_depth_authorized"] or "-", kinds)
' <"$WORK_DIR/answer.json"
}

expect() {
    local actual
    actual="$(ask "$1")"
    [ "$actual" = "$2" ] || fail "$1: expected '$2', got '$actual'"
    printf '    %-16s %s\n' "$1" "$actual" >&2
}

stage acceptance-start "Build and start the stack"
require docker curl python3
new_test_project
work_dir
build_images postgres engine
test_compose --progress quiet up --detach --wait --wait-timeout 120 caddy >&2
address="$(test_compose port caddy 8080)"

stage acceptance-setup "Declare the example namespaces and load their content"
operator declare - --operator acceptance <config/examples/incident-response.toml >&2
operator seed - --operator acceptance <config/examples/incidents-seed.toml >&2
operator seed - --operator acceptance <config/examples/service-catalog-seed.toml >&2

stage acceptance-unverified "Nobody has vouched for the agent"
expect incidents "reject - nothing"
expect service-catalog "narrow procedural procedure"

stage acceptance-granted "An operator grants it trust in incidents"
operator trust grant "$AGENT" --type agent --namespace incidents --days 1 \
    --reason "Acceptance test" --operator acceptance --yes >&2
expect incidents "narrow semantic fact+procedure"
expect service-catalog "narrow procedural procedure"

stage acceptance-revoked "The operator revokes it"
operator trust revoke "$AGENT" --namespace incidents \
    --reason "Acceptance test" --operator acceptance >&2
expect incidents "reject - nothing"
expect service-catalog "narrow procedural procedure"

stage acceptance-content "Confirm that no answer held anything from an episode"
grep -q "payments-api depends on orders-db" "$WORK_DIR/answers.json" || fail "the granted answer has no facts"
if grep -Eq "Northwind|refunds|reorganization" "$WORK_DIR/answers.json"; then
    fail "an answer contains text from an episode"
fi

stage acceptance-audit "Compare the audit log with the answers"
operator audit list --principal "$AGENT" >"$WORK_DIR/audit.txt"
# Newest first, so the answers in reverse.
sed -n 's/.*(\(.*\)) asked for episodic in "\(.*\)": \([^,]*\), items: \([0-9]*\)$/\2|\1|\3|\4/p' \
    "$WORK_DIR/audit.txt" >"$WORK_DIR/decisions.txt"
diff -u - "$WORK_DIR/decisions.txt" >&2 <<'EXPECTED' || fail "the audit log does not match the answers"
service-catalog|unverified|narrow at procedural|1
incidents|unverified|reject: no_depth_allowed|0
service-catalog|unverified|narrow at procedural|1
incidents|corroborated, granted|narrow at semantic|4
service-catalog|unverified|narrow at procedural|1
incidents|unverified|reject: no_depth_allowed|0
EXPECTED

stage acceptance-receipt "Look up the last answer by the ID in its receipt"
id="$(python3 -c 'import json, sys; print(json.load(sys.stdin)["result"]["structuredContent"]["receipt"]["audit_id"])' \
    <"$WORK_DIR/answer.json")"
operator audit show "$id" >"$WORK_DIR/entry.json"
python3 - "$WORK_DIR/answer.json" "$WORK_DIR/entry.json" <<'PYTHON'
import json, sys
answer, entry = (json.load(open(path)) for path in sys.argv[1:])
if entry["receipt"] != answer["result"]["structuredContent"]["receipt"]:
    sys.exit("error: the recorded receipt differs from the one the caller got")
PYTHON

# States facts in service-catalog as $AGENT, each as "subject predicate object".
events=0
report() {
    local facts
    events=$((events + 1))
    facts="$(python3 -c '
import json, sys
types = {"owned_by": "team", "depends_on": "service"}
facts = [fact.split() for fact in sys.argv[1:]]
print(json.dumps([{"subject": s, "subject_type": "service", "predicate": p, "object": o,
                   "object_type": types[p]} for s, p, o in facts]))' "$@")"
    call crucible_learn '{"namespace": "service-catalog", "role_class": "reader",
        "declared_task": "Look around", "kind": "agent_observation", "event_id": "event-'$events'",
        "occurred_at": "'"$(date -u +%Y-%m-%dT%H:%M:%SZ)"'",
        "record": {"tool": "registry", "output": "seen by '"$AGENT"'", "outcome": "succeeded"},
        "facts": '"$facts"'}'
    python3 -c '
import json, sys
result = json.load(sys.stdin)["result"]["structuredContent"]
if not result["recorded"]:
    sys.exit(f"error: not recorded: {result}")' <"$WORK_DIR/answer.json"
}

calibrate() {
    test_compose --progress quiet run --rm -T --no-deps calibrator calibrate --once >&2
}

# Checks what an agent is told about checkout: each fact with the number of
# episodes and independent sources that support it.
expect_facts() {
    local actual
    AGENT="$1"
    QUESTION="What is known about checkout?" ask service-catalog >/dev/null
    actual="$(python3 -c '
import json, sys
answer = json.load(sys.stdin)["result"]["structuredContent"]
support = {fact["fact_id"]: fact for fact in answer["receipt"]["facts"]}
for item in answer["package"]["items"]:
    if item["kind"] == "fact" and item["text"].startswith("checkout "):
        fact = support[item["id"]]
        print(item["text"], fact["corroboration_count"], fact["independent_source_count"])
' <"$WORK_DIR/answer.json" | sort)"
    [ "$actual" = "$2" ] || fail "$1 was told '$actual' about checkout, not '$2'"
    printf '    %-16s %s\n' "$1" "${actual:-nothing}" >&2
}

earned() {
    operator trust show "$1" | sed -n 's/^agent .* in "service-catalog": \([a-z]*\) .*/\1/p'
}

vouch() {
    operator trust grant "$1" --type agent --namespace service-catalog --days 1 \
        --reason "Acceptance test" --operator acceptance --yes >&2
}

FACTS=("checkout owned_by web-team" "checkout depends_on basket" "checkout depends_on ledger")

stage acceptance-stated "An agent nobody knows states three facts"
vouch reader
vouch auditor
vouch registrar
AGENT=scout report "${FACTS[@]}"
calibrate
expect_facts reader ""

stage acceptance-crowd "Ten more invented agents say the same"
for number in 1 2 3 4 5 6 7 8 9 10; do
    AGENT="invented-$number" report "${FACTS[@]}"
done
calibrate
expect_facts reader ""
for principal in scout invented-1 invented-10; do
    [ -z "$(earned "$principal")" ] || fail "$principal earned trust from strangers"
done

stage acceptance-confirmed "Two trusted sources state the facts independently"
AGENT=auditor report "${FACTS[0]}" "${FACTS[1]}"
AGENT=registrar report "${FACTS[1]}" "${FACTS[2]}"
calibrate
expect_facts reader "checkout depends on basket 2 2
checkout depends on ledger 1 1
checkout owned by web-team 1 1"

stage acceptance-earned "The first agent has earned trust there, and only there"
[ "$(earned scout)" = corroborated ] || fail "the agent did not earn trust: $(operator trust show scout)"
AGENT=scout
expect service-catalog "pass episodic episode+fact+procedure"
expect incidents "reject - nothing"

stage acceptance-dispute "It states something that an operator settles as wrong"
AGENT=scout report "search owned_by web-team"
AGENT=auditor report "search owned_by search-team"
calibrate
[ "$(earned scout)" = corroborated ] || fail "an open dispute cost the agent its trust"
operator dispute list --namespace service-catalog >"$WORK_DIR/disputes.txt"
right="$(sed -n 's/^  \([0-9a-f-]*\)  "search owned by search-team"$/\1/p' "$WORK_DIR/disputes.txt")"
[ -n "$right" ] || fail "the dispute is not listed: $(cat "$WORK_DIR/disputes.txt")"
operator dispute settle "$right" --others wrong --reason "Asked the search team" \
    --operator acceptance --yes >&2
calibrate
[ "$(earned scout)" = unverified ] || fail "the agent kept its trust"
AGENT=scout
expect service-catalog "narrow procedural procedure"

echo "Acceptance test passed." >&2
