-- 降本增效通知投递：到期复盘、即将逾期/已逾期的关键等待与趋势提醒。
-- 以 dedupe_key 幂等合并同一原因，重复执行 Worker 不重复提醒，读状态保留。
CREATE TABLE cost_notifications (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  project_id uuid NOT NULL,
  kind text NOT NULL CHECK(kind IN ('improvement_due','improvement_overdue','wait_due','wait_overdue','trend_alert')),
  dedupe_key text NOT NULL,
  title text NOT NULL,
  body text NOT NULL DEFAULT '',
  payload jsonb NOT NULL DEFAULT '{}'::jsonb,
  read_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,membership_id,dedupe_key),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX cost_notifications_inbox ON cost_notifications(tenant_id,membership_id,read_at,created_at DESC);
ALTER TABLE cost_notifications ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON cost_notifications USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON cost_notifications TO nexora_app;
