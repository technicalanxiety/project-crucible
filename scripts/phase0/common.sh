# Shared helpers for the Phase 0 scripts. Source this file; do not run it.
# Compatible with the Bash 3.2 that ships with macOS.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
MIGRATIONS="$REPO_ROOT/crucible-engine/migrations"
CURRENT_STAGE=""
TEST_PROJECT=""
TEST_PORT_FILE=""
WORK_DIR=""

# Names the work that follows, so a failure can be traced to it.
stage() {
    CURRENT_STAGE="$1"
    printf '==> [%s] %s\n' "$1" "$2" >&2
}

fail() {
    printf 'error: %s\n' "$1" >&2
    exit "${2:-1}"
}

require() {
    local tool
    for tool in "$@"; do
        command -v "$tool" >/dev/null 2>&1 || fail "$tool is required but was not found"
    done
}

# Runs on every exit. Keeps the original status, and reports a cleanup failure
# as the result only when everything else succeeded.
on_exit() {
    local status=$? job
    trap - EXIT
    trap '' INT TERM
    set +e
    # Scripts that run stages in parallel use job control, so each job is its own
    # process group. Interrupting it lets it clean up after itself.
    for job in $(jobs -p); do
        kill -INT -- "-$job" 2>/dev/null
    done
    wait
    if [ "$status" -ne 0 ] && [ -n "$CURRENT_STAGE" ]; then
        printf 'FAILED [%s] exit status %s\n' "$CURRENT_STAGE" "$status" >&2
        [ -n "$TEST_PROJECT" ] && test_compose logs --no-color --tail 40 >&2
    fi
    if [ -n "$TEST_PROJECT" ]; then
        if ! test_compose down --volumes --remove-orphans --timeout 5 >/dev/null 2>&1; then
            printf 'FAILED [cleanup] could not remove project %s\n' "$TEST_PROJECT" >&2
            [ "$status" -eq 0 ] && status=1
        fi
    fi
    [ -n "$WORK_DIR" ] && rm -rf "$WORK_DIR"
    exit "$status"
}

trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Creates a temporary folder, removed on exit.
work_dir() {
    [ -n "$WORK_DIR" ] || WORK_DIR="$(mktemp -d)"
}

random_hex() {
    od -An -N"$1" -tx1 /dev/urandom | tr -d ' \n'
}

# --- SQLx CLI ---------------------------------------------------------------

# The CLI must match the sqlx crate, so its version is read from the manifest.
sqlx_version() {
    sed -n 's/^sqlx = { version = "=\([0-9.]*\)".*/\1/p' "$REPO_ROOT/crucible-engine/Cargo.toml" | head -n 1
}

find_sqlx() {
    local wanted found
    wanted="$(sqlx_version)"
    [ -n "$wanted" ] || fail "could not read the sqlx version from crucible-engine/Cargo.toml"
    SQLX="$REPO_ROOT/target/tools/bin/sqlx"
    [ -x "$SQLX" ] || SQLX="$(command -v sqlx || true)"
    found="$([ -n "$SQLX" ] && "$SQLX" --version 2>/dev/null | awk '{print $2}' || true)"
    if [ "$found" != "$wanted" ]; then
        printf 'error: sqlx-cli %s is required, found: %s. Install it from the repository root with:\n' \
            "$wanted" "${found:-none}" >&2
        printf '  cargo install sqlx-cli --version =%s --locked --no-default-features --features rustls,postgres --root target/tools\n' \
            "$wanted" >&2
        exit 1
    fi
}

sqlx_migrate() {
    local action="$1"
    shift
    "$SQLX" migrate "$action" --source "$MIGRATIONS" "$@"
}

# Records or checks the query metadata used to check SQL at compile time.
sqlx_prepare() {
    (cd "$REPO_ROOT/crucible-engine" &&
        PATH="$(dirname "$SQLX"):$PATH" cargo sqlx prepare "$@" -- --all-targets)
}

# --- Throwaway test projects ------------------------------------------------

# Ignores .env, so a developer's local settings cannot change test results.
test_compose() {
    docker compose --project-directory "$REPO_ROOT" --project-name "$TEST_PROJECT" \
        --env-file /dev/null -f "$REPO_ROOT/compose.yaml" \
        ${TEST_PORT_FILE:+-f "$TEST_PORT_FILE"} "$@"
}

