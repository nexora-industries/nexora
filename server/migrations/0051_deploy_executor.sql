-- 部署环境可配置受信容器任务；部署记录保存执行日志并支持排队与运行状态。
ALTER TABLE deploy_environments
  ADD COLUMN IF NOT EXISTS deploy_image text NOT NULL DEFAULT '',
  ADD COLUMN IF NOT EXISTS deploy_command text NOT NULL DEFAULT '',
  ADD COLUMN IF NOT EXISTS deploy_timeout_seconds int NOT NULL DEFAULT 300;
ALTER TABLE deploy_environments
  DROP CONSTRAINT IF EXISTS deploy_environments_deploy_timeout_seconds_check;
ALTER TABLE deploy_environments
  ADD CONSTRAINT deploy_environments_deploy_timeout_seconds_check
  CHECK (deploy_timeout_seconds BETWEEN 1 AND 86400);

ALTER TABLE deployments DROP CONSTRAINT IF EXISTS deployments_status_check;
ALTER TABLE deployments
  ADD CONSTRAINT deployments_status_check
  CHECK (status IN ('pending_approval','pending_execution','running','success','failure','cancelled'));
ALTER TABLE deployments
  ADD COLUMN IF NOT EXISTS logs text NOT NULL DEFAULT '';
