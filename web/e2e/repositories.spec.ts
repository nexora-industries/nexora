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

test("Git 代码库：建库、浏览代码与生成访问令牌", async ({ page }) => {
  const suffix = Date.now();
  const path = `web-repo-${suffix}`;
  await login(page, "atlas", "lin");
  await page.goto("/repositories");
  await expect(page.locator("header [aria-current=page]")).toHaveText("Git 代码库");
  await expect(page.getByLabel("搜索仓库")).toBeVisible();
  await page.getByRole("button", { name: "新建仓库" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("名称").fill(path);
  await dialog.getByLabel("访问路径").fill(path);
  await dialog.getByLabel("描述").fill("端到端测试仓库");
  await dialog.getByRole("button", { name: "保存" }).click();
  await expect(dialog).toBeHidden();
  await expect(page).toHaveURL(/\/repositories\/[^/]+$/);
  await expect(page.getByRole("heading", { name: new RegExp(path) })).toBeVisible();
  const sidebar = page.locator("aside");
  await expect(sidebar.getByRole("navigation", { name: "仓库导航" })).toBeVisible();
  await expect(page.getByRole("navigation", { name: "主导航" })).toHaveCount(0);
  await expect(sidebar.getByRole("link", { name: "代码", exact: true })).toHaveAttribute(
    "aria-current",
    "page",
  );
  await expect(page.getByRole("button", { name: "README.md" })).toBeVisible();
  await expect(page.locator(".repo-readme")).toContainText(path);
  await page.getByRole("button", { name: "README.md" }).click();
  await expect(page.getByText("返回目录")).toBeVisible();
  await expect(page.locator(".repo-file")).toContainText(path);

  await page.getByRole("link", { name: "分支", exact: true }).click();
  const main = page.getByRole("row").filter({ hasText: "main" });
  await expect(main).toContainText("受保护");
  await page.getByRole("link", { name: "标签", exact: true }).click();
  await expect(page.getByText("暂无标签")).toBeVisible();

  await page.getByRole("link", { name: "保护规则", exact: true }).click();
  await expect(page.getByLabel("保护规则 JSON")).toBeVisible();
  await expect(page.getByLabel("保护规则 JSON")).toHaveValue(/require_pr/);

  await page.goto("/repositories");
  await page.getByRole("button", { name: "访问令牌", exact: true }).click();
  await page.getByRole("button", { name: "新建访问令牌" }).click();
  const tokenDialog = page.getByRole("dialog");
  await tokenDialog.getByLabel("名称").fill(`token-${suffix}`);
  await tokenDialog.getByRole("button", { name: "保存" }).click();
  await expect(tokenDialog).toBeHidden();
  await expect(page.getByText(/新令牌/)).toBeVisible();
  await expect(page.getByRole("row").filter({ hasText: `token-${suffix}` })).toBeVisible();
});

test("Git 代码库：列表分页并在筛选时回到第一页", async ({ page }) => {
  const suffix = Date.now();
  const prefix = `page-${suffix}`;
  await login(page, "atlas", "lin");
  for (let index = 1; index <= 11; index++) {
    const response = await page.request.post("/api/v1/repositories", {
      data: { name: `${prefix}-${index}`, path: `${prefix}-${index}` },
    });
    expect(response.ok()).toBe(true);
  }

  await page.goto("/repositories");
  await page.getByLabel("搜索仓库").fill(prefix);
  await expect(page.locator("tbody tr")).toHaveCount(10);
  await expect(page.getByText(`第 1 / 2 页`)).toBeVisible();

  await page.getByRole("button", { name: "下一页" }).click();
  await expect(page.locator("tbody tr")).toHaveCount(1);
  await expect(page.getByText(`第 2 / 2 页`)).toBeVisible();

  await page.getByLabel("搜索仓库").fill(`${prefix}-1`);
  await expect(page.locator("tbody tr")).toHaveCount(3);
  await expect(page.getByText(`第 1 / 1 页`)).toBeVisible();
});
