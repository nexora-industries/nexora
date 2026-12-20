-- Git 代码库（G1 原生托管基础）：仓库、命名空间、授权、引用规则、
-- 访问凭据、引用操作与事件。Git 对象与引用以裸仓库为准，本表只保存元数据。

ALTER TABLE tenants ADD COLUMN public_repositories boolean NOT NULL DEFAULT false;
GRANT UPDATE(public_repositories) ON tenants TO nexora_app;

INSERT INTO menus VALUES
 ('repositories',NULL,'Git 代码库','/repositories',22)
ON CONFLICT DO NOTHING;
INSERT INTO menus VALUES
 ('repositories.create','repositories','新建仓库',NULL,23),
 ('repositories.import','repositories','导入仓库',NULL,24)
ON CONFLICT DO NOTHING;

INSERT INTO role_grants(tenant_id,role_id,permission)
  SELECT r.tenant_id,r.id,m.key FROM roles r
  CROSS JOIN (VALUES ('repositories'),('repositories.create'),('repositories.import')) m(key)
  WHERE r.builtin
ON CONFLICT DO NOTHING;

CREATE TABLE repository_namespaces (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  slug text NOT NULL,
  kind text NOT NULL CHECK(kind IN ('personal','organization')),
  display_name text NOT NULL DEFAULT '',
  owner_membership_id uuid,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,slug),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,owner_membership_id) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE repositories (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  namespace text NOT NULL,
  path text NOT NULL,
  name text NOT NULL,
  description text NOT NULL DEFAULT '',
  visibility text NOT NULL DEFAULT 'private'
    CHECK(visibility IN ('private','tenant','public')),
  default_branch text NOT NULL DEFAULT 'main',
  archived boolean NOT NULL DEFAULT false,
  deleted_at timestamptz,
  created_by uuid NOT NULL,
  rule_version int NOT NULL DEFAULT 1,
  quota_bytes bigint NOT NULL DEFAULT 1073741824 CHECK(quota_bytes > 0),
  disk_bytes bigint NOT NULL DEFAULT 0,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,namespace,path),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE repository_grants (
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  role text NOT NULL CHECK(role IN ('reader','collaborator','developer','maintainer','admin')),
  review_eligible boolean NOT NULL DEFAULT false,
  expires_at timestamptz,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,repository_id,membership_id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE ref_rules (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  pattern text NOT NULL,
  rules jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,pattern),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE repository_tokens (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  name text NOT NULL,
  token_prefix text NOT NULL,
  token_hash bytea NOT NULL UNIQUE,
  scopes text[] NOT NULL,
  repository_ids uuid[],
  expires_at timestamptz,
  revoked_at timestamptz,
  last_used_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  CHECK(cardinality(scopes) > 0 AND scopes <@ ARRAY['repo:read','repo:write']::text[]),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE repository_ssh_keys (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  name text NOT NULL,
  public_key text NOT NULL,
  fingerprint text NOT NULL,
  revoked_at timestamptz,
  last_used_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,fingerprint),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE ref_operations (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  request_id uuid NOT NULL,
  actor_membership_id uuid NOT NULL,
  credential_kind text NOT NULL DEFAULT 'session',
  credential_id uuid,
  operation text NOT NULL,
  status text NOT NULL DEFAULT 'pending'
    CHECK(status IN ('pending','succeeded','failed','uncertain')),
  ref_name text,
  old_oid text,
  new_oid text,
  detail jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,actor_membership_id) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE repository_events (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  event_key text NOT NULL,
  kind text NOT NULL,
  actor_membership_id uuid,
  payload jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,event_key),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,actor_membership_id) REFERENCES memberships(tenant_id,id)
);

CREATE INDEX repository_grants_member ON repository_grants(tenant_id,membership_id);
CREATE INDEX ref_operations_repo ON ref_operations(tenant_id,repository_id,created_at DESC);
CREATE INDEX repository_events_repo ON repository_events(tenant_id,repository_id,created_at DESC);
CREATE INDEX repository_tokens_lookup ON repository_tokens(tenant_id,membership_id) WHERE revoked_at IS NULL;

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['repository_namespaces','repositories','repository_grants','ref_rules',
      'repository_tokens','repository_ssh_keys','ref_operations','repository_events'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON repository_namespaces,repositories,repository_grants,ref_rules,
  repository_tokens,repository_ssh_keys,ref_operations,repository_events TO nexora_app;
