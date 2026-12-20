-- 合并请求逐文件已读状态，按当前评审轮次记录。
CREATE TABLE pull_file_views (
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  pull_request_id uuid NOT NULL,
  round_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  path text NOT NULL,
  viewed_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,round_id,membership_id,path),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,pull_request_id) REFERENCES pull_requests(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,round_id) REFERENCES review_rounds(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id)
);

ALTER TABLE pull_file_views ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON pull_file_views
  USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON pull_file_views TO nexora_app;
