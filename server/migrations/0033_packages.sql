-- 包仓库与不可覆盖的包版本。

CREATE TABLE packages (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  kind text NOT NULL,
  name text NOT NULL,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,kind,name),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX packages_repo ON packages(tenant_id,repository_id,kind,name);

CREATE TABLE package_versions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  package_id uuid NOT NULL,
  version text NOT NULL,
  description text NOT NULL DEFAULT '',
  manifest jsonb NOT NULL DEFAULT '{}'::jsonb,
  source_artifact_id uuid NOT NULL,
  source_run_id uuid NOT NULL,
  source_commit_oid text NOT NULL,
  file_name text NOT NULL,
  size bigint NOT NULL CHECK(size >= 0),
  sha256 text NOT NULL,
  storage_path text NOT NULL,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  withdrawn_at timestamptz,
  withdrawn_by uuid,
  deprecated_at timestamptz,
  deprecated_by uuid,
  deprecation_message text NOT NULL DEFAULT '',
  UNIQUE(tenant_id,package_id,version),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,package_id) REFERENCES packages(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,source_artifact_id) REFERENCES pipeline_artifacts(tenant_id,id),
  FOREIGN KEY(tenant_id,source_run_id) REFERENCES pipeline_runs(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,withdrawn_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,deprecated_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX package_versions_package ON package_versions(tenant_id,package_id,created_at DESC);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['packages','package_versions'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON packages,package_versions TO nexora_app;
