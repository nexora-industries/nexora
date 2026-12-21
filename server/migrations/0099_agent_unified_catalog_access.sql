-- 智能体统一改造（docs/16）第 6.1 节：身份、发布版本、范围授权、资源授权与职责。
--
-- 现有 agents / agent_versions 表承载身份和快照；这里补上来源、维护者、
-- 可见范围、状态和不可变发布版本需要的字段。使用范围授权与职责使用新表。
-- 运行记录在后续迁移中并入 agent_runs。

-- ---- 智能体身份与发布版本 ------------------------------------------------
ALTER TABLE agents
  ADD COLUMN origin text NOT NULL DEFAULT 'custom' CHECK (origin IN ('preset','custom')),
  ADD COLUMN maintainer_id uuid,
  ADD COLUMN visibility text NOT NULL DEFAULT 'tenant'
    CHECK (visibility IN ('private','tenant','public')),
  ADD COLUMN status text NOT NULL DEFAULT 'active' CHECK (status IN ('active','disabled')),
  ADD COLUMN draft_revision integer NOT NULL DEFAULT 1 CHECK (draft_revision > 0),
  ADD CONSTRAINT agents_maintainer_fk
    FOREIGN KEY(tenant_id,maintainer_id) REFERENCES memberships(tenant_id,id);
UPDATE agents SET maintainer_id=owner_membership_id WHERE maintainer_id IS NULL;
CREATE INDEX agents_maintainer ON agents(tenant_id,maintainer_id);

ALTER TABLE agent_versions
  ADD COLUMN spec jsonb NOT NULL DEFAULT '{}'::jsonb,
  ADD COLUMN content_hash text NOT NULL DEFAULT '',
  ADD COLUMN status text NOT NULL DEFAULT 'published'
    CHECK (status IN ('candidate','published','revoked')),
  ADD COLUMN published_by uuid,
  ADD COLUMN published_at timestamptz,
  ADD COLUMN test_receipt jsonb,
  ADD CONSTRAINT agent_versions_publisher_fk
    FOREIGN KEY(tenant_id,published_by) REFERENCES memberships(tenant_id,id);
UPDATE agent_versions
  SET spec=snapshot,
      content_hash=md5(snapshot::text),
      published_at=created_at
  WHERE content_hash='';
CREATE INDEX agent_versions_status ON agent_versions(tenant_id,agent_id,status,version DESC);

