import { expect, type Page, test } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/");
  await page.getByPlaceholder("请输入租户标识").fill("atlas");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(page.getByRole("heading", { name: /你好/ })).toBeVisible();
}

test("导入模板 JSON 并校验系统字段", async ({ page }) => {
  const name = `导入活动模板${Date.now()}`;
  await login(page);
  const templates = await (await page.request.get("/api/v1/templates")).json();
  const source = templates.find((template: { name: string }) => template.name === "活动筹备");
  const detail = await (await page.request.get(`/api/v1/templates/${source.id}`)).json();
  await page.goto("/templates");
  await page.getByRole("button", { name: "导入模板" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("模板名称").fill(name);
  await dialog.getByLabel("说明").fill("端到端导入模板");
  await dialog.getByLabel("模板定义（JSON）").fill(JSON.stringify(detail.draft));
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("row").filter({ hasText: name })).toBeVisible();
});
