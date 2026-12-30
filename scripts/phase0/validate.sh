#!/usr/bin/env bash
# Runs every check. Passing means Crucible works on this computer.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
cd "$REPO_ROOT"

stage tools "Check tools and versions"
require docker cargo python3 curl
docker compose version >/dev/null || fail "Docker Compose is required"
docker info >/dev/null 2>&1 || fail "Docker is not running"
find_sqlx
rust="$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)"
grep -q "^FROM rust:$rust-" docker/engine/Dockerfile ||
    fail "docker/engine/Dockerfile does not use Rust $rust from rust-toolchain.toml"

stage dependencies "Check exact dependency versions and the lockfile"
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts/phase0/tests
python3 scripts/phase0/check-exact-dependencies.py

stage format "Check formatting"
cargo fmt --all -- --check

stage build "Build every target"
cargo build --workspace --all-targets --locked

stage clippy "Run Clippy with warnings as errors"
cargo clippy --workspace --all-targets --locked -- -D warnings

stage rust-tests "Run the Rust tests"
cargo test --workspace --locked

# The Docker stages are independent and slow, so they run together. Job
# control gives each its own process group; see on_exit.
stage docker "Run the database, full-stack and acceptance checks"
work_dir
set -m
scripts/phase0/harness-check.sh >"$WORK_DIR/database.log" 2>&1 &
database=$!
scripts/phase0/stack-smoke.sh >"$WORK_DIR/stack.log" 2>&1 &
stack=$!
scripts/phase0/acceptance.sh >"$WORK_DIR/acceptance.log" 2>&1 &
acceptance=$!

finish() {
    local status=0
    stage "$1" "$2"
    wait "$3" || status=$?
    cat "$WORK_DIR/$1.log" >&2
    [ "$status" -eq 0 ] || exit "$status"
}
finish database "Database tests, isolation and cleanup" "$database"
finish stack "Full local stack" "$stack"
finish acceptance "What the gate lets callers read" "$acceptance"

echo "Validation passed." >&2
