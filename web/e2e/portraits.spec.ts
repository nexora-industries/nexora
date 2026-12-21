import { expect, type Page, test } from "@playwright/test";

const memberId = "11111111-1111-4111-8111-111111111111";
const otherMemberId = "22222222-2222-4222-8222-222222222222";
const supportMemberId = "99999999-9999-4999-8999-999999999999";
const projectId = "33333333-3333-4333-8333-333333333333";
const factId = "44444444-4444-4444-8444-444444444444";
const period = {
  from: "2026-11-01",
  to: "2026-11-28",
  previous_from: "2026-10-04",
  previous_to: "2026-10-31",
  days: 28,
};
const projects = [{ id: projectId, name: "画像验收项目", template_name: "软件研发" }];

function portraitMetric(
  key: string,
  label: string,
  value: number | null,
  unit: string,
  numerator: number,
  denominator: number | null,
  samples: number,
) {
  return {
    key,
    label,
    value,
    unit,
    numerator,
    denominator,
    sample_count: samples,
    previous_value: value === null ? null : Math.max(0, value - 5),
    previous_numerator: numerator,
    previous_denominator: denominator,
    change: value === null ? null : 5,
    change_pp: unit === "%" && samples >= 5 ? 5 : null,
    trend_allowed: unit === "%" && samples >= 5,
    disputed: false,
    formula: `${label}计算口径`,
    gaps: [],
    details: {},
    rule_version: "v3",
    updated_at: "2026-11-28T15:59:00Z",
    peer_median: value === null ? null : 70,
    peer_count: value === null ? null : 10,
  };
}

const dimensions = [
  portraitMetric("delivery", "工作产出", 8, "项", 8, null, 8),
  portraitMetric("efficiency", "工作效率", 80, "%", 8, 10, 10),
  portraitMetric("quality", "工作质量", 75, "%", 3, 4, 4),
  portraitMetric("collaboration", "协作贡献", 6, "次", 6, null, 6),
  portraitMetric("growth", "个人成长", null, "", 0, null, 14),
  portraitMetric("ai", "AI 应用", 100, "%", 5, 5, 5),
];
const trends = ["2026-06", "2026-07", "2026-08", "2026-09", "2026-10", "2026-11"].map(
  (month, index) => ({
    month,
    from: `${month}-01`,
    to: `${month}-28`,
    complete: true,
    delivery: index + 2,
    on_time_rate: 65 + index * 3,
    on_time_samples: 10,
    first_pass_rate: 70 + index,
    first_pass_samples: 4,
    rework_rate: 12 - index,
    ai_success_rate: index < 2 ? null : 100,
    ai_samples: index < 2 ? 0 : 5,
  }),
);
const members = [
  {
    id: memberId,
    name: "陈画像",
    active: true,
    department: "研发部",
    job_title: "后端工程师",
    has_data: true,
    delivery: 8,
    on_time_rate: 80,
    on_time_numerator: 8,
    on_time_denominator: 10,
    first_pass_rate: 75,
    first_pass_numerator: 3,
    first_pass_denominator: 4,
    gap_count: 1,
    metrics: dimensions,
  },
  {
    id: otherMemberId,
    name: "林协同",
    active: true,
    department: "研发部",
    job_title: "后端工程师",
    has_data: true,
    delivery: 4,
    on_time_rate: 100,
    on_time_numerator: 6,
    on_time_denominator: 6,
    first_pass_rate: 100,
    first_pass_numerator: 4,
    first_pass_denominator: 4,
    gap_count: 0,
    metrics: [
      portraitMetric("delivery", "工作产出", 4, "项", 4, null, 4),
      portraitMetric("efficiency", "工作效率", 100, "%", 6, 6, 6),
      portraitMetric("quality", "工作质量", 100, "%", 4, 4, 4),
      portraitMetric("collaboration", "协作贡献", 3, "次", 3, null, 3),
      portraitMetric("growth", "个人成长", null, "", 0, null, 10),
      portraitMetric("ai", "AI 应用", null, "%", 0, 0, 0),
    ],
  },
  {
    id: supportMemberId,
    name: "周进展",
    active: true,
    department: "研发部",
    job_title: "后端工程师",
    has_data: true,
    delivery: 2,
    on_time_rate: 60,
    on_time_numerator: 6,
    on_time_denominator: 10,
    first_pass_rate: 60,
    first_pass_numerator: 3,
    first_pass_denominator: 5,
    gap_count: 0,
    metrics: [
      portraitMetric("delivery", "工作产出", 2, "项", 2, null, 2),
      portraitMetric("efficiency", "工作效率", 60, "%", 6, 10, 10),
      portraitMetric("quality", "工作质量", 60, "%", 3, 5, 5),
      portraitMetric("collaboration", "协作贡献", 1, "次", 1, null, 1),
      portraitMetric("growth", "个人成长", null, "", 0, null, 15),
      portraitMetric("ai", "AI 应用", null, "%", 0, 0, 0),
    ],
  },
];

