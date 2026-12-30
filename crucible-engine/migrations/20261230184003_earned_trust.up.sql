-- Earned trust belongs to a principal and a namespace. With one tier per
-- principal, agreement about a public catalog would open sensitive records.
CREATE TABLE crucible_principals (
    principal_id    text PRIMARY KEY CHECK (principal_id <> ''),
    principal_type  text NOT NULL
        CHECK (principal_type IN ('human', 'orchestrator', 'agent')),
    first_seen_at   timestamptz NOT NULL DEFAULT now()
);
INSERT INTO crucible_principals (principal_id, principal_type, first_seen_at)
SELECT principal_id, principal_type, first_seen_at FROM crucible_principal_trust;

ALTER TABLE crucible_trust_grants
    DROP CONSTRAINT crucible_trust_grants_principal_id_fkey,
    ADD CONSTRAINT crucible_trust_grants_principal_id_fkey
        FOREIGN KEY (principal_id) REFERENCES crucible_principals (principal_id);

-- Nothing could raise a tier or a count before this, so only the names and
-- types above are worth keeping.
DROP TABLE crucible_principal_trust;
CREATE TABLE crucible_principal_trust (
    principal_id         text NOT NULL REFERENCES crucible_principals (principal_id),
    namespace            text NOT NULL REFERENCES crucible_namespaces (namespace),
    trust_tier           text NOT NULL
        CHECK (trust_tier IN ('unverified', 'corroborated', 'established')),
    confirmed_facts      integer NOT NULL CHECK (confirmed_facts >= 0),
    independent_sources  integer NOT NULL CHECK (independent_sources >= 0),
    contradicted_facts   integer NOT NULL CHECK (contradicted_facts >= 0),
    first_confirmed_at   timestamptz,
    -- IDs of up to 100 facts of each kind.
    evidence             jsonb NOT NULL,
    calculated_at        timestamptz NOT NULL DEFAULT now(),

    PRIMARY KEY (principal_id, namespace)
);

CREATE TABLE crucible_trust_changes (
    id                   uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    principal_id         text NOT NULL REFERENCES crucible_principals (principal_id),
    namespace            text NOT NULL REFERENCES crucible_namespaces (namespace),
    previous_tier        text NOT NULL
        CHECK (previous_tier IN ('unverified', 'corroborated', 'established')),
    new_tier             text NOT NULL
        CHECK (new_tier IN ('unverified', 'corroborated', 'established')),
    confirmed_facts      integer NOT NULL,
    independent_sources  integer NOT NULL,
    contradicted_facts   integer NOT NULL,
    evidence             jsonb NOT NULL,
    changed_at           timestamptz NOT NULL DEFAULT now(),

    CONSTRAINT tier_changed CHECK (previous_tier <> new_tier)
);
CREATE INDEX idx_trust_changes_principal
    ON crucible_trust_changes (principal_id, namespace, changed_at);

-- The principal may never have earned or been granted anything, so it need not
-- be a known one.
CREATE TABLE crucible_distrusts (
    id                  uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    principal_id        text NOT NULL CHECK (principal_id <> ''),
    namespace           text NOT NULL REFERENCES crucible_namespaces (namespace),
    reason              text NOT NULL CHECK (reason <> ''),
    distrusted_by       text NOT NULL CHECK (distrusted_by <> ''),
    distrusted_by_role  text NOT NULL DEFAULT session_user,
    distrusted_at       timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX idx_distrusts_namespace ON crucible_distrusts (namespace, principal_id);

-- For every role, the owner included.
CREATE FUNCTION crucible_refuse_change() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    RAISE EXCEPTION '% cannot be edited or deleted', TG_TABLE_NAME
        USING ERRCODE = 'restrict_violation';
END
$$;
CREATE TRIGGER trust_changes_are_final BEFORE UPDATE OR DELETE ON crucible_trust_changes
    FOR EACH ROW EXECUTE FUNCTION crucible_refuse_change();
CREATE TRIGGER distrusts_are_final BEFORE UPDATE OR DELETE ON crucible_distrusts
    FOR EACH ROW EXECUTE FUNCTION crucible_refuse_change();

-- Withdrawing trust takes effect at once. Calibration does the rest later. Runs
-- as the schema owner, because operators cannot change the ledger, and only
-- ever lowers a tier.
CREATE FUNCTION crucible_distrusted() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    WITH earned AS (
        SELECT * FROM public.crucible_principal_trust
        WHERE principal_id = NEW.principal_id AND namespace = NEW.namespace
            AND trust_tier <> 'unverified'
        FOR UPDATE
    ), lowered AS (
        UPDATE public.crucible_principal_trust t
        SET trust_tier = 'unverified', calculated_at = now()
        FROM earned e
        WHERE t.principal_id = e.principal_id AND t.namespace = e.namespace
    )
    INSERT INTO public.crucible_trust_changes
        (principal_id, namespace, previous_tier, new_tier, confirmed_facts,
         independent_sources, contradicted_facts, evidence)
    SELECT principal_id, namespace, trust_tier, 'unverified', confirmed_facts,
           independent_sources, contradicted_facts, evidence
    FROM earned;
    RETURN NULL;
END
$$;
CREATE TRIGGER distrusted AFTER INSERT ON crucible_distrusts
    FOR EACH ROW EXECUTE FUNCTION crucible_distrusted();

-- The gate needs the tier, not the reasons for it.
GRANT SELECT ON crucible_principals TO crucible_app, crucible_operator, crucible_calibrator;
GRANT SELECT (principal_id, namespace, trust_tier) ON crucible_principal_trust TO crucible_app;

-- A first grant adds the principal.
GRANT INSERT (principal_id, principal_type) ON crucible_principals TO crucible_operator;
GRANT SELECT ON crucible_principal_trust, crucible_trust_changes, crucible_distrusts
    TO crucible_operator;
GRANT INSERT (principal_id, namespace, reason, distrusted_by) ON crucible_distrusts
    TO crucible_operator;

GRANT INSERT (principal_id, principal_type) ON crucible_principals TO crucible_calibrator;
GRANT SELECT ON crucible_principal_trust, crucible_distrusts TO crucible_calibrator;
GRANT INSERT, UPDATE ON crucible_principal_trust TO crucible_calibrator;
GRANT INSERT (principal_id, namespace, previous_tier, new_tier, confirmed_facts,
              independent_sources, contradicted_facts, evidence)
    ON crucible_trust_changes TO crucible_calibrator;
