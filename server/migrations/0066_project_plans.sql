-- 运行发起时的输入记录版本必须保持不变，供计划项绑定与旧版本核对。
ALTER TABLE instance_records ADD COLUMN start_revision int;
UPDATE instance_records SET start_revision=record_revision WHERE start_revision IS NULL;

-- 项目流程计划：一份项目总计划、两级排期、交付清单、运行关联与基线历史。
-- 所有表按租户 RLS 隔离，并通过复合外键约束同一项目内的引用。
CREATE TABLE project_plans (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  template_version int NOT NULL,
  revision int NOT NULL DEFAULT 0 CHECK(revision >= 0),
  baseline_revision int,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id, id),
  UNIQUE(tenant_id, project_id),
  FOREIGN KEY(tenant_id, project_id) REFERENCES projects(tenant_id, id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id, created_by) REFERENCES memberships(tenant_id, id)
);

-- 计划项：阶段/业务里程碑、记录计划与流程节点共用独立 ID，重复出现的节点
-- 各自保存日期、负责人、前置项与锁定状态，不按节点名称合并。
CREATE TABLE plan_items (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  parent_id uuid,
  item_type text NOT NULL CHECK(item_type IN ('stage','milestone','record','node')),
  title text NOT NULL,
  description text NOT NULL DEFAULT '',
  batch_ref uuid,
  record_id uuid,
  record_revision int CHECK(record_revision IS NULL OR record_revision > 0),
  confirmed_version text,
  flow_key text,
  range_key text,
  node_key text,
  planned_start date,
  planned_end date,
  expected_end date,
  plan_days int CHECK(plan_days IS NULL OR plan_days > 0),
  owner_membership_id uuid,
  predecessor_ids uuid[] NOT NULL DEFAULT '{}',
  locked boolean NOT NULL DEFAULT false,
  tentative boolean NOT NULL DEFAULT false,
  voucher_ref text NOT NULL DEFAULT '',
  completion_basis text NOT NULL DEFAULT '',
  sort_order int NOT NULL DEFAULT 0,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  removed_at timestamptz,
  removed_by uuid,
  removal_reason text NOT NULL DEFAULT '',
  removed_voucher text NOT NULL DEFAULT '',
  UNIQUE(tenant_id, project_id, id),
  CHECK(parent_id IS NULL OR parent_id <> id),
  CHECK(planned_start IS NULL OR planned_end IS NULL OR planned_end >= planned_start),
  CHECK(expected_end IS NULL OR planned_start IS NULL OR expected_end >= planned_start),
  FOREIGN KEY(tenant_id, project_id) REFERENCES projects(tenant_id, id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id, project_id, parent_id) REFERENCES plan_items(tenant_id, project_id, id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id, project_id, batch_ref) REFERENCES records(tenant_id, project_id, id) ON DELETE SET NULL (batch_ref),
  FOREIGN KEY(tenant_id, project_id, record_id) REFERENCES records(tenant_id, project_id, id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id, owner_membership_id) REFERENCES memberships(tenant_id, id),
  FOREIGN KEY(tenant_id, created_by) REFERENCES memberships(tenant_id, id),
  FOREIGN KEY(tenant_id, removed_by) REFERENCES memberships(tenant_id, id)
);
CREATE INDEX plan_items_tree ON plan_items(tenant_id, project_id, removed_at, parent_id, sort_order, created_at);
CREATE INDEX plan_items_record ON plan_items(tenant_id, project_id, record_id) WHERE record_id IS NOT NULL;
CREATE INDEX plan_items_owner ON plan_items(tenant_id, project_id, owner_membership_id) WHERE owner_membership_id IS NOT NULL;

