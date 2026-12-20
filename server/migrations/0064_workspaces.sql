-- Project workspaces: durable per-project directories shared by a member and
-- members' attached agents, or owned by each independent agent.
ALTER TABLE agents ADD COLUMN owner_membership_id uuid;
ALTER TABLE agents ADD CONSTRAINT agents_owner_membership_fk
  FOREIGN KEY(tenant_id,owner_membership_id) REFERENCES memberships(tenant_id,id);
CREATE INDEX agents_owner_membership ON agents(owner_membership_id)
  WHERE owner_membership_id IS NOT NULL;

-- A target member confirms an ownership change before it takes effect.
CREATE TABLE agent_ownership_requests (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  agent_id uuid NOT NULL,
  from_membership_id uuid,
  to_membership_id uuid NOT NULL,
  requested_by uuid NOT NULL,
  status text NOT NULL DEFAULT 'pending'
    CHECK(status IN ('pending','confirmed','rejected','cancelled')),
  affected_projects jsonb NOT NULL DEFAULT '[]',
  running_tasks jsonb NOT NULL DEFAULT '[]',
  created_at timestamptz NOT NULL DEFAULT now(),
  resolved_at timestamptz,
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,agent_id) REFERENCES agents(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,from_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,to_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,requested_by) REFERENCES memberships(tenant_id,id)
);
CREATE UNIQUE INDEX one_pending_agent_ownership_request
  ON agent_ownership_requests(tenant_id,agent_id) WHERE status='pending';

-- An agent only gets a project workspace when it is enabled in the project or
-- is referenced by a workflow in the project.
CREATE TABLE project_agents (
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  agent_id uuid NOT NULL,
  enabled boolean NOT NULL DEFAULT true,
  added_by uuid NOT NULL,
  added_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,project_id,agent_id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,agent_id) REFERENCES agents(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,added_by) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE workspace_roots (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  owner_kind text NOT NULL CHECK(owner_kind IN ('user','agent')),
  owner_membership_id uuid,
  owner_agent_id uuid,
  active boolean NOT NULL DEFAULT true,
  detached_at timestamptz,
  quota_bytes bigint NOT NULL DEFAULT 104857600 CHECK(quota_bytes >= 0),
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  CHECK (
    (owner_kind='user' AND owner_membership_id IS NOT NULL AND owner_agent_id IS NULL)
    OR (owner_kind='agent' AND owner_agent_id IS NOT NULL AND owner_membership_id IS NULL)
  ),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,project_id,id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,owner_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,owner_agent_id) REFERENCES agents(tenant_id,id)
);
CREATE UNIQUE INDEX workspace_one_active_user_root
  ON workspace_roots(project_id,owner_membership_id)
  WHERE active AND owner_kind='user';
CREATE UNIQUE INDEX workspace_one_active_agent_root
  ON workspace_roots(project_id,owner_agent_id)
  WHERE active AND owner_kind='agent';
CREATE INDEX workspace_roots_project ON workspace_roots(project_id,active);
CREATE INDEX workspace_roots_agent ON workspace_roots(owner_agent_id,active);

CREATE TABLE workspace_entries (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  root_id uuid NOT NULL,
  parent_id uuid,
  is_root boolean NOT NULL DEFAULT false,
  kind text NOT NULL CHECK(kind IN ('folder','file')),
  name text NOT NULL,
  path text NOT NULL DEFAULT '',
  current_version_id uuid,
  content_type text NOT NULL DEFAULT 'application/octet-stream',
  size bigint NOT NULL DEFAULT 0 CHECK(size >= 0),
  trash_group uuid,
  trashed_at timestamptz,
  trashed_by_kind text,
  trashed_by_id uuid,
  trashed_by_name text,
  original_parent_id uuid,
  original_path text,
  expires_at timestamptz,
  retention_until timestamptz,
  retention_reason text,
  created_by_kind text NOT NULL DEFAULT 'member' CHECK(created_by_kind IN ('member','agent')),
  created_by_id uuid,
  created_by_name text NOT NULL DEFAULT '',
  updated_by_kind text NOT NULL DEFAULT 'member' CHECK(updated_by_kind IN ('member','agent')),
  updated_by_id uuid,
  updated_by_name text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  CHECK((is_root AND parent_id IS NULL) OR (NOT is_root AND parent_id IS NOT NULL)),
  CHECK((kind='file' AND NOT is_root) OR kind='folder'),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,root_id,id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,root_id) REFERENCES workspace_roots(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,root_id,parent_id) REFERENCES workspace_entries(tenant_id,root_id,id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX workspace_entry_name_active
  ON workspace_entries(parent_id,lower(name))
  WHERE NOT is_root AND trashed_at IS NULL;
CREATE UNIQUE INDEX workspace_entry_name_in_trash
  ON workspace_entries(parent_id,lower(name),trash_group)
  WHERE NOT is_root AND trashed_at IS NOT NULL;
CREATE INDEX workspace_entries_parent ON workspace_entries(root_id,parent_id,trashed_at);
CREATE INDEX workspace_entries_search ON workspace_entries(root_id,lower(name),trashed_at);
CREATE INDEX workspace_entries_trash ON workspace_entries(root_id,trashed_at,trash_group);

CREATE TABLE workspace_versions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  root_id uuid NOT NULL,
  entry_id uuid NOT NULL,
  version int NOT NULL CHECK(version > 0),
  content bytea NOT NULL,
  size bigint NOT NULL CHECK(size >= 0 AND size=octet_length(content)),
  sha256 text NOT NULL,
  content_type text NOT NULL DEFAULT 'application/octet-stream',
  actor_kind text NOT NULL CHECK(actor_kind IN ('member','agent')),
  actor_id uuid,
  actor_name text NOT NULL DEFAULT '',
  source_task_id uuid REFERENCES tasks(id) ON DELETE SET NULL,
  source_run_id uuid,
  note text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,root_id,entry_id,id),
  UNIQUE(tenant_id,root_id,entry_id,version),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,root_id) REFERENCES workspace_roots(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,root_id,entry_id) REFERENCES workspace_entries(tenant_id,root_id,id) ON DELETE CASCADE
);
CREATE INDEX workspace_versions_entry ON workspace_versions(entry_id,version DESC);
CREATE INDEX workspace_versions_task ON workspace_versions(source_task_id) WHERE source_task_id IS NOT NULL;

