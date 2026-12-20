-- An Agent workspace can be the agent workbench for an existing project
-- workspace root. It then reads and writes workspace_entries/versions instead
-- of owning a second filesystem directory.
ALTER TABLE agent_workspaces ADD COLUMN project_workspace_root_id uuid;

ALTER TABLE agent_workspaces
  ADD CONSTRAINT agent_workspaces_project_root_fk
  FOREIGN KEY(tenant_id,project_workspace_root_id)
  REFERENCES workspace_roots(tenant_id,id) ON DELETE CASCADE;

CREATE UNIQUE INDEX agent_workspace_project_root_unique
  ON agent_workspaces(project_workspace_root_id)
  WHERE project_workspace_root_id IS NOT NULL;