-- 阶段交付清单：同一阶段同一交付记录仅保留一个有效版本；移出只软删除，
-- 保留纳入/移出凭证、确认版本与关联记录计划。
CREATE TABLE plan_scope_items (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  stage_item_id uuid NOT NULL,
  record_id uuid NOT NULL,
  record_revision int NOT NULL CHECK(record_revision > 0),
  confirmed_version text NOT NULL DEFAULT '',
  required boolean NOT NULL DEFAULT true,
  flow_key text,
  range_key text,
  batch_ref uuid,
  record_item_id uuid,
  included_voucher text NOT NULL DEFAULT '',
  included_by uuid NOT NULL,
  included_at timestamptz NOT NULL DEFAULT now(),
  removed_at timestamptz,
  removed_by uuid,
  removal_reason text NOT NULL DEFAULT '',
  removal_voucher text NOT NULL DEFAULT '',
  UNIQUE(tenant_id, project_id, id),
  FOREIGN KEY(tenant_id, project_id) REFERENCES projects(tenant_id, id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id, project_id, stage_item_id) REFERENCES plan_items(tenant_id, project_id, id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id, project_id, record_id) REFERENCES records(tenant_id, project_id, id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id, project_id, batch_ref) REFERENCES records(tenant_id, project_id, id) ON DELETE SET NULL (batch_ref),
  FOREIGN KEY(tenant_id, project_id, record_item_id) REFERENCES plan_items(tenant_id, project_id, id) ON DELETE SET NULL (record_item_id),
  FOREIGN KEY(tenant_id, included_by) REFERENCES memberships(tenant_id, id),
  FOREIGN KEY(tenant_id, removed_by) REFERENCES memberships(tenant_id, id)
);
CREATE UNIQUE INDEX plan_scope_one_active
  ON plan_scope_items(tenant_id, project_id, stage_item_id, record_id)
  WHERE removed_at IS NULL;
CREATE INDEX plan_scope_stage ON plan_scope_items(tenant_id, project_id, stage_item_id, included_at);
CREATE INDEX plan_scope_record ON plan_scope_items(tenant_id, project_id, record_id);

-- 计划项与流程实例的关联。允许保留历史运行；同一计划项最多一个当前有效实例。
CREATE TABLE plan_run_links (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  item_id uuid NOT NULL,
  instance_id uuid NOT NULL,
  input_revision int CHECK(input_revision IS NULL OR input_revision > 0),
  linked_by uuid NOT NULL,
  linked_at timestamptz NOT NULL DEFAULT now(),
  link_kind text NOT NULL DEFAULT 'manual' CHECK(link_kind IN ('manual','auto')),
  active boolean NOT NULL DEFAULT true,
  replaces_link_id uuid,
  match_note text NOT NULL DEFAULT '',
  UNIQUE(tenant_id, project_id, id),
  UNIQUE(tenant_id, project_id, instance_id),
  FOREIGN KEY(tenant_id, project_id) REFERENCES projects(tenant_id, id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id, project_id, item_id) REFERENCES plan_items(tenant_id, project_id, id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id, project_id, instance_id) REFERENCES flow_instances(tenant_id, project_id, id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id, linked_by) REFERENCES memberships(tenant_id, id)
);
CREATE UNIQUE INDEX plan_run_one_active
  ON plan_run_links(tenant_id, project_id, item_id) WHERE active;
CREATE INDEX plan_run_item ON plan_run_links(tenant_id, project_id, item_id, linked_at DESC);

-- 每次变更或确认基线保存完整快照、差异、原因、操作人、请求标识与幂等结果。
-- 应用角色只允许读取和追加，不允许修改或删除历史版本。
CREATE TABLE plan_revisions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  version int NOT NULL CHECK(version > 0),
  kind text NOT NULL CHECK(kind IN ('change','baseline')),
  snapshot jsonb NOT NULL,
  diff jsonb NOT NULL DEFAULT '{}'::jsonb,
  reason text NOT NULL DEFAULT '',
  actor_membership_id uuid NOT NULL,
  request_id uuid NOT NULL,
  idempotency_key text NOT NULL,
  request_hash text NOT NULL,
  response jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id, project_id, version),
  UNIQUE(tenant_id, project_id, idempotency_key),
  FOREIGN KEY(tenant_id, project_id) REFERENCES projects(tenant_id, id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id, actor_membership_id) REFERENCES memberships(tenant_id, id)
);
CREATE INDEX plan_revisions_project ON plan_revisions(tenant_id, project_id, version DESC);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['project_plans','plan_items','plan_scope_items','plan_run_links','plan_revisions'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())', t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON project_plans,plan_items,plan_scope_items,plan_run_links TO nexora_app;
GRANT SELECT,INSERT ON plan_revisions TO nexora_app;
