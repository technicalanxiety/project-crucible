-- Lets approved principals record. The engine can add a record for the one
-- principal and namespace the gate approved, and can do nothing else with it.

ALTER TABLE crucible_namespaces
    -- Closed to unverified principals unless a declaration says otherwise.
    ADD COLUMN min_recording_tier text NOT NULL DEFAULT 'corroborated'
        CHECK (min_recording_tier IN ('unverified', 'corroborated', 'established')),
    ADD CONSTRAINT declaration_gives_recording_reason CHECK (
        min_recording_tier = 'corroborated'
        OR coalesce(declaration_artifact ->> 'recording_reason', '') <> ''
    );
GRANT INSERT (min_recording_tier) ON crucible_namespaces TO crucible_operator;

ALTER TABLE crucible_episodes
    ADD COLUMN principal_type text
        CHECK (principal_type IN ('human', 'orchestrator', 'agent')),
    -- From a trusted source. Nobody can choose this; see the trigger below.
    ADD COLUMN trusted boolean NOT NULL DEFAULT false,
    DROP CONSTRAINT episodes_principal_required,
    ADD CONSTRAINT episodes_principal_required CHECK (
        ingestion_mode IN ('user_authored_seed', 'vendor_import')
        OR num_nonnulls(principal_id, principal_type) = 2
    ),
    -- Lets stated facts prove that they come from the record's own principal.
    ADD CONSTRAINT episodes_principal_key UNIQUE (namespace, id, principal_id),
    DROP CONSTRAINT episodes_unique_event;
UPDATE crucible_episodes SET trusted = true WHERE ingestion_mode = 'user_authored_seed';

-- An event ID belongs to whoever supplied it, so that nobody can block or
-- detect another's events.
CREATE UNIQUE INDEX episodes_one_per_source_event
    ON crucible_episodes (namespace, source, source_event_id)
    WHERE ingestion_mode IN ('user_authored_seed', 'vendor_import');
CREATE UNIQUE INDEX episodes_one_per_principal_event
    ON crucible_episodes (namespace, principal_id, source_event_id)
    WHERE ingestion_mode IN ('live_mcp_capture', 'agent_observation');

-- Records waiting for calibration.
CREATE INDEX idx_episodes_waiting ON crucible_episodes (principal_id)
    WHERE NOT processed AND ingestion_mode IN ('live_mcp_capture', 'agent_observation');

CREATE FUNCTION crucible_new_episode() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    NEW.trusted := NEW.ingestion_mode = 'user_authored_seed';
    NEW.processed := false;
    RETURN NEW;
END
$$;
CREATE TRIGGER new_episode BEFORE INSERT ON crucible_episodes
    FOR EACH ROW EXECUTE FUNCTION crucible_new_episode();

-- Callers can read only trusted episodes, and search only finds those.
DROP INDEX idx_episodes_recent;
CREATE INDEX idx_episodes_recent ON crucible_episodes (namespace, occurred_at DESC)
    WHERE deleted_at IS NULL AND trusted;
ALTER POLICY episodes_authorized_read ON crucible_episodes
    USING (
        namespace = CASE
            WHEN current_setting('crucible.authorized_depth', true) = 'episodic'
            THEN current_setting('crucible.authorized_namespace', true)
        END
        AND deleted_at IS NULL
        AND trusted
    );

CREATE OR REPLACE FUNCTION crucible_index_episode() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        DELETE FROM public.crucible_episode_search
        WHERE namespace = OLD.namespace AND episode_id = OLD.id;
    END IF;
    IF NEW.deleted_at IS NULL AND NEW.trusted THEN
        INSERT INTO public.crucible_episode_search (namespace, episode_id, occurred_at, search)
        VALUES (NEW.namespace, NEW.id, NEW.occurred_at,
                to_tsvector('pg_catalog.english', left(NEW.content, 200000)));
    END IF;
    RETURN NULL;
END
$$;
DROP TRIGGER index_episode ON crucible_episodes;
CREATE TRIGGER index_episode
    AFTER INSERT OR UPDATE OF content, occurred_at, deleted_at, trusted ON crucible_episodes
    FOR EACH ROW EXECUTE FUNCTION crucible_index_episode();
DELETE FROM crucible_episode_search s USING crucible_episodes e
    WHERE e.namespace = s.namespace AND e.id = s.episode_id AND NOT e.trusted;

