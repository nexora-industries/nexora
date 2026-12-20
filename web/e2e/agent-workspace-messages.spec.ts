import { expect, test } from "@playwright/test";

const workspaceId = "05f30aca-0ce5-4dba-b162-2b819b9a173c";
const sessionId = "46b184ce-f36f-4c59-93f6-ed065437a826";
const createdAt = "2026-12-18T09:00:00Z";

function message(
  id: string,
  seq: number,
  role: "user" | "assistant" | "tool" | "notice",
  content: string,
  overrides: Record<string, unknown> = {},
) {
  return {
    id,
    seq,
    role,
    content,
    status: "complete",
    tool_calls: null,
    tool_call_id: null,
    name: null,
    created_at: createdAt,
    ...overrides,
  };
}

test("Agent 工作空间：会话只展示用户消息和助手回复", async ({ page }) => {
  const consoleErrors: string[] = [];
  const notFound: string[] = [];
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
    id: sessionId,
    workspace_id: workspaceId,
    title: "登录问题修复",
    model_id: "model-1",
    model_name: "测试模型",
    created_by: "member-1",
    created_by_name: "测试成员",
    created_at: createdAt,
    updated_at: createdAt,
    last_activity_at: createdAt,
    active_run: null,
    event_seq: 0,
    message_seq: 6,
  };
  const messages = [
    message("user-1", 1, "user", "请修复登录问题"),
    message("assistant-1", 2, "assistant", "我先检查登录流程。", {
      tool_calls: [{ id: "call-1", name: "read", arguments: { path: "src/auth.ts" } }],
    }),
    message("tool-1", 3, "tool", "敏感工具返回内容", {
      tool_call_id: "call-1",
      name: "read",
    }),
    message("notice-1", 4, "notice", "内部思考与通知信息"),
    message("assistant-2", 5, "assistant", "", {
      tool_calls: [{ id: "call-2", name: "edit", arguments: { path: "src/auth.ts" } }],
    }),
    message("assistant-3", 6, "assistant", "已修复登录问题，并通过验证。"),
  ];

  await page.route("**/api/v1/**", async (route) => {
    const path = new URL(route.request().url()).pathname;
    const respond = (body: unknown) =>
      route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });

    if (path === "/api/v1/me") {
      return respond({
        admin: false,
        code: "demo",
        membership_id: "member-1",
        name: "测试成员",
        permissions: ["agent-workspaces"],
        roles: ["编辑者"],
        tenant: "测试租户",
        tenant_id: "tenant-1",
        username: "tester",
      });
    }
    if (path === `/api/v1/agent-workspaces/${workspaceId}`) {
      return respond({
        id: workspaceId,
        name: "消息展示验证",
        source_kind: "managed",
        source_label: "托管工作空间",
        role: "editor",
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
    if (path === `/api/v1/agent-workspaces/${workspaceId}/sessions`) return respond([session]);
    if (path === `/api/v1/agent-workspaces/${workspaceId}/changes`) return respond([]);
    if (path === `/api/v1/agent-workspaces/${workspaceId}/sessions/${sessionId}`) {
      return respond({ session, messages, cursor: 0, summary: "不应展示的上下文思考摘要" });
    }
    if (path === `/api/v1/agent-workspaces/${workspaceId}/tree`) {
      return respond({ path: "", entries: [] });
    }
    return respond({});
  });

  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/agent-workspaces/${workspaceId}/sessions/${sessionId}`);

  await expect(page.locator(".aw-msg")).toHaveCount(3);
  await expect(page.getByText("请修复登录问题", { exact: true })).toBeVisible();
  await expect(page.getByText("我先检查登录流程。", { exact: true })).toBeVisible();
  await expect(page.getByText("已修复登录问题，并通过验证。", { exact: true })).toBeVisible();

  await expect(page.locator(".aw-step")).toHaveCount(0);
  await expect(page.locator(".aw-summary")).toHaveCount(0);
  await expect(page.locator(".aw-notice")).toHaveCount(0);
  await expect(page.getByText("敏感工具返回内容", { exact: true })).toHaveCount(0);
  await expect(page.getByText("内部思考与通知信息", { exact: true })).toHaveCount(0);
  await expect(page.getByText("不应展示的上下文思考摘要", { exact: true })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "发送消息" })).toBeVisible();

  expect(consoleErrors).toEqual([]);
  expect(notFound).toEqual([]);
});

for (const status of ["cancelled", "interrupted"] as const) {
  test(`Agent 工作空间：${status} 运行可从主动作按钮恢复`, async ({ page }) => {
    const runId = `run-${status}`;
    const run = {
      id: runId,
      session_id: sessionId,
      status,
      error: status === "interrupted" ? "运行租约过期" : null,
      created_at: createdAt,
      started_at: createdAt,
      finished_at: createdAt,
    };
    const session = {
      id: sessionId,
      workspace_id: workspaceId,
      title: "可恢复会话",
      model_id: "model-1",
      model_name: "测试模型",
      created_by: "member-1",
      created_by_name: "测试成员",
      created_at: createdAt,
      updated_at: createdAt,
      last_activity_at: createdAt,
      active_run: null,
      event_seq: 2,
      message_seq: 1,
    };
    let resumeRequests = 0;

    await page.addInitScript(
      ({ storageKey, storedRun }) => {
        sessionStorage.setItem(storageKey, JSON.stringify({ [storedRun.session_id]: storedRun }));
        class MockEventSource {
          addEventListener(_type: string, _listener: EventListenerOrEventListenerObject) {}
          close() {}
        }
        Object.defineProperty(window, "EventSource", { value: MockEventSource });
      },
      { storageKey: `aw-terminal-runs:${workspaceId}`, storedRun: run },
    );

    await page.route("**/api/v1/**", async (route) => {
      const path = new URL(route.request().url()).pathname;
      const method = route.request().method();
      const respond = (body: unknown) =>
        route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });

      if (path === "/api/v1/me") {
        return respond({
          admin: false,
          code: "demo",
          membership_id: "member-1",
          name: "测试成员",
          permissions: ["agent-workspaces"],
          roles: ["编辑者"],
          tenant: "测试租户",
          tenant_id: "tenant-1",
          username: "tester",
        });
      }
      if (path === `/api/v1/agent-workspaces/${workspaceId}`) {
        return respond({
          id: workspaceId,
          name: "恢复验证",
          source_kind: "managed",
          source_label: "托管工作空间",
          role: "editor",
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
      if (path === `/api/v1/agent-workspaces/${workspaceId}/sessions`) return respond([session]);
      if (path === `/api/v1/agent-workspaces/${workspaceId}/changes`) return respond([]);
      if (path === `/api/v1/agent-workspaces/${workspaceId}/tree`) {
        return respond({ path: "", entries: [] });
      }
      if (path === `/api/v1/agent-workspaces/${workspaceId}/sessions/${sessionId}`) {
        return respond({
          session,
          messages: [message("user-1", 1, "user", "继续之前的任务")],
          cursor: 2,
          summary: null,
        });
      }
      if (path === `/api/v1/agent-workspace-runs/${runId}/resume` && method === "POST") {
        resumeRequests += 1;
        return respond({ id: runId, action: "update" });
      }
      return respond({});
    });

    await page.goto(`/agent-workspaces/${workspaceId}/sessions/${sessionId}`);
    const resumeButton = page.getByRole("button", { name: "恢复运行" });
    await expect(resumeButton).toBeVisible();
    await expect(resumeButton).toBeEnabled();
    await expect(page.getByText("继续之前的任务", { exact: true })).toBeVisible();

    await page.getByRole("textbox", { name: "消息内容" }).fill("保留下一条消息草稿");
    await resumeButton.click();

    await expect(page.getByRole("button", { name: "停止运行" })).toBeVisible();
    await expect(page.getByRole("button", { name: "恢复运行" })).toHaveCount(0);
    await expect(page.getByRole("textbox", { name: "消息内容" })).toHaveValue("保留下一条消息草稿");
    expect(resumeRequests).toBe(1);
  });
}
