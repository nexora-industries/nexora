import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useSearchParams } from "react-router-dom";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import type { Props } from "./members";

const SCENARIOS: [string, string][] = [
  ["chat", "对话"],
  ["delegation", "人工委托"],
  ["workflow", "流程执行"],
  ["field_edit", "字段编辑"],
  ["test", "试运行"],
];
const STATUSES = [
  "queued",
  "starting",
  "running",
  "completed",
  "failed",
  "cancelled",
  "interrupted",
];
const STATUS_TEXT: Record<string, string> = {
  queued: "排队",
  starting: "启动中",
  running: "运行中",
  completed: "运行结束",
  failed: "失败",
  cancelled: "已取消",
  interrupted: "已中断",
};
const SCENARIO_TEXT: Record<string, string> = Object.fromEntries(SCENARIOS);

function when(value: string | null | undefined) {
  if (!value) return "—";
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? value : date.toLocaleString();
}

function tokens(view: Models["AgentRunView"]) {
  return `${view.input_tokens} / ${view.output_tokens}`;
}

export function AgentRuns({ me: _me }: Props) {
  const client = useQueryClient();
  const [params, setParams] = useSearchParams();
  const filter = {
    scenario: params.get("scenario") || undefined,
    status: params.get("status") || undefined,
    project_id: params.get("project_id") || undefined,
    agent_id: params.get("agent_id") || undefined,
  };
  const [selected, setSelected] = useState<string | undefined>();
  const list = useQuery({
    queryKey: ["agent-runs", filter],
    queryFn: async () =>
      (
        await api.GET("/api/v1/agent-runs", {
          params: { query: { ...filter, limit: 100 } },
        })
      ).data,
  });
  const detail = useQuery({
    queryKey: ["agent-run", selected],
    enabled: Boolean(selected),
    queryFn: async () =>
      (
        await api.GET("/api/v1/agent-runs/{run}", {
          params: { path: { run: selected as string } },
        })
      ).data,
  });
  async function cancel(run: string) {
    await api.POST("/api/v1/agent-runs/{run}/cancel", {
      params: { path: { run } },
    });
    await Promise.all([
      client.invalidateQueries({ queryKey: ["agent-runs"] }),
      client.invalidateQueries({ queryKey: ["agent-run", run] }),
    ]);
  }

  return (
    <div className="stack">
      <div>
        <h1>运行记录</h1>
        <p className="muted text-sm">
          每次正式运行只有一份记录：执行者、版本、授权修订、来源、用量与交付结果。
          项目成员可查看元数据与已交付成果；对话正文与输入快照只对发起人可见。
        </p>
      </div>
      <form
        className="filters"
        key={params.toString()}
        onSubmit={(event) => {
          event.preventDefault();
          const data = new FormData(event.currentTarget);
          const next = new URLSearchParams();
          data.forEach((value, key) => {
            if (typeof value === "string" && value.trim()) next.set(key, value.trim());
          });
          setParams(next, { replace: true });
          setSelected(undefined);
        }}
      >
        <label>
          场景
          <select name="scenario" defaultValue={filter.scenario ?? ""}>
            <option value="">全部场景</option>
            {SCENARIOS.map(([key, label]) => (
              <option key={key} value={key}>
                {label}
              </option>
            ))}
          </select>
        </label>
        <label>
          状态
          <select name="status" defaultValue={filter.status ?? ""}>
            <option value="">全部状态</option>
            {STATUSES.map((status) => (
              <option key={status} value={status}>
                {STATUS_TEXT[status] ?? status}
              </option>
            ))}
          </select>
        </label>
        <label>
          项目 ID
          <input name="project_id" defaultValue={filter.project_id} placeholder="留空为当前可见全部" />
        </label>
        <label>
          智能体 ID
          <input name="agent_id" defaultValue={filter.agent_id} placeholder="留空为全部智能体" />
        </label>
        <div className="filter-actions">
          <Button type="submit">查询</Button>
          <Button
            type="button"
            variant="outline"
            onClick={() => {
              setParams({}, { replace: true });
              setSelected(undefined);
            }}
          >
            清空
          </Button>
        </div>
      </form>
      <Feedback error={list.error} loading={list.isPending} />
      {list.data && list.data.length === 0 && <p className="empty">暂无运行记录</p>}
      {list.data && list.data.length > 0 && (
        <table>
          <thead>
            <tr>
              <th>时间</th>
              <th>场景</th>
              <th>智能体</th>
              <th>版本</th>
              <th>授权修订</th>
              <th>状态</th>
              <th>Token（输入/输出）</th>
              <th>费用</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {list.data.map((run) => (
              <tr key={run.id} aria-selected={selected === run.id}>
                <td>{when(run.created_at)}</td>
                <td>{SCENARIO_TEXT[run.scenario] ?? run.scenario}</td>
                <td>{run.agent_name ?? "—"}</td>
                <td>{run.agent_version ?? "—"}</td>
                <td>
                  {run.binding_id ? `v${run.binding_revision ?? "?"}` : "未绑定"}
                </td>
                <td>
                  {STATUS_TEXT[run.status] ?? run.status}
                  {run.error_code ? ` · ${run.error_code}` : ""}
                </td>
                <td>{tokens(run)}</td>
                <td>
                  {run.cost.toFixed(4)} {run.currency}
                </td>
                <td>
                  <Button
                    type="button"
                    variant="outline"
                    onClick={() => setSelected(run.id)}
                  >
                    详情
                  </Button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {selected && (
        <section>
          <div className="row">
            <h2>运行详情</h2>
            <Button type="button" variant="outline" onClick={() => setSelected(undefined)}>
              关闭
            </Button>
          </div>
          <Feedback error={detail.error} loading={detail.isPending} />
          {detail.data && (
            <div className="stack">
              <p className="muted text-sm">
                {detail.data?.run.id} · {SCENARIO_TEXT[detail.data?.run.scenario] ?? detail.data?.run.scenario} ·{" "}
                {STATUS_TEXT[detail.data?.run.status] ?? detail.data?.run.status} ·{" "}
                {detail.data?.content_visibility === "full"
                  ? "发起人视图（含对话正文与输入快照）"
                  : "项目元数据视图（已隐藏敏感正文）"}
              </p>
              {detail.data?.run.error_message && <p className="notice error">{detail.data?.run.error_message}</p>}
              <dl>
                <dt>智能体 / 版本</dt>
                <dd>
                  {detail.data?.run.agent_name ?? "—"} · v{detail.data?.run.agent_version ?? "—"}
                </dd>
                <dt>授权</dt>
                <dd>
                  {detail.data?.run.binding_id ?? "—"} · 修订 {detail.data?.run.binding_revision ?? "—"}
                </dd>
                <dt>发起人</dt>
                <dd>{detail.data?.run.requested_by ?? "—"}</dd>
                <dt>时间</dt>
                <dd>
                  {when(detail.data?.run.created_at)} → {when(detail.data?.run.finished_at)}
                </dd>
                <dt>用量 / 费用</dt>
                <dd>
                  {tokens(detail.data?.run)} tokens · {detail.data?.run.cost.toFixed(4)}{" "}
                  {detail.data?.run.currency}
                </dd>
              </dl>
              {["queued", "starting", "running"].includes(detail.data?.run.status) && (
                <Button
                  type="button"
                  onClick={() => {
                    const runId = detail.data?.run.id;
                    if (runId) void cancel(runId);
                  }}
                >
                  取消运行
                </Button>
              )}
              <h3>尝试（attempt）</h3>
              {detail.data?.attempts.length === 0 ? (
                <p className="muted text-sm">当前视图不展示尝试或将开始时创建</p>
              ) : (
                <table>
                  <thead>
                    <tr>
                      <th>#</th>
                      <th>状态</th>
                      <th>开始</th>
                      <th>结束</th>
                      <th>错误</th>
                    </tr>
                  </thead>
                  <tbody>
                    {detail.data?.attempts.map((attempt) => (
                      <tr key={attempt.attempt_no}>
                        <td>{attempt.attempt_no}</td>
                        <td>{attempt.state}</td>
                        <td>{when(attempt.started_at)}</td>
                        <td>{when(attempt.finished_at)}</td>
                        <td>{attempt.error_code ?? attempt.error_message ?? "—"}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
              <h3>模型调用</h3>
              {detail.data?.model_calls.length === 0 ? (
                <p className="muted text-sm">暂无模型调用</p>
              ) : (
                <table>
                  <thead>
                    <tr>
                      <th>调用</th>
                      <th>状态</th>
                      <th>用量</th>
                      <th>费用</th>
                    </tr>
                  </thead>
                  <tbody>
                    {detail.data?.model_calls.map((call) => (
                      <tr key={call.id}>
                        <td>{call.id}</td>
                        <td>{call.status}</td>
                        <td>{JSON.stringify(call.usage)}</td>
                        <td>
                          {call.cost.toFixed(4)} {call.currency}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
              <h3>工具回执</h3>
              {detail.data?.tool_receipts.length === 0 ? (
                <p className="muted text-sm">暂无工具回执</p>
              ) : (
                <table>
                  <thead>
                    <tr>
                      <th>调用</th>
                      <th>工具</th>
                      <th>状态</th>
                      <th>错误</th>
                    </tr>
                  </thead>
                  <tbody>
                    {detail.data?.tool_receipts.map((receipt) => (
                      <tr key={receipt.call_id}>
                        <td>{receipt.call_id}</td>
                        <td>{receipt.name}</td>
                        <td>{receipt.status}</td>
                        <td>{receipt.error_code ?? "—"}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
              {detail.data?.spec != null && (
                <>
                  <h3>冻结的 RunSpec</h3>
                  <pre>{JSON.stringify(detail.data?.spec, null, 2)}</pre>
                </>
              )}
              {detail.data?.input_versions !== null && detail.data?.input_versions !== undefined && (
                <>
                  <h3>输入版本</h3>
                  <pre>{JSON.stringify(detail.data?.input_versions, null, 2)}</pre>
                </>
              )}
              {detail.data?.result !== null && detail.data?.result !== undefined && (
                <>
                  <h3>交付结果</h3>
                  <pre>{JSON.stringify(detail.data?.result, null, 2)}</pre>
                </>
              )}
            </div>
          )}
        </section>
      )}
    </div>
  );
}
