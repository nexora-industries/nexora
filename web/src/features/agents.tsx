import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus } from "lucide-react";
import { useEffect, useState } from "react";
import { Feedback, field, Modal, Table } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models as Schema, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";
import type { Props } from "./members";

const tools = [
  { value: "list_knowledge_bases", label: "列出知识库" },
  { value: "list_knowledge_documents", label: "列出知识文档" },
  { value: "grop_knowledge", label: "跨文件搜索知识" },
  { value: "download_knowledge_document", label: "下载知识文档" },
  { value: "create_knowledge_document", label: "创建知识文档" },
  { value: "update_knowledge_document", label: "更新知识文档" },
  { value: "read_record", label: "读取记录" },
  { value: "create_record", label: "新增记录" },
  { value: "update_record", label: "修改记录" },
  { value: "start_flow", label: "发起流程" },
  { value: "read_workspace", label: "读取工作空间" },
  { value: "write_workspace", label: "写入工作空间" },
  { value: "manage_workspace", label: "整理工作空间（移动、删除）" },
];

function modelLabel(models: Schema["ModelSummary"][] | undefined, id?: string | null) {
  if (!id) return "未选择模型";
  const model = models?.find((item) => item.id === id);
  return model ? `${model.name} · ${model.provider_name}` : id;
}

