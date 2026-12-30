-- What a namespace knows: entities, facts and their evidence, and procedures.
-- Every link includes the namespace, so nothing can refer to another one.

ALTER TABLE crucible_episodes
    ADD CONSTRAINT episodes_namespace_id_key UNIQUE (namespace, id),
    ADD COLUMN search tsvector GENERATED ALWAYS AS
        (to_tsvector('english', left(content, 200000))) STORED;

CREATE TABLE crucible_entities (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    namespace    text NOT NULL REFERENCES crucible_namespaces (namespace),
    name         text NOT NULL CHECK (name <> ''),
    entity_type  text NOT NULL CHECK (entity_type <> ''),
    created_at   timestamptz NOT NULL DEFAULT now(),

    UNIQUE (namespace, name),
    UNIQUE (namespace, id)
);

CREATE TABLE crucible_facts (
    id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    namespace      text NOT NULL,
    pack           text NOT NULL,
    subject_id     uuid NOT NULL,
    predicate      text NOT NULL,
    -- Another entity or a plain value, never both.
    object_id      uuid,
    object_value   text CHECK (object_value <> ''),
    -- The fact in words, for search and display.
    statement      text NOT NULL CHECK (statement <> ''),
    valid_from     timestamptz NOT NULL,
    created_at     timestamptz NOT NULL DEFAULT now(),
    superseded_by  uuid CHECK (superseded_by <> id),

    -- Kept correct by crucible_recount_support.
    supporting_episode_count  integer NOT NULL DEFAULT 0,
    independent_source_count  integer NOT NULL DEFAULT 0,
    last_supported_at         timestamptz,

    search         tsvector GENERATED ALWAYS AS (to_tsvector('english', statement)) STORED,

    CONSTRAINT facts_one_object CHECK (num_nonnulls(object_id, object_value) = 1),
    UNIQUE (namespace, id),
    FOREIGN KEY (namespace, pack) REFERENCES crucible_namespaces (namespace, governing_pack),
    FOREIGN KEY (pack, predicate) REFERENCES crucible_predicates (pack, predicate),
    FOREIGN KEY (namespace, subject_id) REFERENCES crucible_entities (namespace, id),
    FOREIGN KEY (namespace, object_id) REFERENCES crucible_entities (namespace, id),
    FOREIGN KEY (namespace, superseded_by) REFERENCES crucible_facts (namespace, id)
);

-- Also finds other current values for the same subject and predicate.
CREATE UNIQUE INDEX facts_one_current
    ON crucible_facts (namespace, subject_id, predicate, object_id, object_value)
    NULLS NOT DISTINCT WHERE superseded_by IS NULL;

CREATE TABLE crucible_fact_sources (
    namespace   text NOT NULL,
    fact_id     uuid NOT NULL,
    episode_id  uuid NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),

    PRIMARY KEY (fact_id, episode_id),
    FOREIGN KEY (namespace, fact_id) REFERENCES crucible_facts (namespace, id),
    FOREIGN KEY (namespace, episode_id) REFERENCES crucible_episodes (namespace, id)
);
CREATE INDEX idx_fact_sources_episode ON crucible_fact_sources (episode_id);

CREATE TABLE crucible_procedures (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    namespace   text NOT NULL REFERENCES crucible_namespaces (namespace),
    name        text NOT NULL CHECK (name <> ''),
    body        text NOT NULL CHECK (body <> ''),
    written_by  text NOT NULL CHECK (written_by <> ''),
    created_at  timestamptz NOT NULL DEFAULT now(),
    search      tsvector GENERATED ALWAYS AS
        (to_tsvector('english', name || ' ' || left(body, 200000))) STORED,

    UNIQUE (namespace, name)
);

-- Recounts one fact's evidence. Sources are independent if they come from
-- different principals or, where none is recorded, different source systems.
-- Runs as the schema owner, so that nobody else needs to write the counts.
CREATE FUNCTION crucible_recount_support(fact uuid) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    -- Taking the lock first makes concurrent recounts of one fact take turns,
    -- so the last one counts everything.
    PERFORM 1 FROM public.crucible_facts WHERE id = fact FOR UPDATE;
    UPDATE public.crucible_facts
    SET (supporting_episode_count, independent_source_count, last_supported_at) = (
        SELECT count(*),
               count(DISTINCT CASE WHEN e.principal_id IS NULL
                                   THEN 'source:' || e.source
                                   ELSE 'principal:' || e.principal_id END),
               max(e.occurred_at)
        FROM public.crucible_fact_sources s
        JOIN public.crucible_episodes e ON e.id = s.episode_id
        WHERE s.fact_id = fact AND e.deleted_at IS NULL
    )
    WHERE id = fact;
END
$$;
REVOKE EXECUTE ON FUNCTION crucible_recount_support(uuid) FROM PUBLIC;

