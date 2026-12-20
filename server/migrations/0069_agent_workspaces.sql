-- Agent workspaces: a separately authorised directory with durable, streaming
-- coding-agent sessions. These tables are intentionally distinct from the
-- project document workspace (workspace_*).
INSERT INTO menus(key,parent,name,path,position)
SELECT 'agent-workspaces','agents','Agent 工作空间','/agent-workspaces',COALESCE(max(position),0)+1 FROM menus
ON CONFLICT(key) DO NOTHING;
INSERT INTO role_grants(tenant_id,role_id,permission)
SELECT tenant_id,role_id,'agent-workspaces' FROM role_grants WHERE permission='agents'
ON CONFLICT DO NOTHING;

CREATE TABLE agent_workspaces (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  name text NOT NULL,
  source_kind text NOT NULL CHECK(source_kind IN ('managed','directory')),
  root_path text NOT NULL,
  source_label text NOT NULL DEFAULT '',
  status text NOT NULL DEFAULT 'active' CHECK(status IN ('active','archived')),
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  archived_at timestamptz,
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE agent_workspace_directory_roots (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  alias text NOT NULL,
  root_path text NOT NULL,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,alias),
  UNIQUE(tenant_id,root_path),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE UNIQUE INDEX agent_workspace_directory_root_unique_path
  ON agent_workspace_directory_roots(root_path);

CREATE TABLE agent_workspace_members (
  tenant_id uuid NOT NULL,
  workspace_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  role text NOT NULL CHECK(role IN ('viewer','editor','admin')),
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(workspace_id,membership_id),
  FOREIGN KEY(tenant_id,workspace_id) REFERENCES agent_workspaces(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX agent_workspace_members_member ON agent_workspace_members(membership_id);

CREATE TABLE agent_workspace_sessions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  workspace_id uuid NOT NULL,
  title text NOT NULL DEFAULT '新会话',
  model_id uuid,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  last_activity_at timestamptz NOT NULL DEFAULT now(),
  archived_at timestamptz,
  event_seq bigint NOT NULL DEFAULT 0,
  message_seq bigint NOT NULL DEFAULT 0,
  summary text,
  summary_before_seq bigint NOT NULL DEFAULT 0,
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,workspace_id,id),
  FOREIGN KEY(tenant_id,workspace_id) REFERENCES agent_workspaces(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,model_id) REFERENCES models(tenant_id,id) ON DELETE SET NULL,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX agent_workspace_sessions_workspace ON agent_workspace_sessions(workspace_id,archived_at,last_activity_at DESC);
CREATE UNIQUE INDEX agent_workspace_one_directory_workspace_path
  ON agent_workspaces(root_path) WHERE source_kind='directory' AND status='active';

CREATE TABLE agent_workspace_runs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  workspace_id uuid NOT NULL,
  session_id uuid NOT NULL,
  trigger_message_id uuid NOT NULL,
  model_id uuid,
  created_by uuid NOT NULL,
  status text NOT NULL DEFAULT 'queued'
    CHECK(status IN ('queued','running','completed','failed','cancelled','interrupted')),
  error text,
  step_count int NOT NULL DEFAULT 0,
  lease_token uuid,
  lease_expires_at timestamptz,
  cancel_requested boolean NOT NULL DEFAULT false,
  usage jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at timestamptz NOT NULL DEFAULT now(),
  started_at timestamptz,
  finished_at timestamptz,
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,workspace_id,id),
  UNIQUE(tenant_id,session_id,id),
  FOREIGN KEY(tenant_id,workspace_id) REFERENCES agent_workspaces(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,session_id) REFERENCES agent_workspace_sessions(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,model_id) REFERENCES models(tenant_id,id) ON DELETE SET NULL,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE UNIQUE INDEX agent_workspace_one_running
  ON agent_workspace_runs(workspace_id) WHERE status='running';
CREATE INDEX agent_workspace_runs_queue ON agent_workspace_runs(status,workspace_id,created_at);
CREATE INDEX agent_workspace_runs_session ON agent_workspace_runs(session_id,created_at DESC);

CREATE TABLE agent_workspace_messages (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  workspace_id uuid NOT NULL,
  session_id uuid NOT NULL,
  run_id uuid,
  message_seq bigint NOT NULL,
  role text NOT NULL CHECK(role IN ('user','assistant','tool','notice')),
  content text NOT NULL DEFAULT '',
  status text NOT NULL DEFAULT 'complete' CHECK(status IN ('streaming','complete','failed')),
  tool_calls jsonb NOT NULL DEFAULT '[]'::jsonb,
  tool_call_id text,
  name text,
  client_id text,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(session_id,message_seq),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,workspace_id) REFERENCES agent_workspaces(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,session_id) REFERENCES agent_workspace_sessions(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,run_id) REFERENCES agent_workspace_runs(tenant_id,id) ON DELETE SET NULL
);
CREATE UNIQUE INDEX agent_workspace_message_client
  ON agent_workspace_messages(session_id,client_id) WHERE client_id IS NOT NULL;
CREATE INDEX agent_workspace_messages_session ON agent_workspace_messages(session_id,message_seq);

ALTER TABLE agent_workspace_runs ADD CONSTRAINT agent_workspace_runs_trigger_message_fk
  FOREIGN KEY(tenant_id,trigger_message_id) REFERENCES agent_workspace_messages(tenant_id,id) ON DELETE CASCADE;

CREATE TABLE agent_workspace_events (
  tenant_id uuid NOT NULL,
  session_id uuid NOT NULL,
  seq bigint NOT NULL CHECK(seq > 0),
  run_id uuid,
  type text NOT NULL,
  payload jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(session_id,seq),
  FOREIGN KEY(tenant_id,session_id) REFERENCES agent_workspace_sessions(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,run_id) REFERENCES agent_workspace_runs(tenant_id,id) ON DELETE SET NULL
);

CREATE TABLE agent_workspace_changes (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  workspace_id uuid NOT NULL,
  session_id uuid,
  run_id uuid,
  path text NOT NULL,
  action text NOT NULL CHECK(action IN ('create','update','delete')),
  actor text NOT NULL CHECK(actor IN ('member','agent')),
  created_at timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY(tenant_id,workspace_id) REFERENCES agent_workspaces(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX agent_workspace_changes_workspace ON agent_workspace_changes(workspace_id,created_at DESC);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['agent_workspaces','agent_workspace_directory_roots','agent_workspace_members',
    'agent_workspace_sessions','agent_workspace_runs','agent_workspace_messages','agent_workspace_events',
    'agent_workspace_changes'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON agent_workspaces,agent_workspace_directory_roots,
  agent_workspace_members,agent_workspace_sessions,agent_workspace_runs,agent_workspace_messages,
  agent_workspace_events,agent_workspace_changes TO nexora_app;
