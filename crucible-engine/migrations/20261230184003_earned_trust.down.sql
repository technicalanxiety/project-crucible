DROP TABLE crucible_distrusts;
DROP FUNCTION crucible_distrusted();
DROP TABLE crucible_trust_changes;
DROP FUNCTION crucible_refuse_change();
DROP TABLE crucible_principal_trust;
CREATE TABLE crucible_principal_trust (
    principal_id          text PRIMARY KEY CHECK (principal_id <> ''),
    principal_type        text NOT NULL
        CHECK (principal_type IN ('human', 'orchestrator', 'agent')),
    first_seen_at         timestamptz NOT NULL DEFAULT now(),
    last_seen_at          timestamptz NOT NULL DEFAULT now(),
    trust_tier            text NOT NULL DEFAULT 'unverified'
        CHECK (trust_tier IN ('unverified', 'corroborated', 'established')),
    corroboration_count   integer NOT NULL DEFAULT 0 CHECK (corroboration_count >= 0),
    contradiction_count   integer NOT NULL DEFAULT 0 CHECK (contradiction_count >= 0),
    last_recalculated_at  timestamptz
);

CREATE INDEX idx_principal_trust_tier ON crucible_principal_trust (trust_tier);
INSERT INTO crucible_principal_trust (principal_id, principal_type, first_seen_at)
SELECT principal_id, principal_type, first_seen_at FROM crucible_principals;

ALTER TABLE crucible_trust_grants
    DROP CONSTRAINT crucible_trust_grants_principal_id_fkey,
    ADD CONSTRAINT crucible_trust_grants_principal_id_fkey
        FOREIGN KEY (principal_id) REFERENCES crucible_principal_trust (principal_id);
DROP TABLE crucible_principals;

GRANT SELECT ON crucible_principal_trust TO crucible_app, crucible_operator;
GRANT INSERT (principal_id, principal_type) ON crucible_principal_trust TO crucible_operator;
