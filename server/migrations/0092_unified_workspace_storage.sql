-- One durable, UUID-addressed directory tree for every agent workspace.
-- Absolute paths remain on agent_workspaces only as a compatibility cache;
-- workspace_roots.relative_path is the portable storage identity.
ALTER TABLE workspace_roots ALTER COLUMN project_id DROP NOT NULL;
ALTER TABLE workspace_roots ADD COLUMN kind text;
ALTER TABLE workspace_roots ADD COLUMN relative_path text;

UPDATE workspace_roots
SET kind=CASE owner_kind WHEN 'user' THEN 'user_project' ELSE 'agent_project' END,
    relative_path=tenant_id::text || '/' ||
      CASE owner_kind WHEN 'user'
        THEN 'users/' || owner_membership_id::text
        ELSE 'agents/' || owner_agent_id::text
      END || '/projects/' || project_id::text;

ALTER TABLE agent_workspaces ADD COLUMN workspace_root_id uuid;
ALTER TABLE agent_workspaces ADD COLUMN source_path text;

-- Standalone managed, user-default and imported-directory workspaces now have
-- the same root metadata as project workspaces. Their existing ids are kept.
INSERT INTO workspace_roots(
  id,tenant_id,project_id,kind,owner_kind,owner_membership_id,owner_agent_id,relative_path
)
SELECT w.id,w.tenant_id,NULL,
       CASE WHEN w.workspace_key='default' THEN 'user_default' ELSE 'user_managed' END,
       'user',COALESCE(w.owner_membership_id,w.created_by),NULL,
       w.tenant_id::text || '/users/' || COALESCE(w.owner_membership_id,w.created_by)::text ||
         CASE WHEN w.workspace_key='default'
           THEN '/default'
           ELSE '/workspaces/' || w.id::text
         END
FROM agent_workspaces w
WHERE w.project_workspace_root_id IS NULL
ON CONFLICT (id) DO NOTHING;

UPDATE agent_workspaces
SET workspace_root_id=COALESCE(project_workspace_root_id,id),
    source_path=CASE WHEN source_kind='directory' THEN NULLIF(root_path,'') ELSE source_path END;

-- Independent agents also have a stable non-project directory. It is created
-- eagerly here and lazily by the server for agents created after this migration.
INSERT INTO workspace_roots(
  tenant_id,project_id,kind,owner_kind,owner_membership_id,owner_agent_id,relative_path
)
SELECT tenant_id,NULL,'agent_default','agent',NULL,id,
       tenant_id::text || '/agents/' || id::text || '/default'
FROM agents
WHERE owner_membership_id IS NULL
ON CONFLICT DO NOTHING;

ALTER TABLE workspace_roots
  ALTER COLUMN kind SET NOT NULL,
  ALTER COLUMN relative_path SET NOT NULL,
  ADD CONSTRAINT workspace_roots_storage_kind_check CHECK (
    kind IN ('user_default','user_project','user_managed','agent_default','agent_project')
  ),
  ADD CONSTRAINT workspace_roots_storage_owner_check CHECK (
    (kind IN ('user_default','user_project','user_managed')
      AND owner_kind='user' AND owner_membership_id IS NOT NULL AND owner_agent_id IS NULL)
    OR
    (kind IN ('agent_default','agent_project')
      AND owner_kind='agent' AND owner_agent_id IS NOT NULL AND owner_membership_id IS NULL)
  ),
  ADD CONSTRAINT workspace_roots_storage_project_check CHECK (
    (kind IN ('user_project','agent_project') AND project_id IS NOT NULL)
    OR (kind IN ('user_default','user_managed','agent_default') AND project_id IS NULL)
  ),
  ADD CONSTRAINT workspace_roots_relative_path_unique UNIQUE(tenant_id,relative_path);

CREATE UNIQUE INDEX workspace_one_active_user_default
  ON workspace_roots(owner_membership_id)
  WHERE active AND kind='user_default';
CREATE UNIQUE INDEX workspace_one_active_agent_default
  ON workspace_roots(owner_agent_id)
  WHERE active AND kind='agent_default';

ALTER TABLE agent_workspaces
  ADD CONSTRAINT agent_workspaces_workspace_root_fk
  FOREIGN KEY(tenant_id,workspace_root_id)
  REFERENCES workspace_roots(tenant_id,id) ON DELETE CASCADE;
CREATE UNIQUE INDEX agent_workspace_storage_root_unique
  ON agent_workspaces(workspace_root_id) WHERE workspace_root_id IS NOT NULL;
