REVOKE SELECT (ingestion_mode) ON crucible_episodes FROM crucible_operator;
DROP FUNCTION crucible_check_event(text, text);
DROP TABLE crucible_stated_facts;
REVOKE INSERT (id, namespace, source, source_event_id, content, content_hash, occurred_at,
               principal_id, principal_type, ingestion_mode)
    ON crucible_episodes FROM crucible_app;
DROP POLICY episodes_authorized_record ON crucible_episodes;

DROP TRIGGER index_episode ON crucible_episodes;
CREATE OR REPLACE FUNCTION crucible_index_episode() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        DELETE FROM public.crucible_episode_search WHERE episode_id = OLD.id;
    END IF;
    IF NEW.deleted_at IS NULL THEN
        INSERT INTO public.crucible_episode_search (namespace, episode_id, occurred_at, search)
        VALUES (NEW.namespace, NEW.id, NEW.occurred_at,
                to_tsvector('pg_catalog.english', left(NEW.content, 200000)));
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER index_episode
    AFTER INSERT OR UPDATE OF content, occurred_at, deleted_at ON crucible_episodes
    FOR EACH ROW EXECUTE FUNCTION crucible_index_episode();
INSERT INTO crucible_episode_search (namespace, episode_id, occurred_at, search)
SELECT namespace, id, occurred_at, to_tsvector('english', left(content, 200000))
FROM crucible_episodes WHERE deleted_at IS NULL AND NOT trusted;

ALTER POLICY episodes_authorized_read ON crucible_episodes
    USING (
        namespace = CASE
            WHEN current_setting('crucible.authorized_depth', true) = 'episodic'
            THEN current_setting('crucible.authorized_namespace', true)
        END
        AND deleted_at IS NULL
    );
DROP TRIGGER new_episode ON crucible_episodes;
DROP FUNCTION crucible_new_episode();
DROP INDEX idx_episodes_recent, idx_episodes_waiting,
    episodes_one_per_principal_event, episodes_one_per_source_event;
CREATE INDEX idx_episodes_recent ON crucible_episodes (namespace, occurred_at DESC)
    WHERE deleted_at IS NULL;
ALTER TABLE crucible_episodes
    DROP CONSTRAINT episodes_principal_key,
    DROP CONSTRAINT episodes_principal_required,
    DROP COLUMN trusted,
    DROP COLUMN principal_type,
    ADD CONSTRAINT episodes_unique_event UNIQUE (namespace, source, source_event_id),
    ADD CONSTRAINT episodes_principal_required CHECK (
        ingestion_mode IN ('user_authored_seed', 'vendor_import') OR principal_id IS NOT NULL
    );

REVOKE INSERT (min_recording_tier) ON crucible_namespaces FROM crucible_operator;
ALTER TABLE crucible_namespaces
    DROP CONSTRAINT declaration_gives_recording_reason,
    DROP COLUMN min_recording_tier;
