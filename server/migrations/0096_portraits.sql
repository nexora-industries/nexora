-- 用户画像：事实归属、版本化规则、授权范围、核实与改进。
-- 所有画像数据沿用租户 RLS；事实只保存指标所需的元数据，不复制代码正文、私聊或凭据。
INSERT INTO menus(key,parent,name,path,position)
SELECT 'portraits',NULL,'用户画像','/portraits',COALESCE(max(position),0)+1 FROM menus
ON CONFLICT(key) DO NOTHING;
INSERT INTO menus(key,parent,name,path,position)
SELECT 'portraits.team','portraits','团队全景',NULL,COALESCE(max(position),0)+1 FROM menus
ON CONFLICT(key) DO NOTHING;
INSERT INTO menus(key,parent,name,path,position)
SELECT 'portraits.admin','portraits','租户画像管理',NULL,COALESCE(max(position),0)+1 FROM menus
ON CONFLICT(key) DO NOTHING;
INSERT INTO menus(key,parent,name,path,position)
SELECT 'portraits.rules','portraits','画像指标配置',NULL,COALESCE(max(position),0)+1 FROM menus
ON CONFLICT(key) DO NOTHING;
INSERT INTO menus(key,parent,name,path,position)
SELECT 'portraits.cases','portraits','画像核实处理',NULL,COALESCE(max(position),0)+1 FROM menus
ON CONFLICT(key) DO NOTHING;

-- 普通成员均可核对本人画像；团队范围仍由 portrait_scopes 显式限定。
INSERT INTO role_grants(tenant_id,role_id,permission)
SELECT DISTINCT tenant_id,role_id,'portraits' FROM role_grants
ON CONFLICT DO NOTHING;
INSERT INTO role_grants(tenant_id,role_id,permission)
SELECT r.tenant_id,r.role_id,p.permission FROM role_grants r
JOIN (VALUES('portraits'),('portraits.team'),('portraits.admin'),('portraits.rules'),('portraits.cases')) AS p(permission) ON true
WHERE r.permission='admin'
ON CONFLICT DO NOTHING;

