-- 登录不再要求填写租户标识：账号在全系统内唯一（不区分大小写），
-- 密码校验通过后再按账号的启停成员关系确定可进入的租户。
CREATE UNIQUE INDEX users_username_lower ON users(lower(username));

CREATE OR REPLACE FUNCTION provision_user(text,text) RETURNS uuid LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public AS $$
DECLARE uid uuid;
BEGIN
  IF $2 IS NULL THEN
    SELECT id INTO uid FROM users WHERE lower(username)=lower($1);
  ELSE
    INSERT INTO users(username,password_hash) VALUES($1,crypt($2,gen_salt('bf',11))) RETURNING id INTO uid;
  END IF;
  RETURN uid;
END $$;

CREATE FUNCTION username_taken(text) RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,public AS $$
  SELECT EXISTS(SELECT FROM users WHERE lower(username)=lower($1))
$$;

DROP FUNCTION IF EXISTS login_member(text,text);

-- Only successful credential matches return memberships; never exposes hashes.
CREATE FUNCTION login_memberships(text,text)
RETURNS TABLE(tenant_id uuid, tenant_code text, tenant_name text, membership_id uuid, username text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,public AS $$
  SELECT t.id, t.code, t.name, m.id, u.username
  FROM users u
  JOIN memberships m ON m.user_id=u.id
  JOIN tenants t ON t.id=m.tenant_id
  WHERE lower(u.username)=lower($1)
    AND u.password_hash=crypt($2,u.password_hash)
    AND m.active
    AND t.active
  ORDER BY t.platform DESC, t.created_at, t.code
$$;

-- A failed password cannot return a membership, but the login attempt should
-- still be audited in a tenant the account belongs to when there is one.
CREATE FUNCTION login_audit_tenant(text) RETURNS uuid LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,public AS $$
  SELECT t.id
  FROM users u
  JOIN memberships m ON m.user_id=u.id
  JOIN tenants t ON t.id=m.tenant_id
  WHERE lower(u.username)=lower($1)
  ORDER BY t.platform DESC, t.created_at, t.code
  LIMIT 1
$$;

REVOKE ALL ON FUNCTION provision_user(text,text), username_taken(text), login_memberships(text,text), login_audit_tenant(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION provision_user(text,text), username_taken(text), login_memberships(text,text), login_audit_tenant(text) TO nexora_app;
