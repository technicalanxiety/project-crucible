-- Fixed data for the database tests, loaded once by integration-test.sh.
-- CREATE SCHEMA fails if this database was already used by another run.
CREATE SCHEMA phase0_fixture;

CREATE TABLE phase0_fixture.notes (
    id uuid PRIMARY KEY,
    principal_id text NOT NULL,
    embedding vector(3) NOT NULL
);

ALTER TABLE phase0_fixture.notes ENABLE ROW LEVEL SECURITY;
CREATE POLICY own_notes ON phase0_fixture.notes
    USING (principal_id = current_setting('crucible.principal_id', true));

GRANT USAGE ON SCHEMA phase0_fixture TO crucible_app;
GRANT SELECT ON phase0_fixture.notes TO crucible_app;

INSERT INTO phase0_fixture.notes (id, principal_id, embedding) VALUES
    ('00000000-0000-4000-8000-000000000001', 'agent-a', '[1,0,0]'),
    ('00000000-0000-4000-8000-000000000002', 'agent-a', '[0,1,0]'),
    ('00000000-0000-4000-8000-000000000003', 'agent-b', '[0,0,1]');
