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

test("模板设计：视图字段、检查、保存与两个页签", async ({ page }) => {
  const suffix = Date.now();
  const name = `演示模板${suffix}`;
  await login(page, "atlas", "lin");
  await page.goto("/templates");
  await expect(page.locator("header [aria-current=page]")).toHaveText("模板配置");
  await page.getByRole("button", { name: "新增模板" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("模板名称").fill(name);
  await dialog.getByLabel("说明").fill("端到端测试模板");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  await page.getByLabel("搜索模板").fill(name);
  const row = page.getByRole("row").filter({ hasText: name });
  await expect(row).toBeVisible();
  await row.getByRole("button", { name: "编辑" }).click();
  await expect(page.getByRole("heading", { name })).toBeVisible();
  await expect(page.getByRole("navigation", { name: "模板导航" })).toBeVisible();
  await expect(page.getByRole("navigation", { name: "主导航" })).toHaveCount(0);
  await expect(page.getByRole("link", { name: "视图设计" })).toBeVisible();
  await expect(page.getByRole("link", { name: "流程设计" })).toBeVisible();

  await page.getByRole("button", { name: "新增自定义字段" }).click();
  const field = page.locator(".field-row").last();
  await field.getByLabel("字段名称").fill("编号");
  await field.getByLabel("字段标识").fill("number");
  await field.getByLabel("字段类型").selectOption("text");
  await page.getByRole("button", { name: "新增布局" }).click();
  await page.getByLabel("布局名称").fill("复核网格");
  await page.getByLabel("布局展示方式").selectOption("grid");
  await page.getByRole("button", { name: "检查" }).click();
  await expect(page.getByText("检查通过")).toBeVisible();
  await page.getByRole("button", { name: "保存" }).click();
  await expect(page.getByText(/版本 2/)).toBeVisible();
  await page.getByRole("link", { name: "流程设计" }).click();
  await expect(page).toHaveURL(/\/templates\/[^/]+\/edit\/flow$/);
  await expect(page.locator(".flow-designer")).toBeVisible();
  await expect(page.getByRole("button", { name: "设置运行范围" })).toBeVisible();
  await page.getByRole("link", { name: "视图设计" }).click();
  await expect(page).toHaveURL(/\/templates\/[^/]+\/edit\/views$/);
  await expect(page.locator(".view-designer")).toBeVisible();

  // A layout shares its object's records and survives a project reload.
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  await dialog.getByLabel("项目名称").fill(`复核项目${suffix}`);
  await dialog.getByLabel("绑定模板").selectOption({ label: `${name}（v2）` });
  await dialog.getByRole("button", { name: "创建" }).click();
  const layouts = page.getByLabel("切换业务视图");
  await layouts.selectOption({ label: "复核网格" });
  await page.getByRole("button", { name: "新增记录" }).click();
  await dialog.getByLabel("标题").fill("复核记录");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(page.locator(".record-grid")).toContainText("复核记录");
  await page.reload();
  await expect(layouts).toHaveValue("复核网格");
  await layouts.selectOption({ label: "默认视图" });
  await expect(page.locator(".record-table")).toContainText("复核记录");
});

test("项目空间：动态导航、三种展示方式、记录增改与评论", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `活动项目${suffix}`;
  await login(page, "atlas", "lin");
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(projectName);
  await dialog.getByLabel("说明").fill("端到端验收");
  await dialog.getByLabel("绑定模板").selectOption({ label: "活动筹备（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/views\/activity$/);
  await expect(page.getByRole("heading", { name: projectName, exact: true })).toBeVisible();
  const sidebar = page.locator("aside");
  await expect(sidebar.getByRole("navigation", { name: "项目导航" })).toBeVisible();
  await expect(page.getByRole("navigation", { name: "主导航" })).toHaveCount(0);
  const nav = sidebar.locator(".project-nav");
  await expect(nav.getByRole("link", { name: "概览" })).toBeVisible();
  await expect(nav.getByRole("link", { name: "设置" })).toBeVisible();
  await expect(nav.getByRole("link", { name: "活动" })).toBeVisible();
  await expect(nav.getByRole("link", { name: "物料" })).toBeVisible();

  await page.getByRole("button", { name: "新增记录" }).click();
  let form = page.getByRole("dialog");
  await expect(form.getByRole("heading", { name: "新增记录" })).toBeVisible();
  await form.getByLabel("标题").fill("年度年会");
  await form.getByLabel("正文").fill("筹备方案");
  await form.getByLabel("准备物料").check();
  await form.getByRole("button", { name: "保存" }).click();
  await expect(form).toBeHidden();
  await expect(page.getByRole("button", { name: "年度年会" })).toBeVisible();

  await nav.getByRole("link", { name: "物料" }).click();
  await expect(page).toHaveURL(/\/views\/materials$/);
  await expect(nav.getByRole("link", { name: "物料" })).toHaveClass(/active/);
  await page.getByRole("button", { name: "新增记录" }).click();
  form = page.getByRole("dialog");
  await form.getByLabel("标题").fill("展台");
  await form.getByLabel("数量").fill("2");
  await form.getByLabel("对应活动").selectOption({ label: "年度年会" });
  await form.getByRole("button", { name: "保存" }).click();
  await expect(form).toBeHidden();
  await expect(page.getByRole("button", { name: "展台" })).toBeVisible();

  await page.getByRole("button", { name: "网格" }).click();
  await expect(page.locator(".record-grid")).toBeVisible();
  await page.getByRole("button", { name: "树形" }).click();
  await expect(page.locator(".record-table")).toBeVisible();
  await page.getByRole("button", { name: "列表" }).click();
  await expect(page.locator(".record-table")).toBeVisible();

  await page.getByRole("button", { name: "显示列" }).click();
  const columns = page.getByRole("dialog");
  await columns.getByLabel("类别").uncheck();
  await columns.getByRole("button", { name: "保存" }).click();
  await expect(columns).toBeHidden();
  await expect(page.locator(".record-table thead")).not.toContainText("类别");

  await page.getByRole("button", { name: "展台" }).click();
  const sheet = page.locator(".sheet");
  await expect(sheet.getByRole("heading", { name: "展台" })).toBeVisible();
  await sheet.getByPlaceholder("写下评论，其他人可在此跟进").fill("请补充到场时间");
  await sheet.getByRole("button", { name: "发送" }).click();
  await expect(sheet.getByText("请补充到场时间")).toBeVisible();
  await sheet.getByLabel("标题").fill("展台物料");
  await sheet.getByRole("button", { name: "保存" }).click();
  await expect(sheet.getByRole("heading", { name: "展台物料" })).toBeVisible();
  await expect(sheet.getByText("版本 v2")).toBeVisible();
  await page.locator(".sheet-head").getByRole("button").first().click();
  await expect(page.locator(".sheet")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "展台物料" })).toBeVisible();

  await page.getByLabel("搜索记录").fill("展台");
  await page.getByLabel("搜索记录").press("Enter");
  await expect(page.getByRole("button", { name: "展台物料" })).toBeVisible();
  await page.getByLabel("搜索记录").fill("不存在");
  await page.getByLabel("搜索记录").press("Enter");
  await expect(page.getByText("没有匹配的记录")).toBeVisible();
});

test("项目固定导航：概览与设置", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `项目导航${suffix}`;
  await login(page, "atlas", "lin");
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(projectName);
  await dialog.getByLabel("绑定模板").selectOption({ label: "活动筹备（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/views\/activity$/);

  const nav = page.locator(".project-nav");
  await nav.getByRole("link", { name: "概览" }).click();
  await expect(page).toHaveURL(/\/overview$/);
  await expect(page.locator(".overview-stat").filter({ hasText: "项目记录" }).locator("strong")).toHaveText("0");
  await expect(page.locator(".overview-view-link").first()).toBeVisible();
  await nav.getByRole("link", { name: "交付清单" }).click();
  await expect(page).toHaveURL(/\/deliveries$/);
  await expect(page.getByRole("heading", { name: "暂无可见的交付项" })).toBeVisible();

  await nav.getByRole("link", { name: "设置" }).click();
  await expect(page).toHaveURL(/\/settings$/);
  const settingsNav = page.getByRole("navigation", { name: "设置导航" });
  await expect(settingsNav.getByRole("link", { name: "基本信息" })).toHaveClass(/active/);
  await expect(page.getByLabel("项目名称")).toBeVisible();
  await settingsNav.getByRole("link", { name: "成员管理" }).click();
  await expect(page).toHaveURL(/\/settings\/members$/);
  await expect(page.locator(".settings-member-list")).toBeVisible();
  await settingsNav.getByRole("link", { name: "模板升级" }).click();
  await expect(page).toHaveURL(/\/settings\/upgrade$/);
  await expect(page.getByText(/当前模板版本/)).toBeVisible();
});

test("软件研发项目：视图不再展示扩展卡片", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `研发项目${suffix}`;
  await login(page, "atlas", "lin");
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(projectName);
  await dialog.getByLabel("绑定模板").selectOption({ label: "软件研发（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/views\//);
  const nav = page.locator(".project-nav");
  for (const [view, label] of [
    ["milestones", "里程碑"],
    ["tasks", "开发任务"],
    ["tests", "测试用例"],
    ["requirements", "需求"],
    ["acceptances", "验收单"],
    ["contracts", "合同"],
  ]) {
    await nav.getByRole("link", { name: label }).click();
    await expect(page).toHaveURL(new RegExp(`/views/${view}$`));
    await expect(page.locator(".extension-card")).toHaveCount(0);
  }
});
