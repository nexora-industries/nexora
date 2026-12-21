import { expect, type Page, test } from "@playwright/test";

test.describe.configure({ timeout: 120_000 });

async function login(page: Page) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(
    page.getByRole("heading", { name: /早上好|中午好|下午好|晚上好|夜深了/ }).or(page.getByText("该账号关联多个租户")),
  ).toBeVisible();
  if (await page.getByText("该账号关联多个租户").isVisible()) {
    await page.getByRole("button", { name: /atlas/ }).click();
  }
  await expect(page.getByRole("heading", { name: /早上好|中午好|下午好|晚上好|夜深了/ })).toBeVisible();
}

async function api<T>(
  page: Page,
  method: "GET" | "POST" | "PUT" | "PATCH",
  path: string,
  data?: unknown,
): Promise<T> {
  const response = await page.request.fetch(`/api/v1/${path}`, {
    method,
    ...(data !== undefined ? { data } : {}),
  });
  if (!response.ok()) {
    throw new Error(`${method} ${path} → ${response.status()}: ${await response.text()}`);
  }
  return (await response.json()) as T;
}

test("降本增效：组合页、批次复盘、成本下钻、模拟提前与建议采纳", async ({ page }) => {
  const suffix = Date.now();
  await login(page);
  const templates = await api<{ id: string; name: string }[]>(page, "GET", "templates");
  const template = templates.find((item) => item.name === "软件研发");
  if (!template) throw new Error("开发模板未找到");
  const project = await api<{ project_id: string }>(page, "POST", "projects", {
    name: `降本增效验收 ${suffix}`,
    template_id: template.id,
  });
  const projectId = project.project_id;
  await api(page, "PUT", `projects/${projectId}/costs/settings`, {
    delivery_unit: "需求",
    currency: "CNY",
    completion_scope: "effective_instance",
    revision: 0,
  });
  const users = await api<{ id: string; username: string }[]>(page, "GET", "users");
  const administrator = users.find((item) => item.username === "lin");
  if (!administrator) throw new Error("测试管理员成员未找到");
  await api(page, "PUT", `memberships/${administrator.id}/labor-cost`, {
    price: 150,
    currency: "CNY",
    unit: "小时",
    effective_from: "2025-12-01T00:00:00Z",
  });
  const roleKey = "developer";
  await api(page, "POST", "resource-pools", {
    name: `成本验收资源池 ${suffix}`,
    kind: "docker",
    cost_price: 25,
    cost_currency: "CNY",
    cost_unit: "小时",
  });
  const previous = await api<{ id: string }>(page, "POST", `projects/${projectId}/costs/batches`, {
    name: "上一批 · 验收",
    started_at: "2026-01-01T00:00:00Z",
    completed_at: "2026-01-15T16:00:00Z",
  });
  const current = await api<{ id: string }>(page, "POST", `projects/${projectId}/costs/batches`, {
    name: "本批 · 验收",
    started_at: "2026-01-16T00:00:00Z",
    completed_at: "2026-01-31T16:00:00Z",
  });
  const prevRecord = await api<{ record_id: string }>(
    page,
    "POST",
    `projects/${projectId}/views/requirements/records`,
    {
      title: "上一批交付需求",
      data: {},
    },
  );
  const curRecord = await api<{ record_id: string }>(
    page,
    "POST",
    `projects/${projectId}/views/requirements/records`,
    {
      title: "本批交付需求",
      data: {},
    },
  );
  await api(page, "POST", `projects/${projectId}/costs/batches/${previous.id}/units`, {
    record_id: prevRecord.record_id,
    state: "completed",
    started_at: "2026-01-01T00:00:00Z",
    completed_at: "2026-01-05T10:00:00Z",
    first_pass: true,
    first_conclusion_at: "2026-01-04T10:00:00Z",
    confirmed_version: "v1",
  });
  await api(page, "POST", `projects/${projectId}/costs/batches/${current.id}/units`, {
    record_id: curRecord.record_id,
    state: "completed",
    started_at: "2026-01-16T00:00:00Z",
    completed_at: "2026-01-21T10:00:00Z",
    first_pass: false,
    first_conclusion_at: "2026-01-19T10:00:00Z",
    confirmed_version: "v1",
  });
  const addTime = async (
    batch: string,
    record: string,
    day: string,
    minutes: number,
    kind: string,
    reason = "",
  ) => {
    const created = await api<{ id: string }>(page, "POST", `projects/${projectId}/costs/time-entries`, {
      work_date: day,
      minutes,
      kind,
      role_key: roleKey,
      role_name: "开发",
      batch_id: batch,
      record_id: record,
      ...(reason ? { rework_reason: reason } : {}),
    });
    await api(page, "POST", `projects/${projectId}/costs/time-entries/${created.id}/confirm`);
  };
  await addTime(previous.id, prevRecord.record_id, "2026-01-10", 600, "initial");
  await addTime(current.id, curRecord.record_id, "2026-01-20", 600, "initial");
  await addTime(current.id, curRecord.record_id, "2026-01-21", 600, "rework", "缺少边界场景");
  await api(page, "POST", `projects/${projectId}/costs/entries`, {
    category: "model",
    description: "上一批模型调用",
    occurred_at: "2026-01-12T12:00:00Z",
    batch_id: previous.id,
    currency: "CNY",
    amount: 200,
    status: "usage",
    unit: "tokens",
    detail: {
      input_tokens: 800000,
      cache_hit_input_tokens: 100000,
      output_tokens: 50000,
      model_name: "用例生成助手",
      usage_source: "actual",
    },
  });
  await api(page, "POST", `projects/${projectId}/costs/entries`, {
    category: "model",
    description: "本批模型调用",
    occurred_at: "2026-01-22T12:00:00Z",
    batch_id: current.id,
    currency: "CNY",
    amount: 500,
    status: "usage",
    unit: "tokens",
    detail: {
      input_tokens: 1400000,
      cache_hit_input_tokens: 100000,
      output_tokens: 80000,
      model_name: "用例生成助手",
      usage_source: "actual",
    },
  });
  await api(page, "POST", `projects/${projectId}/costs/entries`, {
    category: "compute",
    description: "上一批构建资源",
    occurred_at: "2026-01-12T12:00:00Z",
    batch_id: previous.id,
    currency: "CNY",
    amount: 100,
    status: "usage",
    quantity: 5,
    unit: "小时",
  });
  await api(page, "POST", `projects/${projectId}/costs/entries`, {
    category: "compute",
    description: "本批构建资源",
    occurred_at: "2026-01-22T12:00:00Z",
    batch_id: current.id,
    currency: "CNY",
    amount: 200,
    status: "usage",
    quantity: 10,
    unit: "小时",
  });

  // A re-computable parallel critical path: check queue and review response.
  const instance = `提测-验收-${suffix}`;
  const firstNodes = await api<{ nodes: { id: string; node_key: string }[] }>(
    page,
    "POST",
    `projects/${projectId}/costs/timeline/nodes`,
    {
      batch_id: current.id,
      instance_key: instance,
      nodes: [
        {
          node_key: "check",
          name: "必需检查",
          kind: "check",
          position: 1,
          earliest_start: "2026-02-01T01:00:00Z",
          started_at: "2026-02-01T01:00:00Z",
          finished_at: "2026-02-01T07:00:00Z",
          reducible_minutes: 240,
          reducible_kind: "queue",
          reduction_label: "消除 4 小时构建排队",
        },
        {
          node_key: "review",
          name: "必需评审",
          kind: "review",
          position: 2,
          earliest_start: "2026-02-01T01:00:00Z",
          started_at: "2026-02-01T01:00:00Z",
          finished_at: "2026-02-01T09:00:00Z",
          reducible_minutes: 180,
          reducible_kind: "response",
          reduction_label: "评审响应提前 3 小时，后续复核历时不变",
        },
      ],
    },
  );
  const checkId = firstNodes.nodes.find((node) => node.node_key === "check")?.id;
  const reviewId = firstNodes.nodes.find((node) => node.node_key === "review")?.id;
  if (!checkId || !reviewId) throw new Error("时间线节点未返回");
  await api(page, "POST", `projects/${projectId}/costs/timeline/nodes`, {
    batch_id: current.id,
    instance_key: instance,
    node_key: "gate",
    name: "提测条件",
    kind: "gate",
    position: 3,
    depends_on: [checkId, reviewId],
    earliest_start: "2026-02-01T01:00:00Z",
    started_at: "2026-02-01T09:00:00Z",
    finished_at: "2026-02-01T09:00:00Z",
    is_target: true,
  });

  await api(page, "POST", `projects/${projectId}/costs/budgets`, {
    name: "本批预算",
    amount: 2000,
    currency: "CNY",
    include_labor: true,
    period_start: "2026-01-16",
    period_end: "2026-02-01",
  });

  // Portfolio and rate settings are reachable from the main navigation.
  await page.goto("/costs");
  await expect(page.getByRole("heading", { name: "项目投入与交付" })).toBeVisible();
  await expect(page.getByText(`降本增效验收 ${suffix}`, { exact: true }).first()).toBeVisible();
  await page.goto("/costs/settings");
  await expect(page.getByRole("heading", { name: "已生效的版本", exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: /模型价格/ })).toHaveAttribute(
    "href",
    "/agents/models?tab=prices",
  );
  await expect(page.locator('select[name="kind"] option')).toHaveCount(2);
  const settingsMain = page.getByRole("main", { name: "成本配置" });
  await expect(settingsMain.getByRole("link", { name: "用户管理", exact: true })).toHaveAttribute(
    "href",
    "/admin/users",
  );
  await expect(settingsMain.getByRole("link", { name: "资源与节点", exact: true })).toHaveAttribute(
    "href",
    "/resources",
  );
  await page.goto("/admin/users");
  await expect(page.getByText("150 CNY / 小时", { exact: true }).first()).toBeVisible();
  await page.goto("/resources");
  await page.getByLabel("当前资源池").selectOption({ label: `成本验收资源池 ${suffix}` });
  await expect(page.getByText("执行成本", { exact: true })).toBeVisible();
  await expect(page.getByText("25 CNY / 小时", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "设置资源成本", exact: true }).click();
  const resourceCostDialog = page.getByRole("dialog");
  await resourceCostDialog.getByLabel("每单位成本").fill("30");
  await resourceCostDialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(resourceCostDialog).toBeHidden();
  await expect(page.getByText("30 CNY / 小时", { exact: true })).toBeVisible();

  // Project overview at full batch history.
  await page.goto(`/projects/${projectId}/overview`);
  await page.getByRole("link", { name: "降本增效" }).click();
  await page.getByLabel("时间口径").selectOption("batch");
  await page.getByLabel("当前批次").selectOption(current.id);
  await page.getByLabel("对照批次").selectOption(previous.id);
  await expect(page).toHaveURL(new RegExp(`compare=${previous.id}`));
  await page.reload();
  await expect(page.getByLabel("当前批次")).toHaveValue(current.id);
  await expect(page.getByRole("heading", { name: "下一批先改什么？" })).toBeVisible();
  await expect(page.getByText("为什么多花了", { exact: false })).toBeVisible();
  await expect(page.getByText("补齐「缺少边界场景」相关核对", { exact: false }).first()).toBeVisible();
  await expect(page.getByText("限制无关资料和重复读取", { exact: false }).first()).toBeVisible();
  await expect(page.getByText("每需求投入", { exact: true })).toBeVisible();
  await expect(page.getByText("3,700 CNY", { exact: false }).first()).toBeVisible();
  await expect(page.getByText("本批预算", { exact: true })).toBeVisible();
  await expect(page.getByText("超出 1,700 CNY", { exact: true })).toBeVisible();
  const downloadPromise = page.waitForEvent("download");
  await page.getByRole("button", { name: "导出 CSV" }).click();
  const download = await downloadPromise;
  expect(download.suggestedFilename()).toMatch(/^costs-.*\.csv$/);

  // Cost analysis: categories, raw rows, and time confirmation/correction controls.
  await page.getByRole("tab", { name: /成本与预算/ }).click();
  await expect(page.getByRole("heading", { name: "按费用类别展开" })).toBeVisible();
  await expect(
    page.locator(".cost-entry-list .cost-entry").filter({ hasText: "本批模型调用" }).first(),
  ).toBeVisible();
  await expect(page.getByText("实际工时与确认")).toBeVisible();
  await expect(page.getByRole("button", { name: "更正" }).first()).toBeVisible();

  await page.getByRole("button", { name: "核查归属" }).click();
  const attribution = page.getByRole("dialog");
  await attribution.getByLabel("费用用途").selectOption("shared");
  await attribution.getByRole("button", { name: "保存归属" }).click();
  await expect(attribution).toBeHidden();
  await expect(
    page.locator(".cost-entry-list").getByText("项目公共费用", { exact: true }),
  ).toBeVisible();

  // Bottleneck simulation reproduces 0 / 2 / 3 hours.
  await page.getByRole("tab", { name: /效率与瓶颈/ }).click();
  await expect(page.getByText("并行时间线与关键路径模拟")).toBeVisible();
  await expect(page.getByText("已还原实际放行时刻")).toBeVisible();
  await expect(page.getByText("+120 分钟").first()).toBeVisible();
  await expect(page.getByText("+180 分钟").first()).toBeVisible();
  await expect(page.getByText("必需检查").first()).toBeVisible();

  // Improvements: pending suggestions and adoption with idempotency.
  await page.getByRole("tab", { name: /改进与收益/ }).click();
  await expect(page.getByText("待确认的系统建议")).toBeVisible();
  const reworkCard = page.locator(".cost-suggestion").filter({ hasText: "缺少边界场景" }).first();
  await expect(reworkCard.getByRole("button", { name: "采纳并建改进项" })).toBeVisible();
  await reworkCard.getByRole("button", { name: "暂缓至下批" }).click();
  await expect(page.getByRole("dialog", { name: "暂缓至下批" })).toBeVisible();
  await page.getByRole("dialog").getByRole("button", { name: "取消" }).click();
  await reworkCard.getByRole("button", { name: "采纳并建改进项" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByText("采纳并建改进项", { exact: true })).toBeVisible();
  await dialog.getByLabel("复查日期").fill("2026-04-01");
  await dialog.getByRole("button", { name: "确认采纳" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.locator(".cost-improvement-card").filter({ hasText: "缺少边界场景" })).toBeVisible();

  await page.getByLabel("改进状态").selectOption("ended");
  await expect(page.locator(".cost-improvement-card")).toHaveCount(0);
  await page.getByLabel("改进状态").selectOption("all");
  await expect(page.locator(".cost-improvement-card").first()).toBeVisible();

  // Cost notifications share the unified inbox as an independent category.
  await page.goto("/inbox");
  const costInboxTab = page.getByRole("tab", { name: /降本提醒/ });
  await expect(costInboxTab).toBeVisible();
  await costInboxTab.click();
  await expect(page.getByText("暂无降本提醒").or(page.getByText("到期复盘")).first()).toBeVisible();
});

test("costs 项目图表和表格同步分页并在筛选后回到第一页", async ({ page }) => {
  await login(page);
  const portfolio = await api<{ projects: Array<Record<string, unknown>>; [key: string]: unknown }>(
    page,
    "GET",
    "costs/overview",
  );
  const seed = portfolio.projects[0] ?? {
    id: "pagination-seed",
    name: "分页种子项目",
    template_name: "软件研发",
    archived: false,
    total: 100,
    previous_total: 80,
    delta: 20,
    delta_pct: 25,
    delivered: 2,
    in_progress: 0,
    unit_cost: 50,
    gap_count: 0,
    suggestion_count: 0,
    improvement_summary: { trial: 0, review: 0, verified_total: 0 },
  };
  const projects = Array.from({ length: 23 }, (_, index) => ({
    ...seed,
    id: `pagination-project-${index + 1}`,
    name: `分页项目 ${String(index + 1).padStart(2, "0")}`,
    total: index + 1,
    previous_total: index,
    delta: 1,
    delta_pct: index ? (1 / index) * 100 : null,
  }));
  await page.route("**/api/v1/costs/overview**", async (route) => {
    await route.fulfill({ json: { ...portfolio, projects, project_count: projects.length } });
  });
  await page.goto("/costs");
  await expect(page.locator(".cost-portfolio-hero")).toHaveCount(0);
  await expect(page.locator(".portfolio-page .cost-table tbody tr")).toHaveCount(10);
  await expect(page.locator(".project-investment-row")).toHaveCount(6);
  await page.getByLabel("项目排序").selectOption("total");
  await expect(page.locator(".project-investment-row").first()).toContainText("分页项目 23");
  await expect(page.locator(".portfolio-page .cost-table tbody tr").first()).toContainText("分页项目 23");
  await page.getByLabel("项目排序").selectOption("delta");
  const pagination = page.getByRole("navigation", { name: "成本项目分页" });
  await expect(pagination).toContainText("第 1 / 3 页");
  await pagination.getByRole("button", { name: "下一页" }).click();
  await expect(page.locator(".portfolio-page .cost-table tbody tr").first()).toContainText("分页项目 11");
  await page.getByLabel("每页项目数").selectOption("20");
  await expect(page.locator(".portfolio-page .cost-table tbody tr")).toHaveCount(20);
  await expect(pagination).toContainText("第 1 / 2 页");
  await page.getByPlaceholder("按项目名称筛选").fill("分页项目 23");
  await expect(page.locator(".portfolio-page .cost-table tbody tr")).toHaveCount(1);
  await expect(page.locator(".portfolio-page .cost-table tbody tr").first()).toContainText("分页项目 23");
  await expect(page.getByRole("navigation", { name: "成本项目分页" })).toHaveCount(0);
  await page.getByRole("button", { name: "近 7 天" }).click();
  const review = page.getByRole("link", { name: "打开复盘" });
  await expect(review).toHaveAttribute("href", /project-23\/costs\?from=.+&to=.+&currency=CNY$/);
  await expect(page.locator(".project-investment-row")).toHaveAttribute("href", (await review.getAttribute("href")) ?? "");
  await page.getByRole("button", { name: /待我跟进/ }).click();
  await expect(page.getByRole("dialog", { name: "待我跟进" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog", { name: "待我跟进" })).toBeHidden();
  await page.setViewportSize({ width: 390, height: 844 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
});

test("活动筹备首屏区分待办、等待、成本缺口，并可手工登记交付", async ({ page }) => {
  await login(page);
  const templates = await api<{ id: string; name: string }[]>(page, "GET", "templates");
  const { project_id: id } = await api<{ project_id: string }>(page, "POST", "projects", {
    name: `活动核算 ${Date.now()}`,
    template_id: templates.find((t) => t.name === "活动筹备")?.id,
  });
  const { record_id } = await api<{ record_id: string }>(
    page,
    "POST",
    `projects/${id}/views/activity/records`,
    {
      title: "物料准备测试活动",
      data: { prepare_materials: true },
    },
  );
  await page.goto(`/projects/${id}/overview`);
  await page.getByRole("link", { name: "降本增效" }).click();
  await expect(page.getByText("每份物料清单投入", { exact: true })).toBeVisible();
  await expect(page.getByText(/尚未报工 · 总成本待核算/)).toBeVisible();
  await expect(page.locator(".cost-compose-button").filter({ hasText: "人工折算" })).toContainText(
    "未填报",
  );
  await page.getByRole("button", { name: "查看 1 项活动" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByText("缺负责人 · 缺活动时间")).toBeVisible();
  await expect(dialog.getByRole("link")).toHaveAttribute(
    "href",
    `/projects/${id}/views/activity?record=${record_id}`,
  );
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "查看 1 条待办" }).click();
  await expect(dialog.getByText(/起草清单/)).toBeVisible();
  await page.keyboard.press("Escape");
  await page.getByLabel("时间口径").selectOption("batch");
  await expect(page.getByText(/尚无交付批次/)).toBeVisible();
  await page.getByRole("button", { name: "新建批次" }).click();
  await dialog.getByLabel("批次名称").fill("筹备一批");
  await dialog.getByLabel("开始时间").fill("2026-01-01T09:00");
  await dialog.getByRole("button", { name: "新建交付批次" }).click();
  await page.getByRole("button", { name: "登记交付成果" }).click();
  await dialog.getByLabel("关联记录").selectOption({ index: 1 });
  await dialog.getByLabel("开始时间").fill("2026-01-01T09:00");
  await dialog.getByLabel("完成时间").fill("2026-01-03T10:00");
  await dialog.getByRole("button", { name: "登记交付成果" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText("2.0 天", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "结束批次" }).click();
  await dialog.getByLabel("完成时间").fill("2026-01-04T10:00");
  await dialog.getByRole("button", { name: "结束批次" }).click();
  await expect(page.getByRole("button", { name: "重开批次" })).toBeVisible();
});

test("项目成本在窄屏可按类别查看明细、翻页并切换分析范围", async ({ page }) => {
  await login(page);
  const templates = await api<{ id: string; name: string }[]>(page, "GET", "templates");
  const { project_id: id } = await api<{ project_id: string }>(page, "POST", "projects", {
    name: `成本窄屏测试 ${Date.now()}`,
    template_id: templates.find((t) => t.name === "软件研发")?.id,
  });
  for (let i = 1; i <= 9; i++) {
    await api(page, "POST", `projects/${id}/costs/entries`, {
      category: "other",
      description: `物料费 ${i}`,
      occurred_at: `2026-01-0${i}T12:00:00Z`,
      currency: "CNY",
      amount: i,
      status: "verified",
    });
  }
  await page.setViewportSize({ width: 320, height: 740 });
  await page.goto(`/projects/${id}/costs?from=2026-01-01&to=2026-01-31`);
  const checkWidth = async () => {
    await expect(page.locator(".project-cost .cost-tab-content")).toBeVisible();
    expect(await page.locator(".project-cost").evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
  };
  await checkWidth();
  await page.locator(".cost-compose-button").filter({ hasText: "其他费用" }).click();
  await expect(page.getByRole("combobox", { name: "类别", exact: true })).toHaveValue("other");
  const entries = page.locator(".cost-entry-list .cost-entry");
  await expect(entries).toHaveCount(8);
  await checkWidth();
  await page.getByRole("navigation", { name: "原始费用分页" }).getByText("下一页").click();
  await expect(entries).toHaveCount(1);
  for (const name of ["效率与瓶颈", "改进与收益", "经营总览"]) {
    await page.getByRole("tab", { name }).click();
    await expect(page.getByRole("tab", { name })).toHaveAttribute("aria-selected", "true");
    await checkWidth();
  }
  await page.locator(".pc-filter-toggle").click();
  await page.getByLabel("时间口径").selectOption("batch");
  await expect(page.getByLabel("当前批次")).toBeVisible();
  await page.getByRole("button", { name: "恢复默认" }).click();
  await expect(page.getByLabel("时间口径")).toHaveValue("date");
});
