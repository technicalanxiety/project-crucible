DELETE FROM crucible_audit_log WHERE action = 'record';
REVOKE INSERT (action) ON crucible_audit_log FROM crucible_app;
ALTER TABLE crucible_audit_log
    DROP CONSTRAINT audit_outcome_is_complete,
    DROP COLUMN action,
    ALTER COLUMN requested_depth SET NOT NULL,
    ADD CONSTRAINT audit_outcome_is_complete CHECK (
        CASE outcome
            WHEN 'reject' THEN authorized_depth IS NULL AND reject_reason IS NOT NULL
            ELSE authorized_depth IS NOT NULL AND reject_reason IS NULL
        END
    );