function managementInsight(
  member: (typeof members)[number],
  metric: ReturnType<typeof portraitMetric>,
  detail: string,
) {
  return {
    id: member.id,
    name: member.name,
    active: member.active,
    department: member.department,
    job_title: member.job_title,
    metric_key: metric.key,
    metric_label: metric.label,
    value: metric.value,
    unit: metric.unit,
    numerator: metric.numerator,
    denominator: metric.denominator,
    sample_count: metric.sample_count,
    change_pp: null,
    detail,
  };
}

function overview(jobSelected: boolean) {
  return {
    period,
    metrics: {
      member_count: 3,
      data_member_count: 3,
      delivery: 14,
      unassigned_delivery: 1,
      on_time_rate: 76.92,
      on_time_numerator: 20,
      on_time_denominator: 26,
      first_pass_rate: 76.92,
      first_pass_numerator: 10,
      first_pass_denominator: 13,
    },
    dimensions,
    job_targets: jobSelected ? { delivery: 10, efficiency: 90, quality: 95, collaboration: 4 } : {},
    min_samples: 5,
    management: {
      strengths: [
        managementInsight(members[1], members[1].metrics[1], "按时完成率 100%，达到 90% 的突出规则"),
      ],
      support: [
        managementInsight(
          members[2],
          members[2].metrics[1],
          "按时完成率 60%，低于 70%；请先核对任务期限与外部等待，再确定支持方式",
        ),
        managementInsight(
          members[2],
          members[2].metrics[2],
          "一次通过率 60%，低于 75%；建议结合首次退回记录定位支持点",
        ),
      ],
      data_attention: [
        managementInsight(members[0], members[0].metrics[2], "当前 4 个样本，达到 5 个后再判断表现"),
        managementInsight(members[1], members[1].metrics[2], "当前 4 个样本，达到 5 个后再判断表现"),
      ],
    },
    heatmap: [
      {
        date: "2026-11-20",
        membership_id: memberId,
        member_name: "陈画像",
        due_count: 3,
        on_time_count: 2,
        late_count: 1,
        waiting_count: 1,
      },
    ],
    members,
    projects,
    departments: ["研发部"],
    job_titles: ["后端工程师"],
    total: 3,
    page: 1,
    page_size: 30,
    total_pages: 1,
    limited: false,
    data_cutoff: "2026-11-28T15:59:00Z",
    sync_error: "",
  };
}

function personal() {
  return {
    member: {
      id: memberId,
      name: "陈画像",
      active: true,
      department: "研发部",
      job_title: "后端工程师",
    },
    projects,
    period,
    metrics: dimensions,
    trends,
    deliveries: [
      {
        fact_id: factId,
        title: "完成画像验收交付",
        completed_at: "2026-11-20T08:00:00Z",
        project_id: projectId,
        record_id: null,
        attribution_basis: "有效交付清单及对应记录计划负责人",
      },
    ],
    suggestions: [
      {
        id: "55555555-5555-4555-8555-555555555555",
        metric_key: "efficiency",
        kind: "rule",
        title: "提前检查到期任务",
        summary: "区分外部等待与可提前检查的事项。",
        evidence_ids: [factId],
        baseline_value: 80,
        suggested_target: 90,
        status: "active",
        created_at: "2026-11-28T15:00:00Z",
      },
    ],
    cases: [],
    goals: [],
    is_self: true,
    limited: false,
    rule_version: "v3",
    min_samples: 5,
    data_cutoff: "2026-11-28T15:59:00Z",
    sync_error: "",
    ai_enabled: false,
    ai_status: "disabled",
    job_targets: { delivery: 10, efficiency: 90, quality: 95, collaboration: 4 },
  };
}

