-- Wait edges pause a branch until a follow-up person or owner releases it.
CREATE TABLE flow_waits (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  instance_id uuid NOT NULL,
  from_node_key text NOT NULL,
  target_node_key text NOT NULL,
  kind text NOT NULL DEFAULT 'external' CHECK(kind IN ('person','credential','external','subtask')),
  description text NOT NULL DEFAULT '',
  follower_membership_id uuid,
  due_at timestamptz,
  status text NOT NULL DEFAULT 'waiting' CHECK(status IN ('waiting','released','cancelled')),
  created_by uuid NOT NULL,
  released_by uuid,
  released_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY(tenant_id,project_id,instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,follower_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,released_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX flow_waits_instance ON flow_waits(instance_id,status);
CREATE INDEX flow_waits_due ON flow_waits(tenant_id,status,due_at);

ALTER TABLE flow_waits ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON flow_waits USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON flow_waits TO nexora_app;
