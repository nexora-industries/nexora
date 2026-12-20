-- 版本化流水线定义、运行、任务尝试与制品。

CREATE TABLE pipeline_definitions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  name text NOT NULL,
  version int NOT NULL CHECK(version > 0),
  yaml text NOT NULL,
  parsed jsonb NOT NULL,
  enabled boolean NOT NULL DEFAULT true,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,name,version),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX pipeline_definitions_latest ON pipeline_definitions(tenant_id,repository_id,name,version DESC);

CREATE TABLE pipeline_runs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  pipeline_name text NOT NULL,
  definition_id uuid NOT NULL,
  definition_version int NOT NULL,
  run_number int NOT NULL CHECK(run_number > 0),
  trigger_kind text NOT NULL CHECK(trigger_kind IN
    ('push','pull_request','tag','manual','schedule','retry')),
  ref text NOT NULL DEFAULT '',
  branch text NOT NULL DEFAULT '',
  tag text NOT NULL DEFAULT '',
  commit_oid text NOT NULL,
  base_oid text,
  pull_request_id uuid,
  event_key text,
  status text NOT NULL DEFAULT 'queued'
    CHECK(status IN ('queued','in_progress','waiting_approval','success','failure','cancelled')),
  yaml text NOT NULL,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  started_at timestamptz,
  finished_at timestamptz,
  UNIQUE(tenant_id,repository_id,run_number),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,definition_id) REFERENCES pipeline_definitions(tenant_id,id),
  FOREIGN KEY(tenant_id,pull_request_id) REFERENCES pull_requests(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE UNIQUE INDEX pipeline_runs_event ON pipeline_runs(tenant_id,repository_id,event_key)
  WHERE event_key IS NOT NULL;
CREATE INDEX pipeline_runs_repo ON pipeline_runs(tenant_id,repository_id,created_at DESC);

CREATE TABLE pipeline_jobs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  run_id uuid NOT NULL,
  name text NOT NULL,
  needs text[] NOT NULL DEFAULT '{}',
  matrix jsonb NOT NULL DEFAULT '{}'::jsonb,
  image text NOT NULL DEFAULT '',
  commands jsonb NOT NULL DEFAULT '[]'::jsonb,
  timeout_seconds int NOT NULL DEFAULT 300 CHECK(timeout_seconds > 0),
  max_retries int NOT NULL DEFAULT 0 CHECK(max_retries >= 0),
  allow_failure boolean NOT NULL DEFAULT false,
  artifacts jsonb NOT NULL DEFAULT '[]'::jsonb,
  status text NOT NULL DEFAULT 'queued'
    CHECK(status IN ('queued','running','waiting_approval','success','failure','cancelled','skipped')),
  attempt int NOT NULL DEFAULT 0,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  started_at timestamptz,
  finished_at timestamptz,
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,run_id) REFERENCES pipeline_runs(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX pipeline_jobs_run ON pipeline_jobs(tenant_id,run_id,created_at);
CREATE INDEX pipeline_jobs_status ON pipeline_jobs(tenant_id,status);

CREATE TABLE pipeline_job_attempts (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  job_id uuid NOT NULL,
  attempt int NOT NULL CHECK(attempt > 0),
  status text NOT NULL CHECK(status IN ('running','success','failure','cancelled')),
  logs text NOT NULL DEFAULT '',
  result jsonb,
  started_at timestamptz NOT NULL DEFAULT now(),
  finished_at timestamptz,
  UNIQUE(tenant_id,job_id,attempt),
  FOREIGN KEY(tenant_id,job_id) REFERENCES pipeline_jobs(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE pipeline_artifacts (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  run_id uuid NOT NULL,
  job_id uuid NOT NULL,
  name text NOT NULL,
  path text NOT NULL,
  size bigint NOT NULL CHECK(size >= 0),
  sha256 text NOT NULL,
  storage_path text NOT NULL,
  expires_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,run_id) REFERENCES pipeline_runs(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,job_id) REFERENCES pipeline_jobs(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX pipeline_artifacts_run ON pipeline_artifacts(tenant_id,run_id);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['pipeline_definitions','pipeline_runs','pipeline_jobs',
      'pipeline_job_attempts','pipeline_artifacts'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON pipeline_definitions,pipeline_runs,pipeline_jobs,
  pipeline_job_attempts,pipeline_artifacts TO nexora_app;
