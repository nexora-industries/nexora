-- Managed bash command tasks reported by the agent runtime (protocol v1
-- task_started / task_output / task_finished). One row per command, sync or
-- async; `output` retains the right-truncated combined stdout/stderr stream.
-- `cancel_requested` rows are handed to the container via control
-- `cancel_task_ids` on the next event ack / heartbeat.
CREATE TABLE agent_runtime_tasks (
  tenant_id uuid NOT NULL,
  run_id uuid NOT NULL,
  task_id uuid NOT NULL,
  attempt_no integer NOT NULL DEFAULT 0,
  tool_call_id text,
  command text NOT NULL DEFAULT '',
  workdir text NOT NULL DEFAULT '',
  mode text NOT NULL DEFAULT 'sync' CHECK(mode IN ('sync','async')),
  state text NOT NULL DEFAULT 'running'
    CHECK(state IN ('running','succeeded','failed','cancelled','timed_out','interrupted')),
  pid integer,
  exit_code integer,
  duration_ms bigint NOT NULL DEFAULT 0,
  output text NOT NULL DEFAULT '',
  cancel_requested boolean NOT NULL DEFAULT false,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  finished_at timestamptz,
  PRIMARY KEY(run_id,task_id),
  FOREIGN KEY(tenant_id,run_id) REFERENCES agent_runtime_runs(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX agent_runtime_tasks_tenant_run ON agent_runtime_tasks(tenant_id,run_id,created_at);
CREATE INDEX agent_runtime_tasks_pending_cancel
  ON agent_runtime_tasks(run_id,attempt_no) WHERE cancel_requested AND state='running';

GRANT SELECT,INSERT,UPDATE,DELETE ON agent_runtime_tasks TO nexora_app;
