-- Unified agent runtime manager storage: threads (cursor/summary), messages,
-- runs/attempts, steps, model-call records, tool calls, events and workspace
-- commits. Protocol v1 is in agent-runtime/PROTOCOL.md.
CREATE TABLE agent_runtime_threads (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  origin_kind text NOT NULL,
  origin_id uuid NOT NULL,
  title text NOT NULL DEFAULT '',
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  summary text,
  summary_before_seq bigint NOT NULL DEFAULT 0,
  message_seq bigint NOT NULL DEFAULT 0,
  event_seq bigint NOT NULL DEFAULT 0,
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,origin_kind,origin_id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX agent_runtime_threads_origin ON agent_runtime_threads(origin_kind,origin_id);

CREATE TABLE agent_runtime_runs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  thread_id uuid NOT NULL,
  trigger_message_id uuid,
  spec jsonb NOT NULL,
  spec_hash text NOT NULL DEFAULT '',
  status text NOT NULL DEFAULT 'queued'
    CHECK(status IN ('queued','starting','running','completed','failed','cancelled','interrupted')),
  attempt integer NOT NULL DEFAULT 0,
  error_code text,
  error_message text,
  cancel_requested boolean NOT NULL DEFAULT false,
  image_digest text,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  started_at timestamptz,
  finished_at timestamptz,
  updated_at timestamptz NOT NULL DEFAULT now(),
  usage jsonb NOT NULL DEFAULT '{}'::jsonb,
  result jsonb,
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,thread_id,id),
  FOREIGN KEY(tenant_id,thread_id) REFERENCES agent_runtime_threads(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE UNIQUE INDEX agent_runtime_one_active_per_thread
  ON agent_runtime_runs(thread_id) WHERE status IN ('queued','starting','running');
CREATE INDEX agent_runtime_runs_queue ON agent_runtime_runs(status,created_at);

CREATE TABLE agent_runtime_messages (
  id uuid PRIMARY KEY,
  tenant_id uuid NOT NULL,
  thread_id uuid NOT NULL,
  seq bigint NOT NULL,
  run_id uuid,
  role text NOT NULL CHECK(role IN ('user','assistant','tool','notice')),
  content text NOT NULL DEFAULT '',
  status text NOT NULL DEFAULT 'complete' CHECK(status IN ('streaming','complete','failed')),
  tool_calls jsonb NOT NULL DEFAULT '[]'::jsonb,
  tool_call_id text,
  name text,
  client_id text,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,thread_id,seq),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,thread_id) REFERENCES agent_runtime_threads(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX agent_runtime_messages_thread ON agent_runtime_messages(thread_id,seq);
CREATE UNIQUE INDEX agent_runtime_message_client
  ON agent_runtime_messages(thread_id,client_id) WHERE client_id IS NOT NULL;

CREATE TABLE agent_runtime_attempts (
  tenant_id uuid NOT NULL,
  run_id uuid NOT NULL,
  attempt_no integer NOT NULL,
  token_hash text NOT NULL UNIQUE,
  ack_seq bigint NOT NULL DEFAULT 0,
  container_id text,
  node_id text,
  image_digest text,
  state text NOT NULL DEFAULT 'starting',
  lease_expires_at timestamptz,
  heartbeat_at timestamptz,
  started_at timestamptz NOT NULL DEFAULT now(),
  finished_at timestamptz,
  error_code text,
  error_message text,
  PRIMARY KEY(run_id,attempt_no),
  FOREIGN KEY(tenant_id,run_id) REFERENCES agent_runtime_runs(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE agent_runtime_steps (
  tenant_id uuid NOT NULL,
  run_id uuid NOT NULL,
  step_no integer NOT NULL,
  assistant_message_id uuid,
  model_call_id uuid,
  context_manifest jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(run_id,step_no),
  FOREIGN KEY(tenant_id,run_id) REFERENCES agent_runtime_runs(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE agent_runtime_tool_calls (
  tenant_id uuid NOT NULL,
  run_id uuid NOT NULL,
  call_id text NOT NULL,
  step_no integer NOT NULL DEFAULT 0,
  name text NOT NULL,
  arguments jsonb NOT NULL DEFAULT '{}'::jsonb,
  args_hash text NOT NULL DEFAULT '',
  status text NOT NULL DEFAULT 'started'
    CHECK(status IN ('started','completed','failed','uncertain')),
  content text,
  error_code text,
  error_message text,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(run_id,call_id),
  FOREIGN KEY(tenant_id,run_id) REFERENCES agent_runtime_runs(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE agent_runtime_events (
  tenant_id uuid NOT NULL,
  thread_id uuid NOT NULL,
  seq bigint NOT NULL CHECK(seq > 0),
  run_id uuid,
  type text NOT NULL,
  payload jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(thread_id,seq),
  FOREIGN KEY(tenant_id,thread_id) REFERENCES agent_runtime_threads(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX agent_runtime_events_run ON agent_runtime_events(run_id,seq);

CREATE TABLE agent_runtime_model_calls (
  id uuid PRIMARY KEY,
  tenant_id uuid NOT NULL,
  run_id uuid NOT NULL,
  step_no integer NOT NULL,
  client_request_id uuid NOT NULL,
  status text NOT NULL DEFAULT 'running' CHECK(status IN ('running','completed','failed')),
  response jsonb,
  usage jsonb NOT NULL DEFAULT '{}'::jsonb,
  cost numeric(18,6) NOT NULL DEFAULT 0,
  currency text NOT NULL DEFAULT 'CNY',
  error_code text,
  error_message text,
  created_at timestamptz NOT NULL DEFAULT now(),
  finished_at timestamptz,
  UNIQUE(run_id,client_request_id),
  FOREIGN KEY(tenant_id,run_id) REFERENCES agent_runtime_runs(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE agent_runtime_workspace_commits (
  tenant_id uuid NOT NULL,
  run_id uuid NOT NULL,
  commit_id uuid NOT NULL,
  applied boolean NOT NULL,
  request jsonb NOT NULL,
  response jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(run_id,commit_id),
  FOREIGN KEY(tenant_id,run_id) REFERENCES agent_runtime_runs(tenant_id,id) ON DELETE CASCADE
);

-- Token lookup must happen before a tenant is known. The function returns
-- only the routing tuple; the normal RLS-scoped queries do the rest.
CREATE FUNCTION agent_runtime_auth_token(p_hash text)
RETURNS TABLE(tenant_id uuid, run_id uuid, attempt_no integer)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,public AS $$
  SELECT a.tenant_id, a.run_id, a.attempt_no
  FROM agent_runtime_attempts a
  WHERE a.token_hash = p_hash
  LIMIT 1
$$;
REVOKE ALL ON FUNCTION agent_runtime_auth_token(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION agent_runtime_auth_token(text) TO nexora_app;

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['agent_runtime_threads','agent_runtime_runs','agent_runtime_messages',
    'agent_runtime_attempts','agent_runtime_steps','agent_runtime_tool_calls',
    'agent_runtime_events','agent_runtime_model_calls','agent_runtime_workspace_commits'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())', t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON agent_runtime_threads,agent_runtime_runs,
  agent_runtime_messages,agent_runtime_attempts,agent_runtime_steps,
  agent_runtime_tool_calls,agent_runtime_events,agent_runtime_model_calls,
  agent_runtime_workspace_commits TO nexora_app;

-- Per-run usage is also visible to the existing usage/cost summaries.
ALTER TABLE usage_entries ADD COLUMN agent_runtime_run_id uuid;
ALTER TABLE usage_entries ALTER COLUMN agent_run_id DROP NOT NULL;
ALTER TABLE usage_entries ADD CONSTRAINT usage_entries_one_run CHECK (num_nonnulls(agent_run_id, agent_runtime_run_id) = 1);
CREATE INDEX usage_entries_agent_runtime_run ON usage_entries(agent_runtime_run_id);
