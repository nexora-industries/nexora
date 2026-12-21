-- 将租户级配置入口归入系统管理，保留权限标识与页面地址。
UPDATE menus
SET parent = 'admin'
WHERE key IN ('cost.manage', 'portraits.admin');
