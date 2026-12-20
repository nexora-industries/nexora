-- 导入记录可选择元数据适配器；导入的议题保留来源、原编号与来源作者。
ALTER TABLE repository_imports
  ADD COLUMN IF NOT EXISTS metadata_adapter text NOT NULL DEFAULT '';
ALTER TABLE issues
  ADD COLUMN IF NOT EXISTS external_source text NOT NULL DEFAULT '';
ALTER TABLE issues
  ADD COLUMN IF NOT EXISTS external_number int;
ALTER TABLE issues
  ADD COLUMN IF NOT EXISTS external_author text NOT NULL DEFAULT '';
ALTER TABLE issue_comments
  ADD COLUMN IF NOT EXISTS external_author text NOT NULL DEFAULT '';
CREATE UNIQUE INDEX IF NOT EXISTS issues_external_unique
  ON issues(tenant_id,repository_id,external_source,external_number)
  WHERE external_source <> '';