function AgentEditor({
  agentId,
  models,
  me,
  onClose,
}: {
  agentId: string;
  models: Schema["ModelSummary"][] | undefined;
  me: Props["me"];
  onClose: () => void;
}) {
  const detail = useQuery({
    queryKey: ["agent", agentId],
    queryFn: async () =>
      (await api.GET("/api/v1/agents/{id}", { params: { path: { id: agentId } } })).data,
  });
  const runs = useQuery({
    queryKey: ["agent-runs", agentId],
    queryFn: async () =>
      (await api.GET("/api/v1/agents/{id}/runs", { params: { path: { id: agentId } } })).data,
  });
  const bases = useQuery({
    queryKey: ["knowledge-bases"],
    queryFn: async () => (await api.GET("/api/v1/knowledge-bases")).data,
    enabled: me.permissions.includes("knowledge"),
  });
  const repositories = useQuery({
    queryKey: ["agent-repository-options"],
    queryFn: async () => (await api.GET("/api/v1/repositories", { params: { query: {} } })).data ?? [],
    enabled: me.permissions.includes("repositories"),
  });
  const members = useQuery({
    queryKey: ["member-options"],
    queryFn: async () => (await api.GET("/api/v1/member-options")).data ?? [],
  });
  const save = useSave(undefined, ["agents"], ["agent"], ["agent-runs"]);
  const client = useQueryClient();
  const test = useMutation({
    mutationFn: async (input: string) =>
      (
        await api.POST("/api/v1/agents/{id}/test-runs", {
          params: { path: { id: agentId } },
          body: { input },
        })
      ).data,
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["agent-runs", agentId] });
      await client.invalidateQueries({ queryKey: ["agent", agentId] });
      await client.invalidateQueries({ queryKey: ["agents"] });
    },
  });
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [active, setActive] = useState(true);
  const [ownerId, setOwnerId] = useState("");
  const [ownershipNotice, setOwnershipNotice] = useState("");
  const [definition, setDefinition] = useState<Schema["AgentDef"]>({});
  const [schemaText, setSchemaText] = useState("");
  const [schemaError, setSchemaError] = useState("");
  const [testInput, setTestInput] = useState("请列出本次活动需要的物料");
  const [loaded, setLoaded] = useState(false);
  useEffect(() => {
    if (detail.data && !loaded) {
      setName(detail.data.name);
      setDescription(detail.data.description);
      setActive(detail.data.active);
      setOwnerId(detail.data.owner_membership_id ?? "");
      const draft = (detail.data.draft ?? {}) as Schema["AgentDef"];
      const legacyWrite = (draft.tools ?? []).includes("write_repository");
      const repositoryGrants = draft.repository_grants?.length
        ? draft.repository_grants
        : (draft.repositories ?? []).map((repositoryId) => ({
            repository_id: repositoryId,
            access: legacyWrite ? "write" : "read",
            base_ref: draft.repository_base_ref ?? null,
            work_branch: draft.repository_work_branch ?? null,
          }));
      setDefinition({
        ...draft,
        limits: draft.limits ?? {},
        tools: (draft.tools ?? []).filter(
          (tool) => !tool.startsWith("read_repository") && tool !== "write_repository",
        ),
        knowledge_base_ids: draft.knowledge_base_ids ?? [],
        repositories: repositoryGrants.map((grant) => grant.repository_id),
        repository_grants: repositoryGrants,
      });
      setSchemaText(
        draft.output_schema === null || draft.output_schema === undefined
          ? ""
          : JSON.stringify(draft.output_schema, null, 2),
      );
      setLoaded(true);
    }
  }, [detail.data, loaded]);
  function saveAgent() {
    let outputSchema: unknown = null;
    if (schemaText.trim()) {
      try {
        outputSchema = JSON.parse(schemaText);
        setSchemaError("");
      } catch {
        setSchemaError("结构化输出必须是合法 JSON");
        return;
      }
    } else {
      setSchemaError("");
    }
    save.mutate(async () => {
      const response = await api.PATCH("/api/v1/agents/{id}", {
        params: { path: { id: agentId } },
        body: {
          name,
          description,
          active,
          owner_membership_id: ownerId || null,
          definition: {
            model_id: definition.model_id ?? null,
            prompt: definition.prompt ?? "",
            tools: (definition.tools ?? []).filter(
              (tool) => !tool.startsWith("read_repository") && tool !== "write_repository",
            ),
            knowledge_base_ids: definition.knowledge_base_ids ?? [],
            repositories: (definition.repository_grants ?? []).map((grant) => grant.repository_id),
            repository_grants: (definition.repository_grants ?? []).map((grant) => ({
              repository_id: grant.repository_id,
              access: grant.access === "write" ? "write" : "read",
              base_ref: grant.base_ref?.trim() || null,
              work_branch: grant.work_branch?.trim() || null,
            })),
            limits: definition.limits ?? {},
            output_schema: outputSchema,
          },
        },
      });
      if (response.data?.ownership_status === "pending_confirmation") {
        const target = members.data?.find((member) => member.id === ownerId)?.name ?? "目标用户";
        setOwnershipNotice(
          `已向 ${target} 发出归属确认请求。确认前目录归属保持不变，原文件和授权不会自动移交。`,
        );
      } else {
        setOwnershipNotice("");
      }
      return response;
    });
  }
  const output = test.data?.run.output as { text?: string; structured?: unknown } | undefined;
  return (
    <Modal
      title={`智能体详情 · ${detail.data?.name ?? ""}`}
      close={onClose}
      busy={save.isPending}
      error={save.error ?? detail.error}
      onSave={saveAgent}
    >
      {loaded ? (
        <>
          <Feedback loading={detail.isPending} error={null} />
          {ownershipNotice && <output className="notice warn">{ownershipNotice}</output>}
          <div className="form-grid two">
            <label>
              名称
              <input value={name} maxLength={80} onChange={(event) => setName(event.target.value)} />
            </label>
            <label>
              状态
              <select
                value={active ? "on" : "off"}
                onChange={(event) => setActive(event.target.value === "on")}
              >
                <option value="on">启用</option>
                <option value="off">停用</option>
              </select>
            </label>
            <label>
              归属
              <select value={ownerId} onChange={(event) => setOwnerId(event.target.value)}>
                <option value="">独立（自带项目目录）</option>
                {members.data?.map((member) => (
                  <option key={member.id} value={member.id}>
                    挂靠用户 · {member.name}（{member.username}）
                  </option>
                ))}
              </select>
            </label>
            <p className="muted text-xs span-2">
              独立智能体在每个参与项目中拥有自己的目录；挂靠用户的智能体与该用户共用「我的工作空间」。换归属或解除挂靠前会列出受影响项目和运行中任务，并需目标用户确认；原文件不会自动复制或移交。
            </p>
            <label className="span-2">
              说明
              <input
                value={description}
                maxLength={300}
                onChange={(event) => setDescription(event.target.value)}
              />
            </label>
            <label>
              模型
              <select
                value={definition.model_id ?? ""}
                onChange={(event) =>
                  setDefinition({ ...definition, model_id: event.target.value || null })
                }
              >
                <option value="">未选择</option>
                {models?.map((model) => (
                  <option key={model.id} value={model.id}>
                    {model.name} · {model.provider_name}
                    {model.active ? "" : "（停用）"}
                  </option>
                ))}
              </select>
            </label>
            <label>
              运行总 Token 预算（可选）
              <input
                type="number"
                min={1}
                value={definition.limits?.max_tokens ?? ""}
                onChange={(event) =>
                  setDefinition({
                    ...definition,
                    limits: {
                      ...definition.limits,
                      max_tokens: event.target.value === "" ? null : Number(event.target.value),
                    },
                  })
                }
              />
            </label>
            <label>
              最大并发
              <input
                type="number"
                min={1}
                max={50}
                value={definition.limits?.max_concurrent ?? ""}
                onChange={(event) =>
                  setDefinition({
                    ...definition,
                    limits: {
                      ...definition.limits,
                      max_concurrent: event.target.value === "" ? null : Number(event.target.value),
                    },
                  })
                }
              />
            </label>
            <label>
              预算上限
              <input
                type="number"
                min={0}
                step="0.000001"
                value={definition.limits?.max_cost ?? ""}
                onChange={(event) =>
                  setDefinition({
                    ...definition,
                    limits: {
                      ...definition.limits,
                      max_cost: event.target.value === "" ? null : Number(event.target.value),
                    },
                  })
                }
              />
            </label>
            <label>
              预算币种
              <input
                value={definition.limits?.currency ?? "CNY"}
                maxLength={8}
                onChange={(event) =>
                  setDefinition({
                    ...definition,
                    limits: { ...definition.limits, currency: event.target.value },
                  })
                }
              />
            </label>
            <label className="span-2">
              提示词
              <textarea
                rows={4}
                value={definition.prompt ?? ""}
                onChange={(event) => setDefinition({ ...definition, prompt: event.target.value })}
              />
            </label>
          </div>
          <section className="props-section">
            <h3>可用工具</h3>
            <div className="row gap-2 wrap">
              {tools.map((tool) => (
                <label key={tool.value} className="inline-check">
                  <input
                    type="checkbox"
                    checked={(definition.tools ?? []).includes(tool.value)}
                    onChange={(event) => {
                      const selected = new Set(definition.tools ?? []);
                      if (event.target.checked) selected.add(tool.value);
                      else selected.delete(tool.value);
                      setDefinition({
                        ...definition,
                        tools: tools.map((item) => item.value).filter((value) => selected.has(value)),
                      });
                    }}
                  />
                  {tool.label}
                </label>
              ))}
            </div>
            <p className="muted text-xs">
              写操作均通过显式 MCP 参数执行，普通文本或 JSON 不产生副作用；自动节点必须调用
              complete_task，成功后才会推进流程。启用「读取工作空间」后，任务上下文只包含任务开始时获准目录中的固定文件版本；写入、移动和删除仍受固定版本、任务状态、目录权限及配额约束。
            </p>
            <div className="row gap-2 wrap">
              {bases.data?.map((base) => (
                <label key={base.id} className="inline-check">
                  <input
                    type="checkbox"
                    checked={(definition.knowledge_base_ids ?? []).includes(base.id)}
                    onChange={(event) => {
                      const selected = new Set(definition.knowledge_base_ids ?? []);
                      if (event.target.checked) selected.add(base.id);
                      else selected.delete(base.id);
                      setDefinition({
                        ...definition,
                        knowledge_base_ids: (bases.data ?? [])
                          .map((item) => item.id)
                          .filter((id) => selected.has(id)),
                      });
                    }}
                  />
                  {base.name}
                </label>
              ))}
              {me.permissions.includes("knowledge") && bases.data?.length === 0 && (
                <p className="muted text-xs">暂无知识库，请先在知识中心创建。</p>
              )}
            </div>
            <Feedback error={bases.error} />
          </section>
          <section className="props-section">
            <h3>Git 仓库授权</h3>
            <p className="muted text-sm">
              智能体在容器内通过 bash 和 Git
              克隆、提交及推送。每次运行使用独立的短期凭据，只能访问这里授权的仓库；可写仓库完成时会核验提交并创建或更新草稿
              PR。
            </p>
            <div className="grid gap-3">
              {(definition.repository_grants ?? []).map((grant, index) => {
                const repository = repositories.data?.find((item) => item.id === grant.repository_id);
                const update = (
                  patch: Partial<NonNullable<Schema["AgentDef"]["repository_grants"]>[number]>,
                ) => {
                  const next = [...(definition.repository_grants ?? [])];
                  next[index] = { ...next[index], ...patch };
                  setDefinition({ ...definition, repository_grants: next });
                };
                return (
                  <fieldset key={grant.repository_id} className="grid gap-2">
                    <legend className="row gap-2">
                      <span>{repository?.full_name ?? grant.repository_id}</span>
                      <Button
                        type="button"
                        variant="ghost"
                        onClick={() => {
                          const next = (definition.repository_grants ?? []).filter(
                            (item) => item.repository_id !== grant.repository_id,
                          );
                          setDefinition({
                            ...definition,
                            repository_grants: next,
                            repositories: next.map((item) => item.repository_id),
                          });
                        }}
                      >
                        移除
                      </Button>
                    </legend>
                    <div className="form-grid two">
                      <label>
                        访问级别
                        <select
                          value={grant.access ?? "read"}
                          onChange={(event) =>
                            update({
                              access: event.target.value,
                              work_branch:
                                event.target.value === "write"
                                  ? grant.work_branch || "agent/task"
                                  : grant.work_branch,
                            })
                          }
                        >
                          <option value="read">只读</option>
                          <option value="write">可写并创建草稿 PR</option>
                        </select>
                      </label>
                      <label>
                        基线引用
                        <input
                          value={grant.base_ref ?? ""}
                          onChange={(event) => update({ base_ref: event.target.value || null })}
                          placeholder={`留空使用默认分支${repository?.default_branch ? `（${repository.default_branch}）` : ""}`}
                        />
                      </label>
                      {grant.access === "write" && (
                        <label className="span-2">
                          工作分支
                          <input
                            value={grant.work_branch ?? ""}
                            onChange={(event) => update({ work_branch: event.target.value || null })}
                            placeholder="例如 agent/fix-permission"
                            required
                          />
                        </label>
                      )}
                    </div>
                  </fieldset>
                );
              })}
            </div>
            <label>
              添加仓库
              <select
                value=""
                onChange={(event) => {
                  const repositoryId = event.target.value;
                  if (!repositoryId) return;
                  const next = [
                    ...(definition.repository_grants ?? []),
                    {
                      repository_id: repositoryId,
                      access: "read",
                      base_ref: null,
                      work_branch: null,
                    },
                  ];
                  setDefinition({
                    ...definition,
                    repository_grants: next,
                    repositories: next.map((item) => item.repository_id),
                  });
                }}
              >
                <option value="">选择要授权的仓库</option>
                {(repositories.data ?? [])
                  .filter(
                    (repository) =>
                      !(definition.repository_grants ?? []).some(
                        (grant) => grant.repository_id === repository.id,
                      ),
                  )
                  .map((repository) => (
                    <option key={repository.id} value={repository.id}>
                      {repository.full_name}
                    </option>
                  ))}
              </select>
            </label>
            {repositories.data?.length === 0 && <p className="muted text-xs">暂无可访问的仓库。</p>}
            <p className="muted text-xs">
              只有 complete_task 调用成功才表示代码成果已接收且流程已推进；基线变化、提交审计校验或草稿
              PR 创建失败都会阻止完成。
            </p>
            <Feedback error={repositories.error} />
          </section>
          <label>
            结构化输出（JSON Schema，可留空）
            <textarea
              className="mono"
              rows={3}
              value={schemaText}
              onChange={(event) => setSchemaText(event.target.value)}
            />
          </label>
          {schemaError && <p className="negative text-sm">{schemaError}</p>}
          <section className="props-section">
            <h3>测试运行</h3>
            <label>
              测试输入
              <textarea
                rows={2}
                value={testInput}
                onChange={(event) => setTestInput(event.target.value)}
              />
            </label>
            <Button
              type="button"
              variant="outline"
              disabled={test.isPending}
              onClick={() => test.mutate(testInput)}
            >
              测试运行
            </Button>
            <Feedback error={test.error} />
            {test.data && (
              <div className={test.data.run.status === "completed" ? "notice ok" : "notice error"}>
                <strong>{test.data.run.status === "completed" ? "测试输出" : "测试未完成"}</strong>
                {test.data.run.model_name && <p>模型 {test.data.run.model_name}</p>}
                <p>{output?.text ?? JSON.stringify(test.data.run.output)}</p>
                {output?.structured != null && (
                  <pre className="text-xs whitespace-pre-wrap">
                    {JSON.stringify(output.structured, null, 2)}
                  </pre>
                )}
                <p className="muted text-xs">
                  token {test.data.run.input_tokens} / {test.data.run.output_tokens} · 费用{" "}
                  {test.data.run.cost} {test.data.run.currency}
                </p>
              </div>
            )}
          </section>
          <section className="props-section">
            <h3>版本历史</h3>
            <ul className="history-list">
              {detail.data?.versions.map((version) => (
                <li key={version.version}>
                  v{version.version} · {formatTime(version.created_at)}
                </li>
              ))}
            </ul>
          </section>
          <section className="props-section">
            <h3>运行记录与费用</h3>
            {runs.data?.length === 0 && <p className="muted text-sm">暂无运行记录</p>}
            <ul className="history-list">
              {runs.data?.slice(0, 10).map((run) => (
                <li key={run.id}>
                  {formatTime(run.created_at)} · v{run.agent_version} · {run.model_name ?? "—"} ·{" "}
                  {run.input_tokens}/{run.output_tokens} tokens · {run.cost} {run.currency}
                </li>
              ))}
            </ul>
            <Feedback error={runs.error} loading={runs.isPending} />
          </section>
        </>
      ) : (
        <Feedback loading error={detail.error ?? null} />
      )}
    </Modal>
  );
}

