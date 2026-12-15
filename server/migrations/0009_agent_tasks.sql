-- Failed agent tasks can be taken over or retried by a person; billing is unique per project receipt.
ALTER TABLE tasks DROP CONSTRAINT IF EXISTS tasks_status_check;
ALTER TABLE tasks ADD CONSTRAINT tasks_status_check
  CHECK(status IN ('pending','claimed','completed','cancelled','failed'));
CREATE UNIQUE INDEX IF NOT EXISTS usage_receipt_project
  ON usage_entries(tenant_id,project_id,receipt_key)
  WHERE project_id IS NOT NULL AND receipt_key IS NOT NULL;
