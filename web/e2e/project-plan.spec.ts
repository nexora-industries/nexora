import { expect, type Page, test } from "@playwright/test";

test.describe.configure({ timeout: 120_000 });

async function login(page: Page, tenant = "atlas", user = "lin") {
  await page.goto("/");
  await page.getByPlaceholder("请输入账号").fill(user);
  await page.getByPlaceholder("请输入密码").fill("Nexora-demo-42");
  await page.getByRole("button", { name: "登录", exact: true }).click();
  await expect(
    page.getByRole("heading", { name: /你好/ }).or(page.getByText("该账号关联多个租户")),
  ).toBeVisible();
  if (await page.getByText("该账号关联多个租户").isVisible()) {
    await page.getByRole("button", { name: new RegExp(tenant) }).click();
  }
  await expect(page.getByRole("heading", { name: /你好/ })).toBeVisible();
}

async function createProject(page: Page, name: string, template = "软件研发（v1）") {
  await page.goto("/projects");
  await page.getByRole("button", { name: "新建项目" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("项目名称").fill(name);
  await dialog.getByLabel("绑定模板").selectOption({ label: template });
  await dialog.getByRole("button", { name: "创建" }).click();
  await expect(page).toHaveURL(/\/projects\/[^/]+\/views\//);
  return page.url().split("/projects/")[1].split("/")[0];
}

async function apiJson<T = Record<string, unknown>>(
  page: Page,
  method: "get" | "post" | "patch",
  path: string,
  data?: unknown,
  headers?: Record<string, string>,
): Promise<T> {
  const options = { data, headers };
  const response =
    method === "get"
      ? await page.request.get(`/api/v1/${path}`)
      : method === "post"
        ? await page.request.post(`/api/v1/${path}`, options)
        : await page.request.patch(`/api/v1/${path}`, options);
  if (!response.ok()) {
    throw new Error(`${method.toUpperCase()} ${path} → ${response.status()}: ${await response.text()}`);
  }
  return (await response.json()) as T;
}

async function createRecord(
  page: Page,
  projectId: string,
  view: string,
  title: string,
  data: Record<string, unknown> = {},
) {
  const created = await apiJson<{ record_id: string; revision: number }>(
    page,
    "post",
    `projects/${projectId}/views/${view}/records`,
    { title, data },
  );
  return created;
}

function requiredData(batchId: string, version = 1) {
  return {
    batch_ref: batchId,
    source: "合同",
    effort_days: 3,
    cost: 12000,
    confirmed: true,
    confirmation: "双方确认单",
    req_version: version,
  };
}

async function planItemRow(page: Page, type: string, text: string) {
  return page.locator(`[data-plan-row][data-item-type="${type}"]`).filter({ hasText: text }).first();
}

async function createStage(page: Page, title: string, start: string, end: string, batch?: string) {
  await page.getByRole("button", { name: "新建阶段", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("标题").fill(title);
  await dialog.getByLabel("计划开始").fill(start);
  await dialog.getByLabel("计划结束").fill(end);
  await dialog.getByLabel("负责人").selectOption({ label: "林序 · 所有者" });
  if (batch) await dialog.getByLabel("批次").selectOption({ label: batch });
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(await planItemRow(page, "stage", title)).toBeVisible();
}

async function scheduleRecord(
  page: Page,
  recordTitle: string,
  start: string,
  expectedNodes: { draft: string; approve: string },
) {
  const recordRow = await planItemRow(page, "record", recordTitle);
  await expect(recordRow).toBeVisible();
  await recordRow.getByRole("button", { name: "排期", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "排期" })).toBeVisible();
  await dialog.getByLabel("起始日").fill(start);
  await dialog.getByRole("button", { name: "预览", exact: true }).click();
  await expect(dialog.locator(".plan-preview-table tbody tr")).toHaveCount(2);
  await dialog.getByLabel("编写需求 负责人").selectOption({ label: "林序 · 所有者" });
  await dialog.getByLabel("需求评审 负责人").selectOption({ label: "林序 · 所有者" });
  await expect(dialog.getByLabel("编写需求 计划开始")).toHaveValue(expectedNodes.draft);
  await expect(dialog.getByLabel("需求评审 计划开始")).toHaveValue(expectedNodes.approve);
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(dialog).toBeHidden({ timeout: 15000 });
  await expect(page.getByText(`已保存「${recordTitle}」的排期（不会发起流程）`)).toBeVisible();
}

test("项目计划：阶段纳入、独立排期、延期定位、基线与历史版本", async ({ page }) => {
  const suffix = Date.now();
  await login(page);
  const projectId = await createProject(page, `项目计划验收${suffix}`);
  const batch = await createRecord(page, projectId, "batches", "首批交付", { batch_version: "B1" });
  await createRecord(
    page,
    projectId,
    "requirements",
    "需求 A · 月报汇总",
    requiredData(batch.record_id),
  );
  const b = await createRecord(
    page,
    projectId,
    "requirements",
    "需求 B · 按部门导出",
    requiredData(batch.record_id),
  );

  await page.goto(`/projects/${projectId}/plan`);
  await expect(page.getByRole("heading", { name: "项目计划", exact: true })).toBeVisible();
  await expect(page.getByText("还没有计划项。先新建阶段或里程碑，为项目建立总计划。")).toBeVisible();

  // Build the two batch stages and a voucher-backed business milestone through the UI.
  await createStage(page, "首批 · 需求与研发", "2027-03-08", "2027-04-15", "首批交付");
  await createStage(page, "首批 · 上线与试运行", "2027-04-16", "2027-04-20");
  await page.getByRole("button", { name: "新建里程碑", exact: true }).click();
  const milestoneDialog = page.getByRole("dialog");
  await milestoneDialog.getByLabel("标题").fill("合同签约");
  await milestoneDialog.getByLabel("计划开始").fill("2027-03-01");
  await milestoneDialog.getByLabel("计划结束").fill("2027-03-05");
  await milestoneDialog.getByLabel("负责人").selectOption({ label: "林序 · 所有者" });
  await milestoneDialog.getByLabel("凭证引用").fill("双方签署凭证");
  await milestoneDialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(milestoneDialog).toBeHidden();
  await expect(await planItemRow(page, "milestone", "合同签约")).toBeVisible();

  // Batch include two requirements into the first stage with the review range.
  const stageRow = await planItemRow(page, "stage", "首批 · 需求与研发");
  await stageRow.getByRole("button", { name: "纳入记录", exact: true }).click();
  const includeDialog = page.getByRole("dialog");
  await expect(includeDialog.getByRole("heading", { name: "纳入记录" })).toBeVisible();
  await includeDialog.getByLabel("需求 A · 月报汇总").check();
  await includeDialog.getByLabel("需求 B · 按部门导出").check();
  await expect(includeDialog.getByLabel("完成范围")).toHaveValue("requirement_review");
  await includeDialog.getByLabel("负责人").selectOption({ label: "林序 · 所有者" });
  await includeDialog.getByLabel("纳入凭证").fill("需求范围确认");
  await includeDialog.getByRole("button", { name: "纳入记录", exact: true }).click();
  await expect(includeDialog).toBeHidden();
  await expect(stageRow).toContainText("0/2");

  // Record A: 2 working days draft + 1 day review.
  await scheduleRecord(page, "需求 A · 月报汇总", "2027-03-08", {
    draft: "2027-03-08",
    approve: "2027-03-10",
  });
  // Record B: same template nodes, independent dates and owner.
  await scheduleRecord(page, "需求 B · 按部门导出", "2027-03-10", {
    draft: "2027-03-10",
    approve: "2027-03-12",
  });

  // Move B's review to 19 April via the plan changes API; A must stay untouched.
  const before = await apiJson<{
    revision: number;
    items: {
      id: string;
      item_type: string;
      record_id?: string;
      node_key?: string;
      planned_start?: string;
    }[];
  }>(page, "get", `projects/${projectId}/plan?flat=true`);
  const nodeB = before.items.find(
    (item) => item.record_id === b.record_id && item.node_key === "requirement_approve",
  );
  expect(nodeB).toBeTruthy();
  await apiJson(
    page,
    "post",
    `projects/${projectId}/plan/changes`,
    {
      revision: before.revision,
      reason: "客户确认验证改期",
      changes: [
        {
          op: "upsert_item",
          item: { id: nodeB?.id, planned_start: "2027-04-19", planned_end: "2027-04-19", locked: true },
        },
      ],
    },
    { "Idempotency-Key": `move-b-${suffix}` },
  );

  await page.reload();
  await expect(page.getByRole("heading", { name: "项目计划", exact: true })).toBeVisible();
  const risk = page.locator('.plan-risk[data-risk-kind="beyond_stage"]').first();
  await expect(risk).toContainText("超出研发阶段 4 个自然日，影响 4 月 16 日部署");
  await expect(risk).toContainText("需求 B · 按部门导出");
  await risk.locator(".plan-risk-main").click();
  await expect(
    page.locator("[data-plan-row].is-highlight").filter({ hasText: "需求 B · 按部门导出" }),
  ).toBeVisible();
  await expect(await planItemRow(page, "stage", "首批 · 需求与研发")).toContainText("有风险");

  // Clicking the risk's record action opens the delivery record sheet directly.
  await risk.locator(".plan-risk-open").click();
  await expect(page).toHaveURL(
    new RegExp(`/projects/${projectId}/views/requirements\\?record=${b.record_id}`),
  );
  const sheet = page.locator(".sheet");
  await expect(sheet).toBeVisible();
  await expect(sheet.getByRole("heading", { name: "需求 B · 按部门导出" })).toBeVisible();
  await expect(sheet.getByText("计划", { exact: true }).first()).toBeVisible();
  await expect(sheet.getByText("需求评审").first()).toBeVisible();

  // Confirm a baseline from the plan page.
  await page.goto(`/projects/${projectId}/plan`);
  await page.getByRole("button", { name: "确认基线", exact: true }).click();
  const baselineDialog = page.getByRole("dialog");
  await expect(baselineDialog.getByRole("heading", { name: "确认基线" })).toBeVisible();
  await expect(baselineDialog.getByText("检查通过，未发现阻塞项。确认后将生成基线")).toBeVisible();
  await baselineDialog.getByLabel("基线说明").fill("首批计划确认");
  await baselineDialog.getByRole("button", { name: "确认基线", exact: true }).click();
  await expect(baselineDialog).toBeHidden({ timeout: 15000 });
  await expect(page.getByTestId("plan-baseline")).toContainText("基线 v");
  await expect(page.getByText(/已确认基线 v\d+/)).toBeVisible();

  // History dialog lists reasons and compares a selected version with current plan.
  await page.getByRole("button", { name: "历史版本", exact: true }).click();
  const history = page.getByRole("dialog");
  await expect(history.getByRole("heading", { name: "历史版本" })).toBeVisible();
  await expect(history.getByText("首批计划确认").first()).toBeVisible();
  await expect(history.getByText(/与当前计划对比/)).toBeVisible();
  await expect(history.getByText(/客户确认验证改期/).first()).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(history).toBeHidden();

  // Another project never shows this plan; a template without plan configuration
  // still opens the plan page with an empty draft (historical compatibility).
  const templates = await apiJson<{ id: string; name: string }[]>(page, "get", "templates");
  const activity = templates.find((template) => template.name === "活动筹备");
  expect(activity).toBeTruthy();
  const other = await apiJson<{ project_id: string }>(page, "post", "projects", {
    name: `历史兼容项目${suffix}`,
    template_id: activity?.id,
  });
  await page.goto(`/projects/${other.project_id}/plan`);
  await expect(page.getByRole("heading", { name: "项目计划", exact: true })).toBeVisible();
  await expect(page.getByText("还没有计划项。先新建阶段或里程碑，为项目建立总计划。")).toBeVisible();
  await expect(page.getByText("首批 · 需求与研发")).toHaveCount(0);

  // Archiving makes the plan read-only.
  await apiJson(page, "patch", `projects/${projectId}`, { archived: true });
  await page.goto(`/projects/${projectId}/plan`);
  await expect(page.getByText("项目已归档，项目计划只读")).toBeVisible();
  await expect(page.getByRole("button", { name: "新建阶段", exact: true })).toHaveCount(0);
  await expect(await planItemRow(page, "stage", "首批 · 需求与研发")).toBeVisible();
});

test("记录详情计划：制定、预览、保存、刷新与项目计划入口", async ({ page }) => {
  const suffix = Date.now();
  await login(page);
  const templates = await apiJson<{ id: string; name: string }[]>(page, "get", "templates");
  const software = templates.find((template) => template.name === "软件研发");
  expect(software).toBeTruthy();
  const project = await apiJson<{ project_id: string }>(page, "post", "projects", {
    name: `记录计划验收${suffix}`,
    template_id: software?.id,
  });
  const projectId = project.project_id;
  const batch = await createRecord(page, projectId, "batches", "记录计划批次", { batch_version: "B1" });
  const record = await createRecord(
    page,
    projectId,
    "requirements",
    "记录计划验收需求",
    requiredData(batch.record_id, 1),
  );

  await page.goto(`/projects/${projectId}/views/requirements?record=${record.record_id}`);
  await expect(page.getByRole("heading", { name: "记录计划验收需求" })).toBeVisible();
  const sheet = page.locator(".sheet");
  await expect(sheet).toBeVisible();
  await expect(sheet.getByRole("button", { name: "制定计划", exact: true })).toBeVisible();
  await sheet.getByRole("button", { name: "制定计划", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "制定计划" })).toBeVisible();
  await dialog.getByLabel("起始日期").fill("2027-03-08");
  await dialog.getByRole("button", { name: "预览排期", exact: true }).click();
  await expect(dialog.locator(".record-plan-preview-table tbody tr")).toHaveCount(2);
  await dialog.getByLabel("编写需求 负责人").selectOption({ label: "林序 · lin" });
  await dialog.getByLabel("需求评审 负责人").selectOption({ label: "林序 · lin" });
  await dialog.getByRole("button", { name: "保存排期", exact: true }).click();
  await expect(dialog).toBeHidden({ timeout: 15000 });
  await expect(sheet.getByText("排期已保存；保存排期不会发起流程。")).toBeVisible();
  await expect(sheet.getByText("编写需求").first()).toBeVisible();
  await expect(sheet.getByText("需求评审").first()).toBeVisible();
  await expect(sheet.getByText("2027-03-08").first()).toBeVisible();

  // Refresh: the ?record= deep link reopens the same plan from persisted data.
  await page.reload();
  await expect(page.getByRole("heading", { name: "记录计划验收需求" })).toBeVisible();
  await expect(page.locator(".sheet").getByText("编写需求").first()).toBeVisible();
  await expect(page.locator(".sheet").getByText("2027-03-10").first()).toBeVisible();

  const plan = await apiJson<{
    revision: number;
    items: { id: string; item_type: string; record_id?: string; node_key?: string }[];
  }>(page, "get", `projects/${projectId}/plan?flat=true&record=${record.record_id}`);
  expect(plan.items.filter((item) => item.item_type === "record")).toHaveLength(1);
  expect(plan.items.filter((item) => item.item_type === "node")).toHaveLength(2);
  expect(plan.items.every((item) => item.record_id === record.record_id)).toBeTruthy();

  await page.locator(".sheet").getByRole("link", { name: "在项目计划中查看" }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/${projectId}/plan$`));
  await expect(page.getByRole("heading", { name: "项目计划", exact: true })).toBeVisible();
  await expect(
    page.locator('[data-plan-row][data-item-type="record"]').filter({ hasText: "记录计划验收需求" }),
  ).toBeVisible();
});

test("自动排期规则与按批次复制阶段", async ({ page }) => {
  const suffix = Date.now();
  await login(page);
  const projectId = await createProject(page, `自动排期与批次${suffix}`);
  const firstBatch = await createRecord(page, projectId, "batches", "第一批交付", {
    batch_version: "B1",
  });
  await createRecord(page, projectId, "batches", "第二批交付", { batch_version: "B2" });

  await page.goto(`/projects/${projectId}/plan`);
  await expect(page.getByRole("heading", { name: "项目计划", exact: true })).toBeVisible();
  await page.getByRole("button", { name: "自动排期", exact: true }).click();
  const autoDialog = page.getByRole("dialog");
  await expect(autoDialog.getByRole("heading", { name: "自动排期" })).toBeVisible();
  await autoDialog.getByRole("button", { name: "添加规则", exact: true }).click();
  await autoDialog.getByLabel("记录视图").selectOption({ label: "需求" });
  await expect(autoDialog.getByLabel("运行范围")).toHaveValue(/requirement_/);
  await expect(autoDialog.getByLabel("起算规则")).toHaveValue("next_working_day");
  await autoDialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(autoDialog).toBeHidden({ timeout: 15000 });
  await expect(page.getByText("已保存自动排期规则（1 条）")).toBeVisible();

  // A new requirement now receives a scheduled draft without starting a flow.
  const created = await createRecord(
    page,
    projectId,
    "requirements",
    "自动排期需求",
    requiredData(firstBatch.record_id),
  );
  const autoPlan = await apiJson<{
    revision: number;
    items: {
      id: string;
      item_type: string;
      title: string;
      record_id?: string;
      planned_start?: string;
      planned_end?: string;
    }[];
  }>(page, "get", `projects/${projectId}/plan?flat=true&record=${created.record_id}`);
  expect(autoPlan.items.filter((item) => item.item_type === "record")).toHaveLength(1);
  const autoNodes = autoPlan.items.filter((item) => item.item_type === "node");
  expect(autoNodes).toHaveLength(2);
  expect(autoNodes.every((node) => Boolean(node.planned_start && node.planned_end))).toBeTruthy();
  expect(autoPlan.items.find((item) => item.item_type === "record")?.title).toBe("自动排期需求");

  await page.reload();
  await expect(page.getByRole("heading", { name: "项目计划", exact: true })).toBeVisible();
  const autoRow = page
    .locator('[data-plan-row][data-item-type="record"]')
    .filter({ hasText: "自动排期需求" });
  await expect(autoRow).toBeVisible();
  await expect(autoRow).toContainText("已排期");

  // Copy a stage into the second batch: no scopes or records are copied, and
  // the original batch keeps its own scope list and progress.
  await createStage(page, "首批 · 研发", "2027-03-08", "2027-04-15", "第一批交付");
  const sourceStage = await planItemRow(page, "stage", "首批 · 研发");
  await sourceStage.getByRole("button", { name: "复制阶段", exact: true }).click();
  const copyDialog = page.getByRole("dialog");
  await expect(copyDialog.getByRole("heading", { name: "复制阶段" })).toBeVisible();
  await copyDialog.getByLabel("新阶段标题").fill("第二批 · 研发");
  await copyDialog.getByLabel("目标批次").selectOption({ label: "第二批交付" });
  await copyDialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(copyDialog).toBeHidden({ timeout: 15000 });
  await expect(await planItemRow(page, "stage", "第二批 · 研发")).toBeVisible();
  await expect(await planItemRow(page, "stage", "首批 · 研发")).toBeVisible();

  const afterCopy = await apiJson<{
    revision: number;
    items: {
      id: string;
      item_type: string;
      title: string;
      batch_ref?: string;
      scopes?: unknown[];
      progress?: { text: string };
    }[];
  }>(page, "get", `projects/${projectId}/plan?flat=true`);
  const original = afterCopy.items.find(
    (item) => item.item_type === "stage" && item.title === "首批 · 研发",
  );
  const copied = afterCopy.items.find(
    (item) => item.item_type === "stage" && item.title === "第二批 · 研发",
  );
  expect(original).toBeTruthy();
  expect(copied).toBeTruthy();
  expect(copied?.batch_ref).toBeTruthy();
  expect(copied?.batch_ref).not.toBe(original?.batch_ref);
  expect(copied?.scopes ?? []).toHaveLength(0);
  expect(copied?.progress?.text).toBe("未纳入记录");
});

test("模板流程设计：节点默认工期与计划责任角色保存并回读", async ({ page }) => {
  const suffix = Date.now();
  await login(page);
  const templates = await apiJson<{ id: string; name: string }[]>(page, "get", "templates");
  const source = templates.find((template) => template.name === "软件研发");
  expect(source).toBeTruthy();
  const detail = await apiJson<{ draft: { flows: { nodes: Record<string, unknown>[] }[] } }>(
    page,
    "get",
    `templates/${source?.id}`,
  );
  const name = `计划默认值模板${suffix}`;
  await apiJson(page, "post", "templates/import", {
    name,
    description: "节点计划默认值往返校验",
    draft: detail.draft,
  });
  const imported = (await apiJson<{ id: string; name: string }[]>(page, "get", "templates")).find(
    (template) => template.name === name,
  );
  expect(imported).toBeTruthy();

  await page.goto(`/templates/${imported?.id}/edit/flow`);
  const node = page.locator(".react-flow__node").filter({ hasText: "编写需求" }).first();
  await expect(node).toBeVisible();
  await node.click();
  await expect(page.getByText("节点属性")).toBeVisible();
  const days = page.getByLabel("默认工期（工作日）");
  await days.fill("4");
  await page.getByLabel("计划责任角色").selectOption("editor");
  await expect(days).toHaveValue("4");
  await page.getByRole("button", { name: "保存", exact: true }).click();
  await expect
    .poll(async () => {
      const saved = await (await page.request.get(`/api/v1/templates/${imported?.id}`)).json();
      const savedNode = saved.draft?.flows?.[0]?.nodes?.find(
        (item: { key?: string }) => item.key === "requirement_draft",
      );
      return `${savedNode?.plan_days}:${savedNode?.plan_role}`;
    })
    .toBe("4:editor");

  // Round-trip after reload: the designer shows the persisted defaults and a
  // newly added node starts without planning defaults.
  await page.reload();
  await page.locator(".react-flow__node").filter({ hasText: "编写需求" }).first().click();
  await expect(page.getByLabel("默认工期（工作日）")).toHaveValue("4");
  await expect(page.getByLabel("计划责任角色")).toHaveValue("editor");
  await page.getByRole("button", { name: "新增节点" }).click();
  await expect(page.getByLabel("默认工期（工作日）")).toHaveValue("");
  await expect(page.getByLabel("计划责任角色")).toHaveValue("");
});

test("交付范围调整：结转与移出保留审计且不串批次", async ({ page }) => {
  const suffix = Date.now();
  await login(page);
  const projectId = await createProject(page, `范围调整验收${suffix}`);
  const batch1 = await createRecord(page, projectId, "batches", "首批交付", { batch_version: "B1" });
  await createRecord(page, projectId, "batches", "第二批交付", { batch_version: "B2" });
  const a = await createRecord(
    page,
    projectId,
    "requirements",
    "结转 A · 范围保留",
    requiredData(batch1.record_id),
  );
  const b = await createRecord(
    page,
    projectId,
    "requirements",
    "结转 B · 跨批移动",
    requiredData(batch1.record_id),
  );

  await page.goto(`/projects/${projectId}/plan`);
  await createStage(page, "首批 · 研发", "2027-03-08", "2027-04-15", "首批交付");
  await createStage(page, "第二批 · 研发", "2027-05-03", "2027-06-15", "第二批交付");

  const stageOne = await planItemRow(page, "stage", "首批 · 研发");
  await stageOne.getByRole("button", { name: "纳入记录", exact: true }).click();
  let dialog = page.getByRole("dialog");
  await dialog.getByLabel("结转 A · 范围保留").check();
  await dialog.getByLabel("结转 B · 跨批移动").check();
  await dialog.getByLabel("负责人").selectOption({ label: "林序 · 所有者" });
  await dialog.getByRole("button", { name: "纳入记录", exact: true }).click();
  await expect(dialog).toBeHidden();

  // Carry B to the second batch through the UI.
  await stageOne.getByRole("button", { name: "纳入记录", exact: true }).click();
  dialog = page.getByRole("dialog");
  const scopeB = dialog
    .locator('.plan-scope-row[data-scope-state="active"]')
    .filter({ hasText: "结转 B · 跨批移动" });
  await expect(scopeB).toBeVisible();
  await scopeB.getByRole("button", { name: "结转到其他阶段", exact: true }).click();
  const carry = page.getByRole("dialog");
  await expect(carry.getByRole("heading", { name: "结转到其他阶段" })).toBeVisible();
  await carry.getByLabel("目标阶段").selectOption({ label: "第二批 · 研发" });
  await carry.getByLabel("调整原因").fill("客户批准结转至下一批");
  await carry.getByRole("button", { name: "确认结转", exact: true }).click();
  await expect(carry).toBeHidden({ timeout: 15000 });
  await expect(page.getByText(/已把「结转 B · 跨批移动」结转到/)).toBeVisible();

  let plan = await apiJson<{
    revision: number;
    items: {
      id: string;
      item_type: string;
      title: string;
      record_id?: string;
      parent_id?: string;
      scopes?: {
        record_id: string;
        active: boolean;
        removal_reason?: string;
        removal_voucher?: string;
      }[];
      progress?: { text: string };
      state?: string;
    }[];
  }>(page, "get", `projects/${projectId}/plan?flat=true`);
  let original = plan.items.find((item) => item.item_type === "stage" && item.title === "首批 · 研发");
  const target = plan.items.find((item) => item.item_type === "stage" && item.title === "第二批 · 研发");
  expect(original?.progress?.text).toBe("0/1");
  expect(target?.progress?.text).toBe("0/1");
  const movedScope = original?.scopes?.find((scope) => scope.record_id === b.record_id);
  expect(movedScope?.active).toBe(false);
  expect(movedScope?.removal_reason).toBe("客户批准结转至下一批");
  expect(target?.scopes?.some((scope) => scope.record_id === b.record_id && scope.active)).toBeTruthy();
  const carriedItem = plan.items.find(
    (item) => item.item_type === "record" && item.record_id === b.record_id,
  );
  expect(carriedItem?.parent_id).toBe(target?.id);
  expect(carriedItem?.state).toBe("unscheduled");
  expect(
    plan.items.find((item) => item.item_type === "record" && item.record_id === a.record_id)?.parent_id,
  ).toBe(original?.id);

  // Remove A from the first batch: its scope becomes inactive, the stage is
  // left with no active required records, and the record plan leaves the plan.
  await stageOne.getByRole("button", { name: "纳入记录", exact: true }).click();
  dialog = page.getByRole("dialog");
  await expect(
    dialog
      .locator('.plan-scope-row[data-scope-state="inactive"]')
      .filter({ hasText: "结转 B · 跨批移动" }),
  ).toBeVisible();
  const scopeA = dialog
    .locator('.plan-scope-row[data-scope-state="active"]')
    .filter({ hasText: "结转 A · 范围保留" });
  await scopeA.getByRole("button", { name: "移出范围", exact: true }).click();
  const remove = page.getByRole("dialog");
  await expect(remove.getByRole("heading", { name: "移出范围" })).toBeVisible();
  await remove.getByLabel("调整原因").fill("客户确认缩减首批交付范围");
  await remove.getByRole("button", { name: "确认移出", exact: true }).click();
  await expect(remove).toBeHidden({ timeout: 15000 });

  plan = await apiJson(page, "get", `projects/${projectId}/plan?flat=true`);
  original = plan.items.find((item) => item.item_type === "stage" && item.title === "首批 · 研发");
  expect(original?.progress?.text).toBe("未纳入记录");
  const removedScope = original?.scopes?.find((scope) => scope.record_id === a.record_id);
  expect(removedScope?.active).toBe(false);
  expect(removedScope?.removal_reason).toBe("客户确认缩减首批交付范围");
  expect(plan.items.some((item) => item.item_type === "record" && item.record_id === a.record_id)).toBe(
    false,
  );
  expect(plan.items.some((item) => item.item_type === "record" && item.record_id === b.record_id)).toBe(
    true,
  );
});
