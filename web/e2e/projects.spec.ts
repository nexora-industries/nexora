import { expect, test } from "@playwright/test";

const projects = Array.from({ length: 15 }, (_, index) => ({
  id: `project-${index}`,
  name: `交付项目 ${1797750000000 + index}`,
  description: index === 1 ? "年度复盘" : "",
  archived: index === 1,
  member_count: 3,
  record_count: index,
  role: "owner",
  template_name: index % 2 ? "活动筹备" : "软件研发",
  template_version: 1,
  updated_at: new Date(Date.UTC(2026, 5, 20 - index)).toISOString(),
}));

test.beforeEach(async ({ page }) => {
  await page.route("**/api/v1/me", (route) =>
    route.fulfill({
      json: {
        membership_id: "member",
        tenant_id: "tenant",
        name: "项目成员",
        tenant: "测试空间",
        roles: ["协作成员"],
        permissions: ["projects"],
      },
    }),
  );
  await page.route("**/api/v1/events", (route) => route.fulfill({ status: 204 }));
  await page.route("**/api/v1/dashboard", (route) => route.fulfill({ json: { pending_count: 0 } }));
  await page.route("**/api/v1/projects", (route) => route.fulfill({ json: projects }));
  await page.route("**/api/v1/projects/project-0", (route) => route.fulfill({ json: projects[0] }));
  await page.route("**/api/v1/projects/project-0/{members,views}", (route) =>
    route.fulfill({ json: [] }),
  );
  await page.route("**/api/v1/projects/project-0/plan", (route) =>
    route.fulfill({
      json: {
        project_id: projects[0].id,
        summary: { total_items: 0, risk_count: 0 },
        record_options: [],
        items: [],
        risks: [],
        visibility: { partial: false },
      },
    }),
  );
});

test("星标项目优先显示，组合筛选和排序重置分页", async ({ page }) => {
  await page.goto("/projects");
  const rows = page.locator("tbody tr");
  const quick = page.locator(".projects-cover");
  await expect(quick).toHaveCount(3);
  await expect(quick.nth(1)).toHaveAttribute("href", "/projects/project-2/overview");
  await page.getByRole("button", { name: "下一页" }).click();
  await rows
    .last()
    .getByRole("button", { name: /^星标 / })
    .click();
  await page.reload();
  await expect(quick.first()).toHaveAttribute("href", "/projects/project-14/overview");
  await page.getByRole("button", { name: "星标项目" }).click();
  await expect(rows).toHaveCount(1);
  await rows
    .first()
    .getByRole("button", { name: /^星标 / })
    .click();
  await expect(page.getByText("暂无星标项目")).toBeVisible();
  await page.getByRole("button", { name: "查看全部项目" }).click();
  await page.getByRole("button", { name: "下一页" }).click();
  await page.getByLabel("项目排序").selectOption("records");
  await expect(rows.first()).toContainText(projects[14].name);
  await page.getByLabel("筛选项目模板").selectOption("活动筹备");
  await page.getByLabel("搜索项目").fill("年度复盘");
  await expect(rows).toHaveCount(1);
  await page.getByRole("button", { name: "进行中" }).click();
  await expect(page.getByText("没有符合条件的项目")).toBeVisible();
  await page.getByRole("button", { name: "已归档" }).click();
  await expect(rows.first()).toContainText(projects[1].name);
});

