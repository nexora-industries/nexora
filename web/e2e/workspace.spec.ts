import { expect, type Page, test } from "@playwright/test";

async function login(page: Page, tenant: string, user: string) {
  await page.goto("/");
  await page.getByPlaceholder("请输入租户标识").fill(tenant);
  await page.getByPlaceholder("请输入账号").fill(user);
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(page.getByRole("heading", { name: /你好/ })).toBeVisible();
}

test("模板设计：视图字段、检查、保存与两个页签", async ({ page }) => {
  const suffix = Date.now();
  const name = `演示模板${suffix}`;
  await login(page, "atlas", "lin");
  await page.goto("/templates");
  await expect(page.getByRole("heading", { name: "模板配置" })).toBeVisible();
  await page.getByRole("button", { name: "新增模板" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("模板名称").fill(name);
  await dialog.getByLabel("说明").fill("端到端测试模板");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  const row = page.getByRole("row").filter({ hasText: name });
  await expect(row).toBeVisible();
  await row.getByRole("button", { name: "编辑" }).click();
  await expect(page.getByRole("heading", { name })).toBeVisible();
  await expect(page.getByRole("button", { name: "视图设计" })).toBeVisible();
  await expect(page.getByRole("button", { name: "流程设计" })).toBeVisible();

  await page.getByRole("button", { name: "新增自定义字段" }).click();
  const field = page.locator(".field-row").last();
  await field.getByLabel("字段名称").fill("编号");
  await field.getByLabel("字段标识").fill("number");
  await field.getByLabel("字段类型").selectOption("text");
  await page.getByRole("button", { name: "检查" }).click();
  await expect(page.getByText("检查通过")).toBeVisible();
  await page.getByRole("button", { name: "保存" }).click();
  await expect(page.getByText(/版本 2/)).toBeVisible();
  await page.getByRole("button", { name: "流程设计" }).click();
  await expect(page.getByText("还没有流程")).toBeVisible();
  await page.getByRole("button", { name: "新增流程" }).click();
  await expect(page.locator(".flow-designer")).toBeVisible();
  await page.getByRole("button", { name: "视图设计" }).click();
  await expect(page.locator(".view-designer")).toBeVisible();
});

test("项目空间：动态导航、三种展示方式、记录增改与评论", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `活动项目${suffix}`;
  await login(page, "atlas", "lin");
  await page.goto("/projects");
  await expect(page.getByRole("heading", { name: "项目空间" })).toBeVisible();
  await page.getByRole("button", { name: "新建项目" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(projectName);
  await dialog.getByLabel("说明").fill("端到端验收");
  await dialog.getByLabel("绑定模板").selectOption({ label: "活动筹备（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/views\/activity$/);
  await expect(page.getByRole("heading", { name: projectName, exact: true })).toBeVisible();
  const nav = page.locator(".project-nav");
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
  await sheet.getByRole("button", { name: "编辑" }).click();
  form = page.getByRole("dialog");
  await form.getByLabel("标题").fill("展台物料");
  await form.getByRole("button", { name: "保存" }).click();
  await expect(form).toBeHidden();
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

test("软件研发项目：里程碑视图展示项目概览扩展", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `研发项目${suffix}`;
  await login(page, "atlas", "lin");
  await page.goto("/projects");
  await expect(page.getByRole("heading", { name: "项目空间" })).toBeVisible();
  await page.getByRole("button", { name: "新建项目" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(projectName);
  await dialog.getByLabel("绑定模板").selectOption({ label: "软件研发（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/views\//);
  const nav = page.locator(".project-nav");
  await nav.getByRole("link", { name: "里程碑" }).click();
  await expect(page).toHaveURL(/\/views\/milestones$/);
  await expect(page.getByRole("heading", { name: "项目概览" })).toBeVisible();
  await expect(page.getByText("运行中流程")).toBeVisible();
  await nav.getByRole("link", { name: "开发任务" }).click();
  await expect(page).toHaveURL(/\/views\/tasks$/);
  await expect(page.getByRole("heading", { name: "迭代看板" })).toBeVisible();
  for (const [title, iteration] of [
    ["看板任务A", "S1"],
    ["看板任务B", "S2"],
  ]) {
    await page.getByRole("button", { name: "新增记录" }).click();
    const form = page.getByRole("dialog");
    await form.getByLabel("标题").fill(title);
    await form.getByLabel("迭代").fill(iteration);
    await form.getByRole("button", { name: "保存" }).click();
    await expect(form).toBeHidden();
  }
  const board = page.locator(".iteration-board");
  const cardA = board.locator(".iteration-card").filter({ hasText: "看板任务A" });
  const secondColumn = board.locator(".iteration-column").filter({ hasText: "S2" });
  await cardA.dragTo(secondColumn);
  await expect(secondColumn.getByText("看板任务A")).toBeVisible();
  await nav.getByRole("link", { name: "测试用例" }).click();
  await expect(page).toHaveURL(/\/views\/tests$/);
  await expect(page.getByRole("heading", { name: "验证与发布" })).toBeVisible();
  await nav.getByRole("link", { name: "需求" }).click();
  await expect(page).toHaveURL(/\/views\/requirements$/);
  await expect(page.getByRole("heading", { name: "需求与变更" })).toBeVisible();
  await nav.getByRole("link", { name: "验收单" }).click();
  await expect(page).toHaveURL(/\/views\/acceptances$/);
  await expect(page.getByRole("heading", { name: "批次与验收" })).toBeVisible();
  await nav.getByRole("link", { name: "合同" }).click();
  await expect(page).toHaveURL(/\/views\/contracts$/);
  await expect(page.getByRole("heading", { name: "合同履约" })).toBeVisible();
});
