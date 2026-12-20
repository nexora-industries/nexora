import { expect, type Page, test } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(page.getByRole("heading", { name: /你好/ })).toBeVisible();
}

test("项目设置：编辑状态、重置保存与分组导航", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `设置页项目${suffix}`;
  await login(page);
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(projectName);
  await dialog.getByLabel("绑定模板").selectOption({ label: "活动筹备（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/views\/activity$/);

  const projectUrl = page.url().split("/views/")[0];
  await page.goto(`${projectUrl}/settings`);
  const settingsNav = page.getByRole("navigation", { name: "设置导航" });
  await expect(settingsNav.getByRole("link", { name: "基本信息" })).toHaveClass(/active/);
  const nameInput = page.getByLabel("项目名称", { exact: true });
  const descriptionInput = page.locator(".settings-form textarea[name=description]");
  const saveButton = page.getByRole("button", { name: "保存更改", exact: true });
  await expect(nameInput).toHaveValue(projectName);
  await expect(saveButton).toBeDisabled();

  await nameInput.fill(`${projectName}更新`);
  await expect(saveButton).toBeEnabled();
  await page.getByRole("button", { name: "重置", exact: true }).click();
  await expect(nameInput).toHaveValue(projectName);
  await expect(saveButton).toBeDisabled();

  await descriptionInput.fill("项目设置页端到端验收");
  await saveButton.click();
  await expect(page.getByRole("status").filter({ hasText: "已保存" })).toBeVisible();
  await expect(saveButton).toBeDisabled();
  await expect(descriptionInput).toHaveValue("项目设置页端到端验收");

  await settingsNav.getByRole("link", { name: "成员管理" }).click();
  await expect(page).toHaveURL(/\/settings\/members$/);
  await expect(page.locator(".settings-member-list")).toBeVisible();
  await page.getByLabel("搜索项目成员").fill("不存在的成员");
  await expect(page.getByText("没有匹配的成员", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "清除搜索", exact: true }).click();
  await expect(page.locator(".settings-member-list li").first()).toContainText("林序");

  await settingsNav.getByRole("link", { name: "模板升级" }).click();
  await expect(page).toHaveURL(/\/settings\/upgrade$/);
  await expect(page.getByText(/当前模板版本/)).toBeVisible();
});