-- ---- 使用范围授权 --------------------------------------------------------
CREATE TABLE agent_bindings (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  agent_id uuid NOT NULL,
  scope_kind text NOT NULL
    CHECK (scope_kind IN ('personal','project','tenant','sandbox')),
  personal_member_id uuid,
  project_id uuid,
  sandbox_id uuid,
  status text NOT NULL DEFAULT 'active'
    CHECK (status IN ('active','paused','revoked')),
  current_revision integer NOT NULL DEFAULT 0 CHECK (current_revision >= 0),
  lock_version bigint NOT NULL DEFAULT 0 CHECK (lock_version >= 0),
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,project_id,id),
  CHECK (
    (scope_kind='personal' AND personal_member_id IS NOT NULL
       AND project_id IS NULL AND sandbox_id IS NULL)
    OR (scope_kind='project' AND personal_member_id IS NULL
       AND project_id IS NOT NULL AND sandbox_id IS NULL)
    OR (scope_kind='tenant' AND personal_member_id IS NULL
       AND project_id IS NULL AND sandbox_id IS NULL)
    OR (scope_kind='sandbox' AND personal_member_id IS NULL
       AND project_id IS NULL AND sandbox_id IS NOT NULL)
  ),
  FOREIGN KEY(tenant_id,agent_id) REFERENCES agents(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,personal_member_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE UNIQUE INDEX agent_binding_one_personal
  ON agent_bindings(tenant_id,agent_id,personal_member_id)
  WHERE scope_kind='personal';
CREATE UNIQUE INDEX agent_binding_one_project
  ON agent_bindings(tenant_id,agent_id,project_id)
  WHERE scope_kind='project';
CREATE UNIQUE INDEX agent_binding_one_tenant
  ON agent_bindings(tenant_id,agent_id)
  WHERE scope_kind='tenant';
CREATE UNIQUE INDEX agent_binding_one_sandbox
  ON agent_bindings(tenant_id,agent_id,sandbox_id)
  WHERE scope_kind='sandbox';
CREATE INDEX agent_bindings_scope ON agent_bindings(tenant_id,scope_kind,project_id,personal_member_id);
CREATE INDEX agent_bindings_agent ON agent_bindings(tenant_id,agent_id);

-- 每个修订引用恰好一个已发布版本。授权内容不原地修改；换版本产生新修订。
CREATE TABLE agent_binding_revisions (
  tenant_id uuid NOT NULL,
  binding_id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision > 0),
  agent_id uuid NOT NULL,
  agent_version integer NOT NULL,
  purposes text[] NOT NULL DEFAULT ARRAY['chat']::text[],
  audience jsonb NOT NULL DEFAULT '{}'::jsonb,
  resources jsonb NOT NULL DEFAULT '{}'::jsonb,
  limits jsonb NOT NULL DEFAULT '{}'::jsonb,
  approved_by uuid NOT NULL,
  approved_at timestamptz NOT NULL DEFAULT now(),
  revoked_at timestamptz,
  reason text NOT NULL DEFAULT '',
  PRIMARY KEY(binding_id,revision),
  UNIQUE(tenant_id,binding_id,revision),
  CHECK (purposes <@ ARRAY['chat','delegation','workflow','field_edit']::text[]),
  FOREIGN KEY(tenant_id,binding_id) REFERENCES agent_bindings(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,agent_id,agent_version)
    REFERENCES agent_versions(tenant_id,agent_id,version),
  FOREIGN KEY(tenant_id,approved_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX agent_binding_revisions_agent ON agent_binding_revisions(tenant_id,agent_id,agent_version);
CREATE INDEX agent_binding_revisions_live ON agent_binding_revisions(binding_id,revision)
  WHERE revoked_at IS NULL;

-- 资源授权：项目配置只能“申请”，由资源所属模块的管理员确认、收窄或撤销。
CREATE TABLE agent_binding_grants (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  binding_id uuid NOT NULL,
  slot text NOT NULL DEFAULT '',
  resource_type text NOT NULL,
  resource_id uuid NOT NULL,
  access text NOT NULL,
  status text NOT NULL DEFAULT 'pending'
    CHECK (status IN ('pending','granted','rejected','revoked')),
  requested_by uuid NOT NULL,
  requested_at timestamptz NOT NULL DEFAULT now(),
  granted_by uuid,
  granted_at timestamptz,
  revoked_at timestamptz,
  expires_at timestamptz,
  note text NOT NULL DEFAULT '',
  UNIQUE(tenant_id,id),
  UNIQUE(binding_id,resource_type,resource_id,access),
  FOREIGN KEY(tenant_id,binding_id) REFERENCES agent_bindings(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,requested_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,granted_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX agent_binding_grants_binding ON agent_binding_grants(binding_id,status);

-- ---- 模板职责分配 --------------------------------------------------------
CREATE TABLE project_agent_roles (
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  template_version_id uuid NOT NULL,
  role_key text NOT NULL,
  binding_id uuid,
  revision bigint NOT NULL DEFAULT 0,
  assigned_by uuid,
  assigned_at timestamptz,
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(project_id,template_version_id,role_key),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(template_version_id) REFERENCES template_versions(id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,binding_id)
    REFERENCES agent_bindings(tenant_id,project_id,id),
  FOREIGN KEY(tenant_id,assigned_by) REFERENCES memberships(tenant_id,id)
);

-- 流程实例启动时冻结分配；重新分配追加记录，按最大 assignment_no 取当前值。
ALTER TABLE flow_instances ADD CONSTRAINT flow_instances_tenant_id_unique UNIQUE(tenant_id,id);
CREATE TABLE instance_agent_roles (
  tenant_id uuid NOT NULL,
  instance_id uuid NOT NULL,
  role_key text NOT NULL,
  assignment_no integer NOT NULL CHECK (assignment_no > 0),
  binding_id uuid NOT NULL,
  binding_revision integer NOT NULL,
  reason text NOT NULL DEFAULT '',
  assigned_by uuid,
  assigned_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(instance_id,role_key,assignment_no),
  FOREIGN KEY(tenant_id,instance_id) REFERENCES flow_instances(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,binding_id,binding_revision)
    REFERENCES agent_binding_revisions(tenant_id,binding_id,revision),
  FOREIGN KEY(tenant_id,assigned_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX instance_agent_roles_current ON instance_agent_roles(instance_id,role_key,assignment_no DESC);

-- ---- RLS 与授权 ----------------------------------------------------------
DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['agent_bindings','agent_binding_revisions',
    'agent_binding_grants','project_agent_roles','instance_agent_roles'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())', t);
  END LOOP;
END $$;
GRANT SELECT,INSERT,UPDATE,DELETE ON agent_bindings,agent_binding_revisions,
  agent_binding_grants,project_agent_roles,instance_agent_roles TO nexora_app;
