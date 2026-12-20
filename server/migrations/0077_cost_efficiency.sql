-- 降本增效：可追溯的成本口径、交付成本、流程时间线、建议与复盘。
-- 金额保存为 numeric 定点数；每张业务表都通过 tenant_id + RLS 隔离。
INSERT INTO menus(key,parent,name,path,position)
SELECT 'cost',NULL,'降本增效','/costs',COALESCE(max(position),0)+1 FROM menus
ON CONFLICT(key) DO NOTHING;
INSERT INTO menus(key,parent,name,path,position)
SELECT 'cost.manage','cost','维护费率、分摊与账单','/costs/settings',COALESCE(max(position),0)+1 FROM menus
ON CONFLICT(key) DO NOTHING;
INSERT INTO menus(key,parent,name,path,position)
SELECT 'cost.export','cost','导出成本明细',NULL,COALESCE(max(position),0)+1 FROM menus
ON CONFLICT(key) DO NOTHING;
INSERT INTO role_grants(tenant_id,role_id,permission)
SELECT tenant_id,role_id,'cost' FROM role_grants WHERE permission='admin'
ON CONFLICT DO NOTHING;
INSERT INTO role_grants(tenant_id,role_id,permission)
SELECT tenant_id,role_id,'cost.manage' FROM role_grants WHERE permission='admin'
ON CONFLICT DO NOTHING;
INSERT INTO role_grants(tenant_id,role_id,permission)
SELECT tenant_id,role_id,'cost.export' FROM role_grants WHERE permission='admin'
ON CONFLICT DO NOTHING;

CREATE TABLE cost_project_settings (
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  delivery_unit text NOT NULL DEFAULT '需求',
  completion_flow_key text,
  completion_range_key text,
  completion_scope text NOT NULL DEFAULT 'effective_instance',
  currency text NOT NULL DEFAULT 'CNY' CHECK(char_length(currency)=3),
  work_calendar text NOT NULL DEFAULT 'Asia/Shanghai',
  hours_source text NOT NULL DEFAULT 'reported' CHECK(hours_source IN ('reported','confirmed')),
  revision int NOT NULL DEFAULT 1 CHECK(revision > 0),
  updated_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,project_id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,updated_by) REFERENCES memberships(tenant_id,id)
);

-- 人工角色、资源规格和模型计费项都使用独立、带生效区间的版本化价格。
CREATE TABLE cost_rates (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  kind text NOT NULL CHECK(kind IN ('labor','resource','model_input','model_cached_input','model_output','storage','network')),
  rate_key text NOT NULL CHECK(char_length(rate_key) BETWEEN 1 AND 160),
  name text NOT NULL,
  unit text NOT NULL,
  currency text NOT NULL CHECK(char_length(currency)=3),
  price numeric(24,6) NOT NULL CHECK(price >= 0),
  effective_from timestamptz NOT NULL,
  effective_to timestamptz,
  version int NOT NULL CHECK(version > 0),
  note text NOT NULL DEFAULT '',
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,kind,rate_key,currency,version),
  CHECK(effective_to IS NULL OR effective_to > effective_from),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX cost_rates_lookup ON cost_rates(tenant_id,kind,rate_key,currency,effective_from DESC);

