-- The role operators use to declare, grant, revoke and seed. New databases get
-- it with a password from docker/postgres/init. This covers older ones, where it
-- cannot log in until someone sets a password. Roles belong to the whole server,
-- so the down migration leaves it in place.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'crucible_operator') THEN
        CREATE ROLE crucible_operator NOLOGIN
            NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION;
    END IF;
END
$$;

CREATE TABLE crucible_predicates (
    pack           text NOT NULL REFERENCES crucible_predicate_packs (pack),
    predicate      text NOT NULL CHECK (predicate <> ''),
    description    text NOT NULL CHECK (description <> ''),
    -- Whether a subject can have only one current value.
    single_valued  boolean NOT NULL,
    declared_by    text NOT NULL CHECK (declared_by <> ''),
    declared_at    timestamptz NOT NULL DEFAULT now(),

    PRIMARY KEY (pack, predicate)
);

-- Lets facts prove that their predicate comes from their namespace's own pack.
ALTER TABLE crucible_namespaces
    ADD CONSTRAINT namespaces_governing_pack_key UNIQUE (namespace, governing_pack);

GRANT SELECT ON crucible_predicates TO crucible_app;

GRANT SELECT ON
    crucible_predicate_packs,
    crucible_namespaces,
    crucible_role_classes,
    crucible_predicates,
    crucible_principal_trust
TO crucible_operator;

-- Column by column, so that times always come from the database.
GRANT INSERT (pack, description) ON crucible_predicate_packs TO crucible_operator;
GRANT INSERT (pack, role_class, default_min_trust_tier, declared_by, declaration_artifact)
    ON crucible_role_classes TO crucible_operator;
GRANT INSERT (pack, predicate, description, single_valued, declared_by)
    ON crucible_predicates TO crucible_operator;
GRANT INSERT (namespace, sensitivity_class, min_confidence_episodic, min_confidence_semantic,
              min_confidence_procedural, governing_pack, declared_by, declaration_artifact)
    ON crucible_namespaces TO crucible_operator;
