-- MCP tool-call audit and uniform invocation metadata.
ALTER TABLE mcp_tool_invocations
  ADD COLUMN request_id uuid,
  ADD COLUMN actor_membership_id uuid,
  ADD COLUMN risk_level text NOT NULL DEFAULT 'read',
  ADD COLUMN duration_ms bigint,
  ADD COLUMN completed_at timestamptz;

UPDATE mcp_tool_invocations i
SET actor_membership_id=t.membership_id
FROM mcp_tokens t
WHERE t.tenant_id=i.tenant_id AND t.id=i.token_id
  AND i.actor_membership_id IS NULL;

ALTER TABLE mcp_tool_invocations
  ADD CONSTRAINT mcp_tool_invocations_actor_fk
  FOREIGN KEY(tenant_id,actor_membership_id)
  REFERENCES memberships(tenant_id,id);

CREATE INDEX mcp_tool_invocations_audit
  ON mcp_tool_invocations(tenant_id,created_at DESC,idempotency_key);
CREATE INDEX mcp_tool_invocations_request
  ON mcp_tool_invocations(tenant_id,request_id)
  WHERE request_id IS NOT NULL;

ALTER TABLE audit_logs DROP CONSTRAINT IF EXISTS audit_logs_result_check;
ALTER TABLE audit_logs
  ADD CONSTRAINT audit_logs_result_check
  CHECK(result IN ('success','denied','failed','uncertain'));
