-- 智能体统一改造（docs/16）第 6、7 节：全系统唯一运行主表。
--
-- 以全新数据模型为准：旧业务运行表 agent_runs 与 runtime 运行表
-- agent_runtime_runs 合并为一张 agent_runs；线程、尝试、模型调用、工具回执
-- 统一为 agent_threads / agent_attempts / model_calls / tool_receipts。
-- 旧业务运行记录不迁移（设计明确不安排旧数据转换），先解除引用再删除。

-- ---- 解除旧业务运行表的外部引用 -----------------------------------------
ALTER TABLE usage_entries DROP CONSTRAINT usage_entries_one_run;
-- 先解除指向旧业务运行表的外键，再把 runtime 运行标识写入同一列；
-- 否则 UPDATE 会在旧 agent_runs 中查找 runtime ID 并直接失败。
ALTER TABLE usage_entries DROP CONSTRAINT usage_entries_agent_run_id_fkey;
UPDATE usage_entries
  SET agent_run_id=agent_runtime_run_id
  WHERE agent_run_id IS NULL AND agent_runtime_run_id IS NOT NULL;
DELETE FROM usage_entries
  WHERE agent_run_id IS NULL
     OR NOT EXISTS(SELECT 1 FROM agent_runtime_runs r WHERE r.id=usage_entries.agent_run_id);
ALTER TABLE usage_entries DROP COLUMN agent_runtime_run_id;

ALTER TABLE task_delegations DROP CONSTRAINT task_delegations_agent_run_id_fkey;
UPDATE task_delegations SET agent_run_id=NULL
  WHERE agent_run_id IS NOT NULL
    AND NOT EXISTS(SELECT 1 FROM agent_runtime_runs r WHERE r.id=task_delegations.agent_run_id);

DROP TABLE agent_runs;

-- ---- 统一表名 ------------------------------------------------------------
ALTER TABLE agent_runtime_threads RENAME TO agent_threads;
ALTER TABLE agent_runtime_runs RENAME TO agent_runs;
ALTER TABLE agent_runtime_attempts RENAME TO agent_attempts;
ALTER TABLE agent_runtime_model_calls RENAME TO model_calls;
ALTER TABLE agent_runtime_tool_calls RENAME TO tool_receipts;

-- No longer two run masters: point delegations and usage at the one table.
ALTER TABLE usage_entries
  ADD CONSTRAINT usage_entries_agent_run_fk
  FOREIGN KEY(agent_run_id) REFERENCES agent_runs(id) ON DELETE CASCADE;
ALTER TABLE task_delegations
  ADD CONSTRAINT task_delegations_agent_run_fk
  FOREIGN KEY(agent_run_id) REFERENCES agent_runs(id) ON DELETE SET NULL;

-- 读取 token 的无租户路由函数按表名解析，重命名后必须重建。
CREATE OR REPLACE FUNCTION agent_runtime_auth_token(p_hash text)
RETURNS TABLE(tenant_id uuid, run_id uuid, attempt_no integer)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,public AS $$
  SELECT a.tenant_id, a.run_id, a.attempt_no
  FROM agent_attempts a
  WHERE a.token_hash = p_hash
  LIMIT 1
$$;

-- ---- 运行主表补全身份、版本、授权与业务来源 -------------------------------
ALTER TABLE agent_runs
  ADD COLUMN scenario text NOT NULL DEFAULT 'chat',
  ADD COLUMN requested_by uuid,
  ADD COLUMN binding_id uuid,
  ADD COLUMN binding_revision integer,
  ADD COLUMN agent_id uuid,
  ADD COLUMN agent_version integer,
  ADD COLUMN project_id uuid,
  ADD COLUMN effective_scope jsonb NOT NULL DEFAULT '{}'::jsonb;
UPDATE agent_runs SET requested_by=created_by WHERE requested_by IS NULL;
ALTER TABLE agent_runs
  ADD CONSTRAINT agent_runs_requested_by_fk
    FOREIGN KEY(tenant_id,requested_by) REFERENCES memberships(tenant_id,id),
  ADD CONSTRAINT agent_runs_binding_fk
    FOREIGN KEY(tenant_id,binding_id) REFERENCES agent_bindings(tenant_id,id),
  ADD CONSTRAINT agent_runs_binding_revision_fk
    FOREIGN KEY(tenant_id,binding_id,binding_revision)
    REFERENCES agent_binding_revisions(tenant_id,binding_id,revision),
  ADD CONSTRAINT agent_runs_agent_fk
    FOREIGN KEY(tenant_id,agent_id) REFERENCES agents(tenant_id,id),
  ADD CONSTRAINT agent_runs_agent_version_fk
    FOREIGN KEY(tenant_id,agent_id,agent_version)
    REFERENCES agent_versions(tenant_id,agent_id,version),
  ADD CONSTRAINT agent_runs_project_fk
    FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE SET NULL;
CREATE INDEX agent_runs_agent ON agent_runs(tenant_id,agent_id,created_at DESC);
CREATE INDEX agent_runs_project ON agent_runs(tenant_id,project_id,created_at DESC);
CREATE INDEX agent_runs_scenario ON agent_runs(tenant_id,scenario);
CREATE INDEX agent_runs_binding ON agent_runs(tenant_id,binding_id)
  WHERE binding_id IS NOT NULL;

-- ---- 线程固定授权修订 ----------------------------------------------------
ALTER TABLE agent_threads
  ADD COLUMN binding_id uuid,
  ADD COLUMN binding_revision integer,
  ADD COLUMN kind text NOT NULL DEFAULT 'chat',
  ADD COLUMN visibility text NOT NULL DEFAULT 'private',
  ADD CONSTRAINT agent_threads_binding_fk
    FOREIGN KEY(tenant_id,binding_id) REFERENCES agent_bindings(tenant_id,id),
  ADD CONSTRAINT agent_threads_binding_revision_fk
    FOREIGN KEY(tenant_id,binding_id,binding_revision)
    REFERENCES agent_binding_revisions(tenant_id,binding_id,revision);

-- ---- 模型调用可与业务单次推理共用（后续迁移扩展 source 列） ----------------
-- model_calls 与 tool_receipts 的身份与 Run 外键随表重命名自动保留。

-- ---- 既有使用授权别名 ----------------------------------------------------
CREATE INDEX IF NOT EXISTS agent_attempts_run ON agent_attempts(run_id,attempt_no DESC);
CREATE INDEX IF NOT EXISTS model_calls_run ON model_calls(run_id,created_at);
CREATE INDEX IF NOT EXISTS tool_receipts_run ON tool_receipts(run_id,created_at);
