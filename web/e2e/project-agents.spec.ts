import { expect, type Page, test } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  const tenant = page.getByText("该账号关联多个租户");
  await expect(page.locator(".welcome h1").or(tenant)).toBeVisible();
  if (await tenant.isVisible()) await page.getByRole("button", { name: /atlas/ }).click();
  await expect(page.locator(".welcome h1")).toBeVisible();
}

test("项目智能体与运行记录：统一入口、授权解释与运行详情", async ({ page }) => {
  const suffix = Date.now();
  await login(page);
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(`智能体验收项目${suffix}`);
  await dialog.getByLabel("绑定模板").selectOption({ label: "活动筹备（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+/);

  const projectId = new URL(page.url()).pathname.split("/")[2];
  const projectUrl = `/projects/${projectId}`;
  await page.goto(`${projectUrl}/agents`);
  await expect(page.getByRole("heading", { name: "项目智能体", exact: true })).toBeVisible();
  const nav = page.getByRole("navigation", { name: "项目导航" });
  await expect(nav.getByRole("link", { name: "智能体" })).toHaveClass(/active/);
  await expect(page.getByRole("heading", { name: /可用智能体/ })).toBeVisible();
  await expect(page.getByRole("heading", { name: /流程职责/ })).toBeVisible();
  // 新项目尚未加入智能体：空态说明下一步。
  await expect(page.getByText(/还没有加入项目智能体/)).toBeVisible();

  await page.getByRole("button", { name: "接入指南" }).click();
  await expect(page.getByRole("dialog")).toContainText("核对可用能力");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toBeHidden();
  await expect(page.getByRole("link", { name: "查看智能体定义" })).toHaveAttribute(
    "href",
    "/agents/definitions",
  );

  // 项目设置 → 智能体：复用同一职责/授权视图。
  await page.goto(`${projectUrl}/settings/agents`);
  await expect(page.getByRole("heading", { name: "项目智能体", exact: true })).toBeVisible();
  const settingsNav = page.getByRole("navigation", { name: "设置导航" });
  await expect(settingsNav.getByRole("link", { name: "智能体" })).toHaveClass(/active/);
  await expect(page.getByText(/还没有加入项目智能体/)).toBeVisible();

  // 智能体 → 运行记录：列表与筛选来自统一运行 API。
  await page.locator(".pa-top").getByRole("link", { name: "运行记录" }).click();
  await expect(page.getByLabel("项目 ID")).toHaveValue(projectId);
  await page.getByRole("button", { name: "清空", exact: true }).click();
  await expect(page.getByLabel("项目 ID")).toHaveValue("");
  await expect(page.getByRole("heading", { name: "运行记录" })).toBeVisible();
  await expect(page.getByLabel("场景")).toBeVisible();
  await expect(page.getByLabel("状态")).toBeVisible();
  await expect(page.getByText(/每次正式运行只有一份记录/)).toBeVisible();

  // 智能体 → 我的助手：只展示本人有权的个人与项目助手。
  await page.goto("/assistants");
  await expect(page.getByRole("heading", { name: "我的助手" })).toBeVisible();
  await expect(page.getByRole("heading", { name: /个人助手/ })).toBeVisible();
  await expect(page.getByRole("heading", { name: /项目助手/ })).toBeVisible();
});

test("项目智能体在窄屏可筛选授权、查看阻塞和流程职责、暂停并恢复", async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 820 });
  const base = "**/api/v1/projects/agent-test";
  await page.route("**/api/v1/me", (route) =>
    route.fulfill({
      json: { name: "负责人", roles: [], permissions: ["projects"] },
    }),
  );
  await page.route("**/api/v1/events", (route) => route.fulfill({ status: 204 }));
  await page.route(base, (route) =>
    route.fulfill({
      json: { id: "agent-test", name: "项目测试", role: "owner", template_name: "研发" },
    }),
  );
  await page.route(`${base}/views`, (route) => route.fulfill({ json: [] }));
  const binding = {
    id: "binding",
    agent_id: "doc-agent",
    agent_name: "文档助手",
    agent_version: 3,
    status: "active",
    purposes: ["workflow"],
    current_revision: 4,
    lock_version: 6,
    capabilities: ["record.read", "knowledge.read"],
    effective: ["record.read"],
    blockers: [{ code: "missing_grant", capability: "knowledge.read", message: "缺少知识库授权" }],
  };
  await page.route(`${base}/agent-bindings`, (route) => route.fulfill({ json: [binding] }));
  await page.route(`${base}/agent-bindings/doc-agent`, (route) => {
    const request = route.request();
    expect(request.method()).toBe("PUT");
    expect(request.postDataJSON().expected_lock_version).toBe(binding.lock_version);
    binding.status = request.postDataJSON().status;
    binding.lock_version += 1;
    return route.fulfill({ json: { changed: true } });
  });
  await page.route(`${base}/agent-roles`, (route) =>
    route.fulfill({
      json: {
        template_version: 6,
        roles: [
          {
            name: "文档整理",
            role_key: "summary",
            required_capabilities: ["knowledge.read"],
            nodes: [{ flow_key: "qa", flow_name: "测试", node_key: "report", node_name: "生成报告" }],
            candidates: [
              { ...binding, binding_id: binding.id, runnable: false, missing: ["knowledge.read"] },
            ],
            blockers: [],
          },
        ],
      },
    }),
  );
  await page.goto("/projects/agent-test/agents");
  await expect(page.getByText("文档助手", { exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "查看智能体定义" })).toHaveCount(0);
  await page.getByLabel("授权状态").selectOption("paused");
  await expect(page.getByText("没有符合条件的智能体")).toBeVisible();
  await page.getByLabel("授权状态").selectOption("");
  await page.getByLabel("搜索智能体").fill("doc-agent");
  await page.locator(".pa-agent summary").click();
  await expect(page.locator(".pa-agent")).toContainText("缺少知识库授权");
  await page.getByRole("button", { name: "暂停新工作" }).click();
  await page.getByRole("button", { name: "恢复" }).click();
  await expect(page.getByRole("button", { name: "暂停新工作" })).toBeEnabled();
  await page.locator(".pa-role summary").click();
  await expect(page.getByText("测试 / 生成报告")).toBeVisible();
  await expect(page.getByText("缺少 knowledge.read")).toBeVisible();
  expect(await page.locator(".pa-page").evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
});
