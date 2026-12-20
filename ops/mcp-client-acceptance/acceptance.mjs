import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";

const baseUrl = new URL(process.env.NEXORA_BASE_URL ?? "http://127.0.0.1:3100");
const tenant = process.env.NEXORA_TENANT ?? "atlas";
const username = process.env.NEXORA_USERNAME ?? "lin";
const password = process.env.NEXORA_PASSWORD;
const allowedHosts = new Set(["127.0.0.1", "localhost", "::1"]);

if (!password) {
  throw new Error("请通过 NEXORA_PASSWORD 提供测试账号密码");
}
if (process.env.NEXORA_MCP_ACCEPTANCE_ALLOW_WRITES !== "1") {
  throw new Error("写验收必须显式设置 NEXORA_MCP_ACCEPTANCE_ALLOW_WRITES=1");
}
if (!allowedHosts.has(baseUrl.hostname)) {
  throw new Error("该脚本会创建真实记录，只允许连接本机隔离测试服务");
}

const runId = randomUUID();
const suffix = runId.slice(0, 8);
const titlePrefix = `MCP SDK 验收 ${suffix}`;
let cookie;
let tokenId;
let client;
let transport;
const checks = [];

function passed(message) {
  checks.push(message);
  console.log(`✓ ${message}`);
}

