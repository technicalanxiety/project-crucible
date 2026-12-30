#!/usr/bin/env bash
# Proves that the gate filters what callers get. Starts the stack as a throwaway
# project and uses only what a real user has: the operator commands and the MCP
# endpoint. Nothing here touches the database directly.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
cd "$REPO_ROOT"

QUESTION="Who owns payments-api, and what does it depend on?"
AGENT="triage-agent"

operator() {
    test_compose --progress quiet run --rm -T --no-deps operator "$@"
}

# Asks for everything in a namespace and prints what came back on one line:
# the outcome, the authorized depth and the kinds of item.
ask() {
    curl -sS --fail-with-body --max-time 20 "http://$address/mcp" \
        -H "Authorization: Bearer $CRUCIBLE_API_TOKEN" \
        -H "Crucible-Principal-Type: agent" -H "Crucible-Principal-Id: $AGENT" \
        -H "MCP-Protocol-Version: 2026-07-28" \
        -H "Mcp-Method: tools/call" -H "Mcp-Name: crucible_think" \
        -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" \
        -d '{"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
              "name": "crucible_think",
              "arguments": {"query": "'"$QUESTION"'", "namespace": "'"$1"'", "role_class": "reader",
                            "declared_task": "Triage an incident", "requested_depth": "episodic"},
              "_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28",
                        "io.modelcontextprotocol/clientInfo": {"name": "acceptance", "version": "1"},
                        "io.modelcontextprotocol/clientCapabilities": {}}}}' >"$WORK_DIR/answer.json" ||
        fail "the endpoint refused the request: $(cat "$WORK_DIR/answer.json")"
    cat "$WORK_DIR/answer.json" >>"$WORK_DIR/answers.json"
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

echo "Acceptance test passed." >&2
