import { expect, test } from "@playwright/test";

type CatalogTool = {
  name: string;
  title: string;
  read_only: boolean;
  grantable: boolean;
};

test("MCP 接入展示服务端当前工具，并从同一清单生成 Token 选项", async ({ page }) => {
  const login = await page.request.post("/api/v1/sessions", {
    data: { username: "lin", password: "Nexora-demo-42" },
  });
  expect(login.ok()).toBe(true);
  const response = await page.request.get("/api/v1/mcp-tools");
  expect(response.ok()).toBe(true);
  const catalog = (await response.json()) as CatalogTool[];
  expect(catalog.length).toBeGreaterThan(0);

  await page.goto("/admin/mcp");
  await expect(page.locator("#mcp-catalog-title")).toHaveText("MCP 提供的工具");
  await expect(page.locator(".mcp-tool-card")).toHaveCount(catalog.length);
  for (const tool of catalog) {
    const card = page.locator(".mcp-tool-card").filter({
      has: page.locator(".mcp-tool-card-head code", { hasText: new RegExp(`^${tool.name}$`) }),
    });
    await expect(card).toHaveCount(1);
    await expect(card.locator(".mcp-tool-card-head strong")).toHaveText(tool.title);
    await expect(card).toContainText(tool.read_only ? "只读" : "写入");
  }
  await expect(
    page
      .locator(".mcp-tool-card")
      .filter({ has: page.locator(".mcp-tool-card-head code", { hasText: /^start_flow$/ }) }),
  ).toContainText("仅流程任务");

  const grantable = catalog.filter((tool) => tool.grantable);
  await page.getByRole("button", { name: "新建 Token" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.locator('input[name="tools"]')).toHaveCount(grantable.length);
  await expect(dialog.getByRole("checkbox", { name: /读取记录/ })).toBeChecked();
  await expect(dialog.getByRole("checkbox", { name: /新增记录/ })).not.toBeChecked();
  await expect(dialog.getByRole("checkbox", { name: /发起流程/ })).toHaveCount(0);
});
