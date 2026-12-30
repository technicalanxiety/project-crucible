-- An operator's decision to trust a principal in one namespace for a while.
-- Kept apart from crucible_principal_trust, which records only earned trust.
CREATE TABLE crucible_trust_grants (
    id               uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    principal_id     text NOT NULL REFERENCES crucible_principal_trust (principal_id),
    namespace        text NOT NULL REFERENCES crucible_namespaces (namespace),
    -- Established means independent evidence exists, which nobody can declare.
    trust_tier       text NOT NULL DEFAULT 'corroborated' CHECK (trust_tier = 'corroborated'),
    reason           text NOT NULL CHECK (reason <> ''),
    granted_by       text NOT NULL CHECK (granted_by <> ''),
    granted_by_role  text NOT NULL DEFAULT session_user,
    granted_at       timestamptz NOT NULL DEFAULT now(),
    expires_at       timestamptz NOT NULL,

    revoked_at       timestamptz,
    revoked_by       text CHECK (revoked_by <> ''),
    revoked_by_role  text,
    revoke_reason    text CHECK (revoke_reason <> ''),

    -- 2160 hours is 90 days without depending on daylight saving time.
    CONSTRAINT grant_expires_within_90_days CHECK (
        expires_at > granted_at AND expires_at <= granted_at + interval '2160 hours'
    ),
    CONSTRAINT revocation_is_complete CHECK (
        num_nonnulls(revoked_at, revoked_by, revoked_by_role, revoke_reason) IN (0, 4)
    )
);

CREATE UNIQUE INDEX trust_grants_one_active
    ON crucible_trust_grants (principal_id, namespace) WHERE revoked_at IS NULL;

-- Revoking is the only change ever allowed, for every role.
CREATE FUNCTION crucible_trust_grants_guard() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'trust grants cannot be deleted' USING ERRCODE = 'restrict_violation';
    END IF;
    IF OLD.revoked_at IS NOT NULL THEN
        RAISE EXCEPTION 'this trust grant is already revoked' USING ERRCODE = 'restrict_violation';
    END IF;
    IF (NEW.id, NEW.principal_id, NEW.namespace, NEW.trust_tier, NEW.reason, NEW.granted_by,
        NEW.granted_by_role, NEW.granted_at, NEW.expires_at)
       IS DISTINCT FROM
       (OLD.id, OLD.principal_id, OLD.namespace, OLD.trust_tier, OLD.reason, OLD.granted_by,
        OLD.granted_by_role, OLD.granted_at, OLD.expires_at) THEN
        RAISE EXCEPTION 'trust grants cannot be changed, only revoked'
            USING ERRCODE = 'restrict_violation';
    END IF;
    NEW.revoked_at := now();
    NEW.revoked_by_role := session_user;
    RETURN NEW;
END
$$;

CREATE TRIGGER trust_grants_guard BEFORE UPDATE OR DELETE ON crucible_trust_grants
    FOR EACH ROW EXECUTE FUNCTION crucible_trust_grants_guard();

-- The gate needs to know that a grant exists, not why.
GRANT SELECT (id, principal_id, namespace, trust_tier, expires_at, revoked_at)
    ON crucible_trust_grants TO crucible_app;

GRANT SELECT ON crucible_trust_grants TO crucible_operator;
GRANT INSERT (principal_id, namespace, reason, granted_by, expires_at)
    ON crucible_trust_grants TO crucible_operator;
GRANT UPDATE (revoked_by, revoke_reason) ON crucible_trust_grants TO crucible_operator;

-- A first grant adds the principal to the ledger, always as unverified.
GRANT INSERT (principal_id, principal_type) ON crucible_principal_trust TO crucible_operator;
