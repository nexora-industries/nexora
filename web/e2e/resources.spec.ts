import { expect, type Page, test } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(page.getByRole("heading", { name: /你好/ })).toBeVisible();
}

test("资源池、执行节点、队列与日志", async ({ page }) => {
  const suffix = Date.now();
  const poolName = `本地资源池${suffix}`;
  const runnerName = `执行节点${suffix}`;
  await login(page);
  await page.goto("/resources");
  await expect(page.locator("header [aria-current=page]")).toHaveText("资源与节点");
  await page.getByRole("button", { name: "新增", exact: true }).click();
  let dialog = page.getByRole("dialog");
  await dialog.getByLabel("资源池名称").fill(poolName);
  await dialog.getByLabel("服务地址").fill("unix:///var/run/docker.sock");
  await dialog.getByLabel("并发额度").fill("1");
  await dialog.getByLabel("CPU 配额").fill("8");
  await dialog.getByLabel("内存配额（MB）").fill("16384");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  await page.locator(".project-nav").getByRole("button", { name: new RegExp(poolName) }).click();
  await expect(page.locator(".resources-pool-item.active")).toContainText(poolName);

  await page.getByRole("button", { name: "新增节点" }).click();
  dialog = page.getByRole("dialog");
  await dialog.getByLabel("节点名称").fill(runnerName);
  await dialog.getByLabel("标签（JSON）").fill('{"zone":"local"}');
  await dialog.getByLabel("CPU 容量").fill("4");
  await dialog.getByLabel("内存容量（MB）").fill("8192");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  let row = page.getByRole("row").filter({ hasText: runnerName });
  await expect(row).toContainText("离线");
  await row.getByRole("button", { name: "发送心跳" }).click();
  await expect(row).toContainText("在线");

  await page.getByRole("button", { name: /执行队列/ }).click();
  await page.getByRole("button", { name: "新增任务" }).click();
  dialog = page.getByRole("dialog");
  await dialog.getByLabel("任务参数（JSON）").fill('{"cmd":"echo hi"}');
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  row = page.getByRole("row").filter({ hasText: "agent_tool" });
  await expect(row).toContainText("排队中");
  await row.getByRole("button", { name: "日志" }).click();
  dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("任务进入执行队列");
  await dialog.getByRole("button", { name: "关闭" }).first().click();
  await expect(dialog).toBeHidden();
  row = page.getByRole("row").filter({ hasText: "agent_tool" });
  await row.getByRole("button", { name: "取消" }).click();
  await expect(row).toContainText("已取消");
});

test("外部事件集成配置与接收记录", async ({ page }) => {
  const suffix = Date.now();
  const name = `支付通知集成${suffix}`;
  await login(page);
  await page.goto("/resources");
  await page.getByRole("button", { name: "外部事件", exact: true }).click();
  await page.getByRole("button", { name: "新增集成" }).click();
  let dialog = page.getByRole("dialog");
  await dialog.getByLabel("集成名称").fill(name);
  await dialog.getByLabel("说明").fill("接收外部支付完成事件");
  await dialog.getByLabel("签名密钥").fill("0123456789abcdef-secret");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  const row = page.getByRole("row").filter({ hasText: name });
  await expect(row).toContainText("已启用");
  await row.getByRole("button", { name: "事件" }).click();
  dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("暂无接收记录");
  await dialog.getByRole("button", { name: "关闭" }).first().click();
  await expect(dialog).toBeHidden();
});

test("运行监控与备份结果登记", async ({ page }) => {
  const suffix = Date.now();
  const note = `演练备份${suffix}`;
  await login(page);
  await page.goto("/resources");
  await page.getByRole("button", { name: "运行监控", exact: true }).click();
  await expect(page.getByText("待办任务")).toBeVisible();
  await expect(page.getByText("失联节点")).toBeVisible();
  await page.getByRole("button", { name: "登记备份结果" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("备份位置").fill("s3://nexora/backups/drill");
  await dialog.getByLabel("备注").fill(note);
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  const row = page.getByRole("row").filter({ hasText: note });
  await expect(row).toContainText("成功");
  await expect(row).toContainText("s3://nexora/backups/drill");
});