-- 在原任务事务中捕获责任人与期限历史。同步时取完成和到期较早时点的有效值，
-- 因而逾期后的转交或延期不会抹去原记录。
CREATE TABLE portrait_task_history (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  task_id uuid NOT NULL,
  old_assignee_membership_id uuid,
  new_assignee_membership_id uuid,
  old_due_at timestamptz,
  new_due_at timestamptz,
  changed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(task_id) REFERENCES tasks(id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,old_assignee_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,new_assignee_membership_id) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX portrait_task_history_effective ON portrait_task_history(tenant_id,task_id,changed_at,id);

-- 已存在任务只记录迁移时实际观察到的值；已经完成或到期的历史不会因此被反推。
INSERT INTO portrait_task_history(tenant_id,task_id,new_assignee_membership_id,new_due_at,changed_at)
SELECT tenant_id,id,assignee_membership_id,due_at,now() FROM tasks;

CREATE FUNCTION record_portrait_task_history() RETURNS trigger AS $$
BEGIN
  IF TG_OP='INSERT' OR NEW.assignee_membership_id IS DISTINCT FROM OLD.assignee_membership_id
     OR NEW.due_at IS DISTINCT FROM OLD.due_at THEN
    INSERT INTO portrait_task_history(tenant_id,task_id,old_assignee_membership_id,
      new_assignee_membership_id,old_due_at,new_due_at)
    VALUES(NEW.tenant_id,NEW.id,
      CASE WHEN TG_OP='INSERT' THEN NULL ELSE OLD.assignee_membership_id END,
      NEW.assignee_membership_id,
      CASE WHEN TG_OP='INSERT' THEN NULL ELSE OLD.due_at END,NEW.due_at);
  END IF;
  RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER portrait_task_history_insert AFTER INSERT ON tasks
FOR EACH ROW EXECUTE FUNCTION record_portrait_task_history();
CREATE TRIGGER portrait_task_history_update AFTER UPDATE OF assignee_membership_id,due_at ON tasks
FOR EACH ROW EXECUTE FUNCTION record_portrait_task_history();

CREATE TABLE portrait_tenant_settings (
  tenant_id uuid PRIMARY KEY REFERENCES tenants ON DELETE CASCADE,
  enabled boolean NOT NULL DEFAULT true,
  ai_enabled boolean NOT NULL DEFAULT false,
  min_samples int NOT NULL DEFAULT 5 CHECK(min_samples BETWEEN 1 AND 100),
  updated_by uuid,
  updated_at timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY(tenant_id,updated_by) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE portrait_rules (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  version int NOT NULL CHECK(version > 0),
  definition jsonb NOT NULL,
  active boolean NOT NULL DEFAULT true,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,version),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE UNIQUE INDEX portrait_rule_one_active ON portrait_rules(tenant_id) WHERE active;

CREATE TABLE portrait_scopes (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  viewer_membership_id uuid NOT NULL,
  subject_membership_id uuid,
  project_id uuid,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  CHECK((subject_membership_id IS NULL) <> (project_id IS NULL)),
  FOREIGN KEY(tenant_id,viewer_membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,subject_membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE UNIQUE INDEX portrait_scope_member_unique ON portrait_scopes(tenant_id,viewer_membership_id,subject_membership_id)
  WHERE subject_membership_id IS NOT NULL;
CREATE UNIQUE INDEX portrait_scope_project_unique ON portrait_scopes(tenant_id,viewer_membership_id,project_id)
  WHERE project_id IS NOT NULL;
CREATE INDEX portrait_scopes_viewer ON portrait_scopes(tenant_id,viewer_membership_id);

CREATE TABLE portrait_sync_state (
  tenant_id uuid PRIMARY KEY REFERENCES tenants ON DELETE CASCADE,
  last_attempt_at timestamptz,
  last_success_at timestamptz,
  last_error text NOT NULL DEFAULT '',
  generation bigint NOT NULL DEFAULT 0,
  fact_count bigint NOT NULL DEFAULT 0
);

CREATE TABLE portrait_facts (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  membership_id uuid,
  project_id uuid,
  repository_id uuid,
  event_at timestamptz NOT NULL,
  source_type text NOT NULL,
  source_id text NOT NULL,
  fact_type text NOT NULL CHECK(fact_type IN
    ('delivery','task_completed','task_due','first_review','review_contribution','labor','pr_response','delegation')),
  subject_key text NOT NULL,
  title text NOT NULL DEFAULT '',
  value numeric(24,6),
  attribution_basis text NOT NULL DEFAULT '',
  metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
  rule_version int NOT NULL DEFAULT 1,
  active boolean NOT NULL DEFAULT true,
  sync_seen boolean NOT NULL DEFAULT true,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,source_type,source_id,fact_type,subject_key),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX portrait_facts_member_time ON portrait_facts(tenant_id,membership_id,event_at DESC) WHERE active;
CREATE INDEX portrait_facts_project_time ON portrait_facts(tenant_id,project_id,event_at DESC) WHERE active;
CREATE INDEX portrait_facts_type_time ON portrait_facts(tenant_id,fact_type,event_at DESC) WHERE active;

CREATE TABLE portrait_cases (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  metric_key text NOT NULL,
  period_from date NOT NULL,
  period_to date NOT NULL,
  project_id uuid,
  fact_id uuid,
  explanation text NOT NULL,
  status text NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','resolved','rejected')),
  resolution text NOT NULL DEFAULT '',
  handled_by uuid,
  handled_at timestamptz,
  before_result jsonb NOT NULL DEFAULT '{}'::jsonb,
  after_result jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  CHECK(period_to>=period_from),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,fact_id) REFERENCES portrait_facts(tenant_id,id) ON DELETE SET NULL,
  FOREIGN KEY(tenant_id,handled_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX portrait_cases_member ON portrait_cases(tenant_id,membership_id,status,created_at DESC);

CREATE TABLE portrait_suggestions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  metric_key text NOT NULL,
  period_from date NOT NULL,
  period_to date NOT NULL,
  kind text NOT NULL CHECK(kind IN ('rule','ai')),
  title text NOT NULL,
  summary text NOT NULL,
  evidence_ids uuid[] NOT NULL DEFAULT '{}',
  baseline_value numeric(24,6),
  suggested_target numeric(24,6),
  status text NOT NULL DEFAULT 'active' CHECK(status IN ('active','adopted','dismissed')),
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,membership_id,metric_key,period_from,period_to,kind),
  CHECK(period_to>=period_from),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX portrait_suggestions_member ON portrait_suggestions(tenant_id,membership_id,status,created_at DESC);

CREATE TABLE portrait_goals (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  suggestion_id uuid,
  metric_key text NOT NULL,
  title text NOT NULL,
  action text NOT NULL,
  baseline_from date NOT NULL,
  baseline_to date NOT NULL,
  baseline_value numeric(24,6),
  target_value numeric(24,6),
  current_value numeric(24,6),
  review_date date NOT NULL,
  status text NOT NULL DEFAULT 'active' CHECK(status IN ('active','completed','cancelled')),
  review_note text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  completed_at timestamptz,
  UNIQUE(tenant_id,id),
  CHECK(baseline_to>=baseline_from),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,suggestion_id) REFERENCES portrait_suggestions(tenant_id,id) ON DELETE SET NULL
);
CREATE INDEX portrait_goals_review ON portrait_goals(tenant_id,status,review_date);

CREATE TABLE portrait_notifications (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  kind text NOT NULL CHECK(kind IN ('goal_due','goal_overdue','case_updated')),
  dedupe_key text NOT NULL,
  title text NOT NULL,
  body text NOT NULL DEFAULT '',
  payload jsonb NOT NULL DEFAULT '{}'::jsonb,
  read_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,membership_id,dedupe_key),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX portrait_notifications_inbox ON portrait_notifications(tenant_id,membership_id,read_at,created_at DESC);

-- 二期组织属性只接受显式维护及其生效日期，不从系统角色推断。
CREATE TABLE portrait_member_attributes (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  department text NOT NULL DEFAULT '',
  job_title text NOT NULL DEFAULT '',
  manager_membership_id uuid,
  effective_from date NOT NULL,
  effective_to date,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  CHECK(effective_to IS NULL OR effective_to>=effective_from),
  CHECK(manager_membership_id IS NULL OR manager_membership_id<>membership_id),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,manager_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX portrait_attributes_effective ON portrait_member_attributes(tenant_id,membership_id,effective_from DESC,effective_to);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['portrait_task_history','portrait_tenant_settings','portrait_rules',
    'portrait_scopes','portrait_sync_state','portrait_facts','portrait_cases','portrait_suggestions',
    'portrait_goals','portrait_notifications','portrait_member_attributes'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON portrait_task_history,portrait_tenant_settings,portrait_rules,
  portrait_scopes,portrait_sync_state,portrait_facts,portrait_cases,portrait_suggestions,
  portrait_goals,portrait_notifications,portrait_member_attributes TO nexora_app;
