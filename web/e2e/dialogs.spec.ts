import { expect, type Page, test } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(page.getByRole("heading", { name: /你好/ })).toBeVisible();
}

const selectAll = process.platform === "darwin" ? "Meta+A" : "Control+A";

test("Markdown 链接对话框：使用 shadcn Dialog 并嵌在原生记录弹窗上方", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `链接对话框项目${suffix}`;
  await login(page);
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(projectName);
  await dialog.getByLabel("绑定模板").selectOption({ label: "活动筹备（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/views\/activity$/);

  await page.getByRole("button", { name: "新增记录" }).click();
  const recordDialog = page.getByRole("dialog", { name: "新增记录" });
  await recordDialog.getByLabel("标题").fill(`链接记录${suffix}`);
  const editor = recordDialog.locator(".markdown-editor-content");
  await editor.fill("示例文字");
  await editor.click();
  await page.keyboard.press(selectAll);

  await recordDialog.getByRole("button", { name: "插入链接" }).click();
  const linkDialog = page.getByRole("dialog", { name: "插入链接" });
  await expect(linkDialog).toBeVisible();
  await linkDialog.getByLabel("链接地址").fill("https://example.com/docs");
  await linkDialog.getByRole("button", { name: "下一步", exact: true }).click();
  await expect(linkDialog).toBeHidden();
  await expect(editor.locator("a")).toHaveText("示例文字");
  await expect(editor.locator("a")).toHaveAttribute("href", "https://example.com/docs");

  // 未选中文字时再询问显示文字。
  await editor.evaluate((node) => {
    const range = document.createRange();
    range.selectNodeContents(node);
    range.collapse(false);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    (node as HTMLElement).focus();
  });
  await recordDialog.getByRole("button", { name: "插入链接" }).click();
  const newLinkDialog = page.getByRole("dialog", { name: "插入链接" });
  await newLinkDialog.getByLabel("链接地址").fill("https://example.com/guide");
  await newLinkDialog.getByRole("button", { name: "下一步", exact: true }).click();
  const textDialog = page.getByRole("dialog", { name: "链接文字" });
  await expect(textDialog).toBeVisible();
  await expect(textDialog.getByLabel("显示文字")).toHaveValue("https://example.com/guide");
  await textDialog.getByLabel("显示文字").fill("指南");
  await textDialog.getByRole("button", { name: "插入链接", exact: true }).click();
  await expect(textDialog).toBeHidden();
  await expect(editor.locator("a")).toHaveCount(2);
  await expect(editor.locator("a").last()).toHaveText("指南");
  await expect(editor.locator("a").last()).toHaveAttribute("href", "https://example.com/guide");

  // 非法的链接地址留在输入对话框内提示，而不是浏览器原生提示。
  await editor.click();
  await page.keyboard.press(selectAll);
  await recordDialog.getByRole("button", { name: "插入链接" }).click();
  const invalidDialog = page.getByRole("dialog", { name: "编辑链接" });
  await expect(invalidDialog).toBeVisible();
  await invalidDialog.getByLabel("链接地址").fill("javascript:alert(1)");
  await invalidDialog.getByRole("button", { name: "更新链接", exact: true }).click();
  await expect(invalidDialog.getByRole("alert")).toContainText("链接地址仅支持");
  await invalidDialog.getByRole("button", { name: "取消", exact: true }).click();
  await expect(invalidDialog).toBeHidden();
});
