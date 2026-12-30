-- Calibration accepts the facts that trusted sources support. It has a role of
-- its own, so that the engine never has the right to change facts or trust.
--
-- New databases get the role with a password from docker/postgres/init. This
-- covers older ones, where it cannot log in until someone sets a password.
-- Roles belong to the whole server, so the down migration leaves it in place.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'crucible_calibrator') THEN
        CREATE ROLE crucible_calibrator NOLOGIN
            NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION;
    END IF;
END
$$;

GRANT SELECT ON
    crucible_namespaces, crucible_predicates, crucible_trust_grants, crucible_stated_facts,
    crucible_entities, crucible_facts, crucible_fact_sources
TO crucible_calibrator;
-- Everything about a record except what it says.
GRANT SELECT (id, namespace, source, principal_id, principal_type, ingestion_mode, occurred_at,
              ingested_at, deleted_at, trusted, processed)
    ON crucible_episodes TO crucible_calibrator;
-- Which facts each principal was given.
GRANT SELECT (occurred_at, action, principal_id, namespace, items)
    ON crucible_audit_log TO crucible_calibrator;

GRANT UPDATE (trusted, processed) ON crucible_episodes TO crucible_calibrator;
GRANT INSERT (namespace, name, entity_type) ON crucible_entities TO crucible_calibrator;
GRANT INSERT (id, namespace, pack, subject_id, predicate, object_id, object_value, statement,
              valid_from)
    ON crucible_facts TO crucible_calibrator;
GRANT INSERT (namespace, fact_id, episode_id), DELETE
    ON crucible_fact_sources TO crucible_calibrator;

CREATE POLICY episodes_calibrator_read ON crucible_episodes
    FOR SELECT TO crucible_calibrator USING (true);
-- An operator's content is not calibration's to judge.
CREATE POLICY episodes_calibrator_update ON crucible_episodes
    FOR UPDATE TO crucible_calibrator
    USING (ingestion_mode IN ('live_mcp_capture', 'agent_observation'));
CREATE POLICY stated_facts_calibrator ON crucible_stated_facts
    FOR SELECT TO crucible_calibrator USING (true);
CREATE POLICY entities_calibrator ON crucible_entities TO crucible_calibrator USING (true);
CREATE POLICY facts_calibrator ON crucible_facts TO crucible_calibrator USING (true);
CREATE POLICY fact_sources_calibrator_read ON crucible_fact_sources
    FOR SELECT TO crucible_calibrator USING (true);
CREATE POLICY fact_sources_calibrator_add ON crucible_fact_sources
    FOR INSERT TO crucible_calibrator WITH CHECK (true);
CREATE POLICY fact_sources_calibrator_remove ON crucible_fact_sources
    FOR DELETE TO crucible_calibrator
    USING (EXISTS (
        SELECT 1 FROM crucible_episodes e
        WHERE e.id = episode_id AND e.ingestion_mode IN ('live_mcp_capture', 'agent_observation')
    ));

-- Recounts each fact once per statement. Once per row would take far too long
-- when calibration links many records to one fact.
CREATE FUNCTION crucible_fact_sources_bulk_changed() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM public.crucible_recount_support(fact_id)
    FROM (SELECT DISTINCT fact_id FROM changed ORDER BY fact_id) AS facts;
    RETURN NULL;
END
$$;
DROP TRIGGER fact_sources_changed ON crucible_fact_sources;
CREATE TRIGGER fact_sources_changed AFTER UPDATE ON crucible_fact_sources
    FOR EACH ROW EXECUTE FUNCTION crucible_fact_sources_changed();
CREATE TRIGGER fact_sources_added AFTER INSERT ON crucible_fact_sources
    REFERENCING NEW TABLE AS changed
    FOR EACH STATEMENT EXECUTE FUNCTION crucible_fact_sources_bulk_changed();
CREATE TRIGGER fact_sources_removed AFTER DELETE ON crucible_fact_sources
    REFERENCING OLD TABLE AS changed
    FOR EACH STATEMENT EXECUTE FUNCTION crucible_fact_sources_bulk_changed();
