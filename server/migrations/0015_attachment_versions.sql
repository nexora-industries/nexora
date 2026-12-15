-- Same-name attachments keep a version history instead of overwriting each other.
ALTER TABLE attachments ADD COLUMN version int NOT NULL DEFAULT 1;
CREATE UNIQUE INDEX attachments_name_version
  ON attachments(tenant_id,project_id,record_id,name,version);
