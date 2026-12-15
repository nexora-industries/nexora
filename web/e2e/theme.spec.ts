import { expect, test } from "@playwright/test";

test("北斗七星沿连线点亮，手动关闭和系统减少动态效果都保留完整星图", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.goto("/");
  const chart = page.locator(".dipper");
  const theme = page.getByRole("button", { name: "切换主题" });
  const toggle = page.getByRole("checkbox", { name: "星空动效" });
  const expectStaticSky = async () => {
    await expect(chart).toBeVisible();
    await expect(chart.locator(".sky-trace")).toHaveCSS("stroke-dasharray", "none");
    await expect(chart.locator(".sky-star").last()).toHaveCSS("opacity", "1");
    await expect
      .poll(() =>
        page
          .locator(".dipper, .starfield")
          .evaluateAll((layers) =>
            layers.every((el) => el.getAnimations({ subtree: true }).length === 0),
          ),
      )
      .toBe(true);
  };
  await expect(chart.locator(".sky-star")).toHaveCount(7);
  const spark = chart.locator(".sky-spark");
  await expect(spark).toHaveCSS("animation-name", "sky-travel");
  const position = () => spark.evaluate((el) => getComputedStyle(el).offsetDistance);
  const initial = await position();
  await expect.poll(position).not.toBe(initial);
  await theme.click();
  await toggle.uncheck();
  await expectStaticSky();
  await page.reload();
  await expectStaticSky();
  await theme.click();
  await toggle.check();
  await expect(spark).toHaveCSS("animation-name", "sky-travel");
  await page.emulateMedia({ reducedMotion: "reduce" });
  await expectStaticSky();
  await expect(page.getByText("星空动效已跟随系统关闭")).toBeVisible();
});

test("明暗模式、主题色和跟随系统可跨页面保存", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "light" });
  await page.goto("/");
  const theme = page.getByRole("button", { name: "切换主题" });
  const root = page.locator("html");
  const panelColor = () =>
    page.locator(".login-form").evaluate((el) => getComputedStyle(el).backgroundColor);
  await expect(page.locator(".login .dipper")).toBeVisible();
  const light = await panelColor();
  await theme.click();
  await page.getByRole("button", { name: "深色", exact: true }).click();
  await page.getByRole("button", { name: "紫藤" }).click();
  await expect.poll(panelColor).not.toBe(light);
  await page.reload();
  await expect(root).toHaveAttribute("data-mode", "dark");
  await expect(root).toHaveAttribute("data-accent", "violet");
  await expect.poll(panelColor).not.toBe(light);
  await page.getByPlaceholder("请输入租户标识").fill("atlas");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(page.getByRole("heading", { name: "最近操作" })).toBeVisible();
  await theme.click();
  await expect(page.getByRole("button", { name: "紫藤" })).toHaveAttribute("aria-pressed", "true");
  const surface = () => page.locator("header").evaluate((el) => getComputedStyle(el).backgroundColor);
  const dark = await surface();
  await page.getByRole("button", { name: "跟随系统" }).click();
  await expect(page.locator(".welcome .dipper")).toBeVisible();
  await expect.poll(surface).not.toBe(dark);
  await page.emulateMedia({ colorScheme: "dark" });
  await expect.poll(surface).toBe(dark);
  await page.getByRole("button", { name: "浅色", exact: true }).click();
  await expect.poll(surface).not.toBe(dark);
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "折叠侧栏" }).click();
  await page.keyboard.press("Control+k");
  await page.getByPlaceholder("搜索菜单名称或路径").fill("用户管理");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("main", { name: "用户管理" })).toBeVisible();
  await page.getByRole("button", { name: "展开侧栏" }).click();
  await page.getByLabel("筛选成员状态").selectOption("disabled");
  await expect(page.getByRole("cell", { name: "lin" })).toHaveCount(0);
  await page.getByLabel("筛选成员状态").selectOption("enabled");
  await expect(page.getByRole("cell", { name: "lin" })).toBeVisible();
});
