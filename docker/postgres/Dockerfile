# PostgreSQL 16 with pgvector and pgAudit. This image only installs the
# extensions; migrations create them in the database.
FROM pgvector/pgvector:pg16@sha256:e6d8e5e37ceb25639628e11ca011b90ff6f2b7beb9c2698b2575f3b0038a4c30

# An exact version, so the build fails instead of silently changing pgAudit.
ARG PGAUDIT_VERSION=16.2-1.pgdg13+1

RUN apt-get update \
    && apt-get install -y --no-install-recommends "postgresql-16-pgaudit=${PGAUDIT_VERSION}" \
    && rm -rf /var/lib/apt/lists/*

COPY init/ /docker-entrypoint-initdb.d/
