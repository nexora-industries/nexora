-- 交付可信度：流程证据快照、代码关联版本与可恢复的执行回执。

CREATE TABLE flow_code_policies (
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  instance_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  target_branch text NOT NULL,
  record_revisions jsonb NOT NULL DEFAULT '{}'::jsonb,
  required_approvals int NOT NULL DEFAULT 1 CHECK(required_approvals > 0),
  required_checks jsonb NOT NULL DEFAULT '[]'::jsonb,
  policy_version int NOT NULL DEFAULT 1 CHECK(policy_version > 0),
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,project_id,instance_id,repository_id),
  FOREIGN KEY(tenant_id,project_id,instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX flow_code_policies_project ON flow_code_policies(tenant_id,project_id,instance_id);
ALTER TABLE flow_code_policies ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON flow_code_policies
  USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON flow_code_policies TO nexora_app;

ALTER TABLE record_code_links ADD COLUMN record_revision int;
UPDATE record_code_links l
  SET record_revision=r.revision
  FROM records r
  WHERE r.tenant_id=l.tenant_id AND r.project_id=l.project_id AND r.id=l.record_id
    AND l.record_revision IS NULL;
ALTER TABLE record_code_links
  ADD CONSTRAINT record_code_links_revision_positive
  CHECK(record_revision IS NULL OR record_revision > 0);

ALTER TABLE deployments DROP CONSTRAINT IF EXISTS deployments_status_check;
ALTER TABLE deployments
  ADD CONSTRAINT deployments_status_check
  CHECK(status IN ('pending_approval','pending_execution','running','uncertain','success','failure','cancelled'));
ALTER TABLE deployments
  ADD COLUMN execution_attempt int NOT NULL DEFAULT 0 CHECK(execution_attempt >= 0),
  ADD COLUMN execution_job_id uuid,
  ADD COLUMN execution_receipt jsonb;
CREATE INDEX deployments_execution_job ON deployments(tenant_id,execution_job_id)
  WHERE execution_job_id IS NOT NULL;

CREATE INDEX ref_operations_recovery ON ref_operations(tenant_id,repository_id,operation,status,created_at)
  WHERE status IN ('pending','uncertain');