async function api(path, { method = "GET", body, expected = 200 } = {}) {
  const response = await fetch(new URL(`/api/v1${path}`, baseUrl), {
    method,
    headers: {
      ...(body === undefined ? {} : { "content-type": "application/json" }),
      ...(cookie ? { cookie } : {}),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  let data = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = text;
    }
  }
  assert.equal(
    response.status,
    expected,
    `${method} ${path} 返回 ${response.status}：${text}`,
  );
  return { data, response };
}

function payload(result, expectedError = false) {
  assert.equal(result.isError === true, expectedError, JSON.stringify(result));
  assert.equal(result.content?.[0]?.type, "text", JSON.stringify(result));
  return JSON.parse(result.content[0].text);
}

async function callTool(name, args, key) {
  return client.callTool({
    name,
    arguments: args,
    ...(key
      ? { _meta: { nexora: { idempotency_key: `${runId}:${key}` } } }
      : {}),
  });
}

async function expectProtocolError(promise, label) {
  let error;
  try {
    await promise;
  } catch (caught) {
    error = caught;
  }
  assert.ok(error, `${label} 应返回 JSON-RPC 错误`);
  assert.equal(error.code, -32602, `${label}：${error.message}`);
}

try {
  const login = await api("/sessions", {
    method: "POST",
    body: { tenant, username, password },
  });
  const setCookie = login.response.headers.get("set-cookie");
  assert.ok(setCookie, "登录响应缺少会话 Cookie");
  cookie = setCookie.split(";")[0];

  const templateName = `MCP 验收模板 ${suffix}`;
  await api("/templates", {
    method: "POST",
    body: {
      name: templateName,
      description: "真实 MCP 客户端隔离验收数据",
    },
  });
  const templates = await api("/templates");
  const templateId = templates.data.find(
    (candidate) => candidate.name === templateName,
  )?.id;
  assert.ok(templateId, "模板创建后未在列表中出现");

  async function createProject(label) {
    const result = await api("/projects", {
      method: "POST",
      body: {
        name: `${titlePrefix} ${label}`,
        description: "仅用于本机隔离数据库的真实 MCP 客户端验收",
        template_id: templateId,
      },
    });
    assert.ok(result.data.project_id, "项目创建未返回 project_id");
    return result.data.project_id;
  }

  const projectId = await createProject("授权项目");
  const otherProjectId = await createProject("范围外项目");

  await api("/mcp-tokens", {
    method: "POST",
    body: {
      name: `缺少项目范围 ${suffix}`,
      allowed_tools: ["create_record"],
      project_ids: [],
    },
    expected: 422,
  });
  passed("创建写 Token 时拒绝空项目范围");

  await api("/mcp-tokens", {
    method: "POST",
    body: {
      name: `越权流程工具 ${suffix}`,
      allowed_tools: ["start_flow"],
      project_ids: [projectId],
    },
    expected: 422,
  });
  passed("外部 Token 不能申请 Run 专用流程工具");

  const createdToken = await api("/mcp-tokens", {
    method: "POST",
    body: {
      name: `官方 SDK 验收 ${suffix}`,
      allowed_tools: [
        "read_record",
        "search_records",
        "create_record",
        "update_record",
      ],
      project_ids: [projectId],
    },
  });
  tokenId = createdToken.data.id;
  const bearerToken = createdToken.data.token;
  assert.ok(tokenId && bearerToken, "Token 创建响应不完整");

  transport = new StreamableHTTPClientTransport(new URL("/mcp", baseUrl), {
    requestInit: {
      headers: { Authorization: `Bearer ${bearerToken}` },
    },
  });
  client = new Client(
    { name: "nexora-official-sdk-acceptance", version: "1.0.0" },
    { capabilities: {} },
  );
  await client.connect(transport);
  assert.equal(client.getServerVersion()?.name, "Nexora MCP");
  passed("官方 MCP SDK 完成 initialize 与 Streamable HTTP 连接");

  const listed = await client.listTools();
  assert.deepEqual(
    listed.tools.map((tool) => tool.name).sort(),
    ["create_record", "read_record", "search_records", "update_record"],
  );
  for (const name of ["create_record", "update_record"]) {
    const tool = listed.tools.find((candidate) => candidate.name === name);
    assert.equal(tool?.annotations?.readOnlyHint, false);
  }
  const updateSchema = listed.tools.find(
    (tool) => tool.name === "update_record",
  )?.inputSchema;
  assert.ok(updateSchema?.required?.includes("expected_revision"));
  passed("工具发现、写注解及修订号 Schema 正确");

  const createArgs = {
    project_id: projectId,
    view_key: "general",
    title: `${titlePrefix} 创建`,
    body: "由官方 MCP SDK 创建",
    data: {},
  };
  await expectProtocolError(
    callTool("create_record", createArgs),
    "缺少幂等键",
  );
  passed("缺少 Idempotency-Key 的写入被拒绝");

  const firstCreateResult = await callTool("create_record", createArgs, "create");
  const firstCreate = payload(firstCreateResult);
  assert.equal(firstCreate.ok, true);
  assert.equal(firstCreate.project_id, projectId);
  assert.equal(firstCreate.view_key, "general");
  assert.equal(firstCreate.revision, 1);
  assert.ok(firstCreate.record_id);
  const recordId = firstCreate.record_id;

  const replayCreate = payload(
    await callTool("create_record", createArgs, "create"),
  );
  assert.deepEqual(replayCreate, firstCreate);
  const afterReplay = await api(
    `/projects/${projectId}/views/general/records?q=${encodeURIComponent(titlePrefix)}`,
  );
  assert.equal(afterReplay.data.total, 1);
  assert.equal(afterReplay.data.items.length, 1);
  passed("创建及同键重放成功，数据库视图中只有一条记录");

  await expectProtocolError(
    callTool(
      "create_record",
      { ...createArgs, title: `${titlePrefix} 不同参数` },
      "create",
    ),
    "同键不同参数",
  );
  passed("同一幂等键携带不同参数时被拒绝");

  const updateArgs = {
    record_id: recordId,
    expected_revision: 1,
    title: `${titlePrefix} 已修改`,
    body: "由官方 MCP SDK 修改",
    data: {},
  };
  const firstUpdateResult = await callTool("update_record", updateArgs, "update");
  const firstUpdate = payload(firstUpdateResult);
  assert.deepEqual(firstUpdate, {
    ok: true,
    record_id: recordId,
    project_id: projectId,
    revision: 2,
  });
  const replayUpdate = payload(
    await callTool("update_record", updateArgs, "update"),
  );
  assert.deepEqual(replayUpdate, firstUpdate);
  const read = payload(await callTool("read_record", { record_id: recordId }));
  assert.equal(read.record.title, updateArgs.title);
  assert.equal(read.record.body, updateArgs.body);
  assert.equal(read.record.revision, 2);
  passed("修改及同键重放成功，记录停留在修订 2");

  const stale = payload(
    await callTool(
      "update_record",
      { ...updateArgs, title: `${titlePrefix} 过期覆盖` },
      "stale-update",
    ),
    true,
  );
  assert.equal(stale.code, "conflict");
  const afterStale = payload(await callTool("read_record", { record_id: recordId }));
  assert.equal(afterStale.record.title, updateArgs.title);
  assert.equal(afterStale.record.revision, 2);
  passed("过期修订返回冲突且不能覆盖新内容");

  const outOfScope = payload(
    await callTool(
      "create_record",
      { ...createArgs, project_id: otherProjectId, title: `${titlePrefix} 越权` },
      "out-of-scope",
    ),
    true,
  );
  assert.equal(outOfScope.code, "tool_not_allowed");
  const otherRecords = await api(
    `/projects/${otherProjectId}/views/general/records`,
  );
  assert.equal(otherRecords.data.total, 0);
  passed("Token 项目范围外写入被拒绝且没有产生记录");

  await expectProtocolError(
    callTool("start_flow", { trigger_key: "anything" }, "start-flow"),
    "外部调用 start_flow",
  );
  await expectProtocolError(
    callTool("complete_task", { output: {} }, "complete-task"),
    "外部调用 complete_task",
  );
  passed("start_flow 与 complete_task 不可被外部 Token 调用");
} finally {
  if (client) {
    await client.close().catch(() => {});
  } else if (transport) {
    await transport.close().catch(() => {});
  }
  if (cookie && tokenId) {
    await api(`/mcp-tokens/${tokenId}`, { method: "DELETE" }).catch((error) => {
      console.error(`临时 Token 撤销失败：${error.message}`);
      process.exitCode = 1;
    });
  }
}

console.log(`\n真实 MCP 客户端验收完成：${checks.length} 项通过。`);
