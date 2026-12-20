-- 导入发行版保留来源平台与来源作者。
ALTER TABLE releases
  ADD COLUMN IF NOT EXISTS external_source text NOT NULL DEFAULT '';
ALTER TABLE releases
  ADD COLUMN IF NOT EXISTS external_author text NOT NULL DEFAULT '';
