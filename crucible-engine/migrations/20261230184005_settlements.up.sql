-- Why one fact superseded another. Calibration reads the verdict: stating
-- something wrong costs trust, stating something that has since changed does not.
CREATE TABLE crucible_settlements (
    id               uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    namespace        text NOT NULL,
    fact_id          uuid NOT NULL UNIQUE,
    replaced_by      uuid NOT NULL,
    verdict          text NOT NULL CHECK (verdict IN ('wrong', 'outdated')),
    reason           text NOT NULL CHECK (reason <> ''),
    settled_by       text NOT NULL CHECK (settled_by <> ''),
    settled_by_role  text NOT NULL DEFAULT session_user,
    settled_at       timestamptz NOT NULL DEFAULT now(),

    CONSTRAINT settlement_needs_two_facts CHECK (fact_id <> replaced_by),
    FOREIGN KEY (namespace, fact_id) REFERENCES crucible_facts (namespace, id),
    FOREIGN KEY (namespace, replaced_by) REFERENCES crucible_facts (namespace, id)
);
CREATE INDEX idx_settlements_namespace ON crucible_settlements (namespace);

-- Until now only seed files replaced facts, and those always mean "has changed".
INSERT INTO crucible_settlements
    (namespace, fact_id, replaced_by, verdict, reason, settled_by, settled_at)
SELECT f.namespace, f.id, f.superseded_by, 'outdated', 'Replaced by a seed file', 'unknown',
       newer.created_at
FROM crucible_facts f JOIN crucible_facts newer ON newer.id = f.superseded_by;

CREATE TRIGGER settlements_are_final BEFORE UPDATE OR DELETE ON crucible_settlements
    FOR EACH ROW EXECUTE FUNCTION crucible_refuse_change();

GRANT SELECT ON crucible_settlements TO crucible_operator, crucible_calibrator;
GRANT INSERT (namespace, fact_id, replaced_by, verdict, reason, settled_by)
    ON crucible_settlements TO crucible_operator;
-- After a contradiction, calibration also ends the grant.
GRANT UPDATE (revoked_by, revoke_reason) ON crucible_trust_grants TO crucible_calibrator;
