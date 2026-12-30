#!/usr/bin/env bash
# Starts the whole local stack as a throwaway project and checks it end to end.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

query() {
    test_compose exec -T postgres psql -qtA -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" -c "$1"
}

stage stack-config "Check the Compose file, required settings and Caddyfile"
require docker curl
new_test_project
work_dir
test_compose config --quiet
for variable in POSTGRES_DB POSTGRES_USER POSTGRES_PASSWORD CRUCIBLE_APP_PASSWORD \
    CRUCIBLE_OPERATOR_PASSWORD CRUCIBLE_CALIBRATOR_PASSWORD CRUCIBLE_API_TOKEN; do
    if (unset "$variable" && test_compose config --quiet) 2>"$WORK_DIR/missing.log"; then
        fail "Compose accepted a missing $variable"
    fi
    grep -q "set $variable" "$WORK_DIR/missing.log" || fail "the error for a missing $variable does not name it"
done
test_compose run --rm --no-deps --quiet-pull caddy \
    caddy validate --config /etc/caddy/Caddyfile >"$WORK_DIR/caddy.log" 2>&1 ||
    { cat "$WORK_DIR/caddy.log" >&2; fail "the Caddyfile is not valid"; }

stage stack-build "Build the images"
build_images postgres engine

stage stack-start "Start every service and wait until all are healthy"
test_compose --progress quiet up --detach --wait --wait-timeout 180 caddy ollama calibrator >&2

stage stack-proxy "Compare the engine's health response directly and through Caddy"
address="$(test_compose port caddy 8080)"
direct="$(test_compose exec -T caddy curl -fsS --max-time 10 http://engine:8080/health)"
proxied="$(curl -fsS --max-time 10 "http://$address/health")"
[ -n "$direct" ] && [ "$direct" = "$proxied" ] || fail "responses differ: direct '$direct', through Caddy '$proxied'"
[[ "$address" == 127.0.0.1:* ]] || fail "Caddy is published on $address, not only on loopback"
for service in postgres engine calibrator ollama; do
    container="$(test_compose ps --quiet "$service")"
    [ -z "$(docker port "$container")" ] || fail "$service is reachable from the host"
done

stage stack-calibrator "Calibrate in the background and on request"
test_compose --progress quiet run --rm -T --no-deps calibrator calibrate --once >"$WORK_DIR/calibrate.log" 2>&1 ||
    { cat "$WORK_DIR/calibrate.log" >&2; fail "calibrating on request failed"; }
grep -q "^Calibrated: " "$WORK_DIR/calibrate.log" || fail "calibrating did not say what changed"
[ -n "$(test_compose ps --quiet --status running calibrator)" ] || fail "the calibrator is not running"
if test_compose logs --no-color calibrator | grep calibration_failed >&2; then
    fail "the calibrator reports failures"
fi

stage stack-ollama "Reach Ollama from the engine container"
test_compose exec -T engine crucible-engine ollama-smoke 2>"$WORK_DIR/ollama.log" ||
    { cat "$WORK_DIR/ollama.log" >&2; fail "the engine cannot use Ollama"; }

stage stack-persistence "Recreate PostgreSQL and Ollama and confirm their data survives"
query "CREATE TABLE persistence_check AS SELECT 'kept' AS value"
test_compose exec -T ollama sh -c 'echo kept >/root/.ollama/persistence_check'
test_compose --progress quiet up --detach --wait --wait-timeout 120 --force-recreate --no-deps postgres ollama >&2
[ "$(query "SELECT value FROM persistence_check")" = kept ] || fail "PostgreSQL data was lost"
[ "$(test_compose exec -T ollama cat /root/.ollama/persistence_check)" = kept ] || fail "Ollama data was lost"

stage stack-blocked "Confirm a failed migration keeps the engine from starting"
test_compose --progress quiet rm --stop --force caddy engine migrate >&2
# A migration this build does not know about makes the engine's migrate mode fail.
query "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
       VALUES (1, 'unknown', true, '', 0)"
if test_compose --progress quiet up --detach --wait --wait-timeout 60 engine >"$WORK_DIR/blocked.log" 2>&1; then
    fail "the engine started although the migration failed"
fi
test_compose logs --no-color migrate | grep "migration failed" >/dev/null ||
    fail "the migrate service did not fail on the migration"
[ -z "$(test_compose ps --quiet --status running engine)" ] || fail "the engine is running"

echo "Stack checks passed." >&2
