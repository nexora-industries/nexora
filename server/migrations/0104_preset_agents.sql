-- 平台预置助手（docs/16 第 1、2.3、4.1、6.1 节）：租户首次使用时按需安装
-- 两份平台版本（per tenant），之后使用同一套发布、授权、运行和审计机制。
ALTER TABLE tenants ADD COLUMN preset_agents_seeded boolean NOT NULL DEFAULT false;
GRANT UPDATE(preset_agents_seeded) ON tenants TO nexora_app;
