-- 降本增效持续验证：事先选定的非零趋势基线与可调阈值。
CREATE TABLE cost_trend_baselines (
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  metric text NOT NULL CHECK(metric IN ('unit_cost','wait_median')),
  node_key text NOT NULL DEFAULT '',
  currency text NOT NULL CHECK(char_length(currency)=3),
  baseline numeric(24,6) NOT NULL CHECK(baseline > 0),
  threshold_pct numeric(8,2) NOT NULL DEFAULT 20 CHECK(threshold_pct > 0 AND threshold_pct <= 1000),
  min_samples int NOT NULL DEFAULT 10 CHECK(min_samples >= 2 AND min_samples <= 10000),
  created_by uuid NOT NULL,
  updated_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,project_id,metric,node_key,currency),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,updated_by) REFERENCES memberships(tenant_id,id)
);
ALTER TABLE cost_trend_baselines ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON cost_trend_baselines USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON cost_trend_baselines TO nexora_app;
