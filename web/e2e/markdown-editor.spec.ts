import { expect, type Page, test } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(page.getByRole("heading", { name: /你好/ })).toBeVisible();
}

// 1x1 红点 PNG，用于验证正文图片上传和显示。
const imageBase64 =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
const imageBytes = Buffer.from(imageBase64, "base64");
const selectAll = process.platform === "darwin" ? "Meta+A" : "Control+A";

test("Markdown 正文：所见即所得编辑、工具栏与图片插入", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `Markdown 项目${suffix}`;
  const title = `Markdown 记录${suffix}`;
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
  await dialog.getByLabel("正文").fill("筹备方案");
  await expect(dialog.locator(".markdown-editor-content")).toContainText("筹备方案");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();

  await page.getByRole("button", { name: title }).click();
  const sheet = page.locator(".sheet");
  const editor = sheet.getByLabel("正文");
  await expect(sheet.getByRole("heading", { name: title })).toBeVisible();
  await expect(editor).toContainText("筹备方案");

  // 富文本与纯文本 Markdown 可以来回切换，纯文本模式下格式按钮不可用。
  await sheet.getByRole("button", { name: "切换到纯文本编辑" }).click();
  const source = sheet.locator("textarea.markdown-source-input");
  await expect(source).toBeVisible();
  await expect(source).toHaveValue("筹备方案");
  await expect(sheet.getByRole("button", { name: "加粗" })).toBeDisabled();
  await source.fill("# 纯文本标题\n\n**加粗文本**");
  await sheet.getByRole("button", { name: "切换到富文本编辑" }).click();
  await expect(editor.locator("h1")).toHaveText("纯文本标题");
  await expect(editor.locator("strong")).toHaveText("加粗文本");

  // 工具栏加粗/取消加粗直接作用于渲染后的正文。
  await editor.click();
  await page.keyboard.press(selectAll);
  await page.keyboard.press("Backspace");
  // 清空后恢复正文样式，避免在空标题里测试加粗。
  await sheet.locator(".markdown-block-select").selectOption("p");
  const bold = sheet.getByRole("button", { name: "加粗" });
  if ((await bold.getAttribute("aria-pressed")) === "true") {
    await bold.click();
    await expect(bold).toHaveAttribute("aria-pressed", "false");
  }
  await bold.click();
  await expect(bold).toHaveAttribute("aria-pressed", "true");
  await page.keyboard.type("加粗文字");
  await bold.click();
  await expect(bold).toHaveAttribute("aria-pressed", "false");
  await page.keyboard.type(" 普通文字");
  await expect(editor.locator("strong, b")).toHaveText("加粗文字");
  await expect(editor).toContainText("普通文字");

  // 工具栏上传本地图片。
  const fileInput = sheet.locator('input[type="file"][accept="image/*"]');
  await fileInput.setInputFiles({ name: "示意图.png", mimeType: "image/png", buffer: imageBytes });
  await expect(editor.locator("img")).toHaveCount(1);
  await expect(editor.locator("img")).toHaveAttribute(
    "src",
    /\/api\/v1\/projects\/[^/]+\/attachments\//,
  );
  await expect
    .poll(async () => editor.locator("img").evaluate((img: HTMLImageElement) => img.naturalWidth))
    .toBeGreaterThan(0);

  // 粘贴图片也走同一上传流程。
  await page.evaluate((base64) => {
    const target = document.querySelector(".sheet .markdown-editor-content");
    if (!(target instanceof HTMLElement)) throw new Error("找不到 Markdown 编辑区");
    target.focus();
    const range = document.createRange();
    range.selectNodeContents(target);
    range.collapse(false);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    const bytes = Uint8Array.from(atob(base64), (char) => char.charCodeAt(0));
    const data = new DataTransfer();
    data.items.add(new File([bytes], "粘贴图片.png", { type: "image/png" }));
    target.dispatchEvent(
      new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }),
    );
  }, imageBase64);
  await expect(editor.locator("img")).toHaveCount(2);

  // 图片在纯文本模式下以 Markdown 图片语法呈现，切回富文本后仍正常显示。
  await sheet.getByRole("button", { name: "切换到纯文本编辑" }).click();
  await expect(source).toContainText("![示意图]");
  await expect(source).toContainText("![粘贴图片]");
  await sheet.getByRole("button", { name: "切换到富文本编辑" }).click();
  await expect(editor.locator("img")).toHaveCount(2);

  // 保存后重新打开，Markdown 内容仍渲染为富文本。
  await sheet.getByRole("button", { name: "保存" }).click();
  await expect(sheet.locator(".sheet-meta").getByText("版本 v2", { exact: true })).toBeVisible();
  await sheet.getByRole("button", { name: "关闭" }).click();
  await expect(sheet).toBeHidden();
  await page.getByRole("button", { name: title }).click();
  const reopened = page.locator(".sheet");
  await expect(reopened.getByLabel("正文").locator("strong")).toHaveText("加粗文字");
  await expect(reopened.getByLabel("正文").locator("img")).toHaveCount(2);
});
