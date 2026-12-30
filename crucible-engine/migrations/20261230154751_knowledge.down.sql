DROP TRIGGER episode_evidence_changed ON crucible_episodes;
DROP TABLE crucible_procedures;
DROP TABLE crucible_fact_sources;
DROP TABLE crucible_facts;
DROP TABLE crucible_entities;
DROP FUNCTION crucible_episode_evidence_changed();
DROP FUNCTION crucible_fact_sources_changed();
DROP FUNCTION crucible_recount_support(uuid);
DROP POLICY episodes_operator_seed ON crucible_episodes;
DROP POLICY episodes_operator_read ON crucible_episodes;
REVOKE ALL ON crucible_episodes FROM crucible_operator;
REVOKE ALL (id, namespace, source, source_event_id, content, content_hash, occurred_at,
            principal_id, ingestion_mode)
    ON crucible_episodes FROM crucible_operator;
ALTER TABLE crucible_episodes
    DROP COLUMN search,
    DROP CONSTRAINT episodes_namespace_id_key;
