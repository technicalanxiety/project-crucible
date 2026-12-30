REVOKE ALL ON
    crucible_predicate_packs,
    crucible_namespaces,
    crucible_role_classes,
    crucible_principal_trust
FROM crucible_operator;
ALTER TABLE crucible_namespaces DROP CONSTRAINT namespaces_governing_pack_key;
DROP TABLE crucible_predicates;
