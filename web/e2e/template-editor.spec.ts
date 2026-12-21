import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";

const editor = "/templates/collab/edit";

test.beforeEach(async ({ page }) => {
  await page.route("**/api/v1/me", (route) =>
    route.fulfill({
      json: {
        membership_id: "member",
        tenant_id: "tenant",
        name: "维护者",
        tenant: "测试空间",
        roles: ["管理员"],
        permissions: ["templates"],
      },
    }),
  );
  await page.route("**/api/v1/events", (route) => route.fulfill({ status: 204 }));
  await page.route(/\/api\/v1\/(member-options|agents)$/, (route) => route.fulfill({ json: [] }));
  const template = {
    id: "collab",
    name: "通用协作",
    version: 1,
    updated_at: "2026-04-01T00:00:00Z",
    draft: JSON.parse(
      readFileSync(new URL("../../contracts/templates/collab.json", import.meta.url), "utf8"),
    ),
  };
  await page.route("**/api/v1/templates/collab", (route) => route.fulfill({ json: template }));
  await page.route("**/api/v1/templates/collab/draft", (route) => {
    template.draft = route.request().postDataJSON().draft;
    template.version++;
    return route.fulfill({ json: template });
  });
});

test("视图设置分区、展示方式和字段连续输入可保存并回读", async ({ page }) => {
  await page.goto(`${editor}/views`);
  const grid = page.getByRole("button", { name: "网格", exact: true });
  await grid.click();
  await expect(grid).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByText("未保存", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "撤销" }).click();
  await expect(page.getByRole("button", { name: "列表", exact: true })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  await page.getByRole("button", { name: "重做" }).click();
  const fields = page.getByRole("button", { name: "字段管理" });
  await fields.click();
  await expect(fields).toHaveAttribute("aria-current", "location");
  await page.getByRole("button", { name: "新增自定义字段" }).click();
  const row = page.locator(".field-row").last();
  await expect(row.getByLabel("字段名称")).toBeFocused();
  await row.getByLabel("字段名称").fill("渠道");
  await row.getByLabel("字段标识").fill("");
  await row.getByLabel("字段标识").pressSequentially("channel");
  await row.getByLabel("字段类型").selectOption("select");
  await row.getByLabel("选项", { exact: true }).fill("");
  await row.getByLabel("选项", { exact: true }).pressSequentially("a,b,c");
  await row.getByLabel("默认值").selectOption("b");
  await page.getByRole("button", { name: "角色权限" }).click();
  await expect(page.getByLabel("所有者 查看")).toBeInViewport();
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await expect(page.getByText("版本 2")).toBeVisible();
  await page.reload();
  await expect(grid).toHaveAttribute("aria-pressed", "true");
  await expect(row.getByLabel("字段标识")).toHaveValue("channel");
  await expect(row.getByLabel("默认值")).toHaveValue("b");
});

test("画布连线可点击编辑，定位节点后可在窄屏继续配置", async ({ page }) => {
  await page.goto(`${editor}/flow`);
  const nodes = page.locator(".react-flow__node");
  await expect(nodes).toHaveCount(1);
  await page.getByRole("button", { name: "新增节点" }).click();
  await expect(nodes).toHaveCount(2);
  await expect(page.getByLabel("节点名称")).toHaveValue("新节点");
  await expect(nodes.last()).toBeInViewport({ ratio: 0.99 });
  await nodes.first().locator(".source:visible").dragTo(nodes.last().locator(".target:visible"));
  await expect(page.locator(".react-flow__edge")).toHaveCount(1);
  // A horizontal SVG path has a zero-height bounding box even with a clickable stroke.
  const midpoint = await page.locator(".react-flow__edge-path").evaluate((path) => {
    const box = path.getBoundingClientRect();
    return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  });
  await page.mouse.click(midpoint.x, midpoint.y);
  await expect(page.getByLabel("连线起点")).toBeFocused();
  await page.getByLabel("连线标签").fill("送审");
  await expect(page.locator(".react-flow__edge")).toContainText("送审");
  await page.getByLabel("定位节点").selectOption("handle_task");
  await expect(page.getByLabel("节点名称")).toHaveValue("办理任务");
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(nodes.first()).toBeInViewport({ ratio: 0.95 });
  await expect(page.getByLabel("节点名称")).toBeInViewport();
  await expect(page.getByLabel("定位节点")).toBeInViewport();
  await page.getByRole("button", { name: "返回流程属性" }).click();
  await expect(page.getByLabel("流程名称")).toHaveValue("任务处理");
});
