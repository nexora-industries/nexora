-- 模型供应商密钥暂以明文存储；后续接入凭据管理后再迁移。
ALTER TABLE providers ADD COLUMN api_key text NOT NULL DEFAULT '';
ALTER TABLE providers DROP COLUMN credential_ref;
