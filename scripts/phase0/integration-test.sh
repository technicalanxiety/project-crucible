#!/usr/bin/env bash
# Runs the database tests against a throwaway PostgreSQL, then removes it.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

# Overridden by harness-check.sh to test what happens when a stage fails.
FIXTURE="${CRUCIBLE_TEST_FIXTURE:-$REPO_ROOT/crucible-engine/tests/fixtures/phase0.sql}"

stage prerequisites "Check tools"
require docker cargo
find_sqlx

stage database "Start a throwaway PostgreSQL"
start_test_database

verify_migrations

stage queries "Check that the recorded query metadata matches the schema"
sqlx_prepare --check || fail "query metadata is out of date; run scripts/phase0/migrate.sh prepare"

stage fixture "Load the fixture"
test_compose exec -T postgres psql --quiet --single-transaction -v ON_ERROR_STOP=1 \
    -U "$POSTGRES_USER" -d "$POSTGRES_DB" <"$FIXTURE" >&2

stage database-tests "Run the database tests"
(cd "$REPO_ROOT" && cargo test --locked --package crucible-engine --tests -- --ignored)

stage audit-log "Check that pgAudit logged DDL, writes and episode reads, and no passwords"
test_compose logs --no-color postgres >"$WORK_DIR/postgres.log"
for class in DDL WRITE; do
    grep -Eq "AUDIT: SESSION,[0-9]+,[0-9]+,$class," "$WORK_DIR/postgres.log" ||
        fail "no pgAudit $class entry in the PostgreSQL log"
done
grep -q "AUDIT: OBJECT,.*,READ,SELECT,TABLE,public.crucible_episodes" "$WORK_DIR/postgres.log" ||
    fail "no pgAudit entry for reading episodes in the PostgreSQL log"
for password in "$POSTGRES_PASSWORD" "$CRUCIBLE_APP_PASSWORD" "$CRUCIBLE_OPERATOR_PASSWORD" \
    "$CRUCIBLE_CALIBRATOR_PASSWORD"; do
    if grep -Fq "$password" "$WORK_DIR/postgres.log"; then
        fail "a database password appears in the PostgreSQL log"
    fi
done

echo "Database tests passed." >&2