CREATE TABLE cost_batches (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  name text NOT NULL CHECK(char_length(name) BETWEEN 1 AND 120),
  description text NOT NULL DEFAULT '',
  stage_item_id uuid,
  group_key text NOT NULL DEFAULT 'all',
  started_at timestamptz NOT NULL,
  completed_at timestamptz,
  status text NOT NULL DEFAULT 'open' CHECK(status IN ('open','closed')),
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,project_id,id),
  CHECK(completed_at IS NULL OR completed_at >= started_at),
  CHECK(status='open' OR completed_at IS NOT NULL),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,stage_item_id) REFERENCES plan_items(tenant_id,project_id,id) ON DELETE SET NULL (stage_item_id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX cost_batches_project ON cost_batches(tenant_id,project_id,started_at DESC);

CREATE TABLE cost_delivery_units (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  batch_id uuid NOT NULL,
  record_id uuid,
  instance_id uuid,
  confirmed_version text NOT NULL DEFAULT '',
  record_revision int CHECK(record_revision IS NULL OR record_revision > 0),
  completion_scope text NOT NULL DEFAULT '',
  group_key text NOT NULL DEFAULT 'all',
  state text NOT NULL DEFAULT 'completed' CHECK(state IN ('completed','in_progress','terminated')),
  started_at timestamptz,
  completed_at timestamptz,
  first_pass boolean,
  first_conclusion_at timestamptz,
  source text NOT NULL DEFAULT 'manual' CHECK(source IN ('manual','plan','import')),
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,project_id,batch_id,record_id),
  CHECK(state<>'completed' OR completed_at IS NOT NULL),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,batch_id) REFERENCES cost_batches(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE SET NULL (instance_id)
);
CREATE INDEX cost_delivery_units_batch ON cost_delivery_units(tenant_id,batch_id,state);
CREATE INDEX cost_delivery_units_record ON cost_delivery_units(tenant_id,project_id,record_id);

