-- 部署环境可指定执行资源池，配置后由资源池 Runner 执行部署步骤。
ALTER TABLE deploy_environments
  ADD COLUMN IF NOT EXISTS deploy_pool text NOT NULL DEFAULT '';
