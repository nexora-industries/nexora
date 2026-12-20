-- 降本增效：实际资源利用率采样。规格上限只代表可用容量，不能替代采样。
CREATE TABLE cost_resource_samples (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  resource_kind text NOT NULL
    CHECK(resource_kind IN ('pool','runner','container','agent_run','pipeline_task','deployment')),
  resource_ref text NOT NULL CHECK(char_length(resource_ref) BETWEEN 1 AND 160),
  window_start timestamptz NOT NULL,
  window_end timestamptz NOT NULL,
  cpu_cores numeric(12,3),
  memory_gib numeric(12,3),
  gpu_count numeric(12,3),
  cpu_utilization numeric(6,4) CHECK(cpu_utilization IS NULL OR (cpu_utilization >= 0 AND cpu_utilization <= 1)),
  memory_utilization numeric(6,4) CHECK(memory_utilization IS NULL OR (memory_utilization >= 0 AND memory_utilization <= 1)),
  gpu_utilization numeric(6,4) CHECK(gpu_utilization IS NULL OR (gpu_utilization >= 0 AND gpu_utilization <= 1)),
  source text NOT NULL DEFAULT 'reported',
  note text NOT NULL DEFAULT '',
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,project_id,resource_ref,window_start,window_end),
  CHECK(window_end > window_start),
  CHECK(cpu_cores IS NULL OR cpu_cores >= 0),
  CHECK(memory_gib IS NULL OR memory_gib >= 0),
  CHECK(gpu_count IS NULL OR gpu_count >= 0),
  CHECK(cpu_utilization IS NOT NULL OR memory_utilization IS NOT NULL OR gpu_utilization IS NOT NULL),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX cost_resource_samples_project ON cost_resource_samples(tenant_id,project_id,resource_ref,window_start);
ALTER TABLE cost_resource_samples ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON cost_resource_samples USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON cost_resource_samples TO nexora_app;
