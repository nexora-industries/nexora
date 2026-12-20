-- Run-scoped MCP credentials for the unified agent runtime.
--
-- The manager mints one short-lived bearer token per Run attempt and passes
-- it to the container environment when the attempt is started. The runtime
-- uses it as an MCP client against the manager's own /mcp endpoint. These
-- internal tokens share the mcp_tokens authentication lookup but are hidden
-- from the user-facing MCP token management APIs (kind = 'runtime').
ALTER TABLE mcp_tokens
  ADD COLUMN kind text NOT NULL DEFAULT 'user' CHECK (kind IN ('user','runtime')),
  ADD COLUMN run_id uuid,
  ADD COLUMN attempt_no integer;

CREATE INDEX mcp_tokens_runtime_run
  ON mcp_tokens(run_id, attempt_no)
  WHERE kind = 'runtime';

ALTER TABLE mcp_tokens
  ADD CONSTRAINT mcp_tokens_runtime_run_fk FOREIGN KEY (tenant_id, run_id)
  REFERENCES agent_runtime_runs(tenant_id, id) ON DELETE CASCADE;
