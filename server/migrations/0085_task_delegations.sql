-- Human task delegation: an explicitly authorised agent run performs the work
-- and completes the original task through the run-scoped complete_task tool.
CREATE TABLE task_delegations (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  project_id uuid NOT NULL,
  task_id uuid NOT NULL,
  record_id uuid NOT NULL,
  delegated_by uuid NOT NULL,
  agent_id uuid NOT NULL,
  agent_version integer NOT NULL,
  agent_run_id uuid,
  workspace_root_id uuid NOT NULL,
  workspace_snapshot_id text NOT NULL,
  completion_action text NOT NULL CHECK(completion_action IN ('submit','approve')),
  instruction text NOT NULL DEFAULT '',
  input_snapshot jsonb NOT NULL DEFAULT '{}'::jsonb,
  expected_task_version integer NOT NULL,
  expected_record_revision integer NOT NULL,
  status text NOT NULL DEFAULT 'queued'
    CHECK(status IN ('queued','running','waiting_action','succeeded','failed','cancelled')),
  result jsonb NOT NULL DEFAULT '{}'::jsonb,
  error text,
  idempotency_key text,
  request_hash text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  started_at timestamptz,
  finished_at timestamptz,
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(task_id) REFERENCES tasks(id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,delegated_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,agent_id) REFERENCES agents(tenant_id,id),
  FOREIGN KEY(agent_run_id) REFERENCES agent_runs(id) ON DELETE SET NULL,
  FOREIGN KEY(tenant_id,project_id,workspace_root_id)
    REFERENCES workspace_roots(tenant_id,project_id,id)
);
CREATE UNIQUE INDEX task_delegation_one_active
  ON task_delegations(task_id) WHERE status IN ('queued','running','waiting_action');
CREATE UNIQUE INDEX task_delegation_idempotent
  ON task_delegations(tenant_id,delegated_by,task_id,idempotency_key)
  WHERE idempotency_key IS NOT NULL;
CREATE INDEX task_delegations_project ON task_delegations(project_id,created_at DESC);
CREATE INDEX task_delegations_agent_run ON task_delegations(agent_run_id) WHERE agent_run_id IS NOT NULL;

ALTER TABLE task_delegations ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON task_delegations
  USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON task_delegations TO nexora_app;
