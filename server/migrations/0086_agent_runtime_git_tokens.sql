-- Run-scoped Git HTTP credentials. Runtime credentials share the existing
-- Basic-token authentication path, but are hidden from user token management
-- and may only update the work refs frozen into the Run.
ALTER TABLE repository_tokens
  ADD COLUMN kind text NOT NULL DEFAULT 'user' CHECK (kind IN ('user','runtime')),
  ADD COLUMN run_id uuid,
  ADD COLUMN attempt_no integer,
  ADD COLUMN repository_grants jsonb NOT NULL DEFAULT '[]'::jsonb;

CREATE INDEX repository_tokens_runtime_run
  ON repository_tokens(run_id, attempt_no)
  WHERE kind = 'runtime';

ALTER TABLE repository_tokens
  ADD CONSTRAINT repository_tokens_runtime_run_fk FOREIGN KEY (tenant_id, run_id)
  REFERENCES agent_runtime_runs(tenant_id, id) ON DELETE CASCADE;