test("列表、卡片与窄屏布局均可打开项目概览", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/projects");
  const first = page.locator("tbody tr").first();
  await expect(first.getByRole("link", { name: /交付项目/ }).first()).toHaveAttribute(
    "href",
    "/projects/project-0/overview",
  );
  await expect(first.getByRole("link", { name: "打开" })).toHaveAttribute(
    "href",
    "/projects/project-0/overview",
  );
  await expect(first.getByRole("button", { name: "归档" })).toBeVisible();
  await expect(first.getByText("工作空间")).toHaveCount(0);
  const archived = page.locator("tbody tr").nth(1);
  await expect(archived.getByRole("button", { name: "取消归档" })).toBeVisible();
  await page.getByTitle("卡片视图").click();
  await expect(first).toHaveCSS("display", "grid");
  await page.getByTitle("列表视图").click();
  await expect(first).toHaveCSS("display", "table-row");
  await page.getByRole("button", { name: "快捷访问" }).click();
  await expect(page.locator(".projects-quick")).toBeHidden();
  for (const width of [1280, 1024, 768, 390, 320]) {
    await page.setViewportSize({ width, height: 800 });
    await expect(first).toBeVisible();
    const overflow = await page
      .locator("main, .projects-results, .projects-tools, .projects-actions > div")
      .evaluateAll((els) => els.some((el) => el.scrollWidth > el.clientWidth));
    expect(overflow).toBe(false);
  }
  await expect(first).toContainText("位成员");
  await expect(first).toContainText("条记录");
  await first.getByRole("link", { name: "打开" }).click();
  await expect(page).toHaveURL("/projects/project-0/overview");
});

test("点击项目行的普通单元格进入概览", async ({ page }) => {
  await page.goto("/projects");
  await page.locator(".projects-template").first().click();
  await expect(page).toHaveURL("/projects/project-0/overview");
  await expect(page.locator(".overview-page")).toBeVisible();
});

test("取消确认不发请求，归档和取消归档后留在列表并刷新状态", async ({ page }) => {
  const data = projects.map((project) => ({ ...project }));
  const changes: boolean[] = [];
  await page.route("**/api/v1/projects", (route) => route.fulfill({ json: data }));
  await page.route("**/api/v1/projects/project-0", (route) => {
    expect(route.request().method()).toBe("PATCH");
    data[0].archived = route.request().postDataJSON().archived;
    changes.push(data[0].archived);
    return route.fulfill({ json: { request_id: "request", project_id: "project-0" } });
  });

  await page.goto("/projects");
  const row = page.locator("tbody tr").first();
  await row.getByRole("button", { name: "归档", exact: true }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("交付项目 1797750000000");
  await dialog.getByRole("button", { name: "取消", exact: true }).click();
  await expect(dialog).toBeHidden();
  expect(changes).toEqual([]);
  await expect(row.getByRole("button", { name: "归档", exact: true })).toBeVisible();

  await row.getByRole("button", { name: "归档", exact: true }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "归档项目" }).click();
  await expect(row).toContainText("已归档");
  expect(changes).toEqual([true]);
  await row.getByRole("button", { name: "取消归档", exact: true }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "取消归档" }).click();
  await expect(row.getByRole("button", { name: "归档", exact: true })).toBeVisible();
  expect(changes).toEqual([true, false]);
  await expect(page).toHaveURL("/projects");
});

test("非所有者只有打开入口，结项检查未通过时显示归档阻塞原因", async ({ page }) => {
  await page.route("**/api/v1/projects", (route) =>
    route.fulfill({ json: [projects[0], { ...projects[2], role: "viewer" }] }),
  );
  await page.route("**/api/v1/projects/project-0", (route) =>
    route.fulfill({
      status: 409,
      json: { message: "项目暂不能归档", blockers: ["付款计划「尾款」尚未核销"] },
    }),
  );
  await page.goto("/projects");
  const actions = page.locator(".projects-actions");
  await expect(actions.nth(1).getByRole("link", { name: "打开" })).toBeVisible();
  await expect(actions.nth(1).getByRole("button")).toHaveCount(0);
  await actions.first().getByRole("button", { name: "归档" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "归档项目" }).click();
  const alert = page.getByRole("alert");
  await expect(alert).toContainText("付款计划「尾款」尚未核销");
  await alert.getByRole("button", { name: "关闭提示" }).click();
  await expect(alert).toBeHidden();
  await expect(actions.first().getByRole("button", { name: "归档", exact: true })).toBeEnabled();
});
