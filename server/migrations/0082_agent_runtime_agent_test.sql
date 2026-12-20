-- Agent definition test-runs execute through the same unified runtime as
-- workspace sessions and workflow agent nodes. Link the historical
-- `agent_runs` row to the one runtime run that produced its output so the
-- existing runs/usage views can read the runtime-recorded tokens and cost.
ALTER TABLE agent_runs ADD COLUMN agent_runtime_run_id uuid;

ALTER TABLE agent_runs
  ADD CONSTRAINT agent_runs_agent_runtime_run_fk
  FOREIGN KEY(tenant_id,agent_runtime_run_id)
  REFERENCES agent_runtime_runs(tenant_id,id) ON DELETE SET NULL;

CREATE UNIQUE INDEX agent_runs_one_runtime_run
  ON agent_runs(agent_runtime_run_id) WHERE agent_runtime_run_id IS NOT NULL;
CREATE INDEX agent_runs_runtime_run ON agent_runs(agent_runtime_run_id);
