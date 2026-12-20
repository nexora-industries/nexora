import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Feedback, Table } from "../components/common";
import { useConfirm } from "../components/dialog-provider";
import { Button } from "../components/ui/button";
import { api, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";

export function TemplateCatalogPanel({ canAdmin }: { canAdmin: boolean }) {
  const save = useSave(undefined, ["repository-templates"]);
  const confirm = useConfirm();
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [repositoryId, setRepositoryId] = useState("");
  const [sourceRef, setSourceRef] = useState("");
  const templates = useQuery({
    queryKey: ["repository-templates"],
    queryFn: async () => (await api.GET("/api/v1/repository-templates")).data ?? [],
  });
  const repositories = useQuery({
    queryKey: ["repositories", "template-repository-options"],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories", { params: { query: {} } })).data ?? [],
    enabled: canAdmin,
  });
  return (
    <div className="repo-panel">
      <p className="muted text-sm">
        仓库模板目录由租户管理员维护。用户创建仓库时可从目录选择模板并复制其指定引用的文件树；模板不继承历史、成员、凭据或运行记录。
      </p>
      {canAdmin && (
        <div className="repo-issue">
          <h3>新增仓库模板</h3>
          <div className="row gap-2">
            <label>
              模板名称
              <input value={name} onChange={(event) => setName(event.target.value)} maxLength={80} />
            </label>
            <label>
              源仓库
              <select
                value={repositoryId}
                onChange={(event) => setRepositoryId(event.target.value)}
              >
                <option value="">选择仓库</option>
                {repositories.data?.map((repo) => (
                  <option key={repo.id} value={repo.id}>
                    {repo.full_name}
                  </option>
                ))}
              </select>
            </label>
            <label>
              模板引用
              <input
                value={sourceRef}
                onChange={(event) => setSourceRef(event.target.value)}
                placeholder="默认分支"
              />
            </label>
            <label>
              说明
              <input
                value={description}
                onChange={(event) => setDescription(event.target.value)}
                maxLength={500}
              />
            </label>
            <Button
              disabled={save.isPending || !name.trim() || !repositoryId}
              onClick={() =>
                save.mutate(async () => {
                  await api.POST("/api/v1/repository-templates", {
                    body: {
                      name: name.trim(),
                      description: description.trim() || undefined,
                      repository_id: repositoryId,
                      source_ref: sourceRef.trim() || undefined,
                    },
                  });
                  setName("");
                  setDescription("");
                  setRepositoryId("");
                  setSourceRef("");
                })
              }
            >
              创建模板
            </Button>
          </div>
        </div>
      )}
      <Feedback
        error={templates.error ?? repositories.error ?? save.error}
        loading={templates.isPending}
      />
      <Table
        kind="repository-templates"
        heads={[
          "模板",
          "源仓库",
          "引用",
          "状态",
          "更新时间",
          ...(canAdmin ? ["操作"] : []),
        ]}
        empty={templates.data?.length === 0}
        emptyText="暂无仓库模板。"
      >
        {templates.data?.map((template) => (
          <tr key={template.id}>
            <td>
              {template.name}
              <div className="muted text-xs">{template.description || "暂无说明"}</div>
            </td>
            <td>{template.source_repository_full_name}</td>
            <td className="mono">{template.source_ref || "默认分支"}</td>
            <td>{template.active ? "启用" : "停用"}</td>
            <td>{formatTime(template.updated_at)}</td>
            {canAdmin && (
              <td>
                <button
                  type="button"
                  className="link-button"
                  disabled={save.isPending}
                  onClick={() =>
                    save.mutate(async () => {
                      await api.PATCH("/api/v1/repository-templates/{id}", {
                        params: { path: { id: template.id } },
                        body: { active: !template.active },
                      });
                    })
                  }
                >
                  {template.active ? "停用" : "启用"}
                </button>
                <button
                  type="button"
                  className="link-button"
                  disabled={save.isPending}
                  onClick={async () => {
                    const confirmed = await confirm({
                      title: `确认删除模板「${template.name}」？`,
                      confirmText: "删除模板",
                      destructive: true,
                    });
                    if (confirmed) {
                      save.mutate(async () => {
                        await api.DELETE("/api/v1/repository-templates/{id}", {
                          params: { path: { id: template.id } },
                        });
                      });
                    }
                  }}
                >
                  删除
                </button>
              </td>
            )}
          </tr>
        ))}
      </Table>
    </div>
  );
}