-- What callers claimed, kept apart from accepted facts. Entities are named,
-- because they may not exist yet.
CREATE TABLE crucible_stated_facts (
    id            uuid PRIMARY KEY,
    namespace     text NOT NULL,
    episode_id    uuid NOT NULL,
    principal_id  text NOT NULL,
    pack          text NOT NULL,
    subject       text NOT NULL CHECK (subject <> ''),
    subject_type  text NOT NULL CHECK (subject_type <> ''),
    predicate     text NOT NULL,
    -- Another entity or a plain value, never both.
    object        text CHECK (object <> ''),
    object_type   text CHECK (object_type <> ''),
    object_value  text CHECK (object_value <> ''),

    CONSTRAINT stated_facts_one_object CHECK (num_nonnulls(object, object_value) = 1),
    CONSTRAINT stated_facts_object_has_type CHECK ((object IS NULL) = (object_type IS NULL)),
    FOREIGN KEY (namespace, episode_id, principal_id)
        REFERENCES crucible_episodes (namespace, id, principal_id) ON DELETE CASCADE,
    FOREIGN KEY (namespace, pack) REFERENCES crucible_namespaces (namespace, governing_pack),
    FOREIGN KEY (pack, predicate) REFERENCES crucible_predicates (pack, predicate)
);
CREATE INDEX idx_stated_facts_episode ON crucible_stated_facts (namespace, episode_id);

-- The engine sets all three values for one transaction after the gate approves
-- a recording. Unset or expired settings are null or empty and match nothing.
CREATE POLICY episodes_authorized_record ON crucible_episodes
    FOR INSERT TO crucible_app
    WITH CHECK (
        namespace = current_setting('crucible.recording_namespace', true)
        AND principal_id = current_setting('crucible.recording_principal', true)
        AND principal_type = current_setting('crucible.recording_principal_type', true)
        AND ingestion_mode IN ('live_mcp_capture', 'agent_observation')
    );
GRANT INSERT (id, namespace, source, source_event_id, content, content_hash, occurred_at,
              principal_id, principal_type, ingestion_mode)
    ON crucible_episodes TO crucible_app;

ALTER TABLE crucible_stated_facts ENABLE ROW LEVEL SECURITY;
CREATE POLICY stated_facts_authorized_record ON crucible_stated_facts
    FOR INSERT TO crucible_app
    WITH CHECK (
        namespace = current_setting('crucible.recording_namespace', true)
        AND principal_id = current_setting('crucible.recording_principal', true)
    );
GRANT INSERT ON crucible_stated_facts TO crucible_app;
GRANT SELECT ON crucible_stated_facts TO crucible_auditor;

-- Says whether the approved principal can record this event: "new",
-- "repeated", "conflict" if its ID was used for something else, or "full" if
-- too many of its records are waiting. Runs as the schema owner, so that the
-- engine learns this without being able to read any record.
CREATE FUNCTION crucible_check_event(event_id text, hash text) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    approved_namespace text := current_setting('crucible.recording_namespace', true);
    approved_principal text := current_setting('crucible.recording_principal', true);
    recorded_hash text;
BEGIN
    IF coalesce(approved_namespace, '') = '' OR coalesce(approved_principal, '') = '' THEN
        RAISE EXCEPTION 'no recording is authorized' USING ERRCODE = 'insufficient_privilege';
    END IF;
    -- Requests from one principal take turns until they commit, so two with the
    -- same event ID cannot both be new.
    PERFORM pg_advisory_xact_lock(hashtextextended(approved_principal, 3));

    SELECT content_hash INTO recorded_hash FROM public.crucible_episodes
    WHERE namespace = approved_namespace AND principal_id = approved_principal
        AND source_event_id = event_id
        AND ingestion_mode IN ('live_mcp_capture', 'agent_observation');
    IF FOUND THEN
        RETURN CASE WHEN recorded_hash = hash THEN 'repeated' ELSE 'conflict' END;
    END IF;

    IF (SELECT count(*) FROM (
            SELECT 1 FROM public.crucible_episodes
            WHERE principal_id = approved_principal AND NOT processed
                AND ingestion_mode IN ('live_mcp_capture', 'agent_observation')
            LIMIT 1000) AS waiting) = 1000 THEN
        RETURN 'full';
    END IF;
    RETURN 'new';
END
$$;
REVOKE EXECUTE ON FUNCTION crucible_check_event(text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION crucible_check_event(text, text) TO crucible_app;

-- Seeding must tell its own episodes from recorded ones.
GRANT SELECT (ingestion_mode) ON crucible_episodes TO crucible_operator;
