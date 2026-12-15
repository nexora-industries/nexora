import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Inbox as InboxIcon, Play } from "lucide-react";
import { useState } from "react";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import {
  actionLabels,
  formatTime,
  statusLabels,
  taskModeLabels,
  taskStatusLabels,
} from "../lib/fields";
import type { Props } from "./members";

function InboxTaskActions({ entry }: { entry: Models["InboxEntry"] }) {
  const client = useQueryClient();
  const task = entry.task;
  const [returning, setReturning] = useState(false);
  const [target, setTarget] = useState(task.return_targets[0]?.key ?? "");
  const [reason, setReason] = useState("");
  const [transferring, setTransferring] = useState(false);
  const [transferTarget, setTransferTarget] = useState("");
  const members = useQuery({
    queryKey: ["member-options"],
    queryFn: async () => (await api.GET("/api/v1/member-options")).data,
  });
  const act = useMutation({
    mutationFn: async (action: string) => {
      const body: Models["TaskActionInput"] = {
        action,
        expected_task_version: task.version,
      };
      if (action === "return") {
        body.target_node_key = target;
        body.reason = reason;
      }
      if (action === "transfer") {
        body.assignee_membership_id = transferTarget;
      }
      return api.POST("/api/v1/projects/{id}/tasks/{task}/actions", {
        params: { path: { id: entry.task.project_id, task: task.id } },
        headers: { "Idempotency-Key": crypto.randomUUID() },
        body,
      });
    },
    onSuccess: async () => {
      setReturning(false);
      setReason("");
      setTransferring(false);
      setTransferTarget("");
      await client.invalidateQueries({ queryKey: ["inbox"] });
      await client.invalidateQueries({ queryKey: ["records"] });
      await client.invalidateQueries({ queryKey: ["record-detail"] });
    },
  });
  if (!task.allowed_actions.length) return null;
  return (
    <div className="task-actions">
      <div className="row gap-2 wrap">
        {task.allowed_actions
          .filter((action) => action !== "return" && action !== "transfer")
          .map((action) => (
            <Button
              key={action}
              variant={action === "claim" ? "default" : "outline"}
              disabled={act.isPending}
              onClick={() => {
                if (action === "terminate" && !window.confirm("确认终止该流程？")) return;
                act.mutate(action);
              }}
            >
              {actionLabels[action] ?? action}
            </Button>
          ))}
        {task.allowed_actions.includes("return") && (
          <Button variant="outline" onClick={() => setReturning(!returning)}>
            {actionLabels.return}
          </Button>
        )}
        {task.allowed_actions.includes("transfer") && (
          <Button variant="outline" onClick={() => setTransferring(!transferring)}>
            {actionLabels.transfer}
          </Button>
        )}
      </div>
      {returning && (
        <div className="return-form">
          <label>
            退回目标
            <select value={target} onChange={(event) => setTarget(event.target.value)}>
              {task.return_targets.map((item) => (
                <option key={item.key} value={item.key}>
                  {item.name}
                </option>
              ))}
            </select>
          </label>
          <label>
            退回原因
            <textarea
              rows={2}
              value={reason}
              placeholder="说明需要补充或修正的内容"
              onChange={(event) => setReason(event.target.value)}
            />
          </label>
          <Button
            disabled={!target || !reason.trim() || act.isPending}
            onClick={() => act.mutate("return")}
          >
            确认退回
          </Button>
        </div>
      )}
      {transferring && (
        <div className="return-form">
          <label>
            转交对象
            <select
              value={transferTarget}
              onChange={(event) => setTransferTarget(event.target.value)}
            >
              <option value="">选择项目成员</option>
              {members.data?.map((member) => (
                <option key={member.id} value={member.id}>
                  {member.name} · {member.username}
                </option>
              ))}
            </select>
          </label>
          <Button
            disabled={!transferTarget || act.isPending}
            onClick={() => act.mutate("transfer")}
          >
            确认转交
          </Button>
        </div>
      )}
      <Feedback error={act.error} />
    </div>
  );
}

function TaskCard({ entry }: { entry: Models["InboxEntry"] }) {
  const task = entry.task;
  return (
    <article className="task-card inbox-card">
      <div className="row gap-2 wrap">
        <span className="muted text-sm">{entry.project_name}</span>
        <strong>{task.flow_name}</strong>
        <span className="tag">{task.node_name}</span>
        <span className="tag">{taskModeLabels[task.mode] ?? task.mode}</span>
        <span className="tag">{taskStatusLabels[task.status] ?? task.status}</span>
        {task.assignee && <span className="muted text-xs">办理人 {task.assignee}</span>}
        {task.due_at && <span className="muted text-xs">期限 {formatTime(task.due_at)}</span>}
      </div>
      {entry.record_title && (
        <div className="inbox-record">
          <span className="tag">{statusLabels[entry.record_status ?? ""] ?? entry.record_status}</span>
          {entry.record_title}
        </div>
      )}
      {task.failure_reason && <p className="negative text-sm">失败原因：{task.failure_reason}</p>}
      <InboxTaskActions entry={entry} />
    </article>
  );
}

