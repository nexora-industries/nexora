-- 导入的合并请求保留来源、原编号与来源作者；不导入历史批准。
ALTER TABLE pull_requests
  ADD COLUMN IF NOT EXISTS external_source text NOT NULL DEFAULT '';
ALTER TABLE pull_requests
  ADD COLUMN IF NOT EXISTS external_number int;
ALTER TABLE pull_requests
  ADD COLUMN IF NOT EXISTS external_author text NOT NULL DEFAULT '';
CREATE UNIQUE INDEX IF NOT EXISTS pull_requests_external_unique
  ON pull_requests(tenant_id,repository_id,external_source,external_number)
  WHERE external_source <> '';
