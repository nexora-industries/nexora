import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Feedback } from "../components/common";
import { usePrompt } from "../components/dialog-provider";
import { Button } from "../components/ui/button";
import { api, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";

const versionStatusText: Record<string, string> = {
  active: "可用",
  deprecated: "已弃用",
  withdrawn: "已撤回",
};

export function PackagesPanel({ repoId, canManage }: { repoId: string; canManage: boolean }) {
  const [selected, setSelected] = useState<string | null>(null);
  const [kind, setKind] = useState("npm");
  const [name, setName] = useState("");
  const [version, setVersion] = useState("");
  const [description, setDescription] = useState("");
  const [manifest, setManifest] = useState("{}");
  const [artifact, setArtifact] = useState("");
  const save = useSave(undefined, ["packages"], ["package"]);
  const prompt = usePrompt();
  const packages = useQuery({
    queryKey: ["packages", repoId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}/packages", { params: { path: { id: repoId } } }))
        .data ?? [],
  });
  const detail = useQuery({
    queryKey: ["package", repoId, selected],
    queryFn: async () => {
      if (!selected) return null;
      return (
        await api.GET("/api/v1/repositories/{id}/packages/{package_id}", {
          params: { path: { id: repoId, package_id: selected } },
        })
      ).data;
    },
    enabled: Boolean(selected),
  });
  return (
    <div className="repo-panel">
      <Feedback error={save.error} />
      <div className="repo-issue">
        <h3>发布包版本</h3>
        <p className="muted text-sm">
          包版本只能从流水线制品发布，版本号不可覆盖；撤回或弃用保留构建来源与历史记录。
        </p>
        <div className="row gap-2">
          <label>
            类型
            <select value={kind} onChange={(event) => setKind(event.target.value)}>
              <option value="npm">npm</option>
              <option value="container">容器镜像</option>
              <option value="generic">通用</option>
              <option value="maven">Maven</option>
              <option value="pypi">PyPI</option>
              <option value="cargo">Cargo</option>
              <option value="nuget">NuGet</option>
            </select>
          </label>
          <label>
            名称
            <input value={name} onChange={(event) => setName(event.target.value)} />
          </label>
          <label>
            版本
            <input value={version} onChange={(event) => setVersion(event.target.value)} />
          </label>
        </div>
        <div className="row gap-2">
          <label>
            说明
            <input
              value={description}
              onChange={(event) => setDescription(event.target.value)}
            />
          </label>
          <label>
            制品 ID
            <input value={artifact} onChange={(event) => setArtifact(event.target.value)} />
          </label>
        </div>
        <textarea
          aria-label="包清单"
          className="repo-rules mono"
          rows={3}
          value={manifest}
          onChange={(event) => setManifest(event.target.value)}
        />
        {canManage && (
          <Button
            disabled={save.isPending || !name.trim() || !version.trim() || !artifact.trim()}
            onClick={() =>
              save.mutate(async () => {
                const parsed = JSON.parse(manifest || "{}");
                const response = await api.POST("/api/v1/repositories/{id}/packages", {
                  params: { path: { id: repoId } },
                  body: {
                    kind,
                    name,
                    version,
                    description,
                    manifest: parsed,
                    artifact_id: artifact,
                  },
                });
                if (response.data?.package_id) setSelected(response.data.package_id);
                setName("");
                setVersion("");
                setDescription("");
                setManifest("{}");
                setArtifact("");
              })
            }
          >
            发布版本
          </Button>
        )}
      </div>
      {selected && (
        <div className="repo-issue">
          <button type="button" className="link-button" onClick={() => setSelected(null)}>
            返回包列表
          </button>
          <Feedback error={detail.error} loading={detail.isPending} />
          {detail.data && (
            <>
              <h3>
                {detail.data.name} · {detail.data.kind}
              </h3>
              <div className="record-table">
                <table>
                  <thead>
                    <tr>
                      <th>版本</th>
                      <th>状态</th>
                      <th>来源构建</th>
                      <th>提交</th>
                      <th>摘要</th>
                      <th>创建</th>
                      <th>操作</th>
                    </tr>
                  </thead>
                  <tbody>
                    {detail.data.versions.map((item) => (
                      <tr key={item.id}>
                        <td>
                          <a
                            href={`/api/v1/repositories/${repoId}/packages/${selected}/versions/${item.id}/download`}
                            target="_blank"
                            rel="noreferrer"
                          >
                            {item.version}
                          </a>
                        </td>
                        <td>{versionStatusText[item.status] ?? item.status}</td>
                        <td className="mono">{item.source_run_id.slice(0, 8)}</td>
                        <td className="mono">{item.source_commit_oid.slice(0, 10)}</td>
                        <td className="mono">{item.sha256.slice(0, 12)}</td>
                        <td>{formatTime(item.created_at)}</td>
                        <td>
                          {canManage && item.status === "active" && (
                            <>
                              <button
                                type="button"
                                className="link-button"
                                onClick={async () => {
                                  const message = await prompt({
                                    title: "弃用版本",
                                    description: `版本 ${item.version} 将被标记为已弃用。`,
                                    label: "弃用说明",
                                    confirmText: "弃用",
                                  });
                                  if (message === null) return;
                                  save.mutate(async () => {
                                    await api.POST(
                                      "/api/v1/repositories/{id}/packages/{package_id}/versions/{version_id}/deprecate",
                                      {
                                        params: {
                                          path: {
                                            id: repoId,
                                            package_id: selected,
                                            version_id: item.id,
                                          },
                                        },
                                        body: { message },
                                      },
                                    );
                                  });
                                }}
                              >
                                弃用
                              </button>
                              <button
                                type="button"
                                className="link-button"
                                onClick={() =>
                                  save.mutate(async () => {
                                    await api.POST(
                                      "/api/v1/repositories/{id}/packages/{package_id}/versions/{version_id}/withdraw",
                                      {
                                        params: {
                                          path: {
                                            id: repoId,
                                            package_id: selected,
                                            version_id: item.id,
                                          },
                                        },
                                      },
                                    );
                                  })
                                }
                              >
                                撤回
                              </button>
                            </>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </>
          )}
        </div>
      )}
      <div className="repo-issue">
        <h3>包</h3>
        <Feedback error={packages.error} loading={packages.isPending} />
        <div className="record-table">
          <table>
            <thead>
              <tr>
                <th>名称</th>
                <th>类型</th>
                <th>最新版本</th>
                <th>版本数</th>
                <th>已撤回</th>
                <th>已弃用</th>
                <th>更新时间</th>
              </tr>
            </thead>
            <tbody>
              {packages.data?.map((item) => (
                <tr key={item.id}>
                  <td>
                    <button
                      type="button"
                      className="link-button"
                      onClick={() => setSelected(item.id)}
                    >
                      {item.name}
                    </button>
                  </td>
                  <td>{item.kind}</td>
                  <td>{item.latest_version ?? "—"}</td>
                  <td>{item.version_count}</td>
                  <td>{item.withdrawn_count}</td>
                  <td>{item.deprecated_count}</td>
                  <td>{formatTime(item.updated_at)}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {packages.data?.length === 0 && <p className="text-center p-8 muted">暂无包</p>}
        </div>
      </div>
    </div>
  );
}