export function Inbox({ me }: Props) {
  const [project, setProject] = useState("");
  const [node, setNode] = useState("");
  const [due, setDue] = useState("");
  const projects = useQuery({
    queryKey: ["projects", "", "all"],
    queryFn: async () => (await api.GET("/api/v1/projects")).data,
    enabled: me.permissions.includes("projects"),
  });
  const inbox = useQuery({
    queryKey: ["inbox", project, node, due],
    queryFn: async () => {
      const dueBefore = due ? new Date(due).toISOString() : undefined;
      return (
        await api.GET("/api/v1/inbox", {
          params: {
            query: {
              project: project || undefined,
              node: node.trim() || undefined,
              due_before: dueBefore,
            },
          },
        })
      ).data;
    },
  });
  const allPending = inbox.data?.pending ?? [];
  const claimable = allPending.filter((entry) => entry.task.allowed_actions.includes("claim"));
  const pending = allPending.filter((entry) => !entry.task.allowed_actions.includes("claim"));
  const done = inbox.data?.done ?? [];
  return (
    <>
      <div className="page-head">
        <div>
          <h1>收件箱</h1>
          <p className="muted">待处理的流程任务、可认领任务和已办记录。</p>
        </div>
      </div>
      <div className="toolbar inbox-filters">
        {me.permissions.includes("projects") && (
          <label className="inline-default">
            项目
            <select
              aria-label="筛选项目"
              value={project}
              onChange={(event) => setProject(event.target.value)}
            >
              <option value="">全部项目</option>
              {projects.data?.map((item) => (
                <option key={item.id} value={item.id}>
                  {item.name}
                </option>
              ))}
            </select>
          </label>
        )}
        <label className="inline-default">
          节点
          <input
            aria-label="按节点筛选"
            placeholder="节点标识或名称"
            value={node}
            onChange={(event) => setNode(event.target.value)}
          />
        </label>
        <label className="inline-default">
          期限早于
          <input
            aria-label="按期限筛选"
            type="datetime-local"
            value={due}
            onChange={(event) => setDue(event.target.value)}
          />
        </label>
      </div>
      <Feedback error={inbox.error ?? projects.error} loading={inbox.isPending} />
      <section className="inbox-section">
        <h2>
          待认领 <span className="count">{claimable.length}</span>
        </h2>
        {claimable.length === 0 && !inbox.isPending && (
          <p className="muted text-sm">暂无可认领任务。</p>
        )}
        <div className="task-list">
          {claimable.map((entry) => (
            <TaskCard key={entry.task.id} entry={entry} />
          ))}
        </div>
      </section>
      <section className="inbox-section">
        <h2>
          待处理 <span className="count">{pending.length}</span>
        </h2>
        {pending.length === 0 && !inbox.isPending && (
          <div className="empty inbox-empty">
            <InboxIcon size={26} />
            <h2>没有待处理任务</h2>
            <p className="muted">发起流程后，任务会出现在这里。</p>
          </div>
        )}
        <div className="task-list">
          {pending.map((entry) => (
            <TaskCard key={entry.task.id} entry={entry} />
          ))}
        </div>
      </section>
      <section className="inbox-section">
        <h2>
          已办 <span className="count">{done.length}</span>
        </h2>
        {done.length === 0 && <p className="muted text-sm">暂无已办记录。</p>}
        {done.length > 0 && (
          <div className="records">
            <table>
              <thead>
                <tr>
                  <th>流程 / 节点</th>
                  <th>项目</th>
                  <th>我的操作</th>
                  <th>记录</th>
                  <th>处理时间</th>
                  <th>原因</th>
                </tr>
              </thead>
              <tbody>
                {done.map((entry) => (
                  <tr key={`${entry.task.id}-${entry.acted_at}`}>
                    <td>
                      <Play size={14} />
                      {entry.task.flow_name} · {entry.task.node_name}
                    </td>
                    <td>{entry.project_name}</td>
                    <td>{actionLabels[entry.last_action ?? ""] ?? entry.last_action}</td>
                    <td>{entry.record_title ?? "—"}</td>
                    <td>{formatTime(entry.acted_at)}</td>
                    <td>{entry.note ?? "—"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </>
  );
}
