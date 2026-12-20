-- 仓库导入任务与迁移核对记录。

CREATE TABLE repository_imports (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  source_url text NOT NULL,
  source_token_encrypted bytea,
  status text NOT NULL DEFAULT 'queued'
    CHECK(status IN ('queued','running','completed','failed')),
  progress jsonb NOT NULL DEFAULT '{}'::jsonb,
  error text NOT NULL DEFAULT '',
  attempts int NOT NULL DEFAULT 0,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  started_at timestamptz,
  finished_at timestamptz,
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX repository_imports_repo ON repository_imports(tenant_id,repository_id,created_at DESC);
CREATE INDEX repository_imports_pending ON repository_imports(tenant_id,status,created_at) WHERE status='queued';

DO $$ BEGIN
  ALTER TABLE repository_imports ENABLE ROW LEVEL SECURITY;
  CREATE POLICY tenant ON repository_imports
    USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON repository_imports TO nexora_app;