-- A member's own directory may be shared with an agent attached to that member.
-- A null scope_entry_id means the whole root. Grants are never wider than the
-- directory owner's active project membership.
CREATE TABLE workspace_agent_grants (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  root_id uuid NOT NULL,
  owner_membership_id uuid NOT NULL,
  agent_id uuid NOT NULL,
  scope_entry_id uuid,
  access text NOT NULL CHECK(access IN ('read','write','manage')),
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,project_id,root_id) REFERENCES workspace_roots(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,owner_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,agent_id) REFERENCES agents(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,root_id,scope_entry_id) REFERENCES workspace_entries(tenant_id,root_id,id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX workspace_agent_grant_scope
  ON workspace_agent_grants(root_id,agent_id,COALESCE(scope_entry_id,'00000000-0000-0000-0000-000000000000'::uuid));
CREATE INDEX workspace_agent_grants_agent ON workspace_agent_grants(agent_id,owner_membership_id,project_id);

-- Explicit viewers/managers of an independent agent's directory. Grants bind
-- to one root so replacing an expired independent root never inherits access.
CREATE TABLE workspace_agent_admins (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  root_id uuid NOT NULL,
  agent_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  access text NOT NULL CHECK(access IN ('view','manage')),
  granted_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(root_id,membership_id),
  FOREIGN KEY(tenant_id,project_id,root_id) REFERENCES workspace_roots(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,agent_id) REFERENCES agents(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,granted_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX workspace_agent_admins_member ON workspace_agent_admins(membership_id,project_id);

-- Task binding freezes the directory, owning identity, access scope and input
-- versions for one execution attempt. A later permission/ownership change is
-- checked against the live tables before any output is written.
CREATE TABLE workspace_task_bindings (
  task_id uuid PRIMARY KEY,
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  root_id uuid NOT NULL,
  agent_id uuid NOT NULL,
  agent_version int NOT NULL,
  task_version int NOT NULL,
  owner_membership_id uuid,
  access text NOT NULL CHECK(access IN ('read','write','manage')),
  scopes jsonb NOT NULL DEFAULT '[]',
  created_at timestamptz NOT NULL DEFAULT now(),
  invalidated_at timestamptz,
  invalidated_reason text,
  FOREIGN KEY(task_id) REFERENCES tasks(id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,root_id) REFERENCES workspace_roots(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,agent_id) REFERENCES agents(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX workspace_task_bindings_root ON workspace_task_bindings(root_id);

CREATE TABLE workspace_task_inputs (
  tenant_id uuid NOT NULL,
  task_id uuid NOT NULL REFERENCES workspace_task_bindings(task_id) ON DELETE CASCADE,
  entry_id uuid NOT NULL,
  version_id uuid NOT NULL,
  path text NOT NULL,
  version int NOT NULL,
  size bigint NOT NULL,
  content_type text NOT NULL,
  sha256 text NOT NULL,
  PRIMARY KEY(task_id,entry_id),
  FOREIGN KEY(entry_id) REFERENCES workspace_entries(id) ON DELETE CASCADE,
  FOREIGN KEY(version_id) REFERENCES workspace_versions(id) ON DELETE CASCADE
);

-- Record attachments are copied snapshots; no live reference to workspace
-- entries is required so later moves/edits/deletions cannot change the record.
ALTER TABLE attachments ADD COLUMN source_workspace_entry_id uuid;
ALTER TABLE attachments ADD COLUMN source_workspace_version_id uuid;
ALTER TABLE attachments ADD COLUMN source_workspace_path text;

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['agent_ownership_requests','project_agents','workspace_roots','workspace_entries',
    'workspace_versions','workspace_agent_grants','workspace_agent_admins','workspace_task_bindings',
    'workspace_task_inputs'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON agent_ownership_requests,project_agents,workspace_roots,
  workspace_entries,workspace_versions,workspace_agent_grants,workspace_agent_admins,
  workspace_task_bindings,workspace_task_inputs TO nexora_app;
GRANT UPDATE(owner_membership_id) ON agents TO nexora_app;