export function Agents({ me }: Props) {
  const client = useQueryClient();
  const agents = useQuery({
    queryKey: ["agents"],
    queryFn: async () => (await api.GET("/api/v1/agents")).data,
  });
  const models = useQuery({
    queryKey: ["models"],
    queryFn: async () => (await api.GET("/api/v1/models")).data,
  });
  const ownershipRequests = useQuery({
    queryKey: ["agent-ownership-requests"],
    queryFn: async () => (await api.GET("/api/v1/agent-ownership-requests")).data ?? [],
  });
  const decideOwnership = useMutation({
    mutationFn: async ({ id, action }: { id: string; action: "confirm" | "reject" }) => {
      if (action === "confirm") {
        await api.POST("/api/v1/agent-ownership-requests/{id}/confirm", {
          params: { path: { id } },
        });
      } else {
        await api.POST("/api/v1/agent-ownership-requests/{id}/reject", {
          params: { path: { id } },
        });
      }
    },
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["agent-ownership-requests"] });
      await client.invalidateQueries({ queryKey: ["agents"] });
      await client.invalidateQueries({ queryKey: ["agent"] });
      await client.invalidateQueries({ queryKey: ["workspace"] });
    },
  });
  const save = useSave(undefined, ["agents"], ["agent"], ["agent-runs"]);
  const test = useMutation({
    mutationFn: async (id: string) =>
      (
        await api.POST("/api/v1/agents/{id}/test-runs", {
          params: { path: { id } },
          body: { input: "测试" },
        })
      ).data,
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["agents"] });
    },
  });
  const [createOpen, setCreateOpen] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const [notice, setNotice] = useState("");
  return (
    <>
      <div className="record-tools">
        <span className="muted text-sm">共 {agents.data?.length ?? 0} 个智能体</span>
        <Button
          className="ml-auto"
          onClick={() => {
            save.reset();
            setCreateOpen(true);
          }}
        >
          <Plus size={16} />
          新增智能体
        </Button>
      </div>
      {notice && <p className="notice ok">{notice}</p>}
      {ownershipRequests.data && ownershipRequests.data.length > 0 && (
        <div className="notice warn wm-ownership-requests">
          <strong>待你确认的智能体归属</strong>
          {ownershipRequests.data.map((request) => {
            const projects = Array.isArray(request.affected_projects)
              ? (request.affected_projects as { name?: string }[])
              : [];
            const tasks = Array.isArray(request.running_tasks)
              ? (request.running_tasks as { node_name?: string }[])
              : [];
            return (
              <div key={request.id} className="wm-ownership-request">
                <p>
                  {request.requested_by_name ?? "管理员"} 申请将「{request.agent_name}」从
                  {request.from_name ? `挂靠用户 ${request.from_name}` : "独立"}变更为挂靠你。 受影响项目{" "}
                  {projects.length} 个
                  {projects.length > 0
                    ? `（${projects.map((project) => project.name ?? "未命名").join("、")}）`
                    : ""}
                  ，运行中任务 {tasks.length} 个
                  {tasks.length > 0
                    ? `（${tasks.map((task) => task.node_name ?? "未命名").join("、")}）`
                    : ""}
                  。确认后现有共享授权撤销，原文件不复制、不移交。
                </p>
                <div className="row gap-2">
                  <Button
                    disabled={decideOwnership.isPending}
                    onClick={() => decideOwnership.mutate({ id: request.id, action: "confirm" })}
                  >
                    确认挂靠
                  </Button>
                  <Button
                    variant="outline"
                    disabled={decideOwnership.isPending}
                    onClick={() => decideOwnership.mutate({ id: request.id, action: "reject" })}
                  >
                    拒绝
                  </Button>
                </div>
              </div>
            );
          })}
        </div>
      )}
      <Feedback error={ownershipRequests.error ?? decideOwnership.error} />
      <Feedback error={agents.error} loading={agents.isPending} />
      <Table
        kind="agents"
        heads={["智能体", "归属", "模型", "版本", "运行次数", "状态", "更新时间", "操作"]}
        empty={agents.data?.length === 0}
      >
        {agents.data?.map((agent) => (
          <tr key={agent.id}>
            <td>
              <strong>{agent.name}</strong>
              <p className="muted text-xs truncate max-w-80">{agent.description || "—"}</p>
            </td>
            <td>
              {agent.owner_membership_id ? (
                <>挂靠 · {agent.owner_name ?? "未知用户"}</>
              ) : (
                <span className="tag">独立</span>
              )}
            </td>
            <td>{modelLabel(models.data, agent.model_id)}</td>
            <td>v{agent.version}</td>
            <td>{agent.run_count}</td>
            <td>
              <span className={agent.active ? "status enabled" : "status"}>
                {agent.active ? "已启用" : "已停用"}
              </span>
            </td>
            <td>{formatTime(agent.updated_at)}</td>
            <td>
              <div className="row gap-2">
                <Button variant="link" onClick={() => setEditing(agent.id)}>
                  编辑
                </Button>
                <Button
                  variant="link"
                  onClick={() =>
                    save.mutate(() =>
                      api.POST("/api/v1/agents/{id}/copy", { params: { path: { id: agent.id } } }),
                    )
                  }
                >
                  复制
                </Button>
                <Button
                  variant="link"
                  onClick={() =>
                    test.mutate(agent.id, {
                      onSuccess: (data) => {
                        const output = data?.run.output as { text?: string } | undefined;
                        setNotice(`测试运行完成：${output?.text ?? ""}`);
                      },
                    })
                  }
                >
                  测试
                </Button>
                <Button
                  variant="link"
                  onClick={() =>
                    save.mutate(() =>
                      api.PATCH("/api/v1/agents/{id}", {
                        params: { path: { id: agent.id } },
                        body: { active: !agent.active },
                      }),
                    )
                  }
                >
                  {agent.active ? "停用" : "启用"}
                </Button>
              </div>
            </td>
          </tr>
        ))}
      </Table>
      <Feedback error={save.error ?? test.error} />
      {createOpen && (
        <Modal
          title="新增智能体"
          close={() => setCreateOpen(false)}
          busy={save.isPending}
          error={save.error}
          onSave={(data) =>
            save.mutate(() =>
              api
                .POST("/api/v1/agents", {
                  body: { name: field(data, "name"), description: field(data, "description") },
                })
                .then((res) => {
                  setCreateOpen(false);
                  return res;
                }),
            )
          }
        >
          <label>
            智能体名称
            <input required name="name" maxLength={80} />
          </label>
          <label>
            说明
            <textarea name="description" rows={2} maxLength={300} />
          </label>
        </Modal>
      )}
      {editing && (
        <AgentEditor agentId={editing} models={models.data} me={me} onClose={() => setEditing(null)} />
      )}
    </>
  );
}
