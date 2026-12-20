import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Feedback } from "../components/common";
import { usePrompt } from "../components/dialog-provider";
import { Button } from "../components/ui/button";
import { api, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";

const kindText: Record<string, string> = {
  secret: "敏感信息",
  dependency: "依赖",
  code: "代码",
};

const severityText: Record<string, string> = {
  low: "低",
  medium: "中",
  high: "高",
  critical: "严重",
};

const stateText: Record<string, string> = {
  open: "待处理",
  resolved: "已修复",
  dismissed: "已豁免",
};

export function SecurityPanel({ repoId, canMaintain }: { repoId: string; canMaintain: boolean }) {
  const [scanKind, setScanKind] = useState("secret");
  const save = useSave(undefined, ["security-summary"], ["security-alerts"]);
  const prompt = usePrompt();
  const summary = useQuery({
    queryKey: ["security-summary", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/security/summary", {
          params: { path: { id: repoId } },
        })
      ).data,
  });
  const alerts = useQuery({
    queryKey: ["security-alerts", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/security/alerts", {
          params: { path: { id: repoId } },
        })
      ).data ?? [],
  });
  return (
    <div className="repo-panel">
      <Feedback error={save.error} />
      {summary.data && (
        <div className="repo-issue">
          <h3>安全概况</h3>
          <p>
            待处理 {summary.data.open_total} · 敏感信息 {summary.data.open_secret} · 依赖{" "}
            {summary.data.open_dependency} · 代码 {summary.data.open_code} · 高危及以上{" "}
            {summary.data.high_or_critical_open} · 已修复 {summary.data.resolved} · 已豁免{" "}
            {summary.data.dismissed}
          </p>
          {summary.data.latest_scan && (
            <p className="muted text-sm">
              最近扫描：{kindText[summary.data.latest_scan.kind] ?? summary.data.latest_scan.kind} ·{" "}
              {summary.data.latest_scan.commit_oid.slice(0, 10)} · 发现{" "}
              {summary.data.latest_scan.findings_count} 项 ·{" "}
              {formatTime(summary.data.latest_scan.created_at)}
            </p>
          )}
        </div>
      )}
      {canMaintain && (
        <div className="repo-issue">
          <h3>执行扫描</h3>
          <div className="row gap-2">
            <label>
              类型
              <select
                value={scanKind}
                onChange={(event) => setScanKind(event.target.value)}
              >
                <option value="secret">敏感信息</option>
              </select>
            </label>
            <Button
              disabled={save.isPending}
              onClick={() =>
                save.mutate(async () => {
                  await api.POST("/api/v1/repositories/{id}/security/scans", {
                    params: { path: { id: repoId } },
                    body: { kind: scanKind },
                  });
                })
              }
            >
              扫描默认分支
            </Button>
          </div>
          <p className="muted text-sm">
            依赖与代码扫描结果可由外部工具通过同一接口上报 findings；敏感信息扫描会为每个疑似凭据生成告警。
          </p>
        </div>
      )}
      <div className="repo-issue">
        <h3>安全告警</h3>
        <Feedback error={alerts.error} loading={alerts.isPending} />
        <div className="record-table">
          <table>
            <thead>
              <tr>
                <th>类型</th>
                <th>级别</th>
                <th>标题</th>
                <th>位置</th>
                <th>状态</th>
                <th>负责人</th>
                <th>更新</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              {alerts.data?.map((alert) => (
                <tr key={alert.id}>
                  <td>{kindText[alert.kind] ?? alert.kind}</td>
                  <td>{severityText[alert.severity] ?? alert.severity}</td>
                  <td>{alert.title}</td>
                  <td className="mono">
                    {alert.path || "—"}
                    {alert.line ? `:${alert.line}` : ""}
                  </td>
                  <td>{stateText[alert.state] ?? alert.state}</td>
                  <td>{alert.assignee_username ?? "—"}</td>
                  <td>{formatTime(alert.updated_at)}</td>
                  <td>
                    {canMaintain && alert.state !== "resolved" && (
                      <button
                        type="button"
                        className="link-button"
                        onClick={() =>
                          save.mutate(async () => {
                            await api.PATCH(
                              "/api/v1/repositories/{id}/security/alerts/{alert_id}",
                              {
                                params: { path: { id: repoId, alert_id: alert.id } },
                                body: { state: "resolved" },
                              },
                            );
                          })
                        }
                      >
                        标记修复
                      </button>
                    )}
                    {canMaintain && alert.state !== "dismissed" && (
                      <button
                        type="button"
                        className="link-button"
                        onClick={async () => {
                          const reason = await prompt({
                            title: "豁免安全告警",
                            description: "填写豁免理由，豁免将在 30 天后到期。",
                            label: "豁免理由",
                            placeholder: "请输入豁免理由",
                            confirmText: "确认豁免",
                            required: true,
                          });
                          if (!reason) return;
                          save.mutate(async () => {
                            await api.PATCH(
                              "/api/v1/repositories/{id}/security/alerts/{alert_id}",
                              {
                                params: { path: { id: repoId, alert_id: alert.id } },
                                body: {
                                  state: "dismissed",
                                  waiver_reason: reason,
                                  waiver_expires_at: new Date(
                                    Date.now() + 30 * 24 * 60 * 60 * 1000,
                                  ).toISOString(),
                                },
                              },
                            );
                          });
                        }}
                      >
                        豁免
                      </button>
                    )}
                    {canMaintain && (
                      <button
                        type="button"
                        className="link-button"
                        onClick={async () => {
                          const assignee = await prompt({
                            title: "指派负责人",
                            description: "留空则取消指派。",
                            label: "负责人用户名",
                            confirmText: "确认",
                          });
                          if (assignee === null) return;
                          save.mutate(async () => {
                            await api.PATCH(
                              "/api/v1/repositories/{id}/security/alerts/{alert_id}",
                              {
                                params: { path: { id: repoId, alert_id: alert.id } },
                                body: { assignee },
                              },
                            );
                          });
                        }}
                      >
                        指派
                      </button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {alerts.data?.length === 0 && <p className="text-center p-8 muted">暂无安全告警</p>}
        </div>
      </div>
    </div>
  );
}

export function StatsPanel({ repoId }: { repoId: string }) {
  const stats = useQuery({
    queryKey: ["stats", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/stats", {
          params: { path: { id: repoId } },
        })
      ).data,
  });
  const formatBytes = (value: number) => {
    if (value >= 1024 * 1024 * 1024) return `${(value / 1024 / 1024 / 1024).toFixed(2)} GB`;
    if (value >= 1024 * 1024) return `${(value / 1024 / 1024).toFixed(2)} MB`;
    if (value >= 1024) return `${(value / 1024).toFixed(2)} KB`;
    return `${value} B`;
  };
  return (
    <div className="repo-panel">
      <Feedback error={stats.error} loading={stats.isPending} />
      {stats.data && (
        <>
          <div className="repo-issue">
            <h3>提交与贡献</h3>
            <p>
              总提交 {stats.data.commit_total} · 近 30 天提交 {stats.data.recent_commits_30d}
            </p>
            <div className="row gap-2">
              {stats.data.commit_frequency.map((item) => (
                <span key={item.date} className="status" title={item.date}>
                  {item.date.slice(5)}：{item.commits}
                </span>
              ))}
            </div>
            <h3>贡献者</h3>
            <div className="row gap-2">
              {stats.data.contributors.map((item) => (
                <span key={item.name} className="status">
                  {item.name} · {item.commits}
                </span>
              ))}
              {stats.data.contributors.length === 0 && (
                <span className="muted text-sm">暂无贡献者数据</span>
              )}
            </div>
          </div>
          <div className="repo-issue">
            <h3>合并请求</h3>
            <p>
              总计 {stats.data.pull_requests.total} · 开放 {stats.data.pull_requests.open} · 已合并{" "}
              {stats.data.pull_requests.merged} · 已关闭 {stats.data.pull_requests.closed}
            </p>
            <p className="muted text-sm">
              平均首次评审等待 {Math.round(stats.data.pull_requests.avg_review_wait_seconds)} 秒 ·
              平均合并耗时 {Math.round(stats.data.pull_requests.avg_merge_seconds)} 秒
            </p>
          </div>
          <div className="repo-issue">
            <h3>构建</h3>
            <p>
              总运行 {stats.data.builds.total} · 成功 {stats.data.builds.success} · 失败{" "}
              {stats.data.builds.failure} · 已取消 {stats.data.builds.cancelled} · 成功率{" "}
              {stats.data.builds.success_rate.toFixed(1)}%
            </p>
          </div>
          <div className="repo-issue">
            <h3>存储用量</h3>
            <p>
              Git {formatBytes(stats.data.storage.git_bytes)} · LFS{" "}
              {formatBytes(stats.data.storage.lfs_bytes)} · 制品{" "}
              {formatBytes(stats.data.storage.artifact_bytes)} · 包{" "}
              {formatBytes(stats.data.storage.package_bytes)} · 发行附件{" "}
              {formatBytes(stats.data.storage.release_bytes)} · 缓存{" "}
              {formatBytes(stats.data.storage.cache_bytes)} · 合计{" "}
              {formatBytes(stats.data.storage.total_bytes)} / 配额{" "}
              {formatBytes(stats.data.storage.quota_bytes)}
            </p>
          </div>
        </>
      )}
    </div>
  );
}
