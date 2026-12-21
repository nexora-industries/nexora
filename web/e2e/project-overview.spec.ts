import { expect, test } from "@playwright/test";

const project = {
  id: "overview-test",
  name: "年度客户交流活动 1797750000000",
  description: "统筹会场、物料和参会人员安排。",
  role: "owner",
  template_name: "活动筹备",
  template_version: 1,
  member_count: 1,
  record_count: 8,
  updated_at: "2026-12-15T04:00:00Z",
  created_at: "2026-12-02T04:00:00Z",
};
const views = [
  { key: "activity", name: "活动", display: "list" },
  { key: "materials", name: "物料", display: "grid" },
];
const records = Array.from({ length: 8 }, (_, i) => ({
  id: `record-${i}`,
  title: i ? `会场确认 ${i}` : "宣传册",
  view_key: i ? "activity" : "materials",
  view_name: i ? "活动" : "物料",
  revision: 1,
  status: i ? "submitted" : "draft",
  updated_at: new Date(Date.UTC(2026, 11, i + 1)).toISOString(),
}));
const plan = {
  project_id: project.id,
  can_manage: true,
  summary: { total_items: 0, risk_count: 0 },
  items: [],
  risks: [],
  record_options: records,
  visibility: { partial: false },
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
  await page.route("**/api/v1/projects/overview-test", (route) => route.fulfill({ json: project }));
  await page.route("**/api/v1/projects/overview-test/views", (route) => route.fulfill({ json: views }));
  await page.route("**/api/v1/projects/overview-test/members", (route) =>
    route.fulfill({ json: [{ id: "member", name: "林序", username: "lin", role: "owner" }] }),
  );
});

test("未规划时优先展示最近动态，切换视图重置分页并保留记录链接", async ({ page }) => {
  await page.route("**/api/v1/projects/overview-test/plan", (route) => route.fulfill({ json: plan }));
  await page.goto("/projects/overview-test/overview");
  const recent = page.getByRole("region", { name: "最近动态" });
  const links = recent.getByRole("link");
  await expect(links).toHaveCount(6);
  await expect(links.first()).toContainText("会场确认 7");
  await expect(page.getByRole("link", { name: "建立计划" })).toHaveAttribute(
    "href",
    "/projects/overview-test/plan",
  );
  await recent.getByRole("button", { name: "下一页" }).click();
  await expect(links).toHaveCount(2);
  await recent.getByRole("combobox").selectOption("activity");
  await expect(links.first()).toContainText("会场确认 7");
  await expect(recent.getByRole("button", { name: "上一页" })).toBeDisabled();
  await recent.getByRole("combobox").selectOption("materials");
  await expect(links).toHaveCount(1);
  await expect(links.first()).toHaveAttribute(
    "href",
    "/projects/overview-test/views/materials?record=record-0",
  );
  await expect(recent.getByRole("button", { name: "下一页" })).toHaveCount(0);
});

test("计划进度、可见范围和阻塞信息在不同宽度下可读", async ({ page }) => {
  await page.route("**/api/v1/projects/overview-test/plan", (route) =>
    route.fulfill({
      json: {
        ...plan,
        summary: {
          total_items: 4,
          done_items: 1,
          unscheduled_items: 2,
          risk_count: 1,
          blocker_count: 1,
          overdue_count: 0,
          warning_count: 0,
        },
        items: [
          { id: "stage", title: "会场准备", item_type: "stage", state: "unscheduled", done: false },
        ],
        risks: [
          { item_id: "stage", item_title: "会场准备", severity: "blocker", message: "缺少负责人" },
        ],
        visibility: { partial: true, note: "仅按可见范围统计" },
      },
    }),
  );
  await page.goto("/projects/overview-test/overview");
  await expect(page.getByRole("progressbar")).toHaveJSProperty("value", 25);
  await expect(page.getByText("仅按可见范围统计")).toBeVisible();
  await expect(page.getByText("缺少负责人")).toBeVisible();
  for (const width of [1440, 1280, 1080, 900, 768, 390, 320]) {
    await page.setViewportSize({ width, height: 820 });
    const overflow = await page
      .locator("main, .overview-section, .overview-command")
      .evaluateAll((nodes) => nodes.some((node) => node.scrollWidth > node.clientWidth));
    expect(overflow, `${width}px`).toBe(false);
  }
});
