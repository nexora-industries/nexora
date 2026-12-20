import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";

export function RenamePanel({ repo }: { repo: Models["RepositorySummary"] }) {
  const [namespace, setNamespace] = useState(repo.namespace);
  const [path, setPath] = useState(repo.path);
  const [retentionDays, setRetentionDays] = useState("30");
  const [preview, setPreview] = useState<{ namespace: string; path: string } | null>(null);
  const save = useSave(undefined, ["repository-rename-impact"], ["repository-path-aliases"], ["repositories"]);
  const moved = namespace.trim() !== repo.namespace || path.trim() !== repo.path;
  const impact = useQuery({
    queryKey: ["repository-rename-impact", repo.id, preview?.namespace, preview?.path],
    enabled: preview !== null,
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/rename-impact", {
          params: {
            path: { id: repo.id },
            query: { namespace: preview?.namespace, path: preview?.path },
          },
        })
      ).data,
  });
  const aliases = useQuery({
    queryKey: ["repository-path-aliases", repo.id],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/path-aliases", {
          params: { path: { id: repo.id } },
        })
      ).data ?? [],
  });
  return (
    <div className="repo-settings">
      <h3>改名与迁移</h3>
      <p className="muted text-sm">
        改名或迁移到租户内其他命名空间时保留仓库 ID；旧路径在保留期内继续解析克隆地址，且不能分配给其他仓库。
      </p>
      <div className="row gap-2">
        <label>
          命名空间
          <input value={namespace} onChange={(event) => setNamespace(event.target.value)} />
        </label>
        <label>
          访问路径
          <input value={path} onChange={(event) => setPath(event.target.value)} />
        </label>
        <label>
          旧路径保留天数
          <input
            type="number"
            min={1}
            max={365}
            value={retentionDays}
            onChange={(event) => setRetentionDays(event.target.value)}
          />
        </label>
        <Button
          variant="outline"
          disabled={!moved || save.isPending}
          onClick={() => setPreview({ namespace: namespace.trim(), path: path.trim() })}
        >
          预览影响
        </Button>
      </div>
      <Feedback error={save.error ?? impact.error} loading={impact.isPending && preview !== null} />
      {preview && impact.data && (
        <div className="card">
          <p>
            {impact.data.old_full_name} → {impact.data.new_full_name}
          </p>
          <p className="mono text-sm">{impact.data.new_clone_url}</p>
          <p className="mono text-sm">{impact.data.new_ssh_url}</p>
          <p className="text-sm">
            成员 {impact.data.members.length} 人（迁移后保持不变）；镜像 {impact.data.mirrors.length} 个；
            流水线 {impact.data.pipelines.length} 个；关联项目 {impact.data.projects.length} 个。
          </p>
          {impact.data.projects.length > 0 && (
            <p className="muted text-sm">
              关联项目：{impact.data.projects.map((project) => project.project_name).join("、")}
            </p>
          )}
          {!impact.data.path_available && (
            <p className="text-sm">{impact.data.blockers.join("；")}</p>
          )}
          <div className="row gap-2">
            <Button
              disabled={!impact.data.path_available || save.isPending}
              onClick={() =>
                save.mutate(async () => {
                  await api.PATCH("/api/v1/repositories/{id}", {
                    params: { path: { id: repo.id } },
                    body: {
                      namespace: preview.namespace,
                      path: preview.path,
                      alias_retention_days: Number(retentionDays) || 30,
                    },
                  });
                  setPreview(null);
                })
              }
            >
              确认迁移
            </Button>
            <Button variant="outline" onClick={() => setPreview(null)}>
              取消
            </Button>
          </div>
        </div>
      )}
      <div className="record-table">
        <table>
          <thead>
            <tr>
              <th>旧命名空间</th>
              <th>旧路径</th>
              <th>保留至</th>
              <th>创建</th>
            </tr>
          </thead>
          <tbody>
            {aliases.data?.map((alias) => (
              <tr key={alias.id}>
                <td>{alias.namespace}</td>
                <td>{alias.path}</td>
                <td>{formatTime(alias.expires_at)}</td>
                <td>{formatTime(alias.created_at)}</td>
              </tr>
            ))}
          </tbody>
        </table>
        {aliases.data?.length === 0 && <p className="muted text-sm">暂无旧路径保留。</p>}
      </div>
    </div>
  );
}
