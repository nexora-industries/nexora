import { expect, test } from "@playwright/test";

test("Agent 工作空间：会话列表并入左侧导航，主区只保留对话与文件", async ({ page }) => {
  const login = await page.request.post("/api/v1/sessions", {
    data: { username: "lin", password: "Nexora-demo-42" },
  });
  expect(login.ok()).toBe(true);

  const created = await page.request.post("/api/v1/agent-workspaces", {
    data: { name: `会话导航${Date.now()}` },
  });
  expect(created.ok()).toBe(true);
  const { id: workspaceId } = (await created.json()) as { id: string };
  const first = await page.request.post(`/api/v1/agent-workspaces/${workspaceId}/sessions`, {
    data: { title: "第一个会话" },
  });
  expect(first.ok()).toBe(true);
  const { id: firstId } = (await first.json()) as { id: string };
  const second = await page.request.post(`/api/v1/agent-workspaces/${workspaceId}/sessions`, {
    data: { title: "第二个会话" },
  });
  expect(second.ok()).toBe(true);
  const { id: secondId } = (await second.json()) as { id: string };

  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/agent-workspaces/${workspaceId}/${firstId}`);

  // 工作空间有自己的 layout：ShellFrame 左侧栏是会话导航，而不是全局菜单。
  const sidebar = page.locator('aside nav[aria-label="Agent 工作空间导航"]');
  const sessionButton = (title: string) =>
    sidebar.locator(".aw-session-main").filter({ hasText: title });
  await expect(sidebar).toBeVisible();
  await expect(page.getByRole("navigation", { name: "主导航" })).toHaveCount(0);
  await expect(sessionButton("第一个会话")).toHaveAttribute("aria-current", "true");
  await expect(sessionButton("第二个会话")).toBeVisible();
  // 旧的左栏和三栏布局不再出现，主区只留对话和文件。
  await expect(page.locator("main .aw-left")).toHaveCount(0);
  await expect(page.locator(".aw-layout > .aw-chat")).toBeVisible();
  await expect(page.locator(".aw-layout > .aw-right")).toBeVisible();

  // 切换会话只更新 sessionId，不重建 main。
  await page.evaluate(() => {
    (window as unknown as { __awMain?: Element | null }).__awMain = document.querySelector("main");
  });
  await sessionButton("第二个会话").click();
  await expect(page).toHaveURL(new RegExp(`/agent-workspaces/${workspaceId}/${secondId}$`));
  expect(
    await page.evaluate(
      () =>
        (window as unknown as { __awMain?: Element | null }).__awMain === document.querySelector("main"),
    ),
  ).toBe(true);
  await expect(sessionButton("第二个会话")).toHaveAttribute("aria-current", "true");

  // 新建会话从左侧导航发起，仍保留 sidebar。
  await sidebar.getByRole("button", { name: "新建会话" }).click();
  await expect(page).toHaveURL(new RegExp(`/agent-workspaces/${workspaceId}$`));
  await expect(page.locator(".aw-chat-title")).toHaveText("新会话");
  await expect(sidebar).toBeVisible();

  // 窄屏沿用 ShellFrame 的导航抽屉承载会话列表。
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`/agent-workspaces/${workspaceId}/${firstId}`);
  await expect(page.locator(".aw-chat")).toBeVisible();
  await expect(sidebar).toBeHidden();
  await page.getByRole("button", { name: "展开导航" }).click();
  await expect(sidebar).toBeVisible();
  await sessionButton("第一个会话").click();
  await expect(page).toHaveURL(new RegExp(`/agent-workspaces/${workspaceId}/${firstId}$`));
  await expect(sidebar).toBeHidden();
});
