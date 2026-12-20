import { useState } from "react";
import { useNavigate } from "react-router-dom";
import { Feedback, field } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models, useSave } from "../lib/api";

type Preflight = Models["ImportPreflight"];

export function ImportTab() {
  const navigate = useNavigate();
  const save = useSave(undefined, ["repositories"]);
  const [preflight, setPreflight] = useState<Preflight | null>(null);
  const [preflightBusy, setPreflightBusy] = useState(false);
  const [preflightError, setPreflightError] = useState<Error | null>(null);

  async function runPreflight(form: HTMLFormElement) {
    const data = new FormData(form);
    setPreflightError(null);
    setPreflightBusy(true);
    try {
      const response = await api.POST("/api/v1/repositories/imports/preflight", {
        body: {
          source_url: field(data, "source_url"),
          source_token: field(data, "source_token") || undefined,
        },
      });
      setPreflight(response.data ?? null);
    } catch (error) {
      setPreflight(null);
      setPreflightError(error as Error);
    } finally {
      setPreflightBusy(false);
    }
  }

  return (
    <div className="repo-settings">
      <p className="muted text-sm">
        从 GitHub、GitLab 或其他可访问的标准 Git 远程导入分支和标签。预检会列出分支、标签、子模块路径、LFS 指针数量和仓库占用；实际导入当前只迁移 Git 分支和标签历史。
      </p>
      <form
        id="repository-import-form"
        className="grid gap-3"
        onSubmit={(event) => {
          event.preventDefault();
          const form = event.currentTarget;
          const data = new FormData(form);
          save.mutate(async () => {
            const response = await api.POST("/api/v1/repositories/imports", {
              body: {
                name: field(data, "name"),
                namespace: field(data, "namespace") || undefined,
                path: field(data, "path") || undefined,
                description: field(data, "description") || undefined,
                visibility: field(data, "visibility"),
                default_branch: field(data, "default_branch") || undefined,
                source_url: field(data, "source_url"),
                source_token: field(data, "source_token") || undefined,
                metadata_adapter:
                  field(data, "metadata_adapter") || undefined,
              },
            });
            if (response.data?.repository_id) {
              navigate(`/repositories/${response.data.repository_id}`);
            }
          });
        }}
      >
        <div className="form-grid">
          <label>
            来源地址
            <input name="source_url" required placeholder="https://host/group/repo.git" />
          </label>
          <label>
            访问令牌
            <input name="source_token" type="password" placeholder="可选，不会写入来源地址" />
          </label>
          <label>
            元数据适配器
            <select name="metadata_adapter">
              <option value="">仅迁移 Git 数据</option>
              <option value="github">GitHub 议题、评论、发行版与 PR</option>
              <option value="gitlab">GitLab 议题、评论、发行版与 MR</option>
            </select>
          </label>
          <label>
            仓库名称
            <input name="name" required maxLength={80} />
          </label>
          <label>
            命名空间
            <input name="namespace" placeholder="默认使用个人空间" />
          </label>
          <label>
            访问路径
            <input name="path" placeholder="默认由名称生成" />
          </label>
          <label>
            默认分支
            <input name="default_branch" placeholder="main" />
          </label>
          <label>
            可见范围
            <select name="visibility" defaultValue="private">
              <option value="private">私有</option>
              <option value="tenant">租户内可读</option>
              <option value="public">公开</option>
            </select>
          </label>
          <label>
            描述
            <input name="description" maxLength={500} />
          </label>
        </div>
        <div className="row gap-2">
          <Button
            type="button"
            variant="outline"
            disabled={preflightBusy || save.isPending}
            onClick={() => {
              const form = document.getElementById("repository-import-form") as HTMLFormElement | null;
              if (form) void runPreflight(form);
            }}
          >
            {preflightBusy ? "预检中…" : "预检来源"}
          </Button>
          <Button type="submit" disabled={save.isPending}>
            {save.isPending ? "创建中…" : "创建导入任务"}
          </Button>
        </div>
      </form>
      <Feedback error={save.error ?? preflightError} loading={preflightBusy} />
      {preflight && (
        <div className="card">
          <p>
            预检结果：默认分支 <strong>{preflight.default_branch}</strong>
            {preflight.head_oid ? ` · 当前提交 ${preflight.head_oid.slice(0, 12)}` : ""}
          </p>
          <p className="muted text-sm">
            分支 {preflight.branch_count} 个、标签 {preflight.tag_count} 个、子模块{" "}
            {preflight.submodules.length} 个、LFS 指针 {preflight.lfs_objects} 个、占用约{" "}
            {(preflight.size_bytes / 1024 / 1024).toFixed(1)} MB。
          </p>
          {preflight.submodules.length > 0 && (
            <p className="text-sm">子模块路径：{preflight.submodules.join("、")}</p>
          )}
          {preflight.branches.length > 0 && (
            <p className="muted text-sm">分支：{preflight.branches.slice(0, 20).join("、")}</p>
          )}
          {preflight.tags.length > 0 && (
            <p className="muted text-sm">标签：{preflight.tags.slice(0, 20).join("、")}</p>
          )}
        </div>
      )}
    </div>
  );
}
