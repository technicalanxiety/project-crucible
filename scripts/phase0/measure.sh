#!/usr/bin/env bash
# Measures the gate, row-level security, both tools and calibration with 100,000
# facts and as many episodes, and fails if a target is missed. The targets assume the
# database is on the same Linux host. On a Mac, Docker runs it in a virtual
# machine, which adds time to every query.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
cd "$REPO_ROOT"

stage build "Build the measurements"
require docker cargo
cargo bench --locked --package crucible-engine --bench measure --no-run

stage database "Start a throwaway PostgreSQL"
start_test_database

stage measure "Measure"
RUST_LOG=off cargo bench --quiet --locked --package crucible-engine --bench measure
