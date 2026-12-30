-- One entry for every answer, written before the caller gets it. Holds IDs and
-- the gate's reasoning, never the query or any memory text.
CREATE TABLE crucible_audit_log (
    id                uuid PRIMARY KEY,
    occurred_at       timestamptz NOT NULL DEFAULT now(),
    -- As claimed. The principal, role and namespace may not exist.
    principal_type    text NOT NULL,
    principal_id      text NOT NULL,
    role_class        text NOT NULL,
    declared_task     text,
    namespace         text NOT NULL,
    requested_depth   text NOT NULL,
    outcome           text NOT NULL CHECK (outcome IN ('pass', 'narrow', 'reject')),
    authorized_depth  text,
    reject_reason     text,
    decision          jsonb NOT NULL,
    receipt           jsonb NOT NULL,
    items             jsonb NOT NULL,
    timings           jsonb NOT NULL,

    CONSTRAINT audit_outcome_is_complete CHECK (
        CASE outcome
            WHEN 'reject' THEN authorized_depth IS NULL AND reject_reason IS NOT NULL
            ELSE authorized_depth IS NOT NULL AND reject_reason IS NULL
        END
    )
);
CREATE INDEX idx_audit_recent ON crucible_audit_log (occurred_at DESC);
CREATE INDEX idx_audit_principal ON crucible_audit_log (principal_id, occurred_at DESC);
CREATE INDEX idx_audit_namespace ON crucible_audit_log (namespace, occurred_at DESC);

-- The engine adds entries and cannot read them, or choose when they happened.
GRANT INSERT (id, principal_type, principal_id, role_class, declared_task, namespace,
              requested_depth, outcome, authorized_depth, reject_reason, decision, receipt,
              items, timings)
    ON crucible_audit_log TO crucible_app;
GRANT SELECT ON crucible_audit_log TO crucible_operator;
