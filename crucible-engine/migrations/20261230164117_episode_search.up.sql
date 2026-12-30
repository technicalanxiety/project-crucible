-- Moves the search data for episodes out of the table that holds their raw
-- text. PostgreSQL reads every row in the namespace to search it, and with the
-- text in between that meant reading about one page for each episode.
CREATE TABLE crucible_episode_search (
    namespace    text NOT NULL,
    episode_id   uuid NOT NULL,
    occurred_at  timestamptz NOT NULL,
    search       tsvector NOT NULL,

    PRIMARY KEY (namespace, episode_id),
    FOREIGN KEY (namespace, episode_id)
        REFERENCES crucible_episodes (namespace, id) ON DELETE CASCADE
);

-- Keeps one row for each episode that is not deleted. Runs as the schema owner,
-- so that nobody else needs to write here.
CREATE FUNCTION crucible_index_episode() RETURNS trigger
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
SELECT namespace, id, occurred_at, search FROM crucible_episodes WHERE deleted_at IS NULL;
ALTER TABLE crucible_episodes DROP COLUMN search;

-- It reveals the words in an episode, so it is protected and logged like one.
ALTER TABLE crucible_episode_search ENABLE ROW LEVEL SECURITY;
CREATE POLICY episode_search_authorized_read ON crucible_episode_search
    FOR SELECT TO crucible_app
    USING (
        namespace = CASE
            WHEN current_setting('crucible.authorized_depth', true) = 'episodic'
            THEN current_setting('crucible.authorized_namespace', true)
        END
    );
GRANT SELECT ON crucible_episode_search TO crucible_app, crucible_auditor;
