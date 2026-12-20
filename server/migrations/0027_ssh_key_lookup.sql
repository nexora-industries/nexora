-- SSH 认证发生在确认租户之前，只返回可用的密钥归属，不暴露其他密钥信息。
CREATE FUNCTION repository_ssh_key_members(fingerprint text)
RETURNS TABLE(tenant_id uuid, membership_id uuid, key_id uuid)
LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog,public AS $$
  SELECT k.tenant_id,k.membership_id,k.id
  FROM repository_ssh_keys k
  JOIN memberships m ON m.tenant_id=k.tenant_id AND m.id=k.membership_id
  JOIN tenants t ON t.id=k.tenant_id
  WHERE k.fingerprint=$1 AND k.revoked_at IS NULL AND m.active AND t.active
$$;
REVOKE ALL ON FUNCTION repository_ssh_key_members(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION repository_ssh_key_members(text) TO nexora_app;
