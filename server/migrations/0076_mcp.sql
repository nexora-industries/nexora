-- MCP access tokens and idempotent MCP tool invocation receipts.
-- Tokens are bearer credentials acting as a tenant member and only narrow
-- that member's live permissions. Only the SHA-256 hash and a display prefix
-- are stored.
INSERT INTO menus(key,parent,name,path,position)
SELECT 'mcp','admin','MCP 接入','/admin/mcp',COALESCE(max(position),0)+1 FROM menus
ON CONFLICT(key) DO NOTHING;
INSERT INTO role_grants(tenant_id,role_id,permission)
SELECT tenant_id,role_id,'mcp' FROM role_grants WHERE permission='admin'
ON CONFLICT DO NOTHING;

CREATE TABLE mcp_tokens (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  membership_id uuid NOT NULL,
  name text NOT NULL,
  token_prefix text NOT NULL,
  token_hash bytea NOT NULL UNIQUE,
  allowed_tools text[] NOT NULL,
  project_ids uuid[] NOT NULL DEFAULT '{}',
  workspace_ids uuid[] NOT NULL DEFAULT '{}',
  repository_ids uuid[] NOT NULL DEFAULT '{}',
  knowledge_base_ids uuid[] NOT NULL DEFAULT '{}',
  expires_at timestamptz,
  revoked_at timestamptz,
  last_used_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  CHECK(cardinality(allowed_tools) > 0),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX mcp_tokens_member ON mcp_tokens(tenant_id,membership_id,created_at DESC);

CREATE TABLE mcp_tool_invocations (
  tenant_id uuid NOT NULL,
  token_id uuid NOT NULL,
  idempotency_key text NOT NULL,
  tool_name text NOT NULL,
  arguments_hash text NOT NULL,
  status text NOT NULL DEFAULT 'started'
    CHECK(status IN ('started','completed','failed','uncertain')),
  result jsonb,
  error_code text,
  error_message text,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,token_id,idempotency_key),
  FOREIGN KEY(tenant_id,token_id) REFERENCES mcp_tokens(tenant_id,id) ON DELETE CASCADE
);

-- Token lookup happens before the tenant is known; return only the routing
-- tuple, never business data. Revoked/expired tokens are not returned.
CREATE FUNCTION mcp_auth_token(p_hash bytea)
RETURNS TABLE(tenant_id uuid, token_id uuid, membership_id uuid)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,public AS $$
  SELECT t.tenant_id,t.id,t.membership_id
  FROM mcp_tokens t
  WHERE t.token_hash=p_hash AND t.revoked_at IS NULL
    AND (t.expires_at IS NULL OR t.expires_at > now())
  LIMIT 1
$$;
REVOKE ALL ON FUNCTION mcp_auth_token(bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION mcp_auth_token(bytea) TO nexora_app;

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['mcp_tokens','mcp_tool_invocations'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())', t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON mcp_tokens,mcp_tool_invocations TO nexora_app;
