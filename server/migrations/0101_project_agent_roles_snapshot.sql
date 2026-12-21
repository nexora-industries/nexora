-- 项目快照就是它使用的模板版本；草稿模板尚未发布时没有 template_versions 行。
-- 职责分配按 (project_id, role_key) 唯一，template_version_id 仅作可空记录。
ALTER TABLE project_agent_roles DROP CONSTRAINT project_agent_roles_pkey;
ALTER TABLE project_agent_roles DROP CONSTRAINT project_agent_roles_template_version_id_fkey;
ALTER TABLE project_agent_roles ALTER COLUMN template_version_id DROP NOT NULL;
ALTER TABLE project_agent_roles ADD PRIMARY KEY (project_id, role_key);
