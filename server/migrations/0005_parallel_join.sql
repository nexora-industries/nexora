-- Parallel branches and joins need more than one active node run per instance,
-- plus superseded runs after branch rework.
DROP INDEX IF EXISTS one_active_node_run;
ALTER TABLE node_runs DROP CONSTRAINT IF EXISTS node_runs_status_check;
ALTER TABLE node_runs ADD CONSTRAINT node_runs_status_check
  CHECK(status IN ('active','completed','returned','cancelled','superseded'));
CREATE UNIQUE INDEX IF NOT EXISTS node_run_wave
  ON node_runs(instance_id,node_key,round) WHERE status IN ('active','completed','returned','superseded');