const evidence = {
  member: personal().member,
  metric_key: "efficiency",
  formula: "截止时已完成数 ÷ 到期有效任务数",
  period,
  items: [
    {
      fact_id: factId,
      event_at: "2026-11-20T08:00:00Z",
      source_type: "task",
      source_id: "task-1",
      fact_type: "task_due",
      title: "核对画像样本",
      value: 0,
      included: true,
      reason: "计入指标；存在等待记录，不自动认定个人责任。",
      attribution_basis: "完成与到期较早时点的有效责任人和期限",
      project_id: projectId,
      repository_id: null,
      source_url: `/projects/${projectId}`,
      metadata: { waiting_external: true },
    },
  ],
  included_count: 1,
  excluded_count: 0,
  total: 1,
  page: 1,
  page_size: 30,
  total_pages: 1,
};

async function login(page: Page) {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill("lin");
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(
    page
      .getByRole("heading", { name: /早上好|中午好|下午好|晚上好|夜深了/ })
      .or(page.getByText("该账号关联多个租户")),
  ).toBeVisible();
  if (await page.getByText("该账号关联多个租户").isVisible()) {
    await page.getByRole("button", { name: /atlas/ }).click();
  }
  await expect(
    page.getByRole("heading", { name: /早上好|中午好|下午好|晚上好|夜深了/ }),
  ).toBeVisible();
}

async function mockEvidence(page: Page) {
  await page.route("**/api/v1/portraits/members/*/metrics/*/evidence**", async (route) => {
    await route.fulfill({ json: evidence });
  });
}

