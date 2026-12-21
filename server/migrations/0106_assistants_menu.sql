-- 我的助手入口：智能体 → 我的助手（/assistants）。
INSERT INTO menus(key,parent,name,path,position)
VALUES ('assistants','agents','我的助手','/assistants',36)
ON CONFLICT (key) DO NOTHING;
INSERT INTO role_grants(tenant_id,role_id,permission)
SELECT r.tenant_id,r.id,'assistants' FROM roles r WHERE r.builtin
ON CONFLICT DO NOTHING;
