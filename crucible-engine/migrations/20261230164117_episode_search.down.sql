DROP TRIGGER index_episode ON crucible_episodes;
DROP FUNCTION crucible_index_episode();
DROP TABLE crucible_episode_search;
ALTER TABLE crucible_episodes ADD COLUMN search tsvector GENERATED ALWAYS AS
    (to_tsvector('english', left(content, 200000))) STORED;
