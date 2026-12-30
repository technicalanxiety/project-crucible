#!/bin/sh
# Creates the role the engine connects as. It must never be a superuser or have
# BYPASSRLS: either would skip row-level security.
set -eu

: "${CRUCIBLE_APP_PASSWORD:?CRUCIBLE_APP_PASSWORD must be set}"

psql -v ON_ERROR_STOP=1 -v app_password="$CRUCIBLE_APP_PASSWORD" \
    --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" --quiet <<'SQL'
-- Keeps the password out of the server log if the statement fails.
SET log_min_error_statement = panic;
CREATE ROLE crucible_app LOGIN PASSWORD :'app_password'
    NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION;
SQL
