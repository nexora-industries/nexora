-- Durable per-thread input inbox. Pending content stays outside the formal
-- message sequence until a queued run starts or the runtime accepts steering
-- at a safe model/tool boundary.
ALTER TABLE agent_runtime_threads
  ADD COLUMN input_seq bigint NOT NULL DEFAULT 0,
  ADD COLUMN input_queue_paused boolean NOT NULL DEFAULT false;

DROP INDEX agent_runtime_one_active_per_thread;
CREATE UNIQUE INDEX agent_runtime_one_executing_per_thread
  ON agent_runtime_runs(thread_id) WHERE status IN ('starting','running');

CREATE TABLE agent_runtime_inputs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  thread_id uuid NOT NULL,
  position bigint NOT NULL,
  mode text NOT NULL CHECK(mode IN ('queue','steer')),
  status text NOT NULL CHECK(status IN ('queued','pending','delivered','cancelled')),
  target_run_id uuid NOT NULL,
  message_id uuid,
  content text NOT NULL,
  client_id text,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  delivered_at timestamptz,
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,thread_id,position),
  UNIQUE(tenant_id,message_id),
  FOREIGN KEY(tenant_id,thread_id) REFERENCES agent_runtime_threads(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,target_run_id) REFERENCES agent_runtime_runs(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,message_id) REFERENCES agent_runtime_messages(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE UNIQUE INDEX agent_runtime_input_client
  ON agent_runtime_inputs(thread_id,client_id) WHERE client_id IS NOT NULL;
CREATE INDEX agent_runtime_inputs_pending
  ON agent_runtime_inputs(target_run_id,status,position);
CREATE INDEX agent_runtime_inputs_thread
  ON agent_runtime_inputs(thread_id,position);

ALTER TABLE agent_runtime_runs ADD COLUMN trigger_input_id uuid;
CREATE UNIQUE INDEX agent_runtime_run_input
  ON agent_runtime_runs(trigger_input_id) WHERE trigger_input_id IS NOT NULL;
ALTER TABLE agent_runtime_runs
  ADD CONSTRAINT agent_runtime_run_input_fk
  FOREIGN KEY(tenant_id,trigger_input_id) REFERENCES agent_runtime_inputs(tenant_id,id);

ALTER TABLE agent_runtime_inputs ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON agent_runtime_inputs
  USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON agent_runtime_inputs TO nexora_app;
