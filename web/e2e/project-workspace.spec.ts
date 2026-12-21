import { expect, type Page, test } from "@playwright/test";

async function login(page: Page, tenant: string, user: string) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill(user);
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(page.locator(".welcome h1").or(page.getByText("该账号关联多个租户"))).toBeVisible();
  if (await page.getByText("该账号关联多个租户").isVisible()) {
    await page.getByRole("button", { name: new RegExp(tenant) }).click();
  }
  await expect(page.locator(".welcome h1")).toBeVisible();
}

test("项目工作空间：从项目概览进入，编辑、搜索、回收站恢复", async ({ page }) => {
  const suffix = Date.now();
  const projectName = `工作空间项目${suffix}`;
  const fileName = `邀请函${suffix}.md`;
  await login(page, "atlas", "lin");
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  let dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(projectName);
  await dialog.getByLabel("绑定模板").selectOption({ label: "活动筹备（v1）" });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+/);

  // Project rows and actions open the project overview. Its navigation retains
  // the dedicated workspace as a separate destination.
  await page.goto("/projects");
  await page.getByLabel("搜索项目").fill(projectName);
  const row = page.getByRole("row").filter({ hasText: projectName });
  await row.getByRole("link", { name: "打开", exact: true }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/overview$/);
  await page.locator(".project-nav").getByRole("link", { name: "工作空间" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/workspace$/);
  await expect(page.getByLabel("切换工作空间")).toBeVisible();
  await expect(page.locator(".project-nav").getByRole("link", { name: "工作空间" })).toHaveClass(
    /active/,
  );
  const projectUrl = new URL(page.url()).pathname.replace(/\/workspace$/, "");

  await page.locator(".wm-toolbar").getByRole("button", { name: "新建文件夹" }).click();
  dialog = page.getByRole("dialog");
  await dialog.getByLabel("文件夹名称").fill("文稿");
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page.locator(".wm-table").getByText("文稿", { exact: true })).toBeVisible();
  const files = page.locator(".wm-files-table");
  await expect(page.getByRole("button", { name: "图标视图" })).toHaveAttribute("aria-pressed", "true");
  await files.getByRole("button", { name: "文稿", exact: true }).click();
  await expect(page.getByLabel("当前位置").getByText("文稿")).toBeVisible();
  await expect(page.getByText("这个目录是空的")).toBeVisible();
  await page.getByLabel("当前位置").getByText("我的文件").click();
  await expect(files.getByText("文稿")).toBeVisible();

  await page.locator(".wm-toolbar").getByRole("button", { name: "新建文本" }).click();
  dialog = page.getByRole("dialog");
  await dialog.getByLabel("文件名").fill(fileName);
  await dialog.getByLabel("内容").fill("# 第一版");
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page.locator(".wm-detail").getByRole("heading", { name: fileName })).toBeVisible();
  await page.getByLabel(`${fileName} 内容`).fill("# 第二版");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await expect(page.locator(".wm-detail").getByText(/修改人 林序/)).toContainText("v2");
  await page.getByRole("button", { name: "返回文件列表" }).click();

  const search = page.getByLabel("搜索文件名");
  await search.fill("邀请函");
  await expect(
    page.locator(".wm-table").getByRole("button", { name: fileName, exact: true }),
  ).toBeVisible();
  await search.fill(fileName.slice(0, 3));
  await expect(
    page.locator(".wm-table").getByRole("button", { name: fileName, exact: true }),
  ).toBeVisible();
  await search.fill("");

  await expect(files.getByText("文稿")).toBeVisible();
  await page.getByRole("button", { name: "列表视图" }).click();
  await expect(files.getByRole("columnheader", { name: "修改时间" })).toBeVisible();
  await page.getByLabel(`选择 ${fileName}`).check();
  await page.getByRole("button", { name: "图标视图" }).click();
  await expect(page.getByLabel(`选择 ${fileName}`)).toBeChecked();
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(files.getByRole("button", { name: `复制 ${fileName}` })).toBeInViewport();
  expect(await files.evaluate((table) => table.scrollWidth <= table.clientWidth)).toBe(true);
  await page.getByRole("button", { name: "目录", exact: true }).click();
  await expect(page.getByLabel("目录树").getByText("文稿")).toBeVisible();
  await page.getByRole("button", { name: "目录", exact: true }).click();
  await page.setViewportSize({ width: 1280, height: 720 });
  await page.getByRole("button", { name: "移入回收站" }).click();
  const trashDialog = page.getByRole("alertdialog");
  await expect(trashDialog).toBeVisible();
  await trashDialog.getByRole("button", { name: "移入回收站", exact: true }).click();
  await expect(trashDialog).toBeHidden();
  await expect(page.getByRole("cell", { name: fileName, exact: true })).toHaveCount(0);
  await page.locator(".wm-trash-link").click();
  await expect(
    page.locator(".wm-trash-view .wm-name").filter({ hasText: fileName }),
  ).toBeVisible();
  await page.locator(".wm-trash-view").getByRole("button", { name: "恢复" }).click();
  dialog = page.getByRole("dialog");
  await expect(dialog.getByLabel("恢复名称")).toHaveValue(fileName);
  await dialog.getByRole("button", { name: "恢复", exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(page.locator(".wm-trash-view").getByText("回收站为空")).toBeVisible();
  await page.locator(".wm-tree-root").click();
  await expect(
    page.locator(".wm-table").getByRole("button", { name: fileName, exact: true }),
  ).toBeVisible();

  await page.goto(`${projectUrl}/settings/workspace`);
  await expect(page.getByRole("heading", { name: "独立智能体目录" })).toBeVisible();
  await expect(page.getByText("仅项目负责人可以为独立智能体目录指定查看人或管理人")).toHaveCount(0);
});

test("智能体定义：归属、工作空间工具与自有挂靠", async ({ page }) => {
  const suffix = Date.now();
  const agentName = `归属助手${suffix}`;
  await login(page, "atlas", "lin");
  await page.goto("/agents/definitions");
  await page.getByRole("button", { name: "新增智能体" }).click();
  let dialog = page.getByRole("dialog");
  await dialog.getByLabel("智能体名称").fill(agentName);
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(dialog).toBeHidden();
  const row = page.getByRole("row").filter({ hasText: agentName });
  await expect(row).toContainText("独立");
  await row.getByRole("button", { name: "编辑" }).click();
  dialog = page.getByRole("dialog");
  await expect(dialog.getByLabel("读取工作空间")).toBeVisible();
  await expect(dialog.getByLabel("写入工作空间")).toBeVisible();
  await expect(dialog.getByLabel("整理工作空间（移动、删除）")).toBeVisible();
  await dialog.getByLabel("归属").selectOption({ label: "挂靠用户 · 林序（lin）" });
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(dialog.getByRole("button", { name: "保存", exact: true })).toBeEnabled();
  await dialog.getByRole("button", { name: "关闭" }).click();
  await expect(page.getByRole("row").filter({ hasText: agentName })).toContainText("挂靠 · 林序");
});
