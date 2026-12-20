-- 安全告警与扫描记录：敏感信息、依赖和代码扫描。

CREATE TABLE security_alerts (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  kind text NOT NULL CHECK(kind IN ('secret','dependency','code')),
  severity text NOT NULL CHECK(severity IN ('low','medium','high','critical')),
  title text NOT NULL,
  description text NOT NULL DEFAULT '',
  rule_id text NOT NULL DEFAULT '',
  path text NOT NULL DEFAULT '',
  line int CHECK(line IS NULL OR line > 0),
  commit_oid text NOT NULL DEFAULT '',
  fingerprint text NOT NULL,
  state text NOT NULL DEFAULT 'open'
    CHECK(state IN ('open','resolved','dismissed')),
  assignee_membership_id uuid,
  linked_pull_request_id uuid,
  source text NOT NULL DEFAULT 'manual',
  first_seen_at timestamptz NOT NULL DEFAULT now(),
  last_seen_at timestamptz NOT NULL DEFAULT now(),
  resolved_at timestamptz,
  resolved_by uuid,
  waiver_reason text NOT NULL DEFAULT '',
  waiver_expires_at timestamptz,
  waived_by uuid,
  created_by uuid,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,kind,fingerprint),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,assignee_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,linked_pull_request_id) REFERENCES pull_requests(tenant_id,id) ON DELETE SET NULL (linked_pull_request_id),
  FOREIGN KEY(tenant_id,resolved_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,waived_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX security_alerts_repo ON security_alerts(tenant_id,repository_id,state,severity);

CREATE TABLE security_scan_runs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  kind text NOT NULL CHECK(kind IN ('secret','dependency','code')),
  commit_oid text NOT NULL DEFAULT '',
  status text NOT NULL CHECK(status IN ('completed','failed')),
  findings_count int NOT NULL DEFAULT 0,
  new_alerts int NOT NULL DEFAULT 0,
  summary jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_by uuid,
  created_at timestamptz NOT NULL DEFAULT now(),
  finished_at timestamptz,
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX security_scan_runs_repo ON security_scan_runs(tenant_id,repository_id,created_at DESC);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['security_alerts','security_scan_runs'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON security_alerts,security_scan_runs TO nexora_app;
