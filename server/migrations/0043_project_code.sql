-- 项目与仓库关联、记录与代码对象关联。

CREATE TABLE project_repositories (
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  is_default boolean NOT NULL DEFAULT false,
  target_branch text NOT NULL,
  require_hosted_evidence boolean NOT NULL DEFAULT false,
  status text NOT NULL DEFAULT 'pending_project'
    CHECK(status IN ('pending_project','pending_repository','active')),
  project_confirmed_by uuid,
  repo_confirmed_by uuid,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,project_id,repository_id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_confirmed_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,repo_confirmed_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX project_repositories_repo ON project_repositories(tenant_id,repository_id,status);

CREATE TABLE record_code_links (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  record_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  kind text NOT NULL CHECK(kind IN
    ('branch','commit','pull_request','issue','build','deployment')),
  reference text NOT NULL,
  oid text NOT NULL DEFAULT '',
  title text NOT NULL DEFAULT '',
  metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,project_id,record_id,repository_id,kind,reference),
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX record_code_links_record ON record_code_links(tenant_id,project_id,record_id,created_at DESC);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['project_repositories','record_code_links'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON project_repositories,record_code_links TO nexora_app;
