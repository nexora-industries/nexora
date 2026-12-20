-- 仓库回收站保留期与保留要求。

ALTER TABLE repositories ADD COLUMN deleted_by uuid;
ALTER TABLE repositories ADD COLUMN purge_after timestamptz;
UPDATE repositories SET purge_after=deleted_at+interval '30 days'
  WHERE deleted_at IS NOT NULL AND purge_after IS NULL;

CREATE TABLE repository_retention_holds (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  kind text NOT NULL CHECK(kind IN ('signoff','audit','retention')),
  reference text NOT NULL DEFAULT '',
  reason text NOT NULL DEFAULT '',
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  released_by uuid,
  released_at timestamptz,
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,released_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX repository_retention_holds_active
  ON repository_retention_holds(tenant_id,repository_id) WHERE released_at IS NULL;

DO $$ BEGIN
  ALTER TABLE repository_retention_holds ENABLE ROW LEVEL SECURITY;
  CREATE POLICY tenant ON repository_retention_holds
    USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON repository_retention_holds TO nexora_app;
