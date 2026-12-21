import { expect, test } from "@playwright/test";

test("内容区随窗口和侧栏铺满，长列表在工作区内滚动", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  const login = await page.request.post("/api/v1/sessions", {
    data: { username: "lin", password: "Nexora-demo-42" },
  });
  expect(login.ok()).toBe(true);

  async function checkArea(selector: string, inset: number, allowContentScroll = false) {
    const area = page.locator(selector);
    await expect(area).toBeVisible();
    const gaps = await area.evaluate((element) => {
      const header = document.querySelector("header")?.getBoundingClientRect();
      const main = element.closest("main");
      if (!header || !main?.firstElementChild) throw new Error("未找到工作区布局");
      const rect = element.getBoundingClientRect();
      return [
        main.getBoundingClientRect().top - header.bottom,
        main.firstElementChild.getBoundingClientRect().top - header.bottom,
        rect.left - header.left,
        innerWidth - rect.right,
        innerHeight - rect.bottom,
        main.scrollWidth - main.clientWidth,
        main.scrollHeight - main.clientHeight,
      ].map(Math.round);
    });
    expect(gaps.slice(0, 6)).toEqual([0, inset, inset, inset, inset, 0]);
    if (allowContentScroll) expect(gaps[6]).toBeGreaterThanOrEqual(0);
    else expect(gaps[6]).toBe(0);
  }

  async function sectionGap(before: string, after: string) {
    const first = await page.locator(before).boundingBox();
    const second = await page.locator(after).boundingBox();
    if (!first || !second) throw new Error("未找到相邻内容区");
    return Math.round(second.y - first.y - first.height);
  }

  await page.setViewportSize({ width: 1920, height: 1080 });
  await page.goto("/home");
  await checkArea(".summaries", 24, true);
  // 「我的工作」只在有数据时出现；量取紧邻 `.summaries` 上方的内容区，避免
  // 首页是否有待办/最近项目导致该间距断言随机变化。
  const gap = await page.locator(".summaries").evaluate((element) => {
    const previous = element.previousElementSibling;
    if (!previous) throw new Error("未找到相邻内容区");
    return Math.round(element.getBoundingClientRect().top - previous.getBoundingClientRect().bottom);
  });
  expect(gap).toBeGreaterThan(0);
  await page.getByRole("button", { name: "折叠侧栏" }).click();
  await checkArea(".summaries", 24, true);
  await page.goto("/admin/users");
  await expect(page.getByRole("cell", { name: "lin" })).toBeVisible();
  await expect(page.locator("header [aria-current=page]")).toHaveText("用户管理");
  await expect(page.getByRole("main").getByRole("heading")).toHaveCount(0);
  await checkArea(".records", 24);
  expect(await sectionGap(".record-tools", ".records")).toBe(gap);
  await page.setViewportSize({ width: 1024, height: 768 });
  await page.goto("/admin/menus");
  await expect(page.locator(".menu-tree")).toBeVisible();
  const menuWidth = await page.locator(".menus-layout").evaluate((el) => el.scrollWidth - el.clientWidth);
  expect(menuWidth).toBe(0);
  await page.goto("/admin/audit");
  await expect(page.locator("tbody tr").first()).toBeVisible();
  await checkArea(".pagination", 16);
  const tabletGap = await sectionGap(".filters", ".records");
  expect(tabletGap).toBeLessThan(gap);

  await page.setViewportSize({ width: 390, height: 844 });
  const mobileGap = await sectionGap(".filters", ".records");
  expect(mobileGap).toBeGreaterThan(0);
  expect(mobileGap).toBeLessThan(tabletGap);
  await page.getByRole("main").evaluate((main) => {
    main.scrollTop = main.scrollHeight;
  });
  await expect(page.locator("header")).toBeInViewport({ ratio: 1 });
  await expect(page.getByRole("button", { name: "下一页" })).toBeInViewport({ ratio: 1 });
  const bottomGap = await page
    .locator(".pagination")
    .evaluate((el) => Math.round(innerHeight - el.getBoundingClientRect().bottom));
  expect(bottomGap).toBe(10);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
});

test("窄屏表格显示完整操作，租户与角色支持组合筛选", async ({ page }) => {
  const login = await page.request.post("/api/v1/sessions", {
    data: { username: "lin", password: "Nexora-demo-42" },
  });
  expect(login.ok()).toBe(true);
  await page.setViewportSize({ width: 768, height: 768 });
  await page.goto("/admin/users");
  await expect(page.getByRole("button", { name: "编辑" }).first()).toBeInViewport({ ratio: 1 });
  expect(await page.locator(".records").evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(0);
  await page.goto("/admin/tenants");
  await page.getByLabel("搜索租户").fill("ATLAS");
  await expect(page.locator("tbody tr")).toHaveCount(1);
  await page.getByLabel("筛选租户状态").selectOption("disabled");
  await expect(page.getByText("暂无数据")).toBeVisible();
  await page.getByLabel("筛选租户状态").selectOption("enabled");
  await expect(page.locator("tbody")).toContainText("atlas");
  await page.goto("/admin/roles");
  await page.getByLabel("搜索角色").fill("协作成员");
  await page.getByLabel("筛选角色作用域").selectOption("project");
  await expect(page.getByText("暂无数据")).toBeVisible();
  await page.getByLabel("筛选角色作用域").selectOption("tenant");
  await expect(page.locator("tbody tr")).toHaveCount(1);
  await expect(page.locator("tbody")).toContainText("协作成员");
});
