import { expect, type Page, test } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(page.getByRole("heading", { level: 1 })).toContainText("林序");
}

test("模型供应商、模型价格与智能体测试运行", async ({ page }) => {
  test.setTimeout(120_000);
  const suffix = Date.now();
  const providerName = `模拟供应商${suffix}`;
  const modelName = `模拟模型${suffix}`;
  const agentName = `物料助手${suffix}`;
  await login(page);
  await page.goto("/agents/models");
  await expect(page.locator("header [aria-current=page]")).toHaveText("模型管理");
  await page.getByRole("button", { name: "新增供应商" }).click();
  let dialog = page.getByRole("dialog");
  await dialog.getByLabel("供应商名称").fill(providerName);
  await dialog.getByLabel("服务地址").fill("http://mock.local");
  await dialog.getByLabel("API 密钥").fill("mock-ref");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  let row = page.getByRole("row").filter({ hasText: providerName });
  await expect(row).toBeVisible();
  await row.getByRole("button", { name: "连接测试" }).click();
  await expect(page.getByText("模拟供应商连接正常")).toBeVisible();

  await page.getByRole("tab", { name: "模型列表" }).click();
  await page.getByRole("button", { name: "新增模型" }).click();
  dialog = page.getByRole("dialog");
  await dialog.getByLabel("供应商").selectOption({ label: providerName });
  await dialog.getByLabel("模型名称").fill(modelName);
  await dialog.getByLabel("模型标识").fill(`mock-${suffix}`);
  await dialog.getByLabel("能力（用逗号分隔）").fill("chat,tools");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  row = page.getByRole("row").filter({ hasText: modelName });
  await expect(row).toContainText("chat、tools");
  await row.getByRole("button", { name: "设置价格" }).click();
  dialog = page.getByRole("dialog");
  await dialog.getByLabel("输入单价（缓存未命中）").fill("0.002");
  await dialog.getByLabel("输出单价").fill("0.006");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  await expect(row).toContainText("0.002");

  await page.goto("/agents/definitions");
  await expect(page.locator("header [aria-current=page]")).toHaveText("智能体定义");
  await page.getByRole("button", { name: "新增智能体" }).click();
  dialog = page.getByRole("dialog");
  await dialog.getByLabel("智能体名称").fill(agentName);
  await dialog.getByLabel("说明").fill("端到端测试智能体");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  row = page.getByRole("row").filter({ hasText: agentName });
  await row.getByRole("button", { name: "编辑" }).click();
  dialog = page.getByRole("dialog");
  await expect(dialog.getByText("智能体详情")).toBeVisible();
  await dialog.getByLabel("模型").selectOption({ label: `${modelName} · ${providerName}` });
  await dialog.getByLabel("提示词").fill("根据活动生成物料清单");
  await dialog.getByLabel("跨文件搜索知识").check();
  await dialog
    .getByLabel("结构化输出（JSON Schema，可留空）")
    .fill('{"type":"object","required":["summary"],"properties":{"summary":{"type":"string"}}}');
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog.locator(".history-list").first()).toContainText("v2");
  await dialog.getByRole("button", { name: "测试运行" }).click();
  await expect(dialog.getByText("测试输出")).toBeVisible();
  await expect(dialog.locator(".notice").filter({ hasText: "测试输出" })).toContainText(modelName);
  await expect(dialog.locator("pre").filter({ hasText: '"summary"' })).toBeVisible();
  const runs = await page.request.get(`/api/v1/agents`);
  expect(runs.status()).toBe(200);

  await page.goto("/agents/models?tab=prices");
  await page.locator(".price-model-option").filter({ hasText: modelName }).click();
  await page.getByRole("button", { name: "删除价格版本 01" }).click();
  dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText(modelName);
  await dialog.getByRole("button", { name: "删除价格版本", exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(page.locator(".pricing-empty")).toContainText("尚未配置价格");

  await page.getByRole("tab", { name: "模型列表" }).click();
  row = page.getByRole("row").filter({ hasText: modelName });
  await row.getByRole("button", { name: "删除", exact: true }).click();
  dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText(modelName);
  await expect(dialog).toContainText("删除后无法恢复");
  await dialog.getByRole("button", { name: "删除模型", exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(row).toHaveCount(0);

  await page.getByRole("tab", { name: "供应商" }).click();
  row = page.getByRole("row").filter({ hasText: providerName });
  await row.getByRole("button", { name: "删除", exact: true }).click();
  dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText(providerName);
  await expect(dialog).toContainText("删除后无法恢复");
  await dialog.getByRole("button", { name: "删除供应商", exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(row).toHaveCount(0);
});
