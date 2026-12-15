CREATE EXTENSION IF NOT EXISTS pgcrypto;
DO $$ BEGIN
  IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname='nexora_app') THEN
    CREATE ROLE nexora_app NOLOGIN NOSUPERUSER NOBYPASSRLS;
  END IF;
END $$;

CREATE TABLE tenants (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  code text NOT NULL UNIQUE CHECK(code ~ '^[a-z][a-z0-9_-]{1,39}$'),
  name text NOT NULL,
  active boolean NOT NULL DEFAULT true,
  platform boolean NOT NULL DEFAULT false,
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX one_platform ON tenants(platform) WHERE platform;
CREATE TABLE users (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  username text NOT NULL UNIQUE,
  password_hash text NOT NULL
);
CREATE TABLE memberships (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  user_id uuid NOT NULL REFERENCES users,
  name text NOT NULL,
  active boolean NOT NULL DEFAULT true,
  UNIQUE(tenant_id,user_id),
  UNIQUE(tenant_id,id)
);
CREATE TABLE roles (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  name text NOT NULL,
  scope text NOT NULL CHECK(scope IN ('tenant','project')),
  builtin boolean NOT NULL DEFAULT false,
  UNIQUE(tenant_id,scope,name),
  UNIQUE(tenant_id,id)
);
CREATE UNIQUE INDEX one_admin ON roles(tenant_id) WHERE builtin;
CREATE TABLE membership_roles (
  tenant_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  role_id uuid NOT NULL,
  PRIMARY KEY(tenant_id,membership_id,role_id),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,role_id) REFERENCES roles(tenant_id,id)
);
CREATE TABLE menus (
  key text PRIMARY KEY,
  parent text REFERENCES menus,
  name text NOT NULL,
  path text UNIQUE,
  position int NOT NULL UNIQUE
);
INSERT INTO menus VALUES
 ('home',NULL,'工作台','/home',1),
 ('inbox',NULL,'收件箱','/inbox',2),
 ('projects',NULL,'项目空间','/projects',3),
 ('agents',NULL,'智能体中心','/agents',4),
 ('models','agents','模型管理','/agents/models',5),
 ('definitions','agents','智能体定义','/agents/definitions',6),
 ('knowledge',NULL,'知识中心','/knowledge',7),
 ('templates',NULL,'模板配置','/templates',8),
 ('resources',NULL,'资源与节点','/resources',9),
 ('admin',NULL,'系统管理','/admin',10),
 ('tenants','admin','租户管理','/admin/tenants',11),
 ('tenants.manage','tenants','新增与启停',NULL,12),
 ('users','admin','用户管理','/admin/users',13),
 ('users.manage','users','维护成员',NULL,14),
 ('users.assign','users','分配角色',NULL,15),
 ('roles','admin','角色管理','/admin/roles',16),
 ('roles.create','roles','新增角色',NULL,17),
 ('menus','admin','菜单权限','/admin/menus',18),
 ('menus.grant','menus','修改授权',NULL,19),
 ('audit','admin','审计日志','/admin/audit',20);
CREATE TABLE role_grants (
  tenant_id uuid NOT NULL,
  role_id uuid NOT NULL,
  permission text NOT NULL REFERENCES menus,
  PRIMARY KEY(tenant_id,role_id,permission),
  FOREIGN KEY(tenant_id,role_id) REFERENCES roles(tenant_id,id)
);
CREATE TABLE sessions (
  token_hash bytea PRIMARY KEY,
  tenant_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  expires_at timestamptz NOT NULL DEFAULT now()+interval '12 hours',
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX session_member ON sessions(tenant_id,membership_id);
CREATE TABLE audit_logs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  membership_id uuid,
  actor text NOT NULL,
  action text NOT NULL,
  target text NOT NULL,
  result text NOT NULL CHECK(result IN ('success','denied')),
  request_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX audit_by_time ON audit_logs(tenant_id,created_at DESC);

CREATE FUNCTION current_tenant() RETURNS uuid LANGUAGE sql STABLE AS $$
  SELECT nullif(current_setting('nexora.tenant_id',true),'')::uuid
$$;
DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['memberships','membership_roles','roles','role_grants','sessions','audit_logs'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant())',t);
  END LOOP;
END $$;
ALTER TABLE tenants ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON tenants USING(id=current_tenant());
ALTER TABLE users ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON users FOR SELECT USING(EXISTS(SELECT FROM memberships WHERE user_id=users.id));

-- The only pre-session lookups return a tenant ID, never a password hash.
CREATE FUNCTION tenant_by_code(text) RETURNS uuid LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog,public AS $$
  SELECT id FROM tenants WHERE code=$1
$$;
CREATE FUNCTION session_tenant(text) RETURNS uuid LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog,public AS $$
  SELECT tenant_id FROM sessions WHERE token_hash=digest($1,'sha256') AND expires_at>now()
$$;
CREATE FUNCTION provision_user(text,text) RETURNS uuid LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public AS $$
DECLARE uid uuid;
BEGIN
  IF $2 IS NULL THEN
    SELECT id INTO uid FROM users WHERE username=$1;
  ELSE
    INSERT INTO users(username,password_hash) VALUES($1,crypt($2,gen_salt('bf',11))) RETURNING id INTO uid;
  END IF;
  RETURN uid;
END $$;
CREATE FUNCTION login_member(text,text) RETURNS uuid LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog,public AS $$
  SELECT m.id FROM users u JOIN memberships m ON m.user_id=u.id JOIN tenants t ON t.id=m.tenant_id
    WHERE t.id=current_tenant() AND t.active AND m.active AND u.username=$1 AND u.password_hash=crypt($2,u.password_hash)
$$;
CREATE FUNCTION tenant_list() RETURNS SETOF tenants LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog,public AS $$
  SELECT * FROM tenants WHERE id=current_tenant() OR EXISTS(SELECT FROM tenants WHERE id=current_tenant() AND platform)
$$;
REVOKE ALL ON FUNCTION tenant_by_code(text), session_tenant(text), provision_user(text,text), login_member(text,text), tenant_list() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION tenant_by_code(text), session_tenant(text), provision_user(text,text), login_member(text,text), tenant_list() TO nexora_app;
GRANT USAGE ON SCHEMA public TO nexora_app;
GRANT SELECT(id,username) ON users TO nexora_app;
GRANT SELECT ON menus TO nexora_app;
GRANT SELECT,INSERT ON roles,audit_logs TO nexora_app;
GRANT SELECT,INSERT,UPDATE(name,active) ON memberships TO nexora_app;
GRANT SELECT,INSERT(id,code,name),UPDATE(active) ON tenants TO nexora_app;
GRANT SELECT,INSERT,DELETE ON sessions,role_grants,membership_roles TO nexora_app;

CREATE VIEW effective_grants WITH (security_invoker=true) AS
  SELECT DISTINCT mr.membership_id, g.permission
  FROM membership_roles mr
  JOIN roles r ON r.id=mr.role_id
  JOIN role_grants g ON g.role_id=mr.role_id
  JOIN tenants t ON t.id=mr.tenant_id
  WHERE r.scope='tenant' AND (g.permission<>'tenants.manage' OR (t.platform AND r.builtin));
GRANT SELECT ON effective_grants TO nexora_app;
