#!/bin/sh
# Creates the roles that the engine, calibration and operators connect as. None
# may ever be a superuser or have BYPASSRLS: either would skip row-level security.
set -eu

: "${CRUCIBLE_APP_PASSWORD:?CRUCIBLE_APP_PASSWORD must be set}"
: "${CRUCIBLE_OPERATOR_PASSWORD:?CRUCIBLE_OPERATOR_PASSWORD must be set}"
: "${CRUCIBLE_CALIBRATOR_PASSWORD:?CRUCIBLE_CALIBRATOR_PASSWORD must be set}"

psql -v ON_ERROR_STOP=1 -v app_password="$CRUCIBLE_APP_PASSWORD" \
    -v operator_password="$CRUCIBLE_OPERATOR_PASSWORD" \
    -v calibrator_password="$CRUCIBLE_CALIBRATOR_PASSWORD" \
    --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" --quiet <<'SQL'
-- Keeps the passwords out of the server log if a statement fails.
SET log_min_error_statement = panic;
CREATE ROLE crucible_app LOGIN PASSWORD :'app_password'
    NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION;
CREATE ROLE crucible_operator LOGIN PASSWORD :'operator_password'
    NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION;
CREATE ROLE crucible_calibrator LOGIN PASSWORD :'calibrator_password'
    NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION;
SQL
