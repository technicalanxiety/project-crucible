#!/usr/bin/env bash
# Checks integration-test.sh itself: simultaneous runs stay separate, and
# success, failure and Ctrl-C all clean up and return the right status.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

HARNESS="$REPO_ROOT/scripts/phase0/integration-test.sh"

# Job control gives each run its own process group, so Ctrl-C can be simulated.
set -m

leftovers() {
    # Project names start with the process ID of the run that created them.
    docker ps --all --format '{{.Names}}' | grep "^crucible-test-$1-" || true
    docker volume ls --format '{{.Name}}' | grep "^crucible-test-$1-" || true
    docker network ls --format '{{.Name}}' | grep "^crucible-test-$1-" || true
}

check() {
    local name="$1" pid="$2" expected="$3" status=0 left
    wait "$pid" || status=$?
    left="$(leftovers "$pid")"
    if [ "$status" -ne "$expected" ] || [ -n "$left" ]; then
        cat "$WORK_DIR/$name.log" >&2
        fail "$name: exit status $status, expected $expected; left behind: ${left:-nothing}"
    fi
    echo "ok: $name (exit status $status, nothing left behind)" >&2
}

stage harness "Run four test databases at the same time"
require docker cargo
work_dir
echo "SELECT no_such_column;" >"$WORK_DIR/broken.sql"
# Every cargo command replaces the engine's executable, and macOS kills a program
# whose file is replaced as it starts. So all four runs use a copy.
(cd "$REPO_ROOT" && cargo build --quiet --locked --package crucible-engine)
cp "$REPO_ROOT/target/debug/crucible-engine" "$WORK_DIR/crucible-engine"
export CRUCIBLE_TEST_ENGINE="$WORK_DIR/crucible-engine"

"$HARNESS" >"$WORK_DIR/first.log" 2>&1 &
first=$!
"$HARNESS" >"$WORK_DIR/second.log" 2>&1 &
second=$!
CRUCIBLE_TEST_FIXTURE="$WORK_DIR/broken.sql" "$HARNESS" >"$WORK_DIR/failure.log" 2>&1 &
failure=$!
"$HARNESS" >"$WORK_DIR/interrupt.log" 2>&1 &
interrupt=$!

# Interrupt while the database is starting, when cleanup is most easily missed.
for _ in $(seq 1 300); do
    [ -n "$(leftovers "$interrupt")" ] && break
    kill -0 "$interrupt" 2>/dev/null || break
    sleep 0.2
done
[ -n "$(leftovers "$interrupt")" ] || fail "the run to interrupt never created a container"
kill -INT -- "-$interrupt"

check interrupt "$interrupt" 130
check failure "$failure" 3
grep -q 'FAILED \[fixture\]' "$WORK_DIR/failure.log" || fail "the failed stage was not named"
check first "$first" 0
check second "$second" 0
