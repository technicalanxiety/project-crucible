CREATE TABLE crucible_predicate_packs (
    pack         text PRIMARY KEY CHECK (pack <> ''),
    description  text NOT NULL CHECK (description <> ''),
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE crucible_namespaces (
    -- Never empty: row-level security compares it with a setting that is
    -- empty when nothing is authorized.
    namespace                  text PRIMARY KEY CHECK (namespace <> ''),
    sensitivity_class          text NOT NULL
        CHECK (sensitivity_class IN ('high', 'medium', 'low')),
    min_confidence_episodic    double precision NOT NULL,
    min_confidence_semantic    double precision NOT NULL,
    min_confidence_procedural  double precision NOT NULL,
    governing_pack             text NOT NULL REFERENCES crucible_predicate_packs (pack),
    declared_by                text NOT NULL CHECK (declared_by <> ''),
    declared_at                timestamptz NOT NULL DEFAULT now(),
    declaration_artifact       jsonb NOT NULL,

    CONSTRAINT confidence_floors_ordered CHECK (
        0 <= min_confidence_procedural
        AND min_confidence_procedural <= min_confidence_semantic
        AND min_confidence_semantic <= min_confidence_episodic
        AND min_confidence_episodic <= 1
    ),
    CONSTRAINT declaration_gives_reasons CHECK (
        coalesce(declaration_artifact ->> 'sensitivity_reason', '') <> ''
        AND coalesce(declaration_artifact #>> '{confidence_reasons,episodic}', '') <> ''
        AND coalesce(declaration_artifact #>> '{confidence_reasons,semantic}', '') <> ''
        AND coalesce(declaration_artifact #>> '{confidence_reasons,procedural}', '') <> ''
    )
);

CREATE TABLE crucible_role_classes (
    pack                    text NOT NULL REFERENCES crucible_predicate_packs (pack),
    role_class              text NOT NULL CHECK (role_class <> ''),
    default_min_trust_tier  text NOT NULL DEFAULT 'corroborated'
        CHECK (default_min_trust_tier IN ('unverified', 'corroborated', 'established')),
    declared_by             text NOT NULL CHECK (declared_by <> ''),
    declared_at             timestamptz NOT NULL DEFAULT now(),
    declaration_artifact    jsonb NOT NULL,

    PRIMARY KEY (pack, role_class),
    CONSTRAINT declaration_gives_authority CHECK (
        coalesce(declaration_artifact ->> 'authority', '') <> ''
    )
);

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

-- The engine only reads these until a phase needs it to write.
GRANT SELECT ON
    crucible_predicate_packs,
    crucible_namespaces,
    crucible_role_classes,
    crucible_principal_trust
TO crucible_app;