# Sets up a new project with random secrets. The name is always generated:
# cleanup deletes volumes, so it must never be able to name a real project.
new_test_project() {
    unset OLLAMA_BASE_URL RUST_LOG
    # Port 0 lets Docker choose a free one.
    export POSTGRES_DB=crucible_test POSTGRES_USER=crucible_owner CRUCIBLE_HTTP_PORT=0
    POSTGRES_PASSWORD="$(random_hex 16)"
    CRUCIBLE_APP_PASSWORD="$(random_hex 16)"
    CRUCIBLE_OPERATOR_PASSWORD="$(random_hex 16)"
    CRUCIBLE_CALIBRATOR_PASSWORD="$(random_hex 16)"
    CRUCIBLE_API_TOKEN="$(random_hex 32)"
    export POSTGRES_PASSWORD CRUCIBLE_APP_PASSWORD CRUCIBLE_OPERATOR_PASSWORD \
        CRUCIBLE_CALIBRATOR_PASSWORD CRUCIBLE_API_TOKEN
    TEST_PROJECT="crucible-test-$$-$(random_hex 4)"
}

# Builds images, showing the build output only if it fails.
build_images() {
    local log status=0
    work_dir
    log="$WORK_DIR/build.log"
    test_compose --progress plain build "$@" >"$log" 2>&1 || status=$?
    if [ "$status" -ne 0 ]; then
        cat "$log" >&2
        exit "$status"
    fi
}

# Starts an isolated PostgreSQL and exports DATABASE_URL (owner),
# and a URL for each of the engine, operator and calibrator roles.
start_test_database() {
    local address
    TEST_PORT_FILE="$REPO_ROOT/compose.test.yaml"
    new_test_project
    build_images postgres
    test_compose --progress quiet up --detach --wait --wait-timeout 120 postgres >&2
    address="$(test_compose port postgres 5432)"
    export DATABASE_URL="postgres://$POSTGRES_USER:$POSTGRES_PASSWORD@$address/$POSTGRES_DB"
    export CRUCIBLE_APP_DATABASE_URL="postgres://crucible_app:$CRUCIBLE_APP_PASSWORD@$address/$POSTGRES_DB"
    export CRUCIBLE_OPERATOR_DATABASE_URL="postgres://crucible_operator:$CRUCIBLE_OPERATOR_PASSWORD@$address/$POSTGRES_DB"
    export CRUCIBLE_CALIBRATOR_DATABASE_URL="postgres://crucible_calibrator:$CRUCIBLE_CALIBRATOR_PASSWORD@$address/$POSTGRES_DB"
}

# Schema without SQLx's own table or the random \restrict tokens in each dump.
dump_schema() {
    test_compose exec -T postgres pg_dump --schema-only --exclude-table=_sqlx_migrations \
        -U "$POSTGRES_USER" -d "$POSTGRES_DB" |
        sed -E '/^\\(un)?restrict /d'
}

require_no_pending() {
    local info
    info="$(sqlx_migrate info)"
    if [[ "$info" == */pending* ]]; then
        printf '%s\n' "$info" >&2
        fail "expected no pending migrations $1"
    fi
}

# Applies every migration, reverts them all, then reapplies them. Only for a
# database started by start_test_database, because it reverts real migrations.
verify_migrations() {
    local info
    [ -n "$TEST_PROJECT" ] || fail "migration verification needs a throwaway database"
    work_dir
    dump_schema >"$WORK_DIR/empty.sql"

    stage migrate-apply "Apply all migrations with sqlx-cli"
    sqlx_migrate run
    require_no_pending "after applying all"

    stage migrate-revert "Revert every migration and confirm nothing is left behind"
    sqlx_migrate revert --target-version 0
    info="$(sqlx_migrate info)"
    [[ "$info" != */installed* ]] || fail "some migrations are still applied after reverting all"
    dump_schema >"$WORK_DIR/reverted.sql"
    diff -u "$WORK_DIR/empty.sql" "$WORK_DIR/reverted.sql" >&2 || fail "reverting left changes behind"

    stage migrate-engine "Reapply with the engine and confirm sqlx-cli agrees"
    if [ -n "${CRUCIBLE_TEST_ENGINE:-}" ]; then
        "$CRUCIBLE_TEST_ENGINE" migrate
    else
        (cd "$REPO_ROOT" && cargo run --quiet --locked --package crucible-engine -- migrate)
    fi
    require_no_pending "after the engine applied them"

    stage migrate-repeat "Apply again and confirm the schema does not change"
    dump_schema >"$WORK_DIR/before.sql"
    [ -s "$WORK_DIR/before.sql" ] || fail "schema dump is empty"
    sqlx_migrate run
    dump_schema >"$WORK_DIR/after.sql"
    diff -u "$WORK_DIR/before.sql" "$WORK_DIR/after.sql" >&2 || fail "applying again changed the schema"
}
