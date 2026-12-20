-- Stable per-member defaults. UUIDs remain the internal primary keys; the
-- readable key is resolved in the current tenant and membership scope.
ALTER TABLE agent_workspaces ADD COLUMN workspace_key text;
ALTER TABLE agent_workspaces ADD COLUMN owner_membership_id uuid;

-- Existing project workbenches are already per-user defaults backed by roots.
UPDATE agent_workspaces w
SET workspace_key='default',owner_membership_id=r.owner_membership_id
FROM workspace_roots r
WHERE w.project_workspace_root_id=r.id
  AND r.owner_kind='user'
  AND r.owner_membership_id IS NOT NULL;

ALTER TABLE agent_workspaces
  ADD CONSTRAINT agent_workspaces_owner_fk
  FOREIGN KEY(tenant_id,owner_membership_id)
  REFERENCES memberships(tenant_id,id),
  ADD CONSTRAINT agent_workspaces_default_key_check
  CHECK (
    (workspace_key IS NULL AND owner_membership_id IS NULL)
    OR (workspace_key='default' AND owner_membership_id IS NOT NULL)
  );

-- A user-level default is unique for the whole membership. Project defaults
-- retain their stronger project_workspace_root_id uniqueness rule.
CREATE UNIQUE INDEX agent_workspace_user_default_unique
  ON agent_workspaces(tenant_id,owner_membership_id)
  WHERE workspace_key='default' AND project_workspace_root_id IS NULL;
