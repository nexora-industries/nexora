-- 仓库议题转为项目记录或关联已有记录。

CREATE TABLE issue_record_links (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  issue_id uuid NOT NULL,
  project_id uuid NOT NULL,
  record_id uuid NOT NULL,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,issue_id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,issue_id) REFERENCES issues(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX issue_record_links_record
  ON issue_record_links(tenant_id,project_id,record_id);

DO $$ BEGIN
  ALTER TABLE issue_record_links ENABLE ROW LEVEL SECURITY;
  CREATE POLICY tenant ON issue_record_links
    USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON issue_record_links TO nexora_app;
