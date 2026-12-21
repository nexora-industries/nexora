import { expect, test } from "@playwright/test";

const project = {
  id: "plan-view",
  name: "活动核算",
  role: "owner",
  template_name: "活动筹备",
  template_version: 1,
};
const path = "/projects/plan-view/plan";
const empty = {
  project_id: project.id,
  project_name: project.name,
  role: project.role,
  can_manage: true,
  revision: 0,
  today: "2026-12-21",
  timezone: "Asia/Shanghai",
  visibility: { partial: false },
  template: { flows: [], record_views: [] },
  items: [],
  risks: [],
  summary: {},
  record_options: [],
  batches: [],
  members: [],
  auto_plan: [],
};
const stage = {
  id: "stage",
  item_type: "stage",
  title: "场地准备",
  state: "scheduled",
  planned_start: "2026-12-20",
  planned_end: "2027-02-01",
  progress: { completed: 0, total: 1 },
  can_edit: true,
  risks: [],
  risk_kinds: [],
  scopes: [],
};
const scheduled = {
  ...empty,
  revision: 1,
  items: [stage, { ...stage, id: "task", parent_id: stage.id, title: "场地确认", item_type: "record" }],
  summary: {
    total_items: 2,
    stage_count: 1,
    scheduled_items: 2,
    unscheduled_items: 0,
    done_items: 0,
    condition_met_stages: 0,
    risk_count: 0,
    blocker_count: 0,
    warning_count: 0,
  },
};

test.beforeEach(async ({ page }) => {
  await page.route("**/api/v1/me", (route) =>
    route.fulfill({
      json: {
        membership_id: "member",
        name: "项目负责人",
        tenant: "测试空间",
        roles: ["协作成员"],
        permissions: ["projects"],
      },
    }),
  );
  await page.route("**/api/v1/events", (route) => route.fulfill({ status: 204 }));
  await page.route("**/api/v1/projects/plan-view", (route) => route.fulfill({ json: project }));
  await page.route("**/api/v1/projects/plan-view/{members,views}", (route) =>
    route.fulfill({ json: [] }),
  );
  await page.route("**/plan/revisions", (route) => route.fulfill({ json: { revisions: [] } }));
});

test("空计划可打开各项工具，首次保存阶段后切换到明细与甘特图", async ({ page }) => {
  let saved = false;
  await page.route("**/plan?flat=true", (route) => route.fulfill({ json: saved ? scheduled : empty }));
  await page.route("**/plan/changes", (route) => {
    const body = route.request().postDataJSON();
    expect(body.changes[0].item.title).toBe(stage.title);
    saved = true;
    return route.fulfill({ json: { revision: 1 } });
  });
  await page.goto(path);
  const dialog = page.getByRole("dialog");
  for (const name of ["自动排期", "确认基线", "历史版本", "新建里程碑"]) {
    await page.getByRole("button", { name, exact: true }).click();
    await expect(dialog.getByRole("heading", { name, exact: true })).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
  }
  await page.getByRole("button", { name: "新建阶段" }).click();
  await dialog.getByLabel("标题").fill(stage.title);
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(page.getByRole("region", { name: "计划摘要" })).toBeVisible();
  await expect(page.getByRole("region", { name: "计划引导" })).toHaveCount(0);
  await expect(page.locator("[data-plan-row]")).toHaveCount(2);
  await expect(page.locator("[data-gantt-row]")).toHaveCount(2);
});

test("跨月计划支持周月切换、层级展开和筛选，窄屏操作完整可见", async ({ page }) => {
  await page.route("**/plan?flat=true", (route) => route.fulfill({ json: scheduled }));
  await page.goto(path);
  const rows = page.locator("[data-plan-row]");
  await expect(rows).toHaveCount(2);
  await expect(page.getByRole("button", { name: "月", exact: true })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  await page.getByRole("button", { name: "周", exact: true }).click();
  await expect(page.locator(".gantt-weeks")).toBeVisible();
  await page.getByRole("button", { name: "收起全部" }).click();
  await expect(rows).toHaveCount(1);
  await page.getByLabel("关键词筛选").fill("场地确认");
  await expect(rows).toHaveCount(2);
  await page.getByRole("button", { name: "清除筛选" }).click();
  await page.getByRole("button", { name: "展开全部" }).click();
  await expect(rows).toHaveCount(2);
  for (const width of [1440, 1024, 390, 320]) {
    await page.setViewportSize({ width, height: 800 });
    await expect(rows.first().getByRole("button", { name: "删除", exact: true })).toBeVisible();
    const clips = await page
      .locator("main, .plan-page, .plan-table-scroll, .plan-actions-cell")
      .evaluateAll((els) => els.some((el) => el.scrollWidth > el.clientWidth));
    expect(clips).toBe(false);
  }
  await page.locator(".plan-timeline-names button").last().click();
  await expect(rows.last()).toHaveClass(/is-highlight/);
});

test("无管理权限时空计划只提供历史版本与刷新", async ({ page }) => {
  await page.route("**/plan?flat=true", (route) =>
    route.fulfill({ json: { ...empty, can_manage: false, role: "viewer" } }),
  );
  await page.setViewportSize({ width: 320, height: 700 });
  await page.goto(path);
  await expect(page.getByText("暂无可见的计划项")).toBeVisible();
  await expect(page.getByRole("button", { name: /新建阶段|新建里程碑|自动排期|确认基线/ })).toHaveCount(
    0,
  );
  await expect(page.getByRole("button", { name: "历史版本" })).toBeVisible();
  await expect(page.getByRole("button", { name: "刷新计划" })).toBeEnabled();
});
