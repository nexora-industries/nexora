import { expect, type Page, test } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(page.getByRole("navigation", { name: "主导航" })).toBeVisible();
}

test("流程设计器：画布节点、检查与模拟", async ({ page }) => {
  await login(page);
  await page.goto("/templates");
  const row = page.getByRole("row").filter({ hasText: "活动筹备" }).first();
  await row.getByRole("button", { name: "编辑" }).click();
  await expect(page.getByRole("heading", { name: "活动筹备" })).toBeVisible();
  await page.getByRole("link", { name: "流程设计" }).click();
  await expect(page).toHaveURL(/\/templates\/[^/]+\/edit\/flow$/);
  await expect(page.locator(".react-flow__node").filter({ hasText: "起草清单" })).toBeVisible();
  await expect(page.locator(".react-flow__node").filter({ hasText: "核对清单" })).toBeVisible();
  await expect(page.locator(".react-flow__node").filter({ hasText: "复核清单" })).toBeVisible();
  await page.locator(".react-flow__node").filter({ hasText: "复核清单" }).click();
  await expect(page.getByText("节点属性")).toBeVisible();
  await expect(page.getByLabel("节点视图").first()).toHaveValue("materials");
  const templateNav = page.getByRole("navigation", { name: "模板导航" });
  await expect(templateNav.getByRole("button", { name: "全程" })).toBeVisible();
  await expect(templateNav.getByRole("button", { name: "设置运行范围" })).toBeVisible();
  await expect(
    page.locator(".flow-list-panel").getByRole("button", { name: "设置运行范围" }),
  ).toHaveCount(0);
  await page.getByRole("button", { name: "检查" }).click();
  await expect(page.getByText("检查通过")).toBeVisible();
  await page.getByRole("button", { name: "测试" }).click();
  await expect(page.getByText("模拟结果")).toBeVisible();
  await expect(page.locator(".notice").filter({ hasText: "模拟结果" })).toContainText("复核清单");
});

test("流程设计器：软件研发模板自动布局", async ({ page }) => {
  await login(page);
  await page.goto("/templates");
  const row = page.getByRole("row").filter({ hasText: "软件研发" }).first();
  await row.getByRole("button", { name: "编辑" }).click();
  await page.getByRole("link", { name: "流程设计" }).click();
  await expect(page).toHaveURL(/\/templates\/[^/]+\/edit\/flow$/);
  const nodes = page.locator(".react-flow__node");
  await expect(nodes).toHaveCount(45);
  await page.getByRole("button", { name: "自动布局" }).click();
  await expect
    .poll(async () =>
      new Set(
        await nodes.evaluateAll((elements) =>
          elements.map((element) => (element as HTMLElement).style.transform),
        ),
      ).size,
    )
    .toBe(45);
});

