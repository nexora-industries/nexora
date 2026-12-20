-- 管理员配置的仓库模板目录。模板引用源仓库与指定引用，不复制历史或凭据。
CREATE TABLE repository_templates (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  name text NOT NULL,
  description text NOT NULL DEFAULT '',
  source_repository_id uuid NOT NULL,
  source_ref text NOT NULL DEFAULT '',
  active boolean NOT NULL DEFAULT true,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,name),
  FOREIGN KEY(tenant_id,source_repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX repository_templates_tenant ON repository_templates(tenant_id,name);
DO $$ BEGIN
  ALTER TABLE repository_templates ENABLE ROW LEVEL SECURITY;
  CREATE POLICY tenant ON repository_templates
    USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
END $$;
GRANT SELECT,INSERT,UPDATE,DELETE ON repository_templates TO nexora_app;
