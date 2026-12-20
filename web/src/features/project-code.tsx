import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Feedback } from "../components/common";
import { useConfirm } from "../components/dialog-provider";
import { Button } from "../components/ui/button";
import { api } from "../lib/api";

const statusText: Record<string, string> = {
  active: "已关联",
  pending_project: "待项目确认",
  pending_repository: "待仓库管理员确认",
};

export function ProjectCodePanel({
  projectId,
  role,
}: {
  projectId: string;
  role: string;
}) {
  const client = useQueryClient();
  const confirm = useConfirm();
  const [repositoryId, setRepositoryId] = useState("");
  const [targetBranch, setTargetBranch] = useState("");
  const [isDefault, setIsDefault] = useState(false);
  const [requireEvidence, setRequireEvidence] = useState(false);
  const owner = role === "owner";
  const repositories = useQuery({
    queryKey: ["repositories", "project-code-options"],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories", { params: { query: {} } })).data ?? [],
  });
  const links = useQuery({
    queryKey: ["project-code-repositories", projectId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/repositories", {
          params: { path: { id: projectId } },
        })
      ).data ?? [],
  });
  const refresh = async () => {
    await client.invalidateQueries({ queryKey: ["project-code-repositories", projectId] });
    await client.invalidateQueries({ queryKey: ["project-code", projectId] });
  };
  const link = useMutation({
    mutationFn: async () =>
      api.POST("/api/v1/projects/{id}/repositories", {
        params: { path: { id: projectId } },
        body: {
          repository_id: repositoryId,
          target_branch: targetBranch.trim() || undefined,
          is_default: isDefault,
          require_hosted_evidence: requireEvidence,
        },
      }),
    onSuccess: async () => {
      setRepositoryId("");
      setTargetBranch("");
      setIsDefault(false);
      setRequireEvidence(false);
      await refresh();
    },
  });
  const confirmLink = useMutation({
    mutationFn: async (repoId: string) =>
      api.POST("/api/v1/projects/{id}/repositories/{repository_id}/confirm", {
        params: { path: { id: projectId, repository_id: repoId } },
      }),
    onSuccess: refresh,
  });
  const unlink = useMutation({
    mutationFn: async (repoId: string) =>
      api.DELETE("/api/v1/projects/{id}/repositories/{repository_id}", {
        params: { path: { id: projectId, repository_id: repoId } },
      }),
    onSuccess: refresh,
  });
  const used = new Set(links.data?.map((item) => item.repository_id));
  return (
    <section className="project-content settings-panel">
      <p className="muted text-sm">
        项目负责人发起关联；项目负责人和仓库管理员分别确认，具备两项权限时可一次完成。仓库关联保留仓库 ID，解除关联前请核对未完成的评审和提测。
      </p>
      <Feedback
        error={
          links.error ??
          repositories.error ??
          link.error ??
          confirmLink.error ??
          unlink.error
        }
        loading={links.isPending}
      />
      {owner && (
        <div className="row gap-2 settings-add-member">
          <label className="flex-1">
            <span className="form-label">仓库</span>
            <select value={repositoryId} onChange={(event) => setRepositoryId(event.target.value)}>
              <option value="">选择可读仓库</option>
              {repositories.data
                ?.filter((repo) => !used.has(repo.id))
                .map((repo) => (
                  <option key={repo.id} value={repo.id}>
                    {repo.full_name} · {repo.visibility}
                  </option>
                ))}
            </select>
          </label>
          <label>
            <span className="form-label">目标分支</span>
            <input
              value={targetBranch}
              onChange={(event) => setTargetBranch(event.target.value)}
              placeholder="默认分支"
            />
          </label>
          <label className="inline-check">
            <input
              type="checkbox"
              checked={isDefault}
              onChange={(event) => setIsDefault(event.target.checked)}
            />
            默认仓库
          </label>
          <label className="inline-check">
            <input
              type="checkbox"
              checked={requireEvidence}
              onChange={(event) => setRequireEvidence(event.target.checked)}
            />
            要求托管证据
          </label>
          <Button disabled={!repositoryId || link.isPending} onClick={() => link.mutate()}>
            关联仓库
          </Button>
        </div>
      )}
      <div className="record-table">
        <table>
          <thead>
            <tr>
              <th>仓库</th>
              <th>目标分支</th>
              <th>默认</th>
              <th>托管证据</th>
              <th>状态</th>
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            {links.data?.map((item) => (
              <tr key={item.repository_id}>
                <td>{item.repository_full_name}</td>
                <td>{item.target_branch}</td>
                <td>{item.is_default ? "是" : "否"}</td>
                <td>{item.require_hosted_evidence ? "要求" : "不要求"}</td>
                <td>{statusText[item.status] ?? item.status}</td>
                <td>
                  {item.status !== "active" && (
                    <button
                      type="button"
                      className="link-button"
                      disabled={confirmLink.isPending}
                      onClick={() => confirmLink.mutate(item.repository_id)}
                    >
                      确认
                    </button>
                  )}
                  <button
                      type="button"
                      className="link-button"
                      disabled={unlink.isPending}
                      onClick={async () => {
                        const confirmed = await confirm({
                          title: "解除仓库关联？",
                          description: `将解除项目与 ${item.repository_full_name} 的关联。`,
                          confirmText: "解除关联",
                          destructive: true,
                        });
                        if (confirmed) unlink.mutate(item.repository_id);
                      }}
                  >
                    解除关联
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {links.data?.length === 0 && (
          <p className="text-center p-10 muted">尚未关联代码库。</p>
        )}
      </div>
    </section>
  );
}
