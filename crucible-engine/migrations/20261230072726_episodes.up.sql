CREATE TABLE crucible_episodes (
    -- Canonical record
    id                    uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    namespace             text NOT NULL REFERENCES crucible_namespaces (namespace),
    source                text NOT NULL CHECK (source <> ''),
    source_id             text,
    source_event_id       text,
    content               text NOT NULL,
    content_hash          text NOT NULL CHECK (content_hash <> ''),
    occurred_at           timestamptz NOT NULL,
    ingested_at           timestamptz NOT NULL DEFAULT now(),
    metadata              jsonb NOT NULL DEFAULT '{}',
    participants          text[] NOT NULL DEFAULT '{}',

    -- Who supplied it, distinct from where it came from
    principal_id          text CHECK (principal_id <> ''),
    ingestion_mode        text NOT NULL CHECK (ingestion_mode IN (
        'user_authored_seed', 'vendor_import', 'live_mcp_capture', 'agent_observation'
    )),

    -- Extraction lineage
    extraction_model      text,
    classification_model  text,
    extraction_metrics    jsonb,

    -- Derived
    embedding             vector(768),
    tags                  text[] NOT NULL DEFAULT '{}',
    processed             boolean NOT NULL DEFAULT false,

    -- Deletion
    deleted_at            timestamptz,
    deletion_reason       text,

    -- Per namespace, so one namespace cannot block or reveal another's events.
    CONSTRAINT episodes_unique_event UNIQUE (namespace, source, source_event_id),
    CONSTRAINT episodes_principal_required CHECK (
        ingestion_mode IN ('user_authored_seed', 'vendor_import') OR principal_id IS NOT NULL
    )
);

-- Row-level security filters every read by namespace.
CREATE INDEX idx_episodes_recent ON crucible_episodes (namespace, occurred_at DESC)
    WHERE deleted_at IS NULL;

-- The engine sets both values for one transaction after the gate authorizes a
-- request. Unset or expired settings are null or empty and match nothing.
--
-- Written as one comparison with namespace on purpose. As a separate condition,
-- PostgreSQL cannot estimate the depth check, assumes almost no rows match, and
-- reads the whole namespace instead of using idx_episodes_recent.
ALTER TABLE crucible_episodes ENABLE ROW LEVEL SECURITY;
CREATE POLICY episodes_authorized_read ON crucible_episodes
    FOR SELECT TO crucible_app
    USING (
        namespace = CASE
            WHEN current_setting('crucible.authorized_depth', true) = 'episodic'
            THEN current_setting('crucible.authorized_namespace', true)
        END
        AND deleted_at IS NULL
    );
GRANT SELECT ON crucible_episodes TO crucible_app;

-- pgAudit logs every statement that uses a privilege this role holds
-- (pgaudit.role). Roles belong to the whole server, so the down migration
-- leaves it in place.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'crucible_auditor') THEN
        CREATE ROLE crucible_auditor NOLOGIN;
    END IF;
END
$$;
GRANT SELECT ON crucible_episodes TO crucible_auditor;
