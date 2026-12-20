-- Workflow-origin runtime runs freeze the input record revisions they were
-- built from, so a stale model result is rejected before write-back.
ALTER TABLE agent_runtime_runs ADD COLUMN input_versions jsonb NOT NULL DEFAULT '[]'::jsonb;
