#!/usr/bin/env bash
# Creates, inspects, applies and checks database migrations.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

usage() {
    cat >&2 <<'TEXT'
Usage: scripts/phase0/migrate.sh <command>

  new <name>  Create an up/down migration pair, e.g. new crucible_namespaces
  info        Show applied and pending migrations
  run         Apply all pending migrations
  revert      Revert the latest applied migration
  verify      Test the migrations against a throwaway database
  prepare     Record query metadata after changing SQL in the engine

info, run and revert act on the database in DATABASE_URL.
TEXT
    exit 2
}

[ $# -ge 1 ] || usage
command="$1"
shift

case "$command" in
new)
    [ $# -eq 1 ] || usage
    [[ "$1" =~ ^[a-z][a-z0-9_]*$ ]] ||
        fail "migration names use lowercase letters, digits and underscores, starting with a letter" 2
    find_sqlx
    sqlx_migrate add -r --timestamp "$1"
    ;;
info | run | revert)
    [ $# -eq 0 ] || usage
    [ -n "${DATABASE_URL:-}" ] || fail "DATABASE_URL must be set" 2
    find_sqlx
    stage "migrate-$command" "sqlx migrate $command"
    sqlx_migrate "$command"
    ;;
verify)
    [ $# -eq 0 ] || usage
    require docker cargo
    find_sqlx
    stage database "Start a throwaway PostgreSQL"
    start_test_database
    verify_migrations
    echo "Migrations verified." >&2
    ;;
prepare)
    [ $# -eq 0 ] || usage
    require docker cargo
    find_sqlx
    stage database "Start a throwaway PostgreSQL"
    start_test_database
    stage prepare "Apply the migrations and record query metadata"
    sqlx_migrate run
    sqlx_prepare
    ;;
*) usage ;;
esac
