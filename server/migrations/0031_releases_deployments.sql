-- 发行版、发行附件、部署环境、环境变量/密钥与部署审批。

CREATE TABLE releases (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  tag_name text NOT NULL,
  name text NOT NULL,
  body text NOT NULL DEFAULT '',
  draft boolean NOT NULL DEFAULT true,
  prerelease boolean NOT NULL DEFAULT false,
  target_commit_oid text NOT NULL,
  previous_tag text,
  changelog text NOT NULL DEFAULT '',
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  published_at timestamptz,
  published_by uuid,
  withdrawn_at timestamptz,
  withdrawn_by uuid,
  UNIQUE(tenant_id,repository_id,tag_name),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,published_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,withdrawn_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX releases_repo ON releases(tenant_id,repository_id,created_at DESC);

CREATE TABLE release_assets (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  release_id uuid NOT NULL,
  name text NOT NULL,
  size bigint NOT NULL CHECK(size >= 0),
  sha256 text NOT NULL,
  storage_path text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,release_id,name),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,release_id) REFERENCES releases(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE deploy_environments (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  name text NOT NULL,
  description text NOT NULL DEFAULT '',
  kind text NOT NULL DEFAULT 'testing'
    CHECK(kind IN ('development','testing','staging','production')),
  required_approvals int NOT NULL DEFAULT 0 CHECK(required_approvals >= 0),
  sequence int NOT NULL DEFAULT 0,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,name),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE environment_approvers (
  tenant_id uuid NOT NULL,
  environment_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,environment_id,membership_id),
  FOREIGN KEY(tenant_id,environment_id) REFERENCES deploy_environments(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE environment_variables (
  tenant_id uuid NOT NULL,
  environment_id uuid NOT NULL,
  key text NOT NULL,
  value text NOT NULL DEFAULT '',
  secret boolean NOT NULL DEFAULT false,
  encrypted_value bytea,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,environment_id,key),
  CHECK((secret AND encrypted_value IS NOT NULL) OR (NOT secret)),
  FOREIGN KEY(tenant_id,environment_id) REFERENCES deploy_environments(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE deployments (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  environment_id uuid NOT NULL,
  release_id uuid,
  artifact_id uuid,
  artifact_digest text NOT NULL,
  commit_oid text NOT NULL,
  tag_name text NOT NULL DEFAULT '',
  config jsonb NOT NULL DEFAULT '{}'::jsonb,
  status text NOT NULL DEFAULT 'pending_approval'
    CHECK(status IN ('pending_approval','success','failure','cancelled')),
  sequence int NOT NULL CHECK(sequence > 0),
  requested_by uuid NOT NULL,
  rollback_of uuid,
  created_at timestamptz NOT NULL DEFAULT now(),
  approved_at timestamptz,
  finished_at timestamptz,
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,sequence),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,environment_id) REFERENCES deploy_environments(tenant_id,id),
  FOREIGN KEY(tenant_id,release_id) REFERENCES releases(tenant_id,id),
  FOREIGN KEY(tenant_id,artifact_id) REFERENCES pipeline_artifacts(tenant_id,id),
  FOREIGN KEY(tenant_id,requested_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,rollback_of) REFERENCES deployments(tenant_id,id)
);
CREATE INDEX deployments_repo ON deployments(tenant_id,repository_id,created_at DESC);
CREATE INDEX deployments_environment ON deployments(tenant_id,environment_id,sequence DESC);

CREATE TABLE deployment_approvals (
  tenant_id uuid NOT NULL,
  deployment_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  approved_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,deployment_id,membership_id),
  FOREIGN KEY(tenant_id,deployment_id) REFERENCES deployments(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id)
);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['releases','release_assets','deploy_environments',
      'environment_approvers','environment_variables','deployments','deployment_approvals'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON releases,release_assets,deploy_environments,
  environment_approvers,environment_variables,deployments,deployment_approvals TO nexora_app;
