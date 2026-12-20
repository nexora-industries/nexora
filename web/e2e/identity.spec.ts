import { expect, type Page, test } from "@playwright/test";

async function login(page: Page, tenant: string, user: string) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill(user);
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(
    page.getByRole("heading", { name: /你好/ }).or(page.getByText("该账号关联多个租户")),
  ).toBeVisible();
  if (await page.getByText("该账号关联多个租户").isVisible()) {
    await page.getByRole("button", { name: new RegExp(tenant) }).click();
  }
  await expect(page.getByRole("heading", { name: /你好/ })).toBeVisible();
}
test("独立租户、直接访问拒绝并留痕、角色授权同步", async ({ page, browser }) => {
  const member = await browser.newPage();
  const other = await browser.newPage();
  try {
    await login(page, "atlas", "lin");
    await login(member, "atlas", "chen");
    await login(other, "pine", "zhou");
    await other.goto("/admin/users");
    await expect(other.getByRole("cell", { name: "zhou" })).toBeVisible();
    await expect(other.getByRole("cell", { name: "lin" })).toHaveCount(0);
    await member.goto("/admin/users");
    await expect(member.getByText("无权访问此页面")).toBeVisible();
    expect((await member.request.get("/api/v1/users")).status()).toBe(403);
    await page.goto("/admin/audit");
    await page.getByPlaceholder("账号").fill("chen");
    await page.getByLabel("结果").selectOption("denied");
    await page.getByRole("button", { name: "查询" }).click();
    await expect(page.getByRole("row").filter({ hasText: "用户管理" }).first()).toContainText("拒绝");
    await page.getByRole("navigation").getByText("菜单权限").click();
    await page.getByLabel("选择角色").selectOption({ label: "协作成员" });
    const users = page.getByRole("checkbox", { name: "用户管理" });
    await users.check();
    const save = page.getByRole("button", { name: "保存权限" });
    await save.click();
    await expect(page.getByText("权限已更新")).toBeVisible();
    try {
      await expect(member.getByLabel("搜索成员")).toBeVisible();
      await expect(member.getByRole("cell", { name: "lin" })).toBeVisible();
      await expect(member.getByRole("button", { name: "新增成员" })).toHaveCount(0);
      expect((await member.request.get("/api/v1/users")).status()).toBe(200);
    } finally {
      await page.getByRole("checkbox", { name: "系统管理" }).uncheck();
      await save.click();
      await expect(page.getByText("权限已更新")).toBeVisible();
    }
    await expect(member.getByText("无权访问此页面")).toBeVisible();
    await expect(member.getByRole("navigation").getByText("用户管理")).toHaveCount(0);
    expect((await member.request.get("/api/v1/users")).status()).toBe(403);
  } finally {
    await member.close();
    await other.close();
  }
});

test("新建角色、成员，分配角色并停用成员", async ({ page, browser }) => {
  const suffix = Date.now();
  const role = `访客${suffix}`;
  const user = `visitor${suffix}`;
  await login(page, "atlas", "lin");
  await page.goto("/admin/roles");
  await page.getByRole("button", { name: "新增角色" }).click();
  await page.getByLabel("角色名称").fill(role);
  await page.getByRole("button", { name: "保存" }).click();
  await expect(page.getByRole("cell", { name: role })).toBeVisible();
  await page.goto("/admin/users");
  await page.getByRole("button", { name: "新增成员" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByPlaceholder("输入账号").fill(user);
  await dialog.getByLabel("成员姓名").fill("访客");
  await dialog.getByLabel("初始密码").fill("Nexora-demo-42");
  await dialog.getByRole("button", { name: "保存" }).click();
  const row = page.getByRole("row").filter({ hasText: user });
  await row.getByText("分配角色").click();
  await dialog.getByLabel(role).check();
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(row).toContainText(role);
  await page.goto("/admin/roles");
  await page.getByRole("row").filter({ hasText: role }).getByText("查看权限").click();
  await dialog.getByLabel("按成员预览有效权限").selectOption({ label: `访客 · ${user}` });
  await expect(dialog.getByText("暂无权限")).toHaveCount(2);
  await page.goto("/admin/users");
  const guest = await browser.newPage();
  try {
    await guest.goto("/");
      await guest.getByPlaceholder("请输入账号").fill(user);
    await guest.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
    await guest.getByRole("button", { name: "登录", exact: true }).click();
    await expect(guest.getByText("暂无可用菜单")).toBeVisible();
    await row.getByText("编辑").click();
    await dialog.getByLabel("成员状态").selectOption("no");
    await dialog.getByRole("button", { name: "保存" }).click();
    await expect(row).toContainText("已停用");
    await expect(guest.getByText("登录天枢")).toBeVisible();
  } finally {
    await guest.close();
  }
});

test("移动端新建租户、指定管理员、启停并撤销旧会话", async ({ page, browser }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await login(page, "atlas", "lin");
  await page.getByRole("button", { name: "展开导航" }).click();
  await page.getByRole("navigation").getByText("租户管理").click();
  const tenant = `demo${Date.now()}`;
  await page.getByRole("button", { name: "新增租户" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("租户名称").fill("新空间");
  await dialog.getByLabel("租户标识").fill(tenant);
  await dialog.getByLabel("账号来源").selectOption("existing");
  await dialog.getByPlaceholder("输入账号").fill("chen");
  await dialog.getByLabel("成员姓名").fill("陈安");
  await dialog.getByRole("button", { name: "保存" }).click();
  const row = page.getByRole("row").filter({ hasText: tenant });
  await expect(row).toContainText("已启用");
  const tenantAdmin = await browser.newPage();
  try {
    await login(tenantAdmin, tenant, "chen");
    await tenantAdmin.goto("/admin/tenants");
    await expect(tenantAdmin.getByRole("cell", { name: tenant })).toBeVisible();
    await expect(tenantAdmin.getByRole("button", { name: "新增租户" })).toHaveCount(0);
    for (const action of ["停用", "启用"]) {
      await row.getByRole("button", { name: action }).click();
      await dialog.getByRole("button", { name: "保存" }).click();
      await expect(row).toContainText(`已${action}`);
    }
    await expect(tenantAdmin.getByText("登录天枢")).toBeVisible();
    await page.getByRole("button", { name: "展开导航" }).click();
    await page.getByRole("button", { name: "退出登录" }).click();
    await expect(page.getByText("登录天枢")).toBeVisible();
  } finally {
    await tenantAdmin.close();
  }
});
