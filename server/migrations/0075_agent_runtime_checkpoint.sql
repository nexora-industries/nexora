-- Durable execution checkpoints for the unified agent runtime.
--
-- Tool call rows record which attempt declared/started the call, so a
-- resumed attempt can tell a current-attempt reservation from a stale one
-- and mark stale side-effecting calls as uncertain instead of replaying.
ALTER TABLE agent_runtime_tool_calls
  ADD COLUMN attempt_no integer NOT NULL DEFAULT 0;

-- Link an authoritative workspace commit to the tool call that produced it.
-- The checkpoint includes this receipt so a resume can confirm an applied
-- patch without submitting the same write again.
ALTER TABLE agent_runtime_workspace_commits
  ADD COLUMN tool_call_id text;

CREATE INDEX agent_runtime_workspace_commits_tool_call
  ON agent_runtime_workspace_commits(run_id, tool_call_id)
  WHERE tool_call_id IS NOT NULL;
