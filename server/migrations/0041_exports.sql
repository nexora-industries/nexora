-- 仓库导出任务与归档文件。

CREATE TABLE repository_exports (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  status text NOT NULL DEFAULT 'queued'
    CHECK(status IN ('queued','running','completed','failed')),
  include jsonb NOT NULL DEFAULT '{}'::jsonb,
  archive_path text NOT NULL DEFAULT '',
  size bigint NOT NULL DEFAULT 0,
  sha256 text NOT NULL DEFAULT '',
  error text NOT NULL DEFAULT '',
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  started_at timestamptz,
  finished_at timestamptz,
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX repository_exports_repo ON repository_exports(tenant_id,repository_id,created_at DESC);
CREATE INDEX repository_exports_pending ON repository_exports(tenant_id,status,created_at) WHERE status='queued';

DO $$ BEGIN
  ALTER TABLE repository_exports ENABLE ROW LEVEL SECURITY;
  CREATE POLICY tenant ON repository_exports
    USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON repository_exports TO nexora_app;