CREATE FUNCTION crucible_fact_sources_changed() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP <> 'INSERT' THEN
        PERFORM public.crucible_recount_support(OLD.fact_id);
    END IF;
    IF TG_OP <> 'DELETE' THEN
        PERFORM public.crucible_recount_support(NEW.fact_id);
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER fact_sources_changed AFTER INSERT OR UPDATE OR DELETE ON crucible_fact_sources
    FOR EACH ROW EXECUTE FUNCTION crucible_fact_sources_changed();

-- Deleting an episode, or changing who it came from, changes its facts' support.
CREATE FUNCTION crucible_episode_evidence_changed() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM public.crucible_recount_support(s.fact_id)
    FROM public.crucible_fact_sources s WHERE s.episode_id = NEW.id ORDER BY s.fact_id;
    RETURN NULL;
END
$$;
CREATE TRIGGER episode_evidence_changed
    AFTER UPDATE OF deleted_at, principal_id, source, occurred_at ON crucible_episodes
    FOR EACH ROW EXECUTE FUNCTION crucible_episode_evidence_changed();

-- Reads by the engine. Each policy is one comparison with namespace, for the
-- reason given in the episodes migration.
ALTER TABLE crucible_entities ENABLE ROW LEVEL SECURITY;
ALTER TABLE crucible_facts ENABLE ROW LEVEL SECURITY;
ALTER TABLE crucible_fact_sources ENABLE ROW LEVEL SECURITY;
ALTER TABLE crucible_procedures ENABLE ROW LEVEL SECURITY;

CREATE POLICY entities_authorized_read ON crucible_entities
    FOR SELECT TO crucible_app
    USING (
        namespace = CASE
            WHEN current_setting('crucible.authorized_depth', true) IN ('semantic', 'episodic')
            THEN current_setting('crucible.authorized_namespace', true)
        END
    );
CREATE POLICY facts_authorized_read ON crucible_facts
    FOR SELECT TO crucible_app
    USING (
        namespace = CASE
            WHEN current_setting('crucible.authorized_depth', true) IN ('semantic', 'episodic')
            THEN current_setting('crucible.authorized_namespace', true)
        END
        -- A fact whose evidence has all been deleted is gone too.
        AND supporting_episode_count > 0
    );
CREATE POLICY fact_sources_authorized_read ON crucible_fact_sources
    FOR SELECT TO crucible_app
    USING (
        namespace = CASE
            WHEN current_setting('crucible.authorized_depth', true) = 'episodic'
            THEN current_setting('crucible.authorized_namespace', true)
        END
    );
CREATE POLICY procedures_authorized_read ON crucible_procedures
    FOR SELECT TO crucible_app
    USING (
        namespace = CASE
            WHEN current_setting('crucible.authorized_depth', true)
                IN ('procedural', 'semantic', 'episodic')
            THEN current_setting('crucible.authorized_namespace', true)
        END
    );
GRANT SELECT ON
    crucible_entities, crucible_facts, crucible_fact_sources, crucible_procedures
TO crucible_app;

-- Seeding by operators. They can tell whether an episode is already recorded,
-- but not read its content.
CREATE POLICY episodes_operator_read ON crucible_episodes
    FOR SELECT TO crucible_operator USING (true);
CREATE POLICY episodes_operator_seed ON crucible_episodes
    FOR INSERT TO crucible_operator WITH CHECK (ingestion_mode = 'user_authored_seed');
CREATE POLICY entities_operator ON crucible_entities TO crucible_operator USING (true);
CREATE POLICY facts_operator ON crucible_facts TO crucible_operator USING (true);
CREATE POLICY fact_sources_operator ON crucible_fact_sources TO crucible_operator USING (true);
CREATE POLICY procedures_operator ON crucible_procedures TO crucible_operator USING (true);

GRANT SELECT (id, namespace, source, source_event_id, content_hash, occurred_at, principal_id)
    ON crucible_episodes TO crucible_operator;
GRANT INSERT (namespace, source, source_event_id, content, content_hash, occurred_at,
              principal_id, ingestion_mode)
    ON crucible_episodes TO crucible_operator;
GRANT SELECT ON
    crucible_entities, crucible_facts, crucible_fact_sources, crucible_procedures
TO crucible_operator;
GRANT INSERT (namespace, name, entity_type) ON crucible_entities TO crucible_operator;
GRANT INSERT (namespace, pack, subject_id, predicate, object_id, object_value, statement, valid_from)
    ON crucible_facts TO crucible_operator;
GRANT UPDATE (superseded_by) ON crucible_facts TO crucible_operator;
GRANT INSERT (namespace, fact_id, episode_id) ON crucible_fact_sources TO crucible_operator;
GRANT INSERT (namespace, name, body, written_by) ON crucible_procedures TO crucible_operator;