test("团队全景支持筛选、热力图证据、散点与岗位雷达，并适配窄屏", async ({ page }) => {
  await login(page);
  await page.route("**/api/v1/portraits/overview**", async (route) => {
    const url = new URL(route.request().url());
    await route.fulfill({ json: overview(url.searchParams.has("job_title")) });
  });
  await mockEvidence(page);
  await page.goto("/portraits");
  const heading = page.locator(".portrait-team-page .portrait-heading");
  await expect(heading.getByRole("heading", { name: "用户画像", exact: true })).toBeVisible();
  await expect(heading.getByRole("link", { name: "我的画像", exact: true })).toBeVisible();
  await expect(heading.getByRole("link", { name: "画像设置", exact: true })).toBeVisible();
  const filterbar = page.locator(".portrait-filterbar");
  await expect(filterbar.getByRole("button", { name: "近 7 天", exact: true })).toBeVisible();
  await expect(filterbar.getByText("更多筛选", { exact: true })).toBeVisible();
  await expect(page.locator(".portrait-summary-grid > article")).toHaveCount(5);
  const supportCard = page.locator(".portrait-summary-grid article").filter({ hasText: "需要支持" });
  await expect(supportCard.locator("strong")).toHaveText("1人");
  await expect(supportCard.getByRole("link")).toHaveAttribute("href", "#portrait-support");
  await expect(page.locator(".dimension-growth")).toContainText("按时率 +5 个百分点");
  await expect(page.locator(".dimension-growth")).not.toContainText("一次通过率");
  await expect(page.getByRole("img", { name: /团队数据覆盖率 100%/ })).toBeVisible();
  const strengths = page.getByRole("region", { name: "表现突出" });
  const support = page.getByRole("region", { name: "需要支持" });
  const dataAttention = page.getByRole("region", { name: "数据与样本提醒" });
  await expect(strengths).toContainText("林协同");
  await expect(strengths).toContainText("100%");
  await expect(support).toContainText("周进展");
  await expect(support).toContainText("60%");
  await expect(support).not.toContainText("陈画像");
  await expect(dataAttention).toContainText("陈画像");
  await expect(dataAttention).toContainText("当前 4 个样本，达到 5 个后再判断表现");

  const memberViews = page.locator(".portrait-member-view-filter");
  await memberViews.getByRole("button", { name: /需要支持/ }).click();
  await expect(page.locator(".portrait-members-table tbody tr")).toHaveCount(1);
  await expect(page.locator(".portrait-members-table")).toContainText("周进展");
  await expect(page.locator(".portrait-members-table")).toContainText("效率待支持");
  await memberViews.getByRole("button", { name: /有突出表现/ }).click();
  await expect(page.locator(".portrait-members-table tbody tr")).toHaveCount(1);
  await expect(page.locator(".portrait-members-table")).toContainText("林协同");
  await expect(page.locator(".portrait-members-table")).toContainText("效率突出");
  await memberViews.getByRole("button", { name: /数据待补齐/ }).click();
  await expect(page.locator(".portrait-members-table tbody tr")).toHaveCount(2);
  await memberViews.getByRole("button", { name: /全部/ }).click();
  await expect(page.locator(".portrait-members-table tbody tr")).toHaveCount(3);

  await strengths.getByRole("button", { name: "查看证据" }).click();
  const focusEvidence = page.getByRole("dialog", { name: /林协同 · 工作效率 · 计算证据/ });
  await expect(focusEvidence.getByText("核对画像样本")).toBeVisible();
  await focusEvidence.getByRole("button", { name: "关闭", exact: true }).last().click();
  await expect(page.getByRole("img", { name: "成员效率与质量散点图" })).toBeVisible();
  await expect(page.getByRole("img", { name: "团队岗位目标达成度雷达图" })).toHaveCount(0);

  await page.getByLabel("搜索画像成员").fill("林协同");
  await expect(page.locator(".portrait-members-table tbody tr")).toHaveCount(1);
  await expect(page.locator(".portrait-members-table")).toContainText("林协同");
  await page.getByLabel("搜索画像成员").fill("不存在的成员");
  await expect(page.getByText("没有符合当前条件的成员，可清除搜索或调整筛选。")).toBeVisible();
  await page.getByLabel("搜索画像成员").fill("");
  await page.getByLabel("成员画像排序").selectOption("delivery");
  await expect(page.locator(".portrait-members-table tbody tr").first()).toContainText("陈画像");

  await filterbar.getByText("更多筛选", { exact: true }).click();
  await page.getByLabel("筛选画像岗位").selectOption("后端工程师");
  await expect(page).toHaveURL(/job_title=/);
  await expect(page.getByRole("img", { name: "团队岗位目标达成度雷达图" })).toBeVisible();
  await page.getByLabel("筛选画像成员").selectOption(otherMemberId);
  await expect(page.locator(".portrait-members-table tbody tr")).toHaveCount(1);
  await expect(page.locator(".portrait-members-table")).toContainText("林协同");
  await page.getByLabel("筛选画像成员").selectOption("");

  await page.getByRole("button", { name: /陈画像 2026-11-20 到期 3 项/ }).click();
  const evidenceDialog = page.getByRole("dialog", { name: /到期任务 · 计算证据/ });
  await expect(evidenceDialog.getByText("截止时已完成数 ÷ 到期有效任务数")).toBeVisible();
  await expect(evidenceDialog.getByText("核对画像样本")).toBeVisible();
  await expect(evidenceDialog.getByText("已计入", { exact: true })).toBeVisible();
  await evidenceDialog.getByRole("button", { name: /未计入/ }).click();
  await expect(evidenceDialog.getByText("本页没有符合当前筛选的证据。")).toBeVisible();
  await evidenceDialog.getByRole("button", { name: /已计入/ }).click();
  await expect(evidenceDialog.getByText("核对画像样本")).toBeVisible();
  await evidenceDialog.getByRole("button", { name: "关闭", exact: true }).last().click();

  await page.getByText("查看散点图等价数据", { exact: true }).click();
  await expect(page.locator(".portrait-equivalent").first().getByRole("table")).toBeVisible();
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.locator(".portrait-summary-grid > article").first()).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
});

