-- Manual flow execution: instances, node runs, tasks and task actions.
CREATE TABLE flow_instances (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  flow_key text NOT NULL,
  flow_name text NOT NULL,
  definition jsonb NOT NULL,
  inputs jsonb NOT NULL DEFAULT '{}',
  status text NOT NULL DEFAULT 'running' CHECK(status IN ('running','completed','cancelled')),
  current_node text,
  current_round int NOT NULL DEFAULT 1,
  started_by uuid NOT NULL,
  trigger_key text,
  trigger_type text NOT NULL DEFAULT 'manual',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  completed_at timestamptz,
  UNIQUE(tenant_id,project_id,id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,started_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX flow_instances_project ON flow_instances(tenant_id,project_id,status,updated_at DESC);

CREATE TABLE instance_records (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  instance_id uuid NOT NULL,
  record_id uuid NOT NULL,
  record_revision int NOT NULL DEFAULT 1,
  kind text NOT NULL CHECK(kind IN ('input','output')),
  node_key text,
  round int NOT NULL DEFAULT 1,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,project_id,instance_id,record_id),
  FOREIGN KEY(tenant_id,project_id,instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE
);
CREATE INDEX instance_records_record ON instance_records(tenant_id,record_id);

CREATE TABLE node_runs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  instance_id uuid NOT NULL,
  node_key text NOT NULL,
  node_name text NOT NULL,
  round int NOT NULL,
  status text NOT NULL DEFAULT 'active' CHECK(status IN ('active','completed','returned','cancelled')),
  created_at timestamptz NOT NULL DEFAULT now(),
  completed_at timestamptz,
  FOREIGN KEY(tenant_id,project_id,instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX one_active_node_run ON node_runs(instance_id) WHERE status='active';

CREATE TABLE tasks (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  instance_id uuid NOT NULL,
  node_run_id uuid NOT NULL,
  node_key text NOT NULL,
  node_name text NOT NULL,
  mode text NOT NULL CHECK(mode IN ('direct','claim','countersign')),
  role text,
  assignee_membership_id uuid,
  status text NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','claimed','completed','cancelled')),
  version int NOT NULL DEFAULT 1,
  due_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  completed_at timestamptz,
  completed_by uuid,
  action text,
  FOREIGN KEY(tenant_id,project_id,instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(node_run_id) REFERENCES node_runs(id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,assignee_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,completed_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX tasks_inbox ON tasks(tenant_id,status,assignee_membership_id);
CREATE INDEX tasks_instance ON tasks(instance_id,node_run_id);
CREATE INDEX tasks_record ON tasks(project_id,node_key);

CREATE TABLE task_actions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  instance_id uuid NOT NULL,
  task_id uuid NOT NULL,
  actor_membership_id uuid NOT NULL,
  action text NOT NULL,
  target_node_key text,
  reason text,
  idempotency_key text,
  request_hash text,
  response jsonb,
  created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
  FOREIGN KEY(tenant_id,project_id,instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(task_id) REFERENCES tasks(id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,actor_membership_id) REFERENCES memberships(tenant_id,id)
);
CREATE UNIQUE INDEX task_action_idempotent ON task_actions(tenant_id,actor_membership_id,task_id,idempotency_key)
  WHERE idempotency_key IS NOT NULL;
CREATE INDEX task_actions_task ON task_actions(task_id,created_at DESC);
CREATE INDEX task_actions_actor ON task_actions(tenant_id,actor_membership_id,created_at DESC);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['flow_instances','instance_records','node_runs','tasks','task_actions'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON flow_instances,instance_records,node_runs,tasks,task_actions TO nexora_app;
