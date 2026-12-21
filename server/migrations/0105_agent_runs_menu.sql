-- 运行记录入口：智能体 → 运行记录（/agent-runs）。
INSERT INTO menus(key,parent,name,path,position)
VALUES ('agent-runs','agents','运行记录','/agent-runs',35)
ON CONFLICT (key) DO NOTHING;
INSERT INTO role_grants(tenant_id,role_id,permission)
SELECT r.tenant_id,r.id,'agent-runs' FROM roles r WHERE r.builtin
ON CONFLICT DO NOTHING;