test("手动发起流程：认领、提交、退回、通过与收件箱", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `流程验收${suffix}`;
  const activityTitle = `年会${suffix}`;
  await login(page);
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(projectName);
  await dialog.getByLabel("绑定模板").selectOption({ label: "活动筹备（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/views\/activity$/);
  const projectId = page.url().split("/projects/")[1].split("/")[0];
  await expect(page.getByRole("heading", { name: projectName, exact: true })).toBeVisible();

  await page.getByRole("button", { name: "新增记录" }).click();
  let form = page.getByRole("dialog");
  await form.getByLabel("标题").fill(activityTitle);
  await form.getByRole("button", { name: "保存" }).click();
  await expect(form).toBeHidden();

  await page.getByRole("button", { name: "发起流程" }).click();
  form = page.getByRole("dialog");
  await expect(form.getByRole("heading", { name: "发起流程" })).toBeVisible();
  await form.getByLabel(/输入记录/).selectOption({ label: activityTitle });
  await form.getByRole("button", { name: "发起" }).click();
  await expect(form).toBeHidden();
  await expect(page.getByText(/流程已发起/)).toBeVisible();

  // The draft node creates a materials record tied to this flow.
  await page.locator(".project-nav").getByRole("link", { name: "物料" }).click();
  await page.getByRole("button", { name: "新增记录" }).click();
  form = page.getByRole("dialog");
  await form.getByLabel("标题").fill("展台");
  await form.getByLabel("数量").fill("3");
  await form.getByLabel("对应活动").selectOption({ label: activityTitle });
  await form.getByRole("button", { name: "保存" }).click();
  await expect(form).toBeHidden();

  await page.goto("/inbox");
  await page.getByLabel("筛选项目").selectOption(projectId);
  await expect(page.getByRole("tab", { name: /待处理/ })).toHaveAttribute("aria-selected", "true");
  const card = page.locator(".inbox-card").first();
  await expect(card).toContainText("起草清单");
  await card.getByRole("button", { name: "提交" }).click();
  await page.getByRole("tab", { name: /待认领/ }).click();
  await expect(card).toContainText("核对清单");
  await card.getByRole("button", { name: "认领" }).click();
  await page.getByRole("tab", { name: /待处理/ }).click();
  await expect(card).toContainText("已认领");
  await card.getByRole("button", { name: "提交" }).click();
  await expect(card).toContainText("复核清单");
  await card.getByRole("button", { name: "退回" }).click();
  await card.getByLabel("退回原因").fill("请补充到场时间");
  await card.getByRole("button", { name: "确认退回" }).click();
  await page.getByRole("tab", { name: /待认领/ }).click();
  await expect(card).toContainText("核对清单");
  await card.getByRole("button", { name: "认领" }).click();
  await page.getByRole("tab", { name: /待处理/ }).click();
  await card.getByRole("button", { name: "提交" }).click();
  await expect(card).toContainText("复核清单");
  await card.getByRole("button", { name: "通过" }).click();
  await expect(page.locator(".inbox-list-item")).toHaveCount(0);
  await expect(page.getByText("没有待处理任务")).toBeVisible();
  await page.getByRole("tab", { name: /已办/ }).click();
  await page.locator(".inbox-list-item").filter({ hasText: "退回" }).first().click();
  await expect(page.getByRole("tabpanel")).toContainText("退回");

  const records = await page.request.get(`/api/v1/projects/${projectId}/views/materials/records`);
  const pageData = (await records.json()) as { items: { title: string; status: string }[] };
  expect(pageData.items.find((item) => item.title === "展台")?.status).toBe("approved");
});

test("保存事件自动发起流程且条件不满足不触发", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `事件验收${suffix}`;
  await login(page);
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(projectName);
  await dialog.getByLabel("绑定模板").selectOption({ label: "活动筹备（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/views\/activity$/);
  const projectId = page.url().split("/projects/")[1].split("/")[0];

  // Saving prepare_materials=false does not start a flow.
  await page.getByRole("button", { name: "新增记录" }).click();
  let form = page.getByRole("dialog");
  await form.getByLabel("标题").fill(`普通活动${suffix}`);
  await form.getByRole("button", { name: "保存" }).click();
  await expect(form).toBeHidden();
  await page.goto("/inbox");
  await page.getByLabel("筛选项目").selectOption(projectId);
  await expect(page.locator(".inbox-list-item")).toHaveCount(0);

  // Saving the same field as true starts a flow automatically.
  await page.goto(`/projects/${projectId}/views/activity`);
  await page.getByRole("button", { name: "新增记录" }).click();
  form = page.getByRole("dialog");
  await form.getByLabel("标题").fill(`需筹备活动${suffix}`);
  await form.getByLabel("准备物料").check();
  await form.getByRole("button", { name: "保存" }).click();
  await expect(form).toBeHidden();
  await page.goto("/inbox");
  await page.getByLabel("筛选项目").selectOption(projectId);
  const card = page.locator(".inbox-card").first();
  await expect(card).toContainText("起草清单");
  await expect(page.locator(".inbox-list-item")).toHaveCount(1);

  // A title-only save does not satisfy the changed-field condition.
  await page.goto(`/projects/${projectId}/views/activity`);
  await page.getByRole("button", { name: `普通活动${suffix}` }).click();
  const sheet = page.locator(".sheet");
  await sheet.getByLabel("标题").fill(`普通活动改名${suffix}`);
  await sheet.getByRole("button", { name: "保存" }).click();
  await expect(sheet.getByRole("heading", { name: `普通活动改名${suffix}` })).toBeVisible();
  await page.goto("/inbox");
  await page.getByLabel("筛选项目").selectOption(projectId);
  await expect(page.locator(".inbox-list-item")).toHaveCount(1);
});

test("收件箱：分页并在筛选时回到第一页", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `收件箱分页${suffix}`;
  await login(page);
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(projectName);
  await dialog.getByLabel("绑定模板").selectOption({ label: "活动筹备（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/views\/activity$/);
  const projectId = page.url().split("/projects/")[1].split("/")[0];

  for (let index = 1; index <= 11; index++) {
    await page.getByRole("button", { name: "新增记录" }).click();
    const form = page.getByRole("dialog");
    await form.getByLabel("标题").fill(`${projectName}-${index}`);
    await form.getByLabel("准备物料").check();
    await form.getByRole("button", { name: "保存" }).click();
    await expect(form).toBeHidden();
  }

  await page.goto("/inbox");
  await page.getByLabel("筛选项目").selectOption(projectId);
  const pager = page.getByRole("navigation", { name: "待处理分页" });
  await expect(pager).toContainText("第 1 / 2 页");
  await expect(page.locator(".inbox-list-item")).toHaveCount(10);
  await pager.getByRole("button", { name: "下一页" }).click();
  await expect(pager).toContainText("第 2 / 2 页");
  await expect(page.locator(".inbox-list-item")).toHaveCount(1);
  // 节点筛选按节点标识匹配。
  await page.getByLabel("按节点筛选").fill("draft_list");
  await expect(pager).toContainText("第 1 / 2 页");
  await expect(page.locator(".inbox-list-item")).toHaveCount(10);
});

test("模板可增加布局和独立的子流程图", async ({ page }) => {
  await login(page);
  await page.goto("/templates");
  await page
    .getByRole("row")
    .filter({ hasText: "软件研发" })
    .first()
    .getByRole("button", { name: "编辑" })
    .click();
  await page.getByRole("button", { name: "新增布局" }).click();
  await page.getByLabel("布局名称").fill("复核清单");
  await page.getByLabel("布局展示方式").selectOption("grid");
  await page.getByRole("link", { name: "流程设计" }).click();
  await page.getByRole("button", { name: "新增子流程" }).click();
  await expect(page.getByLabel("切换流程图")).toHaveValue("1");
  await page.getByLabel("切换流程图").selectOption("0");
  await expect(page.locator(".react-flow__node")).toHaveCount(45);
});
