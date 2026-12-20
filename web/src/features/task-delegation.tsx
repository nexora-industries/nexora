import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Bot } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { Feedback, Modal } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";

const statusLabels: Record<string, string> = {
  queued: "排队中",
  running: "智能体执行中",
  waiting_action: "待完成提交",
  succeeded: "已完成",
  failed: "委托失败",
  cancelled: "已取消",
};

const activeStatuses = new Set(["queued", "running", "waiting_action"]);

export function TaskDelegationActions({
  projectId,
  record,
  task,
}: {
  projectId: string;
  record: Models["RecordSummary"];
  task: Models["TaskView"];
}) {
  const client = useQueryClient();
  const [open, setOpen] = useState(false);
  const [agentId, setAgentId] = useState("");
  const [instruction, setInstruction] = useState("");
  const latest = task.latest_delegation;
  const active = latest ? activeStatuses.has(latest.status) : false;

  const invalidate = useCallback(async () => {
    await Promise.all([
      client.invalidateQueries({ queryKey: ["record-detail", projectId] }),
      client.invalidateQueries({ queryKey: ["records", projectId] }),
      client.invalidateQueries({ queryKey: ["inbox"] }),
    ]);
  }, [client, projectId]);

  useEffect(() => {
    if (!active) return;
    const timer = window.setInterval(() => void invalidate(), 3000);
    return () => window.clearInterval(timer);
  }, [active, invalidate]);

  const options = useQuery({
    queryKey: ["task-delegation-options", projectId, task.id, record.id, record.revision],
    enabled: open,
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/tasks/{task}/delegation-options", {
          params: {
            path: { id: projectId, task: task.id },
            query: { record_id: record.id },
          },
        })
      ).data,
  });

  const create = useMutation({
    mutationFn: async () => {
      const selected = agentId || options.data?.agents[0]?.id;
      if (!selected || !options.data) throw new Error("请选择智能体");
      return api.POST("/api/v1/projects/{id}/tasks/{task}/delegations", {
        params: { path: { id: projectId, task: task.id } },
        headers: { "Idempotency-Key": crypto.randomUUID() },
        body: {
          agent_id: selected,
          record_id: record.id,
          expected_task_version: options.data.task_version,
          expected_record_revision: options.data.record_revision,
          instruction,
        },
      });
    },
    onSuccess: async () => {
      setOpen(false);
      setInstruction("");
      await invalidate();
    },
  });

  const cancel = useMutation({
    mutationFn: async () => {
      if (!latest) return;
      return api.POST("/api/v1/projects/{id}/tasks/{task}/delegations/{delegation}/cancel", {
        params: { path: { id: projectId, task: task.id, delegation: latest.id } },
      });
    },
    onSuccess: invalidate,
  });

  if (!task.can_delegate && !latest) return null;
  const resultSummary = (latest?.result as { summary?: unknown } | null | undefined)?.summary;
  const summary = typeof resultSummary === "string" ? resultSummary : "";

  return (
    <>
      <div className="row gap-2 wrap items-center">
        {task.can_delegate && (
          <Button variant="outline" disabled={active} onClick={() => setOpen(true)}>
            <Bot size={16} /> 委托智能体
          </Button>
        )}
        {latest && (
          <span
            className={`status ${latest.status === "succeeded" ? "enabled" : ""}`}
            title={latest.error ?? summary}
          >
            {latest.agent_name} · {statusLabels[latest.status] ?? latest.status}
          </span>
        )}
        {active && latest && (
          <Button variant="ghost" disabled={cancel.isPending} onClick={() => cancel.mutate()}>
            取消委托
          </Button>
        )}
      </div>
      {latest?.error && <div className="muted text-sm mt-2">{latest.error}</div>}
      {summary && <div className="muted text-sm mt-2">{summary}</div>}
      <Feedback error={cancel.error} />
      {open && (
        <Modal
          title="委托智能体"
          close={() => setOpen(false)}
          busy={create.isPending}
          error={create.error ?? options.error}
          submit="确认委托"
          onSave={() => create.mutate()}
        >
          <div className="muted text-sm">
            当前节点：{task.node_name}；完成后动作：
            {options.data?.completion_action === "approve" ? "审核通过" : "提交"}。
            智能体将直接办理任务并调用完成工具推进流程。
          </div>
          <div className="muted text-sm">
            工作空间：你在当前项目中的个人目录（本次使用隔离工作副本）。
          </div>
          {options.isLoading ? (
            <Feedback error={null} loading />
          ) : options.data?.agents.length ? (
            <label>
              智能体
              <select
                value={agentId || options.data.agents[0]?.id || ""}
                onChange={(event) => setAgentId(event.target.value)}
              >
                {options.data.agents.map((agent) => (
                  <option key={agent.id} value={agent.id}>
                    {agent.name}
                    {agent.description ? ` · ${agent.description}` : ""}
                  </option>
                ))}
              </select>
            </label>
          ) : (
            <p role="alert" className="negative">
              当前项目没有可用的智能体，请先在项目设置中启用。
            </p>
          )}
          <label>
            补充要求
            <textarea
              rows={4}
              maxLength={4000}
              value={instruction}
              placeholder="可选，补充办理目标、成果形式或注意事项"
              onChange={(event) => setInstruction(event.target.value)}
            />
          </label>
        </Modal>
      )}
    </>
  );
}
