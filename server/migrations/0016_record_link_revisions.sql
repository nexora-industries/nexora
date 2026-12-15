-- Links may pin the target record to a specific revision.
ALTER TABLE record_links ADD COLUMN to_revision int;
