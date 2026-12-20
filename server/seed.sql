-- Disposable development/test databases only. Reruns preserve passwords and edits.
BEGIN;
INSERT INTO tenants(code,name,platform) VALUES ('atlas','星图科技',true),('pine','青松设计',false)
  ON CONFLICT DO NOTHING;
INSERT INTO users(username,password_hash)
  SELECT username,crypt('Nexora-demo-42',gen_salt('bf',11)) FROM (VALUES ('lin'),('chen'),('zhou')) a(username)
  ON CONFLICT DO NOTHING;
WITH created_roles AS (
INSERT INTO roles(tenant_id,name,scope,builtin)
  SELECT t.id,r.name,'tenant',r.builtin FROM tenants t CROSS JOIN (VALUES ('租户管理员',true),('协作成员',false)) r(name,builtin)
  WHERE t.code IN ('atlas','pine') ON CONFLICT DO NOTHING RETURNING *
)
INSERT INTO role_grants(tenant_id,role_id,permission)
  SELECT t.id,r.id,m.key FROM created_roles r JOIN tenants t ON r.tenant_id=t.id CROSS JOIN menus m
  WHERE t.code IN ('atlas','pine') AND
    ((r.builtin AND (t.platform OR m.key<>'tenants.manage')) OR
     (r.name='协作成员' AND m.key='home'))
  ON CONFLICT DO NOTHING;
WITH created_members AS (
INSERT INTO memberships(tenant_id,user_id,name)
  SELECT t.id,u.id,a.name FROM (VALUES ('atlas','lin','林序'),('atlas','chen','陈安'),('pine','zhou','周宁'),('pine','chen','陈安')) a(code,username,name)
  JOIN tenants t USING(code) JOIN users u USING(username) ON CONFLICT DO NOTHING RETURNING *
)
INSERT INTO membership_roles(tenant_id,membership_id,role_id)
  SELECT t.id,m.id,r.id FROM created_members m JOIN tenants t ON t.id=m.tenant_id JOIN users u ON u.id=m.user_id
  JOIN roles r ON r.tenant_id=t.id AND r.name=CASE WHEN u.username='chen' THEN '协作成员' ELSE '租户管理员' END
  WHERE (t.code,u.username) IN (('atlas','lin'),('atlas','chen'),('pine','zhou'),('pine','chen'))
  AND r.scope='tenant' ON CONFLICT DO NOTHING;
INSERT INTO calendar_days(tenant_id,date,name,day_type)
  SELECT t.id,r.date,r.name,r.day_type FROM tenants t CROSS JOIN calendar_reference r
  WHERE t.code IN ('atlas','pine') ON CONFLICT (tenant_id,date) DO NOTHING;
COMMIT;
