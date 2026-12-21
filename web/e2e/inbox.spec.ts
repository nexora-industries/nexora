import { expect, test } from "@playwright/test";

const created = "2025-02-10T08:00:00Z";
const pending = Array.from({ length: 13 }, (_, n) => ({
  project_name: "活动筹备",
  record_title: `春季活动第${n + 1}场`,
  record_status: "draft",
  record_id: "record",
  task: {
    id: `task-${n}`,
    instance_id: "instance",
    project_id: "project",
    node_name: "起草清单",
    node_key: "draft_list",
    flow_name: "物料准备",
    range_key: "full",
    status: "pending",
    mode: "direct",
    version: 3,
    due_at: n < 2 ? created : null,
    allowed_actions: n === 12 ? ["claim"] : ["submit", "terminate", "return", "transfer"],
    return_targets: [{ key: "create", name: "创建活动" }],
  },
}));

test.beforeEach(async ({ page }) => {
  await page.route("**/api/v1/me", (route) =>
    route.fulfill({
      json: {
        tenant: "演示空间",
        membership_id: "member",
        name: "李明",
        roles: ["协作成员"],
        permissions: ["inbox", "projects"],
      },
    }),
  );
  await page.route("**/api/v1/events", (route) => route.fulfill({ status: 204 }));
  await page.route("**/api/v1/dashboard", (route) =>
    route.fulfill({ json: { pending_count: pending.length } }),
  );
  await page.route("**/api/v1/projects", (route) =>
    route.fulfill({ json: [{ id: "project", name: "活动筹备" }] }),
  );
  await page.route("**/api/v1/inbox*", (route) =>
    route.fulfill({ json: { pending, done: [], repository_notifications: [], repository_unread: 0 } }),
  );
  await page.route("**/api/v1/projects/project/instances/instance", (route) =>
    route.fulfill({
      json: {
        started_by: "李明",
        created_at: created,
        nodes: [
          {
            node_key: "draft_list",
            node_name: "起草清单",
            round: 1,
            status: "active",
            created_at: created,
          },
        ],
      },
    }),
  );
  await page.route("**/api/v1/member-options", (route) =>
    route.fulfill({ json: [{ id: "other", name: "陈安", username: "chen" }] }),
  );
});

test("收件箱搜索和期限筛选重置分页，办理时保留选中任务和版本", async ({ page }) => {
  await page.goto("/inbox");
  const list = page.locator(".inbox-list-item");
  const detail = page.getByRole("region", { name: "任务详情" });
  await expect(list).toHaveCount(10);
  await expect(detail).toContainText("李明 发起流程");
  await expect(detail.getByText("返回列表")).toBeHidden();
  await page.getByRole("button", { name: "下一页" }).click();
  await expect(list).toHaveCount(2);
  const search = page.getByLabel("按节点筛选");
  await search.fill("draft_list");
  await expect(list).toHaveCount(10);
  await search.fill("起草清单");
  await expect(list).toHaveCount(10);
  await page.getByLabel("按期限筛选").fill("2025-03-01T00:00");
  await expect(list).toHaveCount(2);
  await page.getByRole("button", { name: "清除筛选" }).click();
  await page.getByLabel("仅看逾期").check();
  await expect(list).toHaveCount(2);
  await list.nth(1).click();
  await expect(detail).toContainText("春季活动第2场");
  await detail.getByRole("button", { name: "转交", exact: true }).click();
  await expect(detail.getByLabel("转交对象")).toContainText("陈安");
  await detail.getByRole("button", { name: "退回", exact: true }).click();
  await expect(detail.getByLabel("转交对象")).toBeHidden();
  await detail.getByLabel("退回原因").fill("请核对数量");
  let action: { url: string; body: unknown } | undefined;
  await page.route("**/tasks/*/actions", async (route) => {
    action = { url: new URL(route.request().url()).pathname, body: route.request().postDataJSON() };
    await route.fulfill({ json: {} });
  });
  await detail.getByRole("button", { name: "确认退回" }).click();
  await expect(detail.getByLabel("退回原因")).toBeHidden();
  expect(action).toEqual({
    url: "/api/v1/projects/project/tasks/task-1/actions",
    body: {
      action: "return",
      expected_task_version: 3,
      target_node_key: "create",
      reason: "请核对数量",
    },
  });
});

test("收件箱在手机上返回选中的任务，切换分类后显示对应列表", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto("/inbox");
  const list = page.locator(".inbox-list-item");
  const scroller = page.locator(".inbox-list-scroll");
  await list.nth(8).click();
  await expect(page.getByRole("region", { name: "任务详情" })).toContainText("春季活动第9场");
  const scrollTop = await scroller.evaluate((el) => el.scrollTop);
  expect(scrollTop).toBeGreaterThan(0);
  await page.getByRole("button", { name: "返回列表" }).click();
  await expect(list.nth(8)).toBeFocused();
  expect(await scroller.evaluate((el) => el.scrollTop)).toBe(scrollTop);
  await page.getByRole("tab", { name: /待认领/ }).click();
  await expect(list).toHaveCount(1);
  await list.first().click();
  await expect(page.getByRole("button", { name: "认领", exact: true })).toBeVisible();
  await page.getByRole("tab", { name: /已办/ }).click();
  await expect(page.getByText("暂无已办记录")).toBeVisible();
});
