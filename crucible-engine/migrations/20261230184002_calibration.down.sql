DROP TRIGGER fact_sources_removed ON crucible_fact_sources;
DROP TRIGGER fact_sources_added ON crucible_fact_sources;
DROP TRIGGER fact_sources_changed ON crucible_fact_sources;
DROP FUNCTION crucible_fact_sources_bulk_changed();
CREATE TRIGGER fact_sources_changed AFTER INSERT OR UPDATE OR DELETE ON crucible_fact_sources
    FOR EACH ROW EXECUTE FUNCTION crucible_fact_sources_changed();

DROP POLICY fact_sources_calibrator_remove ON crucible_fact_sources;
DROP POLICY fact_sources_calibrator_add ON crucible_fact_sources;
DROP POLICY fact_sources_calibrator_read ON crucible_fact_sources;
DROP POLICY facts_calibrator ON crucible_facts;
DROP POLICY entities_calibrator ON crucible_entities;
DROP POLICY stated_facts_calibrator ON crucible_stated_facts;
DROP POLICY episodes_calibrator_update ON crucible_episodes;
DROP POLICY episodes_calibrator_read ON crucible_episodes;

REVOKE ALL ON
    crucible_namespaces, crucible_predicates, crucible_trust_grants, crucible_stated_facts,
    crucible_entities, crucible_facts, crucible_fact_sources, crucible_episodes,
    crucible_audit_log
FROM crucible_calibrator;
