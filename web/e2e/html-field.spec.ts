import { expect, type Page, test } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(page.getByRole("heading", { name: /你好/ })).toBeVisible();
}

test("HTML 字段：列表预览入口、草稿静态预览、交互预览、重置与历史回看", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `HTML 展位项目${suffix}`;
  const title = `展位导览${suffix}`;
  const source = `<h1 id="booth">展位 A</h1>
<button id="switch" onclick="document.getElementById('booth').textContent='展位 B'">切换展位</button>
<script>document.getElementById("booth").dataset.scripted = "1";</script>`;

  await login(page);
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  let dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(projectName);
  await dialog.getByLabel("绑定模板").selectOption({ label: "活动筹备（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/views\/activity$/);

  await page.getByRole("button", { name: "新增记录" }).click();
  dialog = page.getByRole("dialog");
  await dialog.getByLabel("标题").fill(title);
  const editor = dialog.getByLabel("展位导览");
  await editor.fill(source);
  await expect(dialog.getByText(/字节/)).toBeVisible();
  await expect(dialog.getByText("未保存")).toBeVisible();
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();

  // HTML columns are opt-in and list cells only expose a preview entry.
  await page.getByRole("button", { name: "显示列" }).click();
  dialog = page.getByRole("dialog");
  await dialog.getByLabel("展位导览").check();
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.locator(".record-table thead")).toContainText("展位导览");

  const row = page.getByRole("row").filter({ hasText: title });
  await expect(row.getByRole("button", { name: "预览" })).toBeVisible();

  await row.getByRole("button", { name: "预览" }).click();
  const sheet = page.locator(".sheet");
  await expect(sheet.getByRole("heading", { name: title })).toBeVisible();
  await expect(sheet.locator(".record-form-side").getByLabel("展位导览")).toHaveCount(0);

  // 详情 Sheet 默认直接展示 iframe，HTML 源码通过按钮切换出来。
  const inline = sheet.locator(".record-form-main .inline-html-field");
  await expect(inline).toBeVisible();
  await expect(inline.getByRole("button", { name: "切换 HTML" })).toBeVisible();
  await expect(
    sheet.locator(".record-form-main").getByLabel("展位导览", { exact: true }),
  ).toHaveCount(0);
  await expect(inline.getByText("展位导览")).toBeVisible();
  await expect(inline.getByText("演示内容")).toBeVisible();
  await expect(inline.locator("iframe.inline-html-frame")).toHaveAttribute("sandbox", "");
  const inlineFrame = inline.frameLocator("iframe.inline-html-frame");
  await expect(inlineFrame.locator('meta[http-equiv="Content-Security-Policy"]')).toHaveAttribute(
    "content",
    /default-src 'none'/,
  );
  await expect(inlineFrame.locator("#booth")).toHaveText("展位 A");
  await expect(inlineFrame.locator("#booth")).not.toHaveAttribute("data-scripted", "1");
  await inlineFrame.locator("#switch").click();
  await expect(inlineFrame.locator("#booth")).toHaveText("展位 A");

  // 在新标签页中以隔离 iframe 打开当前预览。
  const newPagePromise = page.context().waitForEvent("page");
  await sheet.getByRole("button", { name: "在新标签页打开" }).click();
  const previewPage = await newPagePromise;
  await previewPage.waitForLoadState();
  await expect(previewPage.locator("iframe")).toHaveAttribute("sandbox", "allow-scripts");
  const previewFrame = previewPage.frameLocator("iframe");
  await expect(previewFrame.locator("#booth")).toHaveText("展位 A");
  await expect(previewFrame.locator("#booth")).toHaveAttribute("data-scripted", "1");
  await previewFrame.locator("#switch").click();
  await expect(previewFrame.locator("#booth")).toHaveText("展位 B");
  await expect(previewPage).toHaveTitle(`展位导览 - ${title}`);
  await previewPage.close();

  // 切换到 HTML 源码后显示编辑器，源码内容与已保存版本一致。
  await sheet.getByRole("button", { name: "切换 HTML" }).click();
  const sourceEditor = sheet.locator(".record-form-main").getByLabel("展位导览", { exact: true });
  await expect(sourceEditor).toHaveValue(source);
  await expect(sheet.locator(".record-form-main .inline-html-field")).toHaveCount(0);

  // Draft static preview strips scripts; switching preview keeps editor content.
  await sheet.getByRole("button", { name: "预览草稿" }).click();
  await expect(sheet.locator(".html-preview-head").getByText("演示内容")).toBeVisible();
  await expect(sheet.locator(".html-preview-head").getByText("静态预览")).toBeVisible();
  await expect(sheet.locator("iframe.html-preview-frame")).toHaveAttribute("sandbox", "");
  const frame = page.frameLocator("iframe.html-preview-frame");
  await expect(frame.locator('meta[http-equiv="Content-Security-Policy"]')).toHaveAttribute(
    "content",
    /default-src 'none'/,
  );
  await expect(frame.locator("#booth")).toHaveText("展位 A");
  await expect(frame.locator("#booth")).not.toHaveAttribute("data-scripted", "1");
  await frame.locator("#switch").click();
  await expect(frame.locator("#booth")).toHaveText("展位 A");
  await expect(sourceEditor).toHaveValue(source);

  // Interactive preview must be started explicitly and can be reset.
  await sheet.getByRole("button", { name: "运行交互预览" }).click();
  await expect(sheet.locator(".html-preview-head").getByText("交互预览")).toBeVisible();
  await expect(sheet.locator("iframe.html-preview-frame")).toHaveAttribute(
    "sandbox",
    "allow-scripts",
  );
  await expect(frame.locator("#booth")).toHaveText("展位 A");
  await expect(frame.locator("#booth")).toHaveAttribute("data-scripted", "1");
  await frame.locator("#switch").click();
  await expect(frame.locator("#booth")).toHaveText("展位 B");
  await sheet.getByRole("button", { name: "重置预览" }).click();
  await expect(frame.locator("#booth")).toHaveText("展位 A");
  await sheet.getByRole("button", { name: "关闭预览" }).click();
  await expect(sheet.locator(".html-preview-panel")).toHaveCount(0);
  await expect(sourceEditor).toHaveValue(source);
  await expect(sheet.locator(".sheet-meta").getByText("版本 v1")).toBeVisible();

  // Revision history offers escaped source and isolated preview.
  await sheet.locator(".history-list button").first().click();
  const snapshot = sheet.locator(".revision-snapshot");
  const historyHtml = snapshot.locator(".revision-html-field");
  await expect(historyHtml.getByText("展位导览")).toBeVisible();
  await historyHtml.getByRole("button", { name: "预览" }).click();
  await expect(historyHtml.getByText("历史版本 v1")).toBeVisible();
  await expect(historyHtml.getByText("演示内容")).toBeVisible();
  await historyHtml.getByRole("button", { name: "查看源码" }).click();
  await expect(historyHtml.locator(".html-source").first()).toContainText("展位 A");

  await sourceEditor.fill('<h1 id="booth">展位 Z</h1>');
  await sheet.getByRole("button", { name: "查看预览" }).click();
  await expect(inlineFrame.locator("#booth")).toHaveText("展位 Z");
  await expect(inline.getByText("未保存草稿")).toBeVisible();

  await page.locator(".sheet-head").getByRole("button").first().click();
  await expect(page.locator(".sheet")).toHaveCount(0);
  await expect(row.getByRole("button", { name: "预览" })).toBeVisible();
});

