import { expect, test } from "@playwright/test";

const workspaceId = "05f30aca-0ce5-4dba-b162-2b819b9a173c";
const sessionId = "46b184ce-f36f-4c59-93f6-ed065437a826";
const createdAt = "2026-12-20T09:00:00Z";

const fileContents: Record<string, string> = {
  "README.md": "# 发布说明\n\n**已就绪**\n\n- 支持 Markdown 预览",
  "page.html":
    '<!doctype html><html><body><main><h1>HTML 预览</h1><p>隔离渲染</p></main><script>document.body.dataset.ran = "yes"</script></body></html>',
  "data.json": '{"name":"NEXORA","enabled":true,"count":2,"items":["markdown","html"]}',
};

test("Agent 工作空间：Markdown、HTML、JSON 支持编辑与预览切换", async ({ page }, testInfo) => {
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
    title: "文件预览验证",
    model_id: null,
    model_name: null,
    created_by: "member-1",
    created_by_name: "测试成员",
    created_at: createdAt,
    updated_at: createdAt,
    last_activity_at: createdAt,
    active_run: null,
    event_seq: 0,
    message_seq: 0,
  };

  await page.route("**/api/v1/**", async (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname;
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
        name: "文件预览验证",
        source_kind: "managed",
        source_label: "托管工作空间",
        role: "editor",
        created_at: createdAt,
        updated_at: createdAt,
      });
    }
    if (path === "/api/v1/agent-workspaces/options") {
      return respond({ models: [], directory_roots: [], can_manage_directories: false });
    }
    if (path === `/api/v1/agent-workspaces/${workspaceId}/sessions`) return respond([session]);
    if (path === `/api/v1/agent-workspaces/${workspaceId}/changes`) return respond([]);
    if (path === `/api/v1/agent-workspaces/${workspaceId}/sessions/${sessionId}`) {
      return respond({ session, messages: [], cursor: 0, summary: null });
    }
    if (path === `/api/v1/agent-workspaces/${workspaceId}/tree`) {
      return respond({
        path: "",
        entries: Object.keys(fileContents).map((name) => ({
          name,
          path: name,
          kind: "file",
          size: fileContents[name].length,
          modified_at: createdAt,
        })),
      });
    }
    if (path === `/api/v1/agent-workspaces/${workspaceId}/file`) {
      const filePath = url.searchParams.get("path") ?? "";
      return respond({
        path: filePath,
        content: fileContents[filePath] ?? "",
        version: `version-${filePath}`,
        size: fileContents[filePath]?.length ?? 0,
        modified_at: createdAt,
      });
    }
    return respond({});
  });

  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/agent-workspaces/${workspaceId}/sessions/${sessionId}`);
  const filePane = page.locator(".aw-file-pane");
  const rightPane = page.locator(".aw-right");
  const pathbar = rightPane.locator(".aw-right-pathbar");
  const openFile = async (name: string) => {
    await page.locator(".aw-tree-row.file").filter({ hasText: name }).click();
    await expect(pathbar.locator(".aw-file-path")).toHaveText(name);
  };
  const preview = () => rightPane.getByRole("button", { name: "预览", exact: true });
  const edit = () => rightPane.getByRole("button", { name: "编辑", exact: true });

  await openFile("README.md");
  await preview().click();
  await expect(filePane.locator(".aw-markdown-preview h1")).toHaveText("发布说明");
  await expect(filePane.locator(".aw-markdown-preview strong")).toHaveText("已就绪");
  await expect(preview()).toHaveText("");
  await expect(edit()).toHaveText("");
  const treePane = rightPane.locator(".aw-tree-pane");
  await expect(treePane).toBeVisible();

  const rightResizer = rightPane.locator(".aw-right-resize");
  const initialRightWidth = Number(await rightResizer.getAttribute("aria-valuenow"));
  const initialTreeWidth = (await treePane.boundingBox())?.width ?? 0;
  const initialEditorWidth = (await filePane.boundingBox())?.width ?? 0;
  await rightResizer.press("Shift+ArrowLeft");
  await expect(rightResizer).toHaveAttribute("aria-valuenow", String(initialRightWidth + 64));
  expect((await treePane.boundingBox())?.width ?? 0).toBeCloseTo(initialTreeWidth, 1);
  expect((await filePane.boundingBox())?.width ?? 0).toBeCloseTo(initialEditorWidth + 64, 1);

  const treeResizer = rightPane.locator(".aw-tree-resize");
  await treeResizer.press("ArrowLeft");
  await expect(treeResizer).toHaveAttribute("aria-valuenow", String(Math.round(initialTreeWidth + 16)));
  expect((await treePane.boundingBox())?.width ?? 0).toBeCloseTo(initialTreeWidth + 16, 1);
  await treeResizer.press("Home");
  await rightResizer.press("Home");
  await preview().click();

  await edit().click();
  const draft = "# 草稿标题\n\n**未保存也可见**";
  await filePane.getByRole("textbox", { name: "文件内容" }).fill(draft);
  await preview().click();
  await expect(filePane.locator(".aw-markdown-preview h1")).toHaveText("草稿标题");
  await expect(rightPane.locator(".aw-dirty")).toHaveText("未保存");
  await expect(pathbar.locator(".aw-file-meta")).toBeVisible();
  await expect(pathbar.locator(".aw-file-meta")).toHaveText(/\d+ B/);
  await expect(pathbar.getByText(/修改于|版本/)).toHaveCount(0);
  await expect(pathbar.locator(".aw-file-view-switch")).toBeVisible();
  await expect(rightPane.getByRole("button", { name: "保存", exact: true })).toHaveText("");
  await expect(rightPane.getByRole("button", { name: "取消", exact: true })).toHaveText("");
  await expect(rightPane.locator(".aw-file-toolbar")).toHaveCount(0);
  await expect(rightPane.locator(".aw-file-viewbar")).toHaveCount(0);
  await expect(filePane.locator(".aw-file-meta")).toHaveCount(0);
  await page.screenshot({ path: testInfo.outputPath("markdown-preview.png"), animations: "disabled" });
  await edit().click();
  await expect(filePane.getByRole("textbox", { name: "文件内容" })).toHaveValue(draft);
  await preview().click();
  await rightPane.getByRole("button", { name: "取消", exact: true }).click();
  await expect(rightPane.locator(".aw-dirty")).toHaveCount(0);
  await expect(filePane.locator(".aw-code-text")).toContainText("# 发布说明");

  await openFile("page.html");
  await preview().click();
  const htmlFrame = page.frameLocator('iframe[title="page.html HTML 预览"]');
  await expect(htmlFrame.locator("h1")).toHaveText("HTML 预览");
  await expect(htmlFrame.locator("p")).toHaveText("隔离渲染");
  await expect(htmlFrame.locator("script")).toHaveCount(0);
  await expect(htmlFrame.locator("body")).not.toHaveAttribute("data-ran", "yes");
  await page.screenshot({ path: testInfo.outputPath("html-preview.png"), animations: "disabled" });
  await expect(treePane).toBeVisible();

  await openFile("data.json");
  await preview().click();
  await expect(filePane.locator(".aw-json-preview")).toBeVisible();
  await expect(filePane.locator(".aw-json-code")).toContainText('"enabled"');
  await expect(filePane.locator(".aw-json-code")).toContainText("true");
  expect(await filePane.locator(".aw-json-line").count()).toBeGreaterThan(5);
  await expect(filePane.locator(".aw-json-code .code-str").first()).toBeVisible();
  await page.screenshot({ path: testInfo.outputPath("json-preview.png"), animations: "disabled" });

  await edit().click();
  const invalidJson = '{\n  "name": "NEXORA",\n}';
  await filePane.getByRole("textbox", { name: "文件内容" }).fill(invalidJson);
  await preview().click();
  const jsonError = filePane.getByRole("alert").filter({ hasText: "JSON 格式有误" });
  await expect(jsonError).toBeVisible();
  await expect(jsonError).toContainText("第 3 行");
  await edit().click();
  await expect(filePane.getByRole("textbox", { name: "文件内容" })).toHaveValue(invalidJson);

  expect(consoleErrors).toEqual([]);
  expect(notFound).toEqual([]);
});
