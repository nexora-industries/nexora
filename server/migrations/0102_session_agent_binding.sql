-- 会话固定智能体授权修订（docs/16 第 4.3、5.1 节）：
-- 一个 workspace session 在创建时固定 binding + 修订；后续消息沿用该修订。
ALTER TABLE agent_workspace_sessions
  ADD COLUMN binding_id uuid,
  ADD COLUMN binding_revision integer,
  ADD CONSTRAINT agent_workspace_sessions_binding_fk
    FOREIGN KEY(tenant_id,binding_id) REFERENCES agent_bindings(tenant_id,id),
  ADD CONSTRAINT agent_workspace_sessions_binding_revision_fk
    FOREIGN KEY(tenant_id,binding_id,binding_revision)
    REFERENCES agent_binding_revisions(tenant_id,binding_id,revision);
CREATE INDEX agent_workspace_sessions_binding
  ON agent_workspace_sessions(binding_id) WHERE binding_id IS NOT NULL;