test("模板设计：新增 HTML 自定义字段、预览方式与字节上限", async ({ page }) => {
  const suffix = Date.now();
  const name = `HTML 模板${suffix}`;
  await login(page);
  await page.goto("/templates");
  await page.getByRole("button", { name: "新增模板" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("模板名称").fill(name);
  await dialog.getByLabel("说明").fill("HTML 字段配置");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  await page.getByLabel("搜索模板").fill(name);
  const row = page.getByRole("row").filter({ hasText: name });
  await row.getByRole("button", { name: "编辑" }).click();
  await expect(page.getByRole("heading", { name })).toBeVisible();
  await page.getByRole("button", { name: "新增自定义字段" }).click();
  const field = page.locator(".field-row").last();
  await field.getByLabel("字段名称").fill("交互原型");
  await field.getByLabel("字段标识").fill("prototype_html");
  await field.getByLabel("字段类型").selectOption("html");
  await expect(field.getByLabel("预览方式")).toHaveValue("static");
  await field.getByLabel("预览方式").selectOption("interactive");
  await field.getByLabel("字节上限").fill("4096");
  await page.getByRole("button", { name: "检查" }).click();
  await expect(page.getByText("检查通过")).toBeVisible();
  await page.getByRole("button", { name: "保存" }).click();
  await expect(page.getByText(/版本 2/)).toBeVisible();
  const templates = await (await page.request.get("/api/v1/templates")).json();
  const saved = templates.find((template: { name: string }) => template.name === name);
  const detail = await (await page.request.get(`/api/v1/templates/${saved.id}`)).json();
  const added = detail.draft.views[0].fields.find(
    (item: { key: string }) => item.key === "prototype_html",
  );
  expect(added.type).toBe("html");
  expect(added.html_preview).toBe("interactive");
  expect(added.validation.max_bytes).toBe(4096);
});
