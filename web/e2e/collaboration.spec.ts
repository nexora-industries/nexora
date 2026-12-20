import { expect, type Page, test } from "@playwright/test";

async function login(page: Page, tenant: string, user: string) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill(user);
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(
    page.getByRole("heading", { name: /你好/ }).or(page.getByText("该账号关联多个租户")),
  ).toBeVisible();
  if (await page.getByText("该账号关联多个租户").isVisible()) {
    await page.getByRole("button", { name: new RegExp(tenant) }).click();
  }
  await expect(page.getByRole("heading", { name: /你好/ })).toBeVisible();
}

test("Git 协作：议题、分支与合并请求界面", async ({ page }) => {
  const suffix = Date.now();
  const path = `collab-ui-${suffix}`;
  await login(page, "atlas", "lin");
  await page.goto("/repositories");
  await page.getByRole("button", { name: "新建仓库" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("名称").fill(path);
  await dialog.getByLabel("访问路径").fill(path);
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(page).toHaveURL(/\/repositories\/[^/]+$/);

  await page.getByRole("link", { name: "议题", exact: true }).click();
  await page.getByRole("button", { name: "新建议题" }).click();
  const issueDialog = page.getByRole("dialog");
  await issueDialog.getByLabel("标题").fill("界面创建的缺陷");
  await issueDialog.getByLabel("正文").fill("复现步骤");
  await issueDialog.getByRole("button", { name: "保存" }).click();
  await expect(issueDialog).toBeHidden();
  await expect(page.getByRole("heading", { name: /#1 界面创建的缺陷/ })).toBeVisible();
  await page.getByPlaceholder("写下讨论内容").fill("已确认");
  await page.getByRole("button", { name: "发表评论" }).click();
  await expect(page.getByText("已确认")).toBeVisible();
  await page.getByRole("button", { name: "关闭议题" }).click();
  await expect(page.getByText("已关闭").first()).toBeVisible();
  await page.getByRole("button", { name: "返回议题列表" }).click();

  await page.getByRole("link", { name: "分支", exact: true }).click();
  await page.getByRole("button", { name: "新建分支" }).click();
  const branchDialog = page.getByRole("dialog");
  await branchDialog.getByLabel("分支名称").fill("feature/ui");
  await branchDialog.getByRole("button", { name: "保存" }).click();
  await expect(branchDialog).toBeHidden();
  await expect(page.getByRole("row").filter({ hasText: "feature/ui" })).toBeVisible();

  await page.getByRole("link", { name: "合并请求", exact: true }).click();
  await page.getByRole("button", { name: "新建合并请求" }).click();
  const pullDialog = page.getByRole("dialog");
  await pullDialog.getByLabel("标题").fill("界面创建的合并请求");
  await pullDialog.getByLabel("来源分支").selectOption("feature/ui");
  await pullDialog.getByLabel("目标分支").selectOption("main");
  await pullDialog.getByRole("button", { name: "保存" }).click();
  await expect(pullDialog).toBeHidden();
  await expect(page.getByRole("heading", { name: /#1 界面创建的合并请求/ })).toBeVisible();
  await expect(page.getByText("源分支没有可合并的新提交")).toBeVisible();
  await page.getByRole("button", { name: "关闭", exact: true }).click();
  await expect(page.getByText("已关闭").first()).toBeVisible();
});
