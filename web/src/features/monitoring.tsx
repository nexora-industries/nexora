import { useQuery } from "@tanstack/react-query";
import { Plus } from "lucide-react";
import { useState } from "react";
import { Feedback, field, Modal, Table } from "../components/common";
import { Button } from "../components/ui/button";
import { api, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";

type NumericMetric =
  | "pending_tasks"
  | "failed_tasks"
  | "overdue_tasks"
  | "overdue_waits"
  | "queued_jobs"
  | "active_jobs"
  | "uncertain_jobs"
  | "offline_runners"
  | "agent_runs_24h"
  | "agent_failures_24h"
  | "integration_events_24h"
  | "denied_actions_24h";

type DurationMetric =
  | "avg_pending_task_minutes"
  | "oldest_pending_task_minutes"
  | "avg_waiting_minutes"
  | "oldest_waiting_minutes"
  | "oldest_queued_job_minutes";

const metricCards: { key: NumericMetric; label: string }[] = [
  { key: "pending_tasks", label: "待办任务" },
  { key: "failed_tasks", label: "失败任务" },
  { key: "overdue_tasks", label: "逾期任务" },
  { key: "overdue_waits", label: "逾期等待" },
  { key: "queued_jobs", label: "排队任务" },
  { key: "active_jobs", label: "执行中任务" },
  { key: "uncertain_jobs", label: "待核对任务" },
  { key: "offline_runners", label: "失联节点" },
  { key: "agent_runs_24h", label: "24h 智能体运行" },
  { key: "agent_failures_24h", label: "24h 智能体失败" },
  { key: "integration_events_24h", label: "24h 外部事件" },
  { key: "denied_actions_24h", label: "24h 无权限操作" },
];

const durationCards: { key: DurationMetric; label: string }[] = [
  { key: "avg_pending_task_minutes", label: "平均待办时长" },
  { key: "oldest_pending_task_minutes", label: "最长待办时长" },
  { key: "avg_waiting_minutes", label: "平均等待时长" },
  { key: "oldest_waiting_minutes", label: "最长等待时长" },
  { key: "oldest_queued_job_minutes", label: "队列最久等待" },
];

export function MonitoringPanel() {
  const metrics = useQuery({
    queryKey: ["metrics"],
    queryFn: async () => (await api.GET("/api/v1/metrics")).data,
  });
  const backups = useQuery({
    queryKey: ["backup-runs"],
    queryFn: async () => (await api.GET("/api/v1/backup-runs")).data,
  });
  const [open, setOpen] = useState(false);
  const save = useSave(undefined, ["backup-runs"], ["metrics"]);
  const data = metrics.data;
  return (
    <>
      <div className="record-tools">
        <span className="muted text-sm">
          {metrics.data ? `生成时间 ${formatTime(metrics.data.generated_at)}` : "运行监控"}
        </span>
        <Button
          className="ml-auto"
          onClick={() => {
            save.reset();
            setOpen(true);
          }}
        >
          <Plus size={15} />
          登记备份结果
        </Button>
      </div>
      <Feedback error={metrics.error} loading={metrics.isPending} />
      {data && (
        <>
          <div className="stats-grid">
            {metricCards.map((card) => (
              <div key={card.key}>
                <span>{card.label}</span>
                <strong>{data[card.key]}</strong>
              </div>
            ))}
          </div>
          <div className="stats-grid">
            {durationCards.map((card) => (
              <div key={card.key}>
                <span>{card.label}</span>
                <strong>
                  {data[card.key] == null ? "—" : `${data[card.key]?.toFixed(1)} 分钟`}
                </strong>
              </div>
            ))}
          </div>
          <div className="stats-grid">
            <div>
              <span>最近备份成功</span>
              <strong>
                {data.backup_last_success_at
                  ? formatTime(data.backup_last_success_at)
                  : "—"}
              </strong>
            </div>
            <div>
              <span>最近备份失败</span>
              <strong>
                {data.backup_last_failure_at
                  ? formatTime(data.backup_last_failure_at)
                  : "—"}
              </strong>
            </div>
            <div>
              <span>近 30 天模型费用</span>
              <strong>
                {data.model_cost_30d.length
                  ? data.model_cost_30d
                      .map((cost) => `${cost.cost} ${cost.currency}`)
                      .join(" / ")
                  : "0"}
              </strong>
            </div>
          </div>
        </>
      )}
      <div className="record-tools mt-4">
        <h3>备份记录</h3>
      </div>
      <Feedback error={backups.error} loading={backups.isPending} />
      <Table
        kind="backups"
        heads={["结果", "位置", "备注", "开始时间", "完成时间"]}
        empty={backups.data?.length === 0}
      >
        {backups.data?.map((backup) => (
          <tr key={backup.id}>
            <td>
              <span className={backup.status === "success" ? "status enabled" : "status"}>
                {backup.status === "success" ? "成功" : "失败"}
              </span>
            </td>
            <td className="truncate max-w-64">{backup.location || "—"}</td>
            <td className="truncate max-w-64">{backup.note || "—"}</td>
            <td>{formatTime(backup.started_at)}</td>
            <td>{formatTime(backup.finished_at)}</td>
          </tr>
        ))}
      </Table>
      <Feedback error={save.error} />
      {open && (
        <Modal
          title="登记备份结果"
          close={() => setOpen(false)}
          busy={save.isPending}
          error={save.error}
          onSave={(data) =>
            save.mutate(
              () =>
                api.POST("/api/v1/backup-runs", {
                  body: {
                    status: field(data, "status"),
                    location: field(data, "location"),
                    note: field(data, "note"),
                  },
                }),
              { onSuccess: () => setOpen(false) },
            )
          }
        >
          <label>
            备份结果
            <select name="status" defaultValue="success">
              <option value="success">成功</option>
              <option value="failed">失败</option>
            </select>
          </label>
          <label>
            备份位置
            <input name="location" maxLength={300} placeholder="备份文件或对象存储位置" />
          </label>
          <label>
            备注
            <textarea name="note" rows={2} maxLength={500} />
          </label>
        </Modal>
      )}
    </>
  );
}
