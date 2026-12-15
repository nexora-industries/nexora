import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus } from "lucide-react";
import { useEffect, useState } from "react";
import { Feedback, field, Modal, Table } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models as Schema, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";
import type { Props } from "./members";

const tools = [
  { value: "search_knowledge", label: "检索知识" },
  { value: "read_record", label: "读取记录" },
  { value: "create_record", label: "新增记录" },
  { value: "update_record", label: "修改记录" },
  { value: "submit_task", label: "提交任务" },
  { value: "start_flow", label: "发起流程" },
  { value: "run_job", label: "提交执行任务" },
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
  const pools = useQuery({
    queryKey: ["resource-pools"],
    queryFn: async () => (await api.GET("/api/v1/resource-pools")).data,
    enabled: me.permissions.includes("resources"),
  });
  const save = useSave();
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
  const [definition, setDefinition] = useState<Schema["AgentDef"]>({});
  const [schemaText, setSchemaText] = useState("");
  const [schemaError, setSchemaError] = useState("");
  const [jobText, setJobText] = useState("");
  const [jobError, setJobError] = useState("");
  const [testInput, setTestInput] = useState("请列出本次活动需要的物料");
  const [loaded, setLoaded] = useState(false);
  useEffect(() => {
    if (detail.data && !loaded) {
      setName(detail.data.name);
      setDescription(detail.data.description);
      setActive(detail.data.active);
      const draft = (detail.data.draft ?? {}) as Schema["AgentDef"];
      setDefinition({
        ...draft,
        limits: draft.limits ?? {},
        tools: draft.tools ?? [],
        knowledge_base_ids: draft.knowledge_base_ids ?? [],
      });
      setSchemaText(
        draft.output_schema === null || draft.output_schema === undefined
          ? ""
          : JSON.stringify(draft.output_schema, null, 2),
      );
      setJobText(
        draft.job_payload === null || draft.job_payload === undefined
          ? ""
          : JSON.stringify(draft.job_payload, null, 2),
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
    let jobPayload: unknown = null;
    if (jobText.trim()) {
      try {
        jobPayload = JSON.parse(jobText);
        setJobError("");
      } catch {
        setJobError("执行任务参数必须是合法 JSON");
        return;
      }
    } else {
      setJobError("");
    }
    save.mutate(() =>
      api.PATCH("/api/v1/agents/{id}", {
        params: { path: { id: agentId } },
        body: {
          name,
          description,
          active,
          definition: {
            model_id: definition.model_id ?? null,
            prompt: definition.prompt ?? "",
            tools: definition.tools ?? [],
            knowledge_base_ids: definition.knowledge_base_ids ?? [],
            resource_pool_id: definition.resource_pool_id ?? null,
            job_payload: jobPayload,
            limits: definition.limits ?? {},
            output_schema: outputSchema,
          },
        },
      }),
    );
  }
  const output = test.data?.run.output as
    | { text?: string; structured?: unknown }
    | undefined;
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
      <div className="form-grid two">
        <label>
          名称
          <input value={name} maxLength={80} onChange={(event) => setName(event.target.value)} />
        </label>
        <label>
          执行资源池
          <select
            value={definition.resource_pool_id ?? ""}
            onChange={(event) =>
              setDefinition({
                ...definition,
                resource_pool_id: event.target.value || null,
              })
            }
          >
            <option value="">未选择</option>
            {pools.data?.map((pool) => (
              <option key={pool.id} value={pool.id}>
                {pool.name}
                {pool.active ? "" : "（停用）"}
              </option>
            ))}
          </select>
        </label>
        <label>
          状态
          <select value={active ? "on" : "off"} onChange={(event) => setActive(event.target.value === "on")}>
            <option value="on">启用</option>
            <option value="off">停用</option>
          </select>
        </label>
        <label className="span-2">
          说明
          <input value={description} maxLength={300} onChange={(event) => setDescription(event.target.value)} />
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
          最大输出 token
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
                  max_concurrent:
                    event.target.value === "" ? null : Number(event.target.value),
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
      <label>
        执行任务参数（JSON，供 run_job 工具使用，可留空）
        <textarea
          className="mono"
          rows={3}
          placeholder='{"image":"alpine:latest","command":["sh","-c","echo ok"]}'
          value={jobText}
          onChange={(event) => setJobText(event.target.value)}
        />
      </label>
      {jobError && <p className="negative text-sm">{jobError}</p>}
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
          <div className="notice ok">
            <strong>模拟输出</strong>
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
  const save = useSave();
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
      <div className="page-head">
        <div>
          <h1>智能体定义</h1>
          <p className="muted">维护智能体的模型、提示词、工具、知识范围、结构化输出与限额。</p>
        </div>
        <Button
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
      <Feedback error={agents.error} loading={agents.isPending} />
      <Table
        kind="agents"
        heads={["智能体", "模型", "版本", "运行次数", "状态", "更新时间", "操作"]}
        empty={agents.data?.length === 0}
      >
        {agents.data?.map((agent) => (
          <tr key={agent.id}>
            <td>
              <strong>{agent.name}</strong>
              <p className="muted text-xs truncate max-w-80">{agent.description || "—"}</p>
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
                  onClick={() => save.mutate(() => api.POST("/api/v1/agents/{id}/copy", { params: { path: { id: agent.id } } }))}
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
        <AgentEditor
          agentId={editing}
          models={models.data}
          me={me}
          onClose={() => setEditing(null)}
        />
      )}
    </>
  );
}