test("每日到期任务热力图支持大量成员滚动、搜索和任务筛选", async ({ page }) => {
  await login(page);
  await page.route("**/api/v1/portraits/overview**", async (route) => {
    const data = overview(false);
    data.members = Array.from({ length: 30 }, (_, index) =>
      index === 0
        ? { ...members[0] }
        : {
            ...members[0],
            id: `bulk-member-${index}`,
            name: `批量成员 ${String(index + 1).padStart(2, "0")}`,
            has_data: false,
            delivery: 0,
          },
    );
    data.total = 30;
    data.total_pages = 1;
    data.metrics.member_count = 30;
    data.metrics.data_member_count = 1;
    await route.fulfill({ json: data });
  });
  await page.goto("/portraits");
  const scroller = page.locator(".portrait-heatmap-scroll");
  await scroller.waitFor();
  await expect(page.locator(".heatmap-row")).toHaveCount(30);
  const size = await scroller.evaluate((element) => ({
    clientHeight: element.clientHeight,
    scrollHeight: element.scrollHeight,
    overflowY: getComputedStyle(element).overflowY,
  }));
  expect(size.scrollHeight).toBeGreaterThan(size.clientHeight);
  expect(size.overflowY).toBe("auto");
  expect(await page.locator(".heatmap-row").first().evaluate((element) => element.getBoundingClientRect().height)).toBeLessThanOrEqual(60);
  await scroller.evaluate((element) => { element.scrollTop = 240; });
  expect(await scroller.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
  expect(await page.locator(".heatmap-header").evaluate((element) => getComputedStyle(element).position)).toBe("sticky");

  await page.getByLabel("搜索热力图成员").fill("批量成员 29");
  await expect(page.locator(".heatmap-row")).toHaveCount(1);
  await expect(page.locator(".heatmap-member")).toContainText("批量成员 29");
  await page.getByLabel("搜索热力图成员").fill("");
  await page.getByLabel("仅看有到期任务").check();
  await expect(page.locator(".heatmap-row")).toHaveCount(1);
  await expect(page.locator(".heatmap-member")).toContainText("陈画像");

  await page.setViewportSize({ width: 390, height: 844 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
});

test("管理重点在没有触发规则时展示清晰空状态", async ({ page }) => {
  await login(page);
  await page.route("**/api/v1/portraits/overview**", async (route) => {
    const data = overview(false);
    data.management = { strengths: [], support: [], data_attention: [] };
    await route.fulfill({ json: data });
  });
  await page.goto("/portraits");
  await expect(page.getByText("当前没有触发突出规则的维度；未触发不等于表现不佳。")).toBeVisible();
  await expect(page.getByText("当前没有触发待支持规则的维度，可继续结合交付背景观察。")).toBeVisible();
  await expect(page.getByText("当前没有数据缺口、核实中或样本不足提醒。")).toBeVisible();
  await page.getByText("查看判断规则与使用边界", { exact: true }).click();
  await expect(
    page.getByText(
      "质量判断至少需要 5 个有效样本；核实中、数据缺口、样本不足只进入提醒，不作表现结论。",
    ),
  ).toBeVisible();
  await page
    .locator(".portrait-member-view-filter")
    .getByRole("button", { name: /需要支持/ })
    .click();
  await expect(page.getByText("没有符合当前条件的成员，可清除搜索或调整筛选。")).toBeVisible();
});

test("个人画像可核验证据、申请核实、创建改进项并查看完整趋势", async ({ page }) => {
  await login(page);
  await page.route("**/api/v1/portraits/me**", async (route) => {
    const data = personal();
    data.projects.push(
      { id: "55555555-5555-4555-8555-000000000001", name: "画像扩展项目一", template_name: "软件研发" },
      { id: "55555555-5555-4555-8555-000000000002", name: "画像扩展项目二", template_name: "软件研发" },
      { id: "55555555-5555-4555-8555-000000000003", name: "画像扩展项目三", template_name: "软件研发" },
      { id: "55555555-5555-4555-8555-000000000004", name: "画像扩展项目四", template_name: "软件研发" },
    );
    await route.fulfill({ json: data });
  });
  await mockEvidence(page);
  let caseBody: Record<string, unknown> = {};
  await page.route("**/api/v1/portraits/cases", async (route) => {
    caseBody = route.request().postDataJSON() as Record<string, unknown>;
    await route.fulfill({
      json: { request_id: factId, id: "66666666-6666-4666-8666-666666666666" },
    });
  });
  let goalBody: Record<string, unknown> = {};
  await page.route("**/api/v1/portraits/goals", async (route) => {
    goalBody = route.request().postDataJSON() as Record<string, unknown>;
    await route.fulfill({
      json: { request_id: factId, id: "77777777-7777-4777-8777-777777777777" },
    });
  });

  await page.goto("/portraits/me");
  await expect(page.locator(".portrait-heading h1, .portrait-heading p")).toHaveCount(0);
  await expect(page.locator(".portrait-profile-card")).toBeVisible();
  await expect(page.locator(".portrait-metric")).toHaveCount(6);
  await expect(page.getByRole("img", { name: "陈画像岗位目标达成度雷达图" })).toBeVisible();
  await expect(page.getByText("同岗匿名中位数 70% · 10 名有效成员").first()).toBeVisible();
  await expect(page.locator(".portrait-equivalent").last().getByRole("table")).toBeVisible();
  await expect(page.locator(".portrait-equivalent").last().locator("tbody tr")).toHaveCount(6);
  const profile = page.getByRole("region", { name: "成员信息" });
  await expect(profile.getByText("画像扩展项目四", { exact: true })).toBeHidden();
  await page.getByText("查看全部 5 个项目", { exact: true }).click();
  await expect(profile.getByText("画像扩展项目四", { exact: true })).toBeVisible();
  await page.getByText("查看全部 5 个项目", { exact: true }).click();

  await page.locator(".portrait-metric").filter({ hasText: "工作效率" }).click();
  const evidenceDialog = page.getByRole("dialog", { name: /工作效率 · 计算证据/ });
  await evidenceDialog.getByRole("button", { name: "针对此条申请核实" }).click();
  const caseDialog = page.getByRole("dialog", { name: "申请画像核实" });
  await caseDialog.getByLabel("核实说明").fill("请核对该任务等待客户确认的归属口径");
  await caseDialog.getByRole("button", { name: "提交核实" }).click();
  await expect(caseDialog).toBeHidden();
  expect(caseBody).toMatchObject({
    metric_key: "efficiency",
    fact_id: factId,
    period_from: "2026-11-01",
    period_to: "2026-11-28",
  });

  await page.getByRole("button", { name: "新建改进项" }).click();
  const goalDialog = page.getByRole("dialog", { name: "新建改进项" });
  await goalDialog.getByLabel("改进项标题").fill("提高同类任务按时率");
  await goalDialog.getByLabel("具体行动").fill("每天检查未来三天到期任务并记录外部等待");
  await goalDialog.getByLabel("目标值").fill("90");
  await goalDialog.getByLabel("复盘日期").fill("2026-12-28");
  await goalDialog.getByRole("button", { name: "创建改进项" }).click();
  await expect(goalDialog).toBeHidden();
  expect(goalBody).toMatchObject({
    metric_key: "efficiency",
    title: "提高同类任务按时率",
    target_value: 90,
    review_date: "2026-12-28",
  });

  await page.setViewportSize({ width: 390, height: 844 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
});

test("画像设置按规则、授权与组织属性分组并可切换", async ({ page }) => {
  await login(page);
  await page.goto("/portraits/settings");
  await expect(page.getByRole("heading", { name: "规则与功能开关" })).toBeVisible();
  await page.getByRole("button", { name: /查看授权/ }).click();
  await expect(page.getByRole("heading", { name: "团队查看授权" })).toBeVisible();
  await expect(page.getByRole("heading", { name: "规则与功能开关" })).toHaveCount(0);
  await page.getByRole("button", { name: /组织属性/ }).click();
  await expect(page.getByRole("heading", { name: "部门、岗位与汇报关系" })).toBeVisible();
  await page.getByRole("button", { name: /指标与规则/ }).click();
  await expect(page.getByLabel("版本化规则定义")).toBeVisible();
  await page.setViewportSize({ width: 390, height: 844 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
});

test("画像提醒进入统一收件箱并可标记已读", async ({ page }) => {
  await login(page);
  let read = false;
  const notification = () => ({
    unread_count: read ? 0 : 1,
    notifications: [
      {
        id: "88888888-8888-4888-8888-888888888888",
        kind: "goal_due",
        title: "改进项已到复盘日",
        body: "提高同类任务按时率：每天检查未来三天到期任务",
        payload: { goal_id: "77777777-7777-4777-8777-777777777777" },
        read_at: read ? "2026-12-20T09:00:00Z" : null,
        created_at: "2026-12-20T08:00:00Z",
      },
    ],
  });
  await page.route("**/api/v1/portraits/notifications", async (route) => {
    await route.fulfill({ json: notification() });
  });
  await page.route("**/api/v1/portraits/notifications/*/read", async (route) => {
    read = true;
    await route.fulfill({ json: { request_id: factId } });
  });
  await page.goto("/inbox");
  await page.getByRole("tab", { name: /画像提醒/ }).click();
  await expect(page.getByRole("heading", { name: "改进项已到复盘日" })).toBeVisible();
  await expect(page.getByText("提高同类任务按时率：每天检查未来三天到期任务").last()).toBeVisible();
  await page.getByRole("button", { name: "标记已读" }).click();
  await expect(page.getByRole("button", { name: "标记已读" })).toHaveCount(0);
  await expect(page.getByRole("link", { name: "查看我的画像" })).toHaveAttribute(
    "href",
    "/portraits/me",
  );
});
