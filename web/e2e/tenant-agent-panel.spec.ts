import { expect, test } from "@playwright/test";

const workspaceId = "11111111-1111-4111-8111-111111111111";
const newSessionId = "22222222-2222-4222-8222-222222222222";
const createdAt = "2026-12-20T01:00:00Z";

test("租户管理：解析当前用户默认空间并在其中创建和复用会话", async ({ page }) => {
  const consoleErrors: string[] = [];
  const notFound: string[] = [];
  let resolveRequests = 0;
  let snapshotRequests = 0;
  let sessionCreates = 0;
  page.on("console", (entry) => {
    if (entry.type() === "error") consoleErrors.push(entry.text());
  });
  page.on("pageerror", (error) => consoleErrors.push(error.message));
  page.on("response", (response) => {
    if (response.status() === 404) notFound.push(response.url());
  });

  await page.addInitScript(() => {
    class MockEventSource {
      addEventListener(_type: string, _listener: EventListenerOrEventListenerObject) {}
      close() {}
    }
    Object.defineProperty(window, "EventSource", { value: MockEventSource });
  });

  const session = {
    id: newSessionId,
    workspace_id: workspaceId,
    title: "新会话详情",
    model_id: "model-1",
    model_name: "测试模型",
    created_by: "member-1",
    created_by_name: "测试成员",
    created_at: createdAt,
    updated_at: createdAt,
    last_activity_at: createdAt,
    active_run: null,
    event_seq: 0,
    message_seq: 1,
  };

  await page.route("**/api/v1/**", async (route) => {
    const path = new URL(route.request().url()).pathname;
    const method = route.request().method();
    const respond = (body: unknown) =>
      route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });

    if (path === "/api/v1/me") {
      return respond({
        admin: true,
        code: "demo",
        membership_id: "member-1",
        name: "测试成员",
        permissions: ["tenants", "tenants.manage", "agent-workspaces"],
        roles: ["管理员"],
        tenant: "测试租户",
        tenant_id: "tenant-1",
        username: "tester",
      });
    }
    if (path === "/api/v1/tenants") {
      return respond([
        {
          id: "tenant-1",
          name: "测试租户",
          code: "demo",
          active: true,
          platform: true,
          created_at: createdAt,
        },
      ]);
    }
    if (path === "/api/v1/agent-workspaces/resolve" && method === "POST") {
      resolveRequests += 1;
      expect(route.request().postDataJSON()).toEqual({ input: "default" });
      return respond({
        kind: "workspace",
        workspace: {
          id: workspaceId,
          name: "默认工作空间",
          source_kind: "managed",
          source_label: "用户默认工作空间",
          role: "admin",
          created_at: createdAt,
          updated_at: createdAt,
        },
        directory: null,
      });
    }
    if (path === `/api/v1/agent-workspaces/${workspaceId}`) {
      return respond({
        id: workspaceId,
        name: "默认工作空间",
        source_kind: "managed",
        source_label: "用户默认工作空间",
        role: "admin",
        created_at: createdAt,
        updated_at: createdAt,
      });
    }
    if (path === "/api/v1/agent-workspaces/options") {
      return respond({
        models: [
          {
            id: "model-1",
            name: "测试模型",
            identifier: "test-model",
            provider_name: "测试供应商",
            kind: "chat",
            capabilities: ["streaming", "tools"],
          },
        ],
        directory_roots: [],
        can_manage_directories: false,
      });
    }
    if (path === `/api/v1/agent-workspaces/${workspaceId}/sessions` && method === "POST") {
      sessionCreates += 1;
      expect(route.request().postDataJSON()).toEqual({ model_id: "model-1" });
      return respond({ id: newSessionId });
    }
    if (path === `/api/v1/agent-workspaces/${workspaceId}/sessions`) {
      return respond([session]);
    }
    if (path === `/api/v1/agent-workspaces/${workspaceId}/changes`) return respond([]);
    if (path === `/api/v1/agent-workspaces/${workspaceId}/tree`) {
      return respond({ path: "", entries: [] });
    }
    if (
      path === `/api/v1/agent-workspaces/${workspaceId}/sessions/${newSessionId}/messages` &&
      method === "POST"
    ) {
      return respond({
        message: {
          id: "new-user-1",
          seq: 1,
          role: "user",
          content: "新的租户检查",
          status: "complete",
          tool_calls: null,
          tool_call_id: null,
          name: null,
          created_at: createdAt,
        },
        run: {
          id: "run-1",
          session_id: newSessionId,
          status: "running",
          error: null,
          created_at: createdAt,
          started_at: createdAt,
          finished_at: null,
        },
      });
    }
    if (path === `/api/v1/agent-workspaces/${workspaceId}/sessions/${newSessionId}`) {
      snapshotRequests += 1;
      return respond({
        session,
        cursor: 0,
        summary: null,
        messages: [
          {
            id: "new-user-1",
            seq: 1,
            role: "user",
            content: "新的租户检查",
            status: "complete",
            tool_calls: null,
            tool_call_id: null,
            name: null,
            created_at: createdAt,
          },
        ],
      });
    }
    return respond({});
  });

  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/admin/tenants");
  await expect(page.getByRole("button", { name: "显示智能体" })).toBeVisible();
  await expect(page.locator("#tenant-agent-panel")).toHaveCount(0);
  expect(resolveRequests).toBe(0);
  expect(snapshotRequests).toBe(0);

  await page.getByRole("button", { name: "显示智能体" }).click();
  await expect(page.locator("#tenant-agent-panel")).toBeVisible();
  await expect(page.getByText("开始一个新会话", { exact: true })).toBeVisible();
  await expect(page.getByRole("textbox", { name: "消息内容" })).toHaveValue("");
  await expect(page.getByRole("combobox", { name: "模型" })).toHaveValue("model-1");
  await expect(page.getByRole("link", { name: "打开完整智能体页面" })).toHaveAttribute(
    "href",
    `/agent-workspaces/${workspaceId}`,
  );
  expect(resolveRequests).toBe(1);
  expect(snapshotRequests).toBe(0);

  await page.getByRole("textbox", { name: "消息内容" }).fill("新的租户检查");
  await page.getByRole("button", { name: "发送消息" }).click();
  await expect(page.getByText("新会话详情", { exact: true })).toBeVisible();
  await expect(page.getByText("新的租户检查", { exact: true })).toBeVisible();
  expect(sessionCreates).toBe(1);
  expect(snapshotRequests).toBe(1);

  await page.getByRole("button", { name: "关闭智能体" }).click();
  await expect(page.locator("#tenant-agent-panel")).toHaveCount(0);
  await page.getByRole("button", { name: "显示智能体" }).click();
  await expect(page.locator("#tenant-agent-panel")).toBeVisible();
  await expect(page.getByText("新会话详情", { exact: true })).toBeVisible();
  await expect(page.getByText("新的租户检查", { exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "打开完整智能体页面" })).toHaveAttribute(
    "href",
    `/agent-workspaces/${workspaceId}/sessions/${newSessionId}`,
  );
  expect(resolveRequests).toBe(1);
  expect(snapshotRequests).toBe(2);

  await page.getByRole("link", { name: "打开完整智能体页面" }).click();
  await expect(page).toHaveURL(`/agent-workspaces/${workspaceId}/sessions/${newSessionId}`);
  await expect(page.locator(".aw-layout")).toBeVisible();
  expect(consoleErrors).toEqual([]);
  expect(notFound).toEqual([]);
});
