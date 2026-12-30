REVOKE INSERT (principal_id, principal_type) ON crucible_principal_trust FROM crucible_operator;
DROP TABLE crucible_trust_grants;
DROP FUNCTION crucible_trust_grants_guard();
