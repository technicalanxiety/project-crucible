-- Recordings go in the audit log too, so not every entry is about a read.
ALTER TABLE crucible_audit_log
    ADD COLUMN action text NOT NULL DEFAULT 'read' CHECK (action IN ('read', 'record')),
    ALTER COLUMN requested_depth DROP NOT NULL,
    DROP CONSTRAINT audit_outcome_is_complete,
    ADD CONSTRAINT audit_outcome_is_complete CHECK (
        CASE
            WHEN (action = 'read') <> (requested_depth IS NOT NULL) THEN false
            WHEN outcome = 'reject' THEN authorized_depth IS NULL AND reject_reason IS NOT NULL
            WHEN action = 'record' THEN
                outcome = 'pass' AND authorized_depth IS NULL AND reject_reason IS NULL
            ELSE authorized_depth IS NOT NULL AND reject_reason IS NULL
        END
    );
ALTER TABLE crucible_audit_log ALTER COLUMN action DROP DEFAULT;
GRANT INSERT (action) ON crucible_audit_log TO crucible_app;
