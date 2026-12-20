-- Warm Docker containers for the unified agent runtime. A finished container
-- stays alive (idle) for a short lease, is reset and reused by later Runs, and
-- is removed when its idle lease expires or the tenant pool exceeds its cap.
CREATE TABLE agent_runtime_warm_containers (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  container_id text NOT NULL,
  container_name text NOT NULL,
  slot text NOT NULL,
  workspace_path text NOT NULL,
  state text NOT NULL DEFAULT 'assigned' CHECK (state IN ('assigned','idle')),
  image_digest text,
  created_at timestamptz NOT NULL DEFAULT now(),
  assigned_at timestamptz,
  last_used_at timestamptz,
  reusable_at timestamptz NOT NULL DEFAULT now(),
  idle_expires_at timestamptz,
  UNIQUE (tenant_id, container_id)
);

CREATE INDEX agent_runtime_warm_containers_idle
  ON agent_runtime_warm_containers(tenant_id,state,idle_expires_at);

ALTER TABLE agent_runtime_warm_containers ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON agent_runtime_warm_containers
  USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON agent_runtime_warm_containers TO nexora_app;
