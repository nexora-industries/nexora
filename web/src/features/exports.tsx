import { useQuery } from "@tanstack/react-query";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";

const statusText: Record<string, string> = {
  queued: "排队中",
  running: "导出中",
  completed: "已完成",
  failed: "失败",
};

export function ExportPanel({ repoId }: { repoId: string }) {
  const save = useSave(undefined, ["repository-exports"]);
  const exports = useQuery({
    queryKey: ["repository-exports", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/exports", {
          params: { path: { id: repoId } },
        })
      ).data ?? [],
  });
  return (
    <div className="repo-settings">
      <h3>仓库导出</h3>
      <p className="muted text-sm">
        导出 Git 历史、LFS、议题、合并请求、Wiki 与发行附件，附 manifest 校验清单；不包含令牌、密钥等凭据。
      </p>
      <Feedback error={save.error ?? exports.error} loading={exports.isPending} />
      <div className="row gap-2">
        <Button
          disabled={save.isPending}
          onClick={() =>
            save.mutate(async () => {
              await api.POST("/api/v1/repositories/{id}/exports", {
                params: { path: { id: repoId } },
                body: {},
              });
            })
          }
        >
          创建导出
        </Button>
      </div>
      <div className="record-table">
        <table>
          <thead>
            <tr>
              <th>状态</th>
              <th>大小</th>
              <th>SHA256</th>
              <th>创建</th>
              <th>完成</th>
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            {exports.data?.map((item) => (
              <tr key={item.id}>
                <td>{statusText[item.status] ?? item.status}</td>
                <td>{item.size}</td>
                <td className="mono">{item.sha256.slice(0, 16)}</td>
                <td>{formatTime(item.created_at)}</td>
                <td>{item.finished_at ? formatTime(item.finished_at) : "—"}</td>
                <td>
                  {item.status === "completed" && (
                    <a
                      href={`/api/v1/repositories/${repoId}/exports/${item.id}/download`}
                      target="_blank"
                      rel="noreferrer"
                    >
                      下载
                    </a>
                  )}
                  {item.error && <span className="muted text-sm">{item.error}</span>}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {exports.data?.length === 0 && <p className="muted text-sm">暂无导出任务。</p>}
      </div>
    </div>
  );
}
