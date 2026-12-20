-- 仓库改名/迁移后的旧路径保留。

CREATE TABLE repository_path_aliases (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  namespace text NOT NULL,
  path text NOT NULL,
  repository_id uuid NOT NULL,
  expires_at timestamptz NOT NULL,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,namespace,path),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX repository_path_aliases_expiry
  ON repository_path_aliases(tenant_id,expires_at);

DO $$ BEGIN
  ALTER TABLE repository_path_aliases ENABLE ROW LEVEL SECURITY;
  CREATE POLICY tenant ON repository_path_aliases
    USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON repository_path_aliases TO nexora_app;
