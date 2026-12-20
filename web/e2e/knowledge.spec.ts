import { expect, type Page, test } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(page.getByRole("heading", { name: /你好/ })).toBeVisible();
}

test("知识库上传、版本、索引与检索引用", async ({ page }) => {
  const suffix = Date.now();
  const baseName = `产品知识库${suffix}`;
  const docName = `物料手册${suffix}`;
  await login(page);
  await page.goto("/knowledge");
  await expect(page.locator("header [aria-current=page]")).toHaveText("知识中心");
  await page.getByRole("button", { name: "新增", exact: true }).click();
  let dialog = page.getByRole("dialog");
  await dialog.getByLabel("知识库名称").fill(baseName);
  await dialog.getByLabel("说明").fill("端到端知识库");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  await page.locator(".project-nav").getByRole("button", { name: new RegExp(baseName) }).click();
  await expect(page.locator(".knowledge-base-item.active")).toContainText(baseName);

  await page.getByRole("button", { name: "上传文档" }).click();
  dialog = page.getByRole("dialog");
  await dialog.getByLabel("文档名称").fill(docName);
  await dialog
    .getByLabel("文档内容")
    .fill("活动物料包括展台、海报和礼品。\n展台需要提前两天到场。");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  let row = page.locator(".knowledge-document-row").filter({ hasText: docName });
  await expect(row).toContainText("v1");
  await expect(row).toContainText("已索引");

  await page.getByLabel("检索知识库").fill("展台");
  await page.getByRole("button", { name: "检索" }).click();
  const hit = page.locator(".task-card").filter({ hasText: docName }).first();
  await expect(hit).toContainText("v1");
  await expect(hit).toContainText("分段");
  await expect(hit).toContainText("展台需要提前两天到场");

  await row.getByRole("button", { name: "新版本" }).click();
  dialog = page.getByRole("dialog");
  await dialog.getByLabel("新版本内容").fill("新版物料手册：展台、灯光和宣传品。");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  row = page.locator(".knowledge-document-row").filter({ hasText: docName });
  await expect(row).toContainText("v2");
  await row.getByRole("button", { name: "版本历史" }).click();
  dialog = page.getByRole("dialog");
  await expect(dialog.locator(".task-card")).toHaveCount(2);
  await expect(dialog).toContainText("v2");
  await expect(dialog).toContainText("v1");
  await dialog.getByRole("button", { name: "关闭" }).first().click();
  await expect(dialog).toBeHidden();
});
