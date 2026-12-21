import { expect, test } from "@playwright/test";

const path = "/projects/records-demo/views";
const views = [
  { key: "posters", name: "宣传物料", display: "list", description: "核对物料清单和制作进度" },
  { key: "events", name: "活动场次", display: "grid" },
];
const fields = [
  { key: "title", name: "名称", type: "text", system: true },
  { key: "status", name: "状态", type: "text", system: true },
  { key: "event", name: "所属活动", type: "record", ref_view: "events" },
  { key: "quantity", name: "印刷数量", type: "number" },
];
const poster = {
  id: "poster",
  title: "展台海报",
  view_key: "posters",
  status: "draft",
  revision: 1,
  allowed_actions: ["update", "delete"],
  data: { event: "summer", quantity: 5 },
  body: "",
  created_by: "林序",
  updated_by: "林序",
  updated_at: "2026-11-02T12:00:00Z",
};
const summer = { ...poster, id: "summer", title: "夏季交流会", view_key: "events", status: "approved" };

test.beforeEach(async ({ page }) => {
  let current = { ...poster };
  await page.route("**/api/v1/**", (route) => {
    const req = route.request();
    const { pathname, searchParams } = new URL(req.url());
    const reply = (json: unknown) => route.fulfill({ json });
    if (pathname.endsWith("/me"))
      return reply({
        name: "林序",
        tenant: "测试空间",
        roles: ["项目成员"],
        permissions: ["projects"],
      });
    if (pathname.endsWith("/events") && !pathname.includes("/views/"))
      return route.fulfill({ status: 204 });
    if (pathname.endsWith("/records-demo"))
      return reply({ name: "交流会", template_name: "活动筹备", template_version: 1 });
    if (pathname.endsWith("/views")) return reply(views);
    const view = views.find((item) => pathname.endsWith(`/views/${item.key}`));
    if (view)
      return reply({
        ...view,
        fields,
        allowed_actions: ["view"],
        preferences: [],
        layouts: [],
        default_columns:
          view.key === "posters" ? ["title", "status", "event", "quantity"] : ["title", "status"],
      });
    if (pathname.endsWith("/records")) {
      const eventView = pathname.endsWith("/events/records");
      const items = eventView
        ? [summer]
        : [current, { ...current, id: "badge", title: "工作证", status: "approved" }];
      const matched = items.filter(
        (item) =>
          (!searchParams.has("status") || searchParams.get("status") === item.status) &&
          item.title.includes(searchParams.get("q") ?? ""),
      );
      return reply({ items: matched, total: matched.length });
    }
    if (req.method() === "PATCH" && pathname.endsWith("/records/poster")) {
      current = { ...current, ...req.postDataJSON(), revision: 2 };
      return reply({ record_id: current.id, revision: 2 });
    }
    if (pathname.endsWith("/detail"))
      return reply({
        record: pathname.endsWith("/summer/detail") ? summer : current,
        tasks: [],
        waits: [],
        history: [{ revision: 1, title: current.title }],
        comments: [],
        links: [],
        attachments: [],
      });
    if (pathname.endsWith("/plan")) return reply({ template: { flows: [] }, items: [], visibility: {} });
    if (pathname.endsWith("/code-evidence")) return reply({ repositories: [], ready: true });
    return reply([]);
  });
  await page.goto(`${path}/posters`);
});

test("视图按模板显示关联和列，筛选、搜索、切换视图互不干扰", async ({ page }) => {
  const table = page.getByRole("table", { name: "宣传物料" });
  await expect(table.getByRole("columnheader", { name: "印刷数量" })).toBeVisible();
  await expect(table.getByRole("link", { name: "夏季交流会" }).first()).toHaveAttribute(
    "href",
    `${path}/events?record=summer`,
  );
  await expect(page.getByRole("button", { name: "新增记录" })).toHaveCount(0);
  await page.getByRole("button", { name: /草稿/ }).click();
  await expect(table.locator("tbody")).toHaveCount(1);
  await page.getByLabel("搜索记录").fill("工作证");
  await expect(page.getByText("没有匹配的记录")).toBeVisible();
  await page.getByRole("button", { name: "清除筛选" }).click();
  await expect(table.locator("tbody")).toHaveCount(2);
  await page.getByRole("button", { name: "树形" }).click();
  await page.getByLabel("搜索记录").fill("海报");
  await expect(table.locator("tbody")).toHaveCount(1);
  await page.locator(".project-nav").getByRole("link", { name: "活动场次" }).click();
  await expect(page.getByLabel("搜索记录")).toHaveValue("");
  await expect(page.getByRole("button", { name: "网格" })).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator(".record-grid")).toContainText("夏季交流会");
  await expect(page.locator(".record-grid")).not.toContainText("印刷数量");
});

test("详情抽屉保留编辑内容，分区跳转和窄屏属性不遮挡正文", async ({ page }) => {
  await page.getByRole("button", { name: "展台海报" }).click();
  const sheet = page.locator(".sheet");
  const title = sheet.getByLabel("标题", { exact: true });
  await expect(title).toHaveValue("展台海报");
  await sheet.getByRole("button", { name: "展开全屏" }).click();
  await title.fill("新海报");
  await sheet.getByLabel("印刷数量").fill("8");
  await expect(sheet.getByText("未保存", { exact: true })).toBeVisible();
  await sheet.getByRole("button", { name: "评论", exact: true }).click();
  await expect(sheet.getByLabel("写下评论")).toBeInViewport();
  await sheet.getByRole("button", { name: "保存", exact: true }).click();
  await expect(sheet.getByText("版本 v2", { exact: true })).toBeVisible();
  await expect(sheet.getByText("未保存", { exact: true })).toHaveCount(0);
  await page.setViewportSize({ width: 390, height: 844 });
  for (const key of ["content", "fields", "comments", "links", "history"]) {
    const jump = sheet.locator(`[data-jump="${key}"]`);
    await jump.click();
    await expect(jump).toHaveAttribute("aria-current", "location");
    await expect(sheet.locator(`[data-sheet-section="${key}"]`)).toBeInViewport();
  }
  expect(await sheet.locator(".sheet-body").evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(
    true,
  );
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
  await expect(page.getByRole("button", { name: "新海报" })).toBeVisible();
});
