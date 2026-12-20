-- A template version has one main graph; instances may run a named local range.
ALTER TABLE flow_instances
  ADD COLUMN range_key text NOT NULL DEFAULT 'full',
  ADD COLUMN range_name text,
  ADD COLUMN exit_reached boolean NOT NULL DEFAULT false,
  ADD COLUMN blocked_reason text;

ALTER TABLE flow_instances DROP CONSTRAINT IF EXISTS flow_instances_status_check;
ALTER TABLE flow_instances
  ADD CONSTRAINT flow_instances_status_check
  CHECK(status IN ('running','completed','cancelled','blocked'));
CREATE INDEX flow_instances_range ON flow_instances(tenant_id,project_id,flow_key,range_key,status);
