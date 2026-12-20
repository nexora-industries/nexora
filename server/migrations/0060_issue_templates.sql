-- 仓库议题模板：保存标题、正文、类型和标签，创建议题时预填。
CREATE TABLE issue_templates (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  name text NOT NULL,
  kind text NOT NULL CHECK(kind IN ('bug','suggestion','task','other')),
  title text NOT NULL DEFAULT '',
  body text NOT NULL DEFAULT '',
  labels text[] NOT NULL DEFAULT '{}',
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,name),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);

ALTER TABLE issue_templates ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON issue_templates
  USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON issue_templates TO nexora_app;