-- 结转只改变交付成本口径，不改写发生归属。累计额沿记录与凭证传递。
CREATE TABLE cost_carryovers (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  record_id uuid NOT NULL,
  from_batch_id uuid NOT NULL,
  to_batch_id uuid NOT NULL,
  transferred_at timestamptz NOT NULL,
  cumulative_amount numeric(24,6) NOT NULL CHECK(cumulative_amount >= 0),
  currency text NOT NULL CHECK(char_length(currency)=3),
  voucher_ref text NOT NULL CHECK(char_length(voucher_ref) > 0),
  approved_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  CHECK(from_batch_id <> to_batch_id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,from_batch_id) REFERENCES cost_batches(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,to_batch_id) REFERENCES cost_batches(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,approved_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX cost_carryovers_record ON cost_carryovers(tenant_id,project_id,record_id,transferred_at);
CREATE INDEX cost_carryovers_to ON cost_carryovers(tenant_id,project_id,to_batch_id,transferred_at);

CREATE TABLE cost_entries (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid,
  category text NOT NULL CHECK(category IN ('model','compute','storage','network','other')),
  source_system text NOT NULL DEFAULT 'manual',
  source_line_id text,
  description text NOT NULL DEFAULT '',
  occurred_at timestamptz NOT NULL,
  service_start_at timestamptz,
  service_end_at timestamptz,
  quantity numeric(28,6),
  unit text NOT NULL DEFAULT '次',
  unit_price numeric(24,6) CHECK(unit_price IS NULL OR unit_price >= 0),
  currency text NOT NULL CHECK(char_length(currency)=3),
  amount numeric(24,6) CHECK(amount IS NULL OR amount >= 0),
  status text NOT NULL DEFAULT 'unreconciled'
    CHECK(status IN ('verified','usage','estimated','unreconciled','free')),
  detail jsonb NOT NULL DEFAULT '{}'::jsonb,
  record_id uuid,
  batch_id uuid,
  instance_id uuid,
  task_id uuid,
  node_key text,
  round int,
  agent_run_id uuid,
  supersedes_id uuid,
  superseded_by_id uuid,
  allocated boolean NOT NULL DEFAULT false,
  payload_hash text NOT NULL DEFAULT '',
  created_by uuid,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  CHECK(service_end_at IS NULL OR service_start_at IS NULL OR service_end_at >= service_start_at),
  CHECK(supersedes_id IS NULL OR supersedes_id <> id),
  CHECK(superseded_by_id IS NULL OR superseded_by_id <> id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE SET NULL (record_id),
  FOREIGN KEY(tenant_id,project_id,batch_id) REFERENCES cost_batches(tenant_id,project_id,id) ON DELETE SET NULL (batch_id),
  FOREIGN KEY(tenant_id,project_id,instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE SET NULL (instance_id),
  FOREIGN KEY(tenant_id,supersedes_id) REFERENCES cost_entries(tenant_id,id) ON DELETE SET NULL,
  FOREIGN KEY(tenant_id,superseded_by_id) REFERENCES cost_entries(tenant_id,id) ON DELETE SET NULL,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE UNIQUE INDEX cost_entries_source_unique
  ON cost_entries(tenant_id,source_system,source_line_id) WHERE source_line_id IS NOT NULL;
CREATE INDEX cost_entries_project_time ON cost_entries(tenant_id,project_id,category,occurred_at DESC);
CREATE INDEX cost_entries_batch ON cost_entries(tenant_id,project_id,batch_id,occurred_at);
CREATE INDEX cost_entries_record ON cost_entries(tenant_id,project_id,record_id,occurred_at);
CREATE INDEX cost_entries_instance ON cost_entries(tenant_id,project_id,instance_id,occurred_at);

-- 共享费用只拆一次。分摊金额之和不得超过原费用；原账单只在分摊规则中读取。
CREATE TABLE cost_allocations (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  entry_id uuid NOT NULL,
  project_id uuid NOT NULL,
  batch_id uuid,
  record_id uuid,
  weight numeric(24,6) NOT NULL CHECK(weight > 0),
  amount numeric(24,6) NOT NULL CHECK(amount >= 0),
  currency text NOT NULL CHECK(char_length(currency)=3),
  basis text NOT NULL DEFAULT '',
  rule_version text NOT NULL DEFAULT 'v1',
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,entry_id,project_id),
  FOREIGN KEY(tenant_id,entry_id) REFERENCES cost_entries(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,batch_id) REFERENCES cost_batches(tenant_id,project_id,id) ON DELETE SET NULL (batch_id),
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE SET NULL (record_id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX cost_allocations_project ON cost_allocations(tenant_id,project_id,created_at DESC);
CREATE INDEX cost_allocations_entry ON cost_allocations(tenant_id,entry_id);

-- 同键但内容不同的导入不静默覆盖。原记录保留并进入待核对。
CREATE TABLE cost_ingest_conflicts (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid,
  source_system text NOT NULL,
  source_line_id text NOT NULL,
  existing_entry_id uuid,
  payload jsonb NOT NULL,
  payload_hash text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  resolved_at timestamptz,
  resolved_by uuid,
  resolution text NOT NULL DEFAULT '',
  FOREIGN KEY(tenant_id,existing_entry_id) REFERENCES cost_entries(tenant_id,id) ON DELETE SET NULL,
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,resolved_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX cost_ingest_conflicts_tenant ON cost_ingest_conflicts(tenant_id,project_id,created_at DESC);

CREATE TABLE cost_labor_entries (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  instance_id uuid,
  task_id uuid,
  record_id uuid,
  batch_id uuid,
  node_key text,
  round int,
  membership_id uuid NOT NULL,
  worker_name text NOT NULL DEFAULT '',
  work_date date NOT NULL,
  minutes int NOT NULL CHECK(minutes >= 0 AND minutes <= 1440),
  kind text NOT NULL DEFAULT 'initial'
    CHECK(kind IN ('initial','review','rework','takeover','other')),
  rework_reason text NOT NULL DEFAULT '',
  role_key text NOT NULL CHECK(char_length(role_key) > 0),
  role_name text NOT NULL DEFAULT '',
  status text NOT NULL DEFAULT 'submitted' CHECK(status IN ('submitted','confirmed','superseded','rejected')),
  source_system text NOT NULL DEFAULT 'manual',
  external_id text,
  notes text NOT NULL DEFAULT '',
  supersedes_id uuid,
  correction_reason text NOT NULL DEFAULT '',
  submitted_at timestamptz NOT NULL DEFAULT now(),
  confirmed_by uuid,
  confirmed_at timestamptz,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  CHECK(supersedes_id IS NULL OR supersedes_id <> id),
  CHECK(status IN ('submitted','rejected') OR confirmed_at IS NOT NULL),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE SET NULL (record_id),
  FOREIGN KEY(tenant_id,project_id,batch_id) REFERENCES cost_batches(tenant_id,project_id,id) ON DELETE SET NULL (batch_id),
  FOREIGN KEY(tenant_id,project_id,instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE SET NULL (instance_id),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,confirmed_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,supersedes_id) REFERENCES cost_labor_entries(tenant_id,id) ON DELETE SET NULL
);
CREATE UNIQUE INDEX cost_labor_external_unique
  ON cost_labor_entries(tenant_id,source_system,external_id) WHERE external_id IS NOT NULL;
CREATE INDEX cost_labor_project_date ON cost_labor_entries(tenant_id,project_id,work_date DESC);
CREATE INDEX cost_labor_batch ON cost_labor_entries(tenant_id,project_id,batch_id,work_date);
CREATE INDEX cost_labor_member ON cost_labor_entries(tenant_id,membership_id,work_date DESC);
CREATE INDEX cost_labor_record ON cost_labor_entries(tenant_id,project_id,record_id,work_date);

CREATE TABLE cost_signal_dispositions (
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  signal_key text NOT NULL,
  state text NOT NULL CHECK(state IN ('deferred','rejected')),
  reason text NOT NULL DEFAULT '',
  defer_until date,
  updated_by uuid NOT NULL,
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,project_id,signal_key),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,updated_by) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE cost_improvements (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  signal_key text NOT NULL,
  category text NOT NULL CHECK(category IN ('rework','review_wait','agent_input','resource','storage','external','other')),
  title text NOT NULL CHECK(char_length(title) BETWEEN 1 AND 200),
  summary text NOT NULL DEFAULT '',
  evidence jsonb NOT NULL DEFAULT '{}'::jsonb,
  assumptions jsonb NOT NULL DEFAULT '{}'::jsonb,
  expected_benefit_min numeric(24,6),
  expected_benefit_max numeric(24,6),
  benefit_unit text NOT NULL DEFAULT 'currency' CHECK(benefit_unit IN ('currency','hours','minutes','days')),
  benefit_currency text NOT NULL DEFAULT 'CNY',
  effort text NOT NULL DEFAULT '',
  risk text NOT NULL DEFAULT '',
  scope text NOT NULL DEFAULT '',
  owner_membership_id uuid,
  review_date date,
  baseline_snapshot jsonb NOT NULL DEFAULT '{}'::jsonb,
  stop_condition text NOT NULL DEFAULT '',
  status text NOT NULL DEFAULT 'trial' CHECK(status IN ('pending','trial','review','ended')),
  conclusion text NOT NULL DEFAULT 'pending' CHECK(conclusion IN ('pending','observation','verified')),
  outcome text NOT NULL DEFAULT '',
  target_record_id uuid,
  idempotency_key text NOT NULL,
  created_by uuid NOT NULL,
  accepted_by uuid,
  accepted_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,project_id,idempotency_key),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,owner_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,project_id,target_record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE SET NULL (target_record_id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,accepted_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX cost_improvements_project ON cost_improvements(tenant_id,project_id,status,updated_at DESC);
CREATE INDEX cost_improvements_signal ON cost_improvements(tenant_id,project_id,signal_key) WHERE status <> 'ended';

CREATE TABLE cost_reviews (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  improvement_id uuid NOT NULL,
  reviewed_by uuid NOT NULL,
  reviewed_at timestamptz NOT NULL DEFAULT now(),
  period_start date,
  period_end date,
  baseline_snapshot jsonb NOT NULL DEFAULT '{}'::jsonb,
  current_snapshot jsonb NOT NULL DEFAULT '{}'::jsonb,
  scope_changes jsonb NOT NULL DEFAULT '[]'::jsonb,
  version_changes jsonb NOT NULL DEFAULT '[]'::jsonb,
  staffing_changes jsonb NOT NULL DEFAULT '[]'::jsonb,
  data_gaps jsonb NOT NULL DEFAULT '[]'::jsonb,
  quality_passed boolean NOT NULL DEFAULT false,
  data_complete boolean NOT NULL DEFAULT false,
  comparison_available boolean NOT NULL DEFAULT false,
  conclusion text NOT NULL CHECK(conclusion IN ('verified','observation','pending')),
  outcome text NOT NULL CHECK(outcome IN ('retain','continue','withdraw','end')),
  note text NOT NULL DEFAULT '',
  verified_amount numeric(24,6),
  verified_currency text NOT NULL DEFAULT 'CNY',
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  CHECK(period_end IS NULL OR period_start IS NULL OR period_end >= period_start),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,improvement_id) REFERENCES cost_improvements(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,reviewed_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX cost_reviews_improvement ON cost_reviews(tenant_id,improvement_id,reviewed_at DESC);

CREATE TABLE cost_timeline_nodes (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  batch_id uuid,
  instance_id uuid,
  instance_key text NOT NULL CHECK(char_length(instance_key) > 0),
  node_key text NOT NULL CHECK(char_length(node_key) > 0),
  name text NOT NULL,
  kind text NOT NULL DEFAULT 'task' CHECK(kind IN ('task','review','check','build','wait','gate')),
  position int NOT NULL DEFAULT 0,
  depends_on uuid[] NOT NULL DEFAULT '{}',
  earliest_start timestamptz NOT NULL,
  started_at timestamptz NOT NULL,
  finished_at timestamptz NOT NULL,
  reducible_minutes int NOT NULL DEFAULT 0 CHECK(reducible_minutes >= 0),
  reducible_kind text NOT NULL DEFAULT 'other' CHECK(reducible_kind IN ('queue','response','other')),
  reduction_label text NOT NULL DEFAULT '',
  is_target boolean NOT NULL DEFAULT false,
  required boolean NOT NULL DEFAULT true,
  owner_membership_id uuid,
  evidence_ref text NOT NULL DEFAULT '',
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,project_id,instance_key,node_key),
  UNIQUE(tenant_id,id),
  CHECK(finished_at >= started_at),
  CHECK(started_at >= earliest_start),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,batch_id) REFERENCES cost_batches(tenant_id,project_id,id) ON DELETE SET NULL (batch_id),
  FOREIGN KEY(tenant_id,project_id,instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE SET NULL (instance_id),
  FOREIGN KEY(tenant_id,owner_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX cost_timeline_nodes_project ON cost_timeline_nodes(tenant_id,project_id,instance_key,position);
-- Every dependency must point to a node in the same tenant/project. Dangling
-- references make the simulation incomplete and are never guessed.
CREATE FUNCTION cost_timeline_dependency_valid(p_tenant uuid, p_project uuid, p_id uuid, p_deps uuid[])
RETURNS boolean LANGUAGE sql STABLE AS $$
  SELECT NOT EXISTS (
    SELECT 1 FROM unnest(COALESCE(p_deps,'{}'::uuid[])) d(id)
    WHERE d.id=p_id OR NOT EXISTS (
      SELECT 1 FROM cost_timeline_nodes n
      WHERE n.tenant_id=p_tenant AND n.project_id=p_project AND n.id=d.id)
  )
$$;

CREATE TABLE cost_sync_state (
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  source text NOT NULL,
  last_attempt_at timestamptz,
  last_success_at timestamptz,
  last_error text NOT NULL DEFAULT '',
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,source,project_id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE
);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['cost_project_settings','cost_rates','cost_batches','cost_delivery_units',
    'cost_carryovers','cost_entries','cost_allocations','cost_ingest_conflicts','cost_labor_entries',
    'cost_signal_dispositions','cost_improvements','cost_reviews','cost_timeline_nodes','cost_sync_state'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())', t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON cost_project_settings,cost_rates,cost_batches,cost_delivery_units,
  cost_carryovers,cost_entries,cost_allocations,cost_labor_entries,cost_signal_dispositions,cost_improvements,
  cost_reviews,cost_timeline_nodes,cost_sync_state,cost_ingest_conflicts TO nexora_app;
