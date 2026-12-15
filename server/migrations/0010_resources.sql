CREATE TABLE resource_pools (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  name text NOT NULL,
  description text NOT NULL DEFAULT '',
  kind text NOT NULL CHECK(kind IN ('docker','kubernetes','vm')),
  endpoint text NOT NULL DEFAULT '',
  credential_ref text NOT NULL DEFAULT '',
  quota_cpu numeric(12,2) NOT NULL DEFAULT 0 CHECK(quota_cpu >= 0),
  quota_memory_mb int NOT NULL DEFAULT 0 CHECK(quota_memory_mb >= 0),
  quota_disk_mb int NOT NULL DEFAULT 0 CHECK(quota_disk_mb >= 0),
  max_concurrent int NOT NULL DEFAULT 1 CHECK(max_concurrent > 0),
  active boolean NOT NULL DEFAULT true,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,name),
  UNIQUE(tenant_id,id)
);

CREATE TABLE runners (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  pool_id uuid NOT NULL,
  name text NOT NULL,
  status text NOT NULL DEFAULT 'offline' CHECK(status IN ('online','offline','busy')),
  labels jsonb NOT NULL DEFAULT '{}'::jsonb,
  capacity_cpu numeric(12,2) NOT NULL DEFAULT 0 CHECK(capacity_cpu >= 0),
  capacity_memory_mb int NOT NULL DEFAULT 0 CHECK(capacity_memory_mb >= 0),
  last_heartbeat_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,pool_id,name),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,pool_id) REFERENCES resource_pools(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE jobs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid,
  pool_id uuid NOT NULL,
  runner_id uuid,
  kind text NOT NULL,
  status text NOT NULL DEFAULT 'queued'
    CHECK(status IN ('queued','leased','running','completed','failed','cancelled','uncertain')),
  payload jsonb NOT NULL DEFAULT '{}'::jsonb,
  result jsonb,
  attempts int NOT NULL DEFAULT 0,
  max_attempts int NOT NULL DEFAULT 3 CHECK(max_attempts > 0),
  lease_token uuid,
  lease_expires_at timestamptz,
  receipt_key text,
  error text,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  started_at timestamptz,
  completed_at timestamptz,
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,pool_id) REFERENCES resource_pools(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,runner_id) REFERENCES runners(tenant_id,id) ON DELETE SET NULL,
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE SET NULL
);

CREATE UNIQUE INDEX job_receipt ON jobs(tenant_id,receipt_key) WHERE receipt_key IS NOT NULL;

CREATE TABLE job_logs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  job_id uuid NOT NULL,
  level text NOT NULL DEFAULT 'info' CHECK(level IN ('info','warn','error')),
  message text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY(tenant_id,job_id) REFERENCES jobs(tenant_id,id) ON DELETE CASCADE
);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['resource_pools','runners','jobs','job_logs'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON resource_pools,runners,jobs,job_logs TO nexora_app;
