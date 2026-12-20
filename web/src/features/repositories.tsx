import { useQuery } from "@tanstack/react-query";
import {
  ArrowLeft,
  Bell,
  BellOff,
  ChevronDown,
  Copy,
  FileText,
  Folder,
  GitBranch,
  Link2,
  Plus,
  Trash2,
  Upload,
} from "lucide-react";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { Feedback, Modal, RecordFilters, Table, field } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models as Schema, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";
import { highlightLine } from "../lib/highlight";
import { markdownToHtml } from "../lib/markdown";
import { IssuesPanel, PullsPanel } from "./collaboration";
import { PipelinesPanel } from "./pipelines";
import { DeliveryPanel } from "./delivery";
import { DiscussionsPanel, WikiPanel } from "./docs";
import { ExportPanel } from "./exports";
import { MirrorPanel } from "./mirrors";
import { RenamePanel } from "./relocation";
import { PublicationPanel } from "./publication";
import { ImportTab } from "./imports";
import { TemplateCatalogPanel } from "./template-catalog";
import { RepositorySearch } from "./repository-search";
import { CommitGraph } from "./commit-graph";
import { RepositoryCompare } from "./repository-compare";
import { SecurityPanel, StatsPanel } from "./security";
import { PackagesPanel } from "./packages";
import { WebhooksPanel } from "./webhooks";
import type { Props } from "./members";

const visibilityText: Record<string, string> = {
  private: "私有",
  tenant: "租户内可读",
  public: "公开",
};



const roleText: Record<string, string> = {
  reader: "读者",
  collaborator: "协作者",
  developer: "开发者",
  maintainer: "维护者",
  admin: "管理员",
};

function CopyButton({ value, label = "复制" }: { value: string; label?: string }) {
  const [done, setDone] = useState(false);
  return (
    <Button
      type="button"
      variant="outline"
      onClick={async () => {
        try {
          await navigator.clipboard.writeText(value);
          setDone(true);
          setTimeout(() => setDone(false), 1500);
        } catch {
          setDone(false);
        }
      }}
    >
      <Copy size={14} />
      {done ? "已复制" : label}
    </Button>
  );
}

function MarkdownView({ content }: { content: string }) {
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (root.current) root.current.innerHTML = markdownToHtml(content);
  }, [content]);
  return <div ref={root} />;
}

function RepositoriesTab({ me }: Props) {
  const navigate = useNavigate();
  const [q, setQ] = useState("");
  const [visibility, setVisibility] = useState("all");
  const [archived, setArchived] = useState("all");
  const [page, setPage] = useState(1);
  const [creating, setCreating] = useState(false);
  const [templateId, setTemplateId] = useState("");
  const [templateChoice, setTemplateChoice] = useState("");
  const [templateRef, setTemplateRef] = useState("");
  const repositories = useQuery({
    queryKey: ["repositories", q, visibility, archived],
    queryFn: async () => {
      const query: { q?: string; visibility?: string; archived?: boolean } = {};
      if (q.trim()) query.q = q.trim();
      if (visibility !== "all") query.visibility = visibility;
      if (archived !== "all") query.archived = archived === "archived";
      return (await api.GET("/api/v1/repositories", { params: { query } })).data ?? [];
    },
  });
  const templateOptions = useQuery({
    queryKey: ["repository-template-options"],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories", { params: { query: {} } })).data ?? [],
  });
  const catalog = useQuery({
    queryKey: ["repository-templates"],
    queryFn: async () => (await api.GET("/api/v1/repository-templates")).data ?? [],
    enabled: creating,
  });
  const catalogSourceIds = new Set(
    (catalog.data ?? []).filter((item) => item.active).map((item) => item.source_repository_id),
  );
  const otherRepositories = (templateOptions.data ?? []).filter(
    (repo) => !catalogSourceIds.has(repo.id),
  );
  const pageSize = 10;
  const totalPages = Math.max(1, Math.ceil((repositories.data?.length ?? 0) / pageSize));
  const currentPage = Math.min(page, totalPages);
  const pageRows =
    repositories.data?.slice((currentPage - 1) * pageSize, currentPage * pageSize) ?? [];
  useEffect(() => {
    if (page > totalPages) setPage(totalPages);
  }, [page, totalPages]);
  const save = useSave(undefined, ["repositories"], ["repository"], ["repository-tokens"], ["ssh-keys"], ["repositories-trash"], ["repository-tree"], ["repository-file"], ["repository-branches"], ["repository-tags"], ["repository-rules"], ["repository-grants"], ["repository-events"]);
  function create(data: FormData) {
    const gitignore = field(data, "initialize_gitignore");
    const license = field(data, "initialize_license");
    save.mutate(async () => {
      const res = await api.POST("/api/v1/repositories", {
        body: {
          name: field(data, "name"),
          path: field(data, "path") || undefined,
          namespace: field(data, "namespace") || undefined,
          description: field(data, "description") || undefined,
          visibility: field(data, "visibility") || undefined,
          default_branch: field(data, "default_branch") || undefined,
          initialize_readme: data.get("initialize_readme") === "on",
          initialize_gitignore: gitignore || undefined,
          initialize_license: license || undefined,
          template_repository_id: templateId || undefined,
          template_ref: templateRef.trim() || undefined,
        },
      });
      setCreating(false);
      if (res.data?.repository_id) navigate(`/repositories/${res.data.repository_id}`);
    });
  }
  const canCreate = me.permissions.includes("repositories.create");
  return (
    <>
      <div className="record-tools repo-tools">
        <RecordFilters
          subject="仓库"
          placeholder="搜索仓库名称、路径或描述"
          search={q}
          onSearch={(value) => {
            setQ(value);
            setPage(1);
          }}
          filter={archived}
          onFilter={(value) => {
            setArchived(value);
            setPage(1);
          }}
          count={repositories.data?.length}
          options={[
            { value: "all", label: "全部状态" },
            { value: "active", label: "未归档" },
            { value: "archived", label: "已归档" },
          ]}
          extra={
            <select
              aria-label="按可见范围筛选"
              value={visibility}
              onChange={(e) => {
                setVisibility(e.target.value);
                setPage(1);
              }}
              style={{ width: "auto" }}
            >
              <option value="all">全部可见范围</option>
              <option value="private">私有</option>
              <option value="tenant">租户内可读</option>
              <option value="public">公开</option>
            </select>
          }
        />
        {canCreate && (
          <Button
            className="ml-auto"
            onClick={() => {
              save.reset();
              setTemplateId("");
              setTemplateChoice("");
              setTemplateRef("");
              setCreating(true);
            }}
          >
            <Plus size={16} />
            新建仓库
          </Button>
        )}
        {!canCreate && (
          <p className="ml-auto muted text-sm">
            当前账号暂无建库权限，可联系租户管理员分配「新建仓库」。
          </p>
        )}
      </div>
      <Feedback error={repositories.error} loading={repositories.isPending} />
      <Table
        kind="repositories"
        heads={["仓库", "可见范围", "默认分支", "我的角色", "更新时间"]}
        empty={repositories.data?.length === 0}
        emptyText={
          canCreate ? "暂无仓库。点击「新建仓库」开始。" : "暂无仓库。当前账号暂无建库权限。"
        }
      >
        {pageRows.map((repo) => (
          <tr key={repo.id}>
            <td>
              <span className="record-icon">
                <GitBranch size={17} />
              </span>
              <Link to={`/repositories/${repo.id}`}>
                <strong>{repo.full_name}</strong>
              </Link>
              {repo.archived && <span className="tag">已归档</span>}
              <p className="muted text-xs truncate max-w-96">{repo.description || "暂无描述"}</p>
            </td>
            <td>{visibilityText[repo.visibility] ?? repo.visibility}</td>
            <td className="mono">{repo.default_branch}</td>
            <td>{repo.role ? (roleText[repo.role] ?? repo.role) : "只读访问"}</td>
            <td>{formatTime(repo.updated_at)}</td>
          </tr>
        ))}
      </Table>
      {repositories.data && repositories.data.length > 0 && (
        <div className="pagination flex justify-end items-center gap-3">
          <span className="muted text-sm mr-auto">
            第 {currentPage} / {totalPages} 页
          </span>
          <Button
            variant="outline"
            disabled={currentPage <= 1}
            onClick={() => setPage(currentPage - 1)}
          >
            上一页
          </Button>
          {currentPage}
          <Button
            variant="outline"
            disabled={currentPage >= totalPages}
            onClick={() => setPage(currentPage + 1)}
          >
            下一页
          </Button>
        </div>
      )}
      {creating && (
        <Modal title="新建仓库" close={() => setCreating(false)} onSave={create} error={save.error} busy={save.isPending}>
          <label>
            名称
            <input name="name" required maxLength={80} placeholder="例如：reports-api" />
          </label>
          <label>
            访问路径
            <input name="path" maxLength={150} placeholder="留空则按名称生成" />
          </label>
          <label>
            命名空间
            <input name="namespace" maxLength={60} placeholder="留空使用个人空间" />
          </label>
          <label>
            描述
            <textarea name="description" rows={2} maxLength={500} placeholder="这个仓库用来做什么" />
          </label>
          <div className="form-grid">
            <label>
              可见范围
              <select name="visibility" defaultValue="private">
                <option value="private">私有</option>
                <option value="tenant">租户内可读</option>
                <option value="public">公开（需管理员开启）</option>
              </select>
            </label>
            <label>
              默认分支
              <input name="default_branch" defaultValue="main" maxLength={200} />
            </label>
          </div>
          <label>
            从仓库模板复制文件（可选）
            <select
              value={templateChoice}
              onChange={(event) => {
                const choice = event.target.value;
                setTemplateChoice(choice);
                if (choice.startsWith("catalog:")) {
                  const template = catalog.data?.find(
                    (item) => item.id === choice.slice("catalog:".length),
                  );
                  setTemplateId(template?.source_repository_id ?? "");
                  setTemplateRef(template?.source_ref ?? "");
                } else if (choice.startsWith("repo:")) {
                  setTemplateId(choice.slice("repo:".length));
                  setTemplateRef("");
                } else {
                  setTemplateId("");
                  setTemplateRef("");
                }
              }}
            >
              <option value="">不使用模板</option>
              {(catalog.data ?? []).filter((item) => item.active).length > 0 && (
                <optgroup label="模板目录">
                  {(catalog.data ?? [])
                    .filter((item) => item.active)
                    .map((template) => (
                      <option key={template.id} value={`catalog:${template.id}`}>
                        {template.name} · {template.source_repository_full_name}
                        {template.source_ref ? ` @ ${template.source_ref}` : " · 默认分支"}
                      </option>
                    ))}
                </optgroup>
              )}
              <optgroup label="其他可读仓库">
                {otherRepositories.map((repo) => (
                  <option key={repo.id} value={`repo:${repo.id}`}>
                    {repo.full_name}
                  </option>
                ))}
              </optgroup>
            </select>
          </label>
          {templateId && (
            <label>
              模板引用
              <input
                value={templateRef}
                onChange={(event) => setTemplateRef(event.target.value)}
                placeholder="默认使用模板仓库的默认分支"
              />
            </label>
          )}
          {!templateId && (
            <>
              <label className="inline-check">
                <input type="checkbox" name="initialize_readme" defaultChecked />
                初始化 README
              </label>
              <label>
                忽略规则（写入 .gitignore，可留空）
                <textarea name="initialize_gitignore" rows={2} placeholder="/target/&#10;node_modules/" />
              </label>
              <label>
                许可证
                <select name="initialize_license" defaultValue="">
                  <option value="">不添加</option>
                  <option value="MIT">MIT</option>
                  <option value="Apache-2.0">Apache-2.0</option>
                  <option value="BSD-3-Clause">BSD-3-Clause</option>
                </select>
              </label>
            </>
          )}
        </Modal>
      )}
    </>
  );
}

function TokensTab() {
  const [creating, setCreating] = useState(false);
  const [rotating, setRotating] = useState<Schema["TokenView"] | null>(null);
  const [secret, setSecret] = useState<{ name: string; token: string } | null>(null);
  const tokens = useQuery({
    queryKey: ["repository-tokens"],
    queryFn: async () => (await api.GET("/api/v1/repository-tokens")).data ?? [],
  });
  const save = useSave(undefined, ["repositories"], ["repository"], ["repository-tokens"], ["ssh-keys"], ["repositories-trash"], ["repository-tree"], ["repository-file"], ["repository-branches"], ["repository-tags"], ["repository-rules"], ["repository-grants"], ["repository-events"]);
  function create(data: FormData) {
    const scopes: string[] = [];
    if (data.get("read") === "on") scopes.push("repo:read");
    if (data.get("write") === "on") scopes.push("repo:write");
    save.mutate(async () => {
      const res = await api.POST("/api/v1/repository-tokens", {
        body: { name: field(data, "name"), scopes },
      });
      setCreating(false);
      if (res.data) setSecret({ name: res.data.name, token: res.data.token });
    });
  }
  function rotate(token: Schema["TokenView"]) {
    save.mutate(async () => {
      const res = await api.POST("/api/v1/repository-tokens/{id}/rotate", {
        params: { path: { id: token.id } },
      });
      setRotating(null);
      if (res.data) setSecret({ name: res.data.name, token: res.data.token });
    });
  }
  function revoke(token: Schema["TokenView"]) {
    save.mutate(async () => {
      await api.DELETE("/api/v1/repository-tokens/{id}", { params: { path: { id: token.id } } });
    });
  }
  return (
    <>
      <div className="record-tools">
        <span className="muted text-sm">HTTPS 克隆使用访问令牌。令牌只在签发时展示一次，请妥善保存。</span>
        <Button
          className="ml-auto"
          onClick={() => {
            save.reset();
            setCreating(true);
          }}
        >
          <Plus size={16} />
          新建访问令牌
        </Button>
      </div>
      <Feedback error={tokens.error} loading={tokens.isPending} />
      {secret && (
        <div className="notice">
          <strong>新令牌「{secret.name}」已生成，仅展示这一次：</strong>
          <div className="row gap-2 mt-2">
            <code className="mono">{secret.token}</code>
            <CopyButton value={secret.token} />
            <Button variant="outline" onClick={() => setSecret(null)}>
              我已保存
            </Button>
          </div>
        </div>
      )}
      <Table
        kind="repository-tokens"
        heads={["名称", "前缀", "权限", "到期", "最近使用", "状态", "操作"]}
        empty={tokens.data?.length === 0}
        emptyText="暂无访问令牌"
      >
        {tokens.data?.map((token) => (
          <tr key={token.id}>
            <td>{token.name}</td>
            <td className="mono">{token.token_prefix}…</td>
            <td>{token.scopes.join("、")}</td>
            <td>{token.expires_at ? formatTime(token.expires_at) : "长期"}</td>
            <td>{token.last_used_at ? formatTime(token.last_used_at) : "尚未使用"}</td>
            <td>{token.revoked_at ? "已撤销" : "有效"}</td>
            <td>
              {!token.revoked_at && (
                <div className="row gap-2">
                  <Button variant="link" onClick={() => setRotating(token)}>
                    轮换
                  </Button>
                  <Button variant="link" onClick={() => revoke(token)}>
                    撤销
                  </Button>
                </div>
              )}
            </td>
          </tr>
        ))}
      </Table>
      {creating && (
        <Modal title="新建访问令牌" close={() => setCreating(false)} onSave={create} error={save.error} busy={save.isPending}>
          <label>
            名称
            <input name="name" required maxLength={80} placeholder="例如：本地开发机" />
          </label>
          <label className="inline-check">
            <input type="checkbox" name="read" defaultChecked />
            repo:read（克隆与拉取）
          </label>
          <label className="inline-check">
            <input type="checkbox" name="write" defaultChecked />
            repo:write（推送）
          </label>
        </Modal>
      )}
      {rotating && (
        <Modal
          title="轮换访问令牌"
          close={() => setRotating(null)}
          onSave={() => rotate(rotating)}
          error={save.error}
          busy={save.isPending}
          submit="轮换并生成新令牌"
        >
          <p className="muted text-sm">
            轮换后旧令牌立即失效，新令牌仍沿用「{rotating.name}」的名称、权限与到期时间。
          </p>
        </Modal>
      )}
    </>
  );
}

function KeysTab() {
  const [creating, setCreating] = useState(false);
  const keys = useQuery({
    queryKey: ["ssh-keys"],
    queryFn: async () => (await api.GET("/api/v1/ssh-keys")).data ?? [],
  });
  const save = useSave(undefined, ["repositories"], ["repository"], ["repository-tokens"], ["ssh-keys"], ["repositories-trash"], ["repository-tree"], ["repository-file"], ["repository-branches"], ["repository-tags"], ["repository-rules"], ["repository-grants"], ["repository-events"]);
  function create(data: FormData) {
    save.mutate(async () => {
      await api.POST("/api/v1/ssh-keys", {
        body: { name: field(data, "name"), public_key: field(data, "public_key") },
      });
      setCreating(false);
    });
  }
  return (
    <>
      <div className="record-tools">
        <span className="muted text-sm">SSH 公钥用于通过 SSH 克隆与推送，只保存公钥内容。</span>
        <Button
          className="ml-auto"
          onClick={() => {
            save.reset();
            setCreating(true);
          }}
        >
          <Plus size={16} />
          添加 SSH 公钥
        </Button>
      </div>
      <Feedback error={keys.error} loading={keys.isPending} />
      <Table
        kind="ssh-keys"
        heads={["名称", "指纹", "最近使用", "状态", "操作"]}
        empty={keys.data?.length === 0}
        emptyText="暂无 SSH 公钥"
      >
        {keys.data?.map((key) => (
          <tr key={key.id}>
            <td>{key.name}</td>
            <td className="mono">{key.fingerprint}</td>
            <td>{key.last_used_at ? formatTime(key.last_used_at) : "尚未使用"}</td>
            <td>{key.revoked_at ? "已撤销" : "有效"}</td>
            <td>
              {!key.revoked_at && (
                <Button
                  variant="link"
                  onClick={() =>
                    save.mutate(async () => {
                      await api.DELETE("/api/v1/ssh-keys/{id}", {
                        params: { path: { id: key.id } },
                      });
                    })
                  }
                >
                  撤销
                </Button>
              )}
            </td>
          </tr>
        ))}
      </Table>
      {creating && (
        <Modal title="添加 SSH 公钥" close={() => setCreating(false)} onSave={create} error={save.error} busy={save.isPending}>
          <label>
            名称
            <input name="name" required maxLength={80} placeholder="例如：工作笔记本" />
          </label>
          <label>
            公钥内容
            <textarea
              name="public_key"
              rows={4}
              required
              placeholder="ssh-ed25519 AAAA..."
              className="mono"
            />
          </label>
        </Modal>
      )}
    </>
  );
}

function TrashTab() {
  const save = useSave(undefined, ["repositories"], ["repository"], ["repository-tokens"], ["ssh-keys"], ["repositories-trash"], ["repository-tree"], ["repository-file"], ["repository-branches"], ["repository-tags"], ["repository-rules"], ["repository-grants"], ["repository-events"]);
  const [purgeTarget, setPurgeTarget] = useState<string | null>(null);
  const [confirmName, setConfirmName] = useState("");
  const trash = useQuery({
    queryKey: ["repositories-trash"],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/trash")).data ?? [],
  });
  return (
    <>
      <Feedback error={save.error ?? trash.error} loading={trash.isPending} />
      <Table
        kind="repository-trash"
        heads={["仓库", "删除时间", "彻底清理时间", "操作"]}
        empty={trash.data?.length === 0}
        emptyText="回收站为空；彻底清理需先解除保留要求、项目关联和证据引用。"
      >
        {trash.data?.map((repo) => (
          <tr key={repo.id}>
            <td>
              <strong>{repo.full_name}</strong>
              <div className="muted text-sm">{repo.description}</div>
            </td>
            <td>{repo.updated_at ? formatTime(repo.updated_at) : "—"}</td>
            <td>{repo.purge_after ? formatTime(repo.purge_after) : "—"}</td>
            <td>
              {purgeTarget === repo.id ? (
                <div className="row gap-1">
                  <input
                    aria-label="确认仓库全名"
                    placeholder={repo.full_name}
                    value={confirmName}
                    onChange={(event) => setConfirmName(event.target.value)}
                  />
                  <Button
                    variant="outline"
                    disabled={confirmName !== repo.full_name || save.isPending}
                    onClick={() =>
                      save.mutate(async () => {
                        await api.POST("/api/v1/repositories/{id}/purge", {
                          params: { path: { id: repo.id } },
                          body: { confirm: confirmName },
                        });
                        setPurgeTarget(null);
                        setConfirmName("");
                      })
                    }
                  >
                    确认清理
                  </Button>
                  <button
                    type="button"
                    className="link-button"
                    onClick={() => {
                      setPurgeTarget(null);
                      setConfirmName("");
                    }}
                  >
                    取消
                  </button>
                </div>
              ) : (
                <div className="row gap-1">
                  <button
                    type="button"
                    className="link-button"
                    onClick={() =>
                      save.mutate(async () => {
                        await api.POST("/api/v1/repositories/{id}/restore", {
                          params: { path: { id: repo.id } },
                        });
                      })
                    }
                  >
                    恢复
                  </button>
                  <button
                    type="button"
                    className="link-button"
                    onClick={() => {
                      setPurgeTarget(repo.id);
                      setConfirmName("");
                    }}
                  >
                    彻底清理
                  </button>
                </div>
              )}
            </td>
          </tr>
        ))}
      </Table>
    </>
  );
}

export function Repositories({ me }: Props) {
  const [mode, setMode] = useState<
    "repositories" | "tokens" | "keys" | "trash" | "import" | "templates"
  >("repositories");
  const canImport = me.permissions.includes("repositories.import");
  return (
    <>
      <div className="tabs">
        <button type="button" className={mode === "repositories" ? "active" : ""} onClick={() => setMode("repositories")}>
          我的仓库
        </button>
        <button type="button" className={mode === "tokens" ? "active" : ""} onClick={() => setMode("tokens")}>
          访问令牌
        </button>
        <button type="button" className={mode === "keys" ? "active" : ""} onClick={() => setMode("keys")}>
          SSH 公钥
        </button>
        <button type="button" className={mode === "trash" ? "active" : ""} onClick={() => setMode("trash")}>
          回收站
        </button>
        {canImport && (
          <button type="button" className={mode === "import" ? "active" : ""} onClick={() => setMode("import")}>
            导入仓库
          </button>
        )}
        <button
          type="button"
          className={mode === "templates" ? "active" : ""}
          onClick={() => setMode("templates")}
        >
          仓库模板
        </button>
      </div>
      {mode === "repositories" && <RepositoriesTab me={me} />}
      {mode === "tokens" && <TokensTab />}
      {mode === "keys" && <KeysTab />}
      {mode === "trash" && <TrashTab />}
      {mode === "import" && canImport && <ImportTab />}
      {mode === "templates" && <TemplateCatalogPanel canAdmin={me.admin} />}
    </>
  );
}

export type Repo = Schema["RepositorySummary"];

export function RepositoryPage({ me, repositoryId }: Props & { repositoryId: string }) {
  const [params, setParams] = useSearchParams();
  const tab = params.get("tab") ?? "code";
  const ref = params.get("ref") ?? "";
  const path = params.get("path") ?? "";
  const view = params.get("view") ?? "dir";
  const line = Number(params.get("line") ?? 0);
  const historyPath = params.get("historyPath") ?? "";
  const [rulesText, setRulesText] = useState("");
  const [branchModal, setBranchModal] = useState(false);
  const [tagModal, setTagModal] = useState(false);
  const [grantModal, setGrantModal] = useState(false);
  const [deleteInput, setDeleteInput] = useState("");
  const [fileModal, setFileModal] = useState(false);
  const [uploadContent, setUploadContent] = useState<string | null>(null);
  const [uploadName, setUploadName] = useState("");
  const [blameOpen, setBlameOpen] = useState(false);
  const [rawView, setRawView] = useState(false);
  const [commitAuthor, setCommitAuthor] = useState("");
  const [commitSince, setCommitSince] = useState("");
  const [commitUntil, setCommitUntil] = useState("");
  const save = useSave(undefined, ["repositories"], ["repository"], ["repository-tokens"], ["ssh-keys"], ["repositories-trash"], ["repository-tree"], ["repository-file"], ["repository-branches"], ["repository-tags"], ["repository-rules"], ["repository-grants"], ["repository-events"]);
  function updateParams(next: Record<string, string | undefined>, replace = false) {
    const updated = new URLSearchParams(params);
    for (const [key, value] of Object.entries(next)) {
      if (value === undefined || value === "") updated.delete(key);
      else updated.set(key, value);
    }
    if (
      next.line === undefined &&
      ((next.path !== undefined && next.path !== path) ||
        (next.ref !== undefined && next.ref !== ref))
    ) {
      updated.delete("line");
    }
    setParams(updated, { replace });
  }
  const repo = useQuery({
    queryKey: ["repository", repositoryId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}", { params: { path: { id: repositoryId } } })).data,
  });
  const subscription = useQuery({
    queryKey: ["repository-subscription", repositoryId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/subscription", {
          params: { path: { id: repositoryId } },
        })
      ).data,
  });
  const tree = useQuery({
    queryKey: ["repository-tree", repositoryId, ref, path, view, repo.data?.default_branch],
    queryFn: async () => {
      const query: { ref?: string; path?: string } = {};
      if (ref) query.ref = ref;
      if (path) query.path = path;
      return (
        await api.GET("/api/v1/repositories/{id}/tree", {
          params: { path: { id: repositoryId }, query },
        })
      ).data;
    },
    enabled: Boolean(repo.data) && tab === "code" && view === "dir",
  });
  const file = useQuery({
    queryKey: ["repository-file", repositoryId, ref, path],
    queryFn: async () => {
      const query: { ref?: string; path?: string } = { path };
      if (ref) query.ref = ref;
      return (
        await api.GET("/api/v1/repositories/{id}/file", {
          params: { path: { id: repositoryId }, query },
        })
      ).data;
    },
    enabled: Boolean(repo.data) && tab === "code" && view === "file" && Boolean(path),
  });
  const blame = useQuery({
    queryKey: ["repository-blame", repositoryId, ref, path],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/blame", {
          params: {
            path: { id: repositoryId },
            query: { ref: ref || undefined, path },
          },
        })
      ).data,
    enabled:
      Boolean(repo.data) &&
      tab === "code" &&
      view === "file" &&
      Boolean(path) &&
      blameOpen,
  });
  const submodules = useQuery({
    queryKey: ["repository-submodules", repositoryId, ref],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/submodules", {
          params: { path: { id: repositoryId }, query: { ref: ref || undefined } },
        })
      ).data ?? [],
    enabled: Boolean(repo.data) && tab === "code" && view === "dir",
  });
  const branches = useQuery({
    queryKey: ["repository-branches", repositoryId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}/branches", { params: { path: { id: repositoryId } } }))
        .data ?? [],
    enabled: Boolean(repo.data) && (tab === "code" || tab === "branches"),
  });
  const tags = useQuery({
    queryKey: ["repository-tags", repositoryId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}/tags", { params: { path: { id: repositoryId } } })).data ??
      [],
    enabled: Boolean(repo.data) && tab === "tags",
  });
  const commits = useQuery({
    queryKey: [
      "repository-commits",
      repositoryId,
      ref,
      commitAuthor,
      commitSince,
      commitUntil,
      historyPath,
    ],
    queryFn: async () => {
      const query: {
        ref?: string;
        author?: string;
        since?: string;
        until?: string;
        path?: string;
      } = {};
      if (ref) query.ref = ref;
      if (commitAuthor.trim()) query.author = commitAuthor.trim();
      if (commitSince) query.since = commitSince;
      if (commitUntil) query.until = commitUntil;
      if (historyPath.trim()) query.path = historyPath.trim();
      return (
        await api.GET("/api/v1/repositories/{id}/commits", {
          params: { path: { id: repositoryId }, query },
        })
      ).data ?? [];
    },
    enabled: Boolean(repo.data) && tab === "commits",
  });
  const rules = useQuery({
    queryKey: ["repository-rules", repositoryId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}/rules", { params: { path: { id: repositoryId } } }))
        .data,
    enabled: Boolean(repo.data) && tab === "rules",
  });
  const grants = useQuery({
    queryKey: ["repository-grants", repositoryId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}/grants", { params: { path: { id: repositoryId } } }))
        .data ?? [],
    enabled: Boolean(repo.data) && tab === "members" && Boolean(repo.data?.capabilities.manage),
  });
  const events = useQuery({
    queryKey: ["repository-events", repositoryId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}/events", { params: { path: { id: repositoryId } } }))
        .data ?? [],
    enabled: Boolean(repo.data) && tab === "events",
  });
  useEffect(() => {
    if (rules.data)
      setRulesText(
        JSON.stringify(
          rules.data.rules.map((item) => ({ pattern: item.pattern, rules: item.rules })),
          null,
          2,
        ),
      );
  }, [rules.data]);
  if (repo.isError) return <Feedback error={repo.error} />;
  if (!repo.data) return <Feedback error={null} loading />;
  const current = repo.data;
  const activeRef = ref || current.default_branch;
  const selectedRef = ref || current.default_branch;
  const activeBranch = branches.data?.find((branch) => branch.name === activeRef);
  const canManage = current.capabilities.manage;
  const canWrite = current.capabilities.write;
  const canCollaborate =
    current.capabilities.manage ||
    ["collaborator", "developer", "maintainer", "admin"].includes(current.role ?? "");
  function saveRules() {
    let parsed: unknown;
    try {
      parsed = JSON.parse(rulesText);
    } catch {
      return;
    }
    if (!Array.isArray(parsed) || !rules.data) return;
    save.mutate(async () => {
      await api.PUT("/api/v1/repositories/{id}/rules", {
        params: { path: { id: repositoryId } },
        body: { version: rules.data?.version ?? 0, rules: parsed as Schema["RuleInput"][] },
      });
    });
  }
  return (
    <div className="repo-page">
      <div className="repo-head">
        <div className="repo-head-main">
          <div className="repo-title">
            <span className="repo-title-icon">
              <GitBranch size={17} />
            </span>
            <h1>
              {current.tenant_code} / {current.namespace} / {current.path}
            </h1>
            <div className="repo-meta">
              <span className="tag">{visibilityText[current.visibility] ?? current.visibility}</span>
              {current.role && (
                <span className="tag">我的角色：{roleText[current.role] ?? current.role}</span>
              )}
              {current.archived && <span className="tag">已归档</span>}
            </div>
          </div>
          {current.description && (
            <p className="repo-description muted">{current.description}</p>
          )}
        </div>
        <div className="repo-head-actions">
          <details className="repo-clone">
            <summary>
              <Link2 size={14} />
              克隆
              <ChevronDown size={14} />
            </summary>
            <div className="repo-clone-body">
              <div className="repo-clone-row">
                <span className="repo-clone-kind">HTTPS</span>
                <span className="mono text-sm">{current.clone_url}</span>
                <CopyButton value={current.clone_url} label="复制 HTTPS" />
              </div>
              <div className="repo-clone-row">
                <span className="repo-clone-kind">SSH</span>
                <span className="mono text-sm">{current.ssh_url}</span>
                <CopyButton value={current.ssh_url} label="复制 SSH" />
              </div>
              <p className="muted text-xs">
                HTTPS 使用个人访问令牌作为密码；SSH 使用已登记的个人公钥。推送需仓库开发者及以上角色。
              </p>
            </div>
          </details>
          <Button
            type="button"
            variant="outline"
            disabled={save.isPending || subscription.isPending}
            onClick={() =>
              save.mutate(async () => {
                if (subscription.data?.subscribed) {
                  await api.DELETE("/api/v1/repositories/{id}/subscription", {
                    params: { path: { id: repositoryId } },
                  });
                } else {
                  await api.POST("/api/v1/repositories/{id}/subscription", {
                    params: { path: { id: repositoryId } },
                  });
                }
              })
            }
          >
            {subscription.data?.subscribed ? <BellOff size={15} /> : <Bell size={15} />}
            {subscription.data?.subscribed ? "取消订阅更新" : "订阅更新"}
          </Button>
        </div>
      </div>
      <Feedback error={save.error} />
      {tab === "compare" && (
        <div className="repo-tab-card">
          <RepositoryCompare repoId={repositoryId} defaultBranch={current.default_branch} />
        </div>
      )}
      {tab === "search" && (
        <div className="repo-tab-card">
          <RepositorySearch
            repoId={repositoryId}
            defaultBranch={current.default_branch}
            onOpen={(filePath, searchRef, searchLine) =>
              updateParams({
                tab: "code",
                path: filePath,
                view: "file",
                ref: searchRef,
                line: searchLine ? String(searchLine) : undefined,
              })
            }
          />
        </div>
      )}
      {tab === "code" && (
        <div className="repo-code">
          <div className="toolbar repo-code-bar">
            <div className="repo-ref-select">
              <GitBranch size={15} />
              <select
                aria-label="切换分支"
                value={selectedRef}
                onChange={(e) =>
                  updateParams({ ref: e.target.value, path: undefined, view: undefined })
                }
                disabled={!branches.data?.length}
              >
                {(branches.data ?? []).map((branch) => (
                  <option key={branch.name} value={branch.name}>
                    {branch.name}
                  </option>
                ))}
              </select>
            </div>
            <input
              aria-label="分支、标签或提交"
              placeholder="输入分支、标签或提交号"
              value={ref}
              onChange={(e) => updateParams({ ref: e.target.value, path: undefined, view: undefined })}
            />
            <span className="tag repo-ref-current">当前：{activeRef}</span>
            {canWrite && (
              <Button className="ml-auto" variant="outline" onClick={() => setFileModal(true)}>
                <Upload size={15} />
                新建或上传文件
              </Button>
            )}
          </div>
          {activeBranch && (
            <div className="repo-commit-strip">
              <span className="repo-commit-avatar" aria-hidden="true">
                {activeBranch.author.slice(0, 1)}
              </span>
              <div className="repo-commit-info">
                <strong className="truncate">{activeBranch.subject}</strong>
                <span className="muted text-xs">
                  {activeBranch.author} · {formatTime(activeBranch.authored_at)}
                </span>
              </div>
              {activeBranch.protected && <span className="tag">受保护</span>}
              <button
                type="button"
                className="link-button"
                onClick={() =>
                  updateParams({
                    tab: "commits",
                    ref: activeBranch.name,
                    path: undefined,
                    view: undefined,
                  })
                }
              >
                提交历史
              </button>
              <span className="mono muted text-xs">{activeBranch.oid.slice(0, 10)}</span>
            </div>
          )}
          {view === "file" ? (
            <>
              <Feedback error={file.error} loading={file.isPending} />
              <div className="repo-file-head">
                <div className="min-w-0">
                  <button
                    type="button"
                    className="link-button repo-back"
                    onClick={() => updateParams({ path: undefined, view: undefined })}
                  >
                    <ArrowLeft size={14} />
                    返回目录
                  </button>
                  {file.data && (
                    <>
                      <div className="repo-file-title">
                        <FileText size={18} />
                        <span className="mono">{file.data.path}</span>
                      </div>
                      <p className="muted text-xs">
                        {file.data.size} 字节 · 对象{" "}
                        <span className="mono">{file.data.oid.slice(0, 10)}</span>
                      </p>
                    </>
                  )}
                </div>
                {file.data && (
                  <div className="repo-file-actions">
                    {!file.data.binary && (
                      <CopyButton value={window.location.href} label="复制固定版本链接" />
                    )}
                    <Button
                      variant="outline"
                      onClick={() =>
                        updateParams({
                          tab: "commits",
                          historyPath: file.data?.path,
                          ref: activeRef,
                          path: undefined,
                          view: undefined,
                        })
                      }
                    >
                      查看文件历史
                    </Button>
                    {!file.data.binary && (
                      <Button
                        variant="outline"
                        onClick={() => setRawView((value) => !value)}
                      >
                        {rawView ? "高亮视图" : "原文视图"}
                      </Button>
                    )}
                  </div>
                )}
              </div>
              {file.data && (
                <>
                  {file.data.truncated && <div className="notice">文件较大，已省略内容，请下载后查看。</div>}
                  {file.data.binary && !file.data.truncated && (
                    <div className="notice">二进制文件，已按 base64 展示，不建议在网页审阅。</div>
                  )}
                  {file.data.content != null && file.data.binary && (
                    <pre className="repo-file">
                      {`（二进制，base64）\n${file.data.content}`}
                    </pre>
                  )}
                  {file.data.content != null && !file.data.binary && rawView && (
                    <pre className="repo-file">{file.data.content}</pre>
                  )}
                  {file.data.content != null && !file.data.binary && !rawView && (
                    <div className="repo-file repo-lines">
                      {file.data.content.split("\n").map((text, index) => {
                        const number = index + 1;
                        return (
                          <div
                            key={number}
                            id={`L${number}`}
                            className={line === number ? "line-highlight" : undefined}
                          >
                            <button
                              type="button"
                              className="line-number"
                              title="复制该行固定版本链接"
                              onClick={() => {
                                const url = new URL(window.location.href);
                                url.searchParams.set("line", String(number));
                                void navigator.clipboard.writeText(url.toString());
                              }}
                            >
                              {number}
                            </button>
                            <code>{highlightLine(text, file.data?.path ?? "")}</code>
                          </div>
                        );
                      })}
                    </div>
                  )}
                  {!file.data.binary && (
                    <Button
                      variant="outline"
                      onClick={() => setBlameOpen((open) => !open)}
                    >
                      {blameOpen ? "隐藏追溯" : "查看逐行追溯"}
                    </Button>
                  )}
                  {blameOpen && (
                    <Feedback error={blame.error} loading={blame.isPending} />
                  )}
                  {blameOpen && blame.data && (
                    <div className="record-table">
                      <table>
                        <thead>
                          <tr>
                            <th>行</th>
                            <th>提交</th>
                            <th>作者</th>
                            <th>时间</th>
                            <th>内容</th>
                          </tr>
                        </thead>
                        <tbody>
                          {blame.data.lines.map((item) => (
                            <tr key={`${item.commit}-${item.line}`}>
                              <td>{item.line}</td>
                              <td className="mono">{item.commit.slice(0, 10)}</td>
                              <td title={item.email}>{item.author}</td>
                              <td>{formatTime(item.authored_at)}</td>
                              <td className="mono">{item.content}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                      {blame.data.truncated && (
                        <p className="muted text-sm">追溯结果已截断。</p>
                      )}
                    </div>
                  )}
                </>
              )}
            </>
          ) : (
            <>
              <Feedback error={tree.error} loading={tree.isPending} />
              {tree.data && (
                <>
                  <div className="repo-breadcrumb">
                    <Folder size={15} />
                    <button
                      type="button"
                      className="link-button"
                      onClick={() => updateParams({ path: undefined, view: undefined })}
                    >
                      {current.full_name}
                    </button>
                    {path
                      .split("/")
                      .filter(Boolean)
                      .map((segment, index, items) => {
                        const target = items.slice(0, index + 1).join("/");
                        return (
                          <span key={target}>
                            {" / "}
                            <button
                              type="button"
                              className="link-button"
                              onClick={() => updateParams({ path: target, view: "dir" })}
                            >
                              {segment}
                            </button>
                          </span>
                        );
                      })}
                  </div>
                  <div className="record-table repo-tree">
                    <table>
                      <thead>
                        <tr>
                          <th>名称</th>
                          <th>类型</th>
                          <th>大小</th>
                          <th>对象</th>
                        </tr>
                      </thead>
                      <tbody>
                        {tree.data.entries.map((entry) => {
                          const submodule = submodules.data?.find(
                            (item) => item.path === entry.path,
                          );
                          return (
                          <tr key={entry.path}>
                            <td>
                              {entry.kind === "submodule" ? (
                                <>
                                  {submodule?.repository_id ? (
                                    <Link
                                      className="link-button repo-entry-name"
                                      to={`/repositories/${submodule.repository_id}`}
                                    >
                                      <span className="repo-entry-icon">
                                        <GitBranch size={15} />
                                      </span>
                                      {entry.name}
                                    </Link>
                                  ) : (
                                    <span className="repo-entry-name">
                                      <span className="repo-entry-icon">
                                        <GitBranch size={15} />
                                      </span>
                                      {entry.name}
                                    </span>
                                  )}
                                  {submodule?.url && (
                                    <a
                                      className="muted text-xs"
                                      href={submodule.url}
                                      target="_blank"
                                      rel="noreferrer"
                                      style={{ marginLeft: 8 }}
                                    >
                                      {submodule.repository_id
                                        ? "来源地址"
                                        : submodule.url}
                                    </a>
                                  )}
                                </>
                              ) : (
                                <button
                                  type="button"
                                  className="link-button repo-entry-name"
                                  onClick={() =>
                                    updateParams({
                                      path: entry.path,
                                      view: entry.kind === "directory" ? "dir" : "file",
                                    })
                                  }
                                >
                                  <span className="repo-entry-icon">
                                    {entry.kind === "directory" ? (
                                      <Folder size={15} />
                                    ) : (
                                      <FileText size={15} />
                                    )}
                                  </span>
                                  {entry.name}
                                </button>
                              )}
                            </td>
                            <td>{entry.kind === "directory" ? "目录" : entry.kind === "submodule" ? "子模块" : "文件"}</td>
                            <td>{entry.size ?? "—"}</td>
                            <td className="mono">{entry.oid.slice(0, 10)}</td>
                          </tr>
                          );
                        })}
                      </tbody>
                    </table>
                    {tree.data.entries.length === 0 && <p className="text-center p-10 muted">空目录</p>}
                  </div>
                  {tree.data.readme && typeof tree.data.readme.content === "string" && !tree.data.readme.truncated && (
                    <article className="repo-readme">
                      <MarkdownView content={tree.data.readme.content} />
                    </article>
                  )}
                </>
              )}
            </>
          )}
        </div>
      )}
      {tab === "branches" && (
        <div className="repo-tab-card">
          <div className="toolbar">
            <span className="muted text-sm">受保护分支由保护规则限制推送与删除。</span>
            {canWrite && !current.archived && (
              <Button
                onClick={() => {
                  save.reset();
                  setBranchModal(true);
                }}
              >
                <Plus size={14} />
                新建分支
              </Button>
            )}
          </div>
          <Feedback error={branches.error} loading={branches.isPending} />
          <div className="record-table">
            <table>
              <thead>
                <tr>
                  <th>分支</th>
                  <th>最新提交</th>
                  <th>作者</th>
                  <th>时间</th>
                  <th>相对默认分支</th>
                  <th>打开 PR</th>
                  <th>最后推送人</th>
                  <th>保护</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {branches.data?.map((branch) => (
                  <tr key={branch.name}>
                    <td className="mono">
                      {branch.name}
                      {branch.default ? "（默认）" : ""}
                    </td>
                    <td>{branch.subject}</td>
                    <td>{branch.author}</td>
                    <td>{formatTime(branch.authored_at)}</td>
                    <td>
                      领先 {branch.ahead} / 落后 {branch.behind}
                    </td>
                    <td>
                      {branch.pull_requests.length > 0
                        ? branch.pull_requests.map((number) => `#${number}`).join(" ")
                        : "—"}
                    </td>
                    <td>{branch.last_pusher ?? "—"}</td>
                    <td>{branch.protected ? "受保护" : "未保护"}</td>
                    <td>
                      {canWrite && !branch.default && !branch.protected && !current.archived && (
                        <Button
                          variant="outline"
                          onClick={() =>
                            save.mutate(async () => {
                              await api.DELETE("/api/v1/repositories/{id}/branches", {
                                params: { path: { id: repositoryId }, query: { name: branch.name } },
                              });
                            })
                          }
                        >
                          <Trash2 size={14} />
                        </Button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            {branches.data?.length === 0 && <p className="text-center p-10 muted">暂无分支</p>}
          </div>
          {branchModal && (
            <Modal
              title="新建分支"
              close={() => setBranchModal(false)}
              onSave={(data) => {
                save.mutate(async () => {
                  await api.POST("/api/v1/repositories/{id}/branches", {
                    params: { path: { id: repositoryId } },
                    body: { name: field(data, "name"), from: field(data, "from") || undefined },
                  });
                  setBranchModal(false);
                });
              }}
              error={save.error}
              busy={save.isPending}
            >
              <label>
                分支名称
                <input name="name" required maxLength={200} placeholder="feature/xxx" />
              </label>
              <label>
                起点
                <input name="from" placeholder={`默认 ${current.default_branch}`} />
              </label>
            </Modal>
          )}
        </div>
      )}
      {tab === "tags" && (
        <div className="repo-tab-card">
          <div className="toolbar">
            {canWrite && !current.archived && (
              <Button
                onClick={() => {
                  save.reset();
                  setTagModal(true);
                }}
              >
                <Plus size={14} />
                新建标签
              </Button>
            )}
          </div>
          <Feedback error={tags.error} loading={tags.isPending} />
          <div className="record-table">
            <table>
              <thead>
                <tr>
                  <th>标签</th>
                  <th>目标提交</th>
                  <th>类型</th>
                  <th>说明</th>
                  <th>时间</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {tags.data?.map((tag) => (
                  <tr key={tag.name}>
                    <td className="mono">{tag.name}</td>
                    <td className="mono">{tag.target.slice(0, 10)}</td>
                    <td>{tag.annotated ? "附注标签" : "轻量标签"}</td>
                    <td>{tag.subject}</td>
                    <td>{formatTime(tag.created_at)}</td>
                    <td>
                      {canWrite && !current.archived && (
                        <Button
                          variant="outline"
                          onClick={() =>
                            save.mutate(async () => {
                              await api.DELETE("/api/v1/repositories/{id}/tags", {
                                params: { path: { id: repositoryId }, query: { name: tag.name } },
                              });
                            })
                          }
                        >
                          <Trash2 size={14} />
                        </Button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            {tags.data?.length === 0 && <p className="text-center p-10 muted">暂无标签</p>}
          </div>
          {tagModal && (
            <Modal
              title="新建标签"
              close={() => setTagModal(false)}
              onSave={(data) => {
                save.mutate(async () => {
                  await api.POST("/api/v1/repositories/{id}/tags", {
                    params: { path: { id: repositoryId } },
                    body: {
                      name: field(data, "name"),
                      target: field(data, "target") || undefined,
                      message: field(data, "message") || undefined,
                    },
                  });
                  setTagModal(false);
                });
              }}
              error={save.error}
              busy={save.isPending}
            >
              <label>
                标签名称
                <input name="name" required maxLength={200} placeholder="v1.0.0" />
              </label>
              <label>
                目标提交或分支
                <input name="target" placeholder={`默认 ${current.default_branch}`} />
              </label>
              <label>
                说明（填写即创建附注标签）
                <textarea name="message" rows={2} maxLength={2000} />
              </label>
            </Modal>
          )}
        </div>
      )}
      {tab === "issues" && (
        <div className="repo-tab-card">
          <IssuesPanel
            repoId={repositoryId}
            canCollaborate={canCollaborate}
            canMaintain={current.capabilities.maintain}
          />
        </div>
      )}
      {tab === "pulls" && (
        <div className="repo-tab-card">
          <PullsPanel
            repoId={repositoryId}
            canCreate={canWrite}
            canReview={current.capabilities.review}
            canMaintain={current.capabilities.maintain}
            username={me.username}
          />
        </div>
      )}
      {tab === "stats" && (
        <div className="repo-tab-card">
          <StatsPanel repoId={repositoryId} />
        </div>
      )}
      {tab === "security" && (
        <div className="repo-tab-card">
          <SecurityPanel repoId={repositoryId} canMaintain={current.capabilities.maintain} />
        </div>
      )}
      {tab === "webhooks" && (
        <div className="repo-tab-card">
          <WebhooksPanel repoId={repositoryId} canMaintain={current.capabilities.maintain} />
        </div>
      )}
      {tab === "packages" && (
        <div className="repo-tab-card">
          <PackagesPanel repoId={repositoryId} canManage={current.capabilities.manage} />
        </div>
      )}
      {tab === "delivery" && (
        <div className="repo-tab-card">
          <DeliveryPanel repoId={repositoryId} canManage={current.capabilities.manage} />
        </div>
      )}
      {tab === "discussions" && (
        <div className="repo-tab-card">
          <DiscussionsPanel
            repoId={repositoryId}
            membershipId={me.membership_id}
            canCollaborate={canCollaborate}
            canMaintain={current.capabilities.maintain}
          />
        </div>
      )}
      {tab === "wiki" && (
        <div className="repo-tab-card">
          <WikiPanel
            repoId={repositoryId}
            canCollaborate={canCollaborate}
            canMaintain={current.capabilities.maintain}
          />
        </div>
      )}
      {tab === "pipelines" && (
        <div className="repo-tab-card">
          <PipelinesPanel
            repoId={repositoryId}
            canManage={current.capabilities.manage}
            canRun={current.capabilities.write}
          />
        </div>
      )}
      {tab === "commits" && (
        <div className="repo-tab-card">
          <Feedback error={commits.error} loading={commits.isPending} />
          <div className="row gap-2 wrap">
            <label>
              引用或提交
              <input
                value={ref}
                onChange={(event) =>
                  updateParams({ ref: event.target.value || undefined })
                }
                placeholder="分支、标签或提交号"
              />
            </label>
            <label>
              作者
              <input
                value={commitAuthor}
                onChange={(event) => setCommitAuthor(event.target.value)}
                placeholder="姓名或邮箱"
              />
            </label>
            <label>
              起始日期
              <input
                type="date"
                value={commitSince}
                onChange={(event) => setCommitSince(event.target.value)}
              />
            </label>
            <label>
              截止日期
              <input
                type="date"
                value={commitUntil}
                onChange={(event) => setCommitUntil(event.target.value)}
              />
            </label>
            <label>
              文件路径
              <input
                value={historyPath}
                onChange={(event) =>
                  updateParams({ historyPath: event.target.value || undefined })
                }
                placeholder="例如 src/main.rs"
              />
            </label>
          </div>
          <CommitGraph commits={commits.data ?? []} />
        </div>
      )}
      {tab === "rules" && (
        <div className="repo-tab-card">
          <Feedback error={rules.error} loading={rules.isPending} />
          {rules.data && (
            <>
              <p className="muted text-sm">
                当前规则版本 v{rules.data.version}。模式以 refs/ 开头时匹配完整引用名，否则匹配分支或标签短名；多条命中取更严格限制。
              </p>
              {canManage ? (
                <>
                  <textarea
                    className="repo-rules mono"
                    rows={18}
                    value={rulesText}
                    onChange={(e) => setRulesText(e.target.value)}
                    aria-label="保护规则 JSON"
                  />
                  <div className="row gap-2">
                    <Button onClick={saveRules} disabled={save.isPending}>
                      保存规则
                    </Button>
                    <span className="muted text-sm">
                      支持 require_pr、block_force、block_delete、required_approvals、required_checks 等字段。
                    </span>
                  </div>
                </>
              ) : (
                <pre className="repo-file">{rulesText}</pre>
              )}
            </>
          )}
        </div>
      )}
      {tab === "members" && canManage && (
        <div className="repo-tab-card">
          <div className="toolbar">
            <span className="muted text-sm">授权按成员生效，到期后自动失效。</span>
            <Button
              onClick={() => {
                save.reset();
                setGrantModal(true);
              }}
            >
              <Plus size={14} />
              添加成员
            </Button>
          </div>
          <Feedback error={grants.error} loading={grants.isPending} />
          <div className="record-table">
            <table>
              <thead>
                <tr>
                  <th>成员</th>
                  <th>角色</th>
                  <th>评审资格</th>
                  <th>到期</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {grants.data?.map((grant) => (
                  <tr key={grant.membership_id}>
                    <td>
                      {grant.name} <span className="muted text-xs">@{grant.username}</span>
                    </td>
                    <td>{roleText[grant.role] ?? grant.role}</td>
                    <td>{grant.review_eligible ? "可评审" : "不可评审"}</td>
                    <td>{grant.expires_at ? formatTime(grant.expires_at) : "长期"}</td>
                    <td>
                      <Button
                        variant="outline"
                        onClick={() =>
                          save.mutate(async () => {
                            await api.DELETE("/api/v1/repositories/{id}/grants/{membership_id}", {
                              params: {
                                path: { id: repositoryId, membership_id: grant.membership_id },
                              },
                            });
                          })
                        }
                      >
                        <Trash2 size={14} />
                      </Button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            {grants.data?.length === 0 && <p className="text-center p-10 muted">暂无成员授权</p>}
          </div>
          {grantModal && (
            <Modal
              title="添加成员"
              close={() => setGrantModal(false)}
              onSave={(data) => {
                save.mutate(async () => {
                  await api.POST("/api/v1/repositories/{id}/grants", {
                    params: { path: { id: repositoryId } },
                    body: {
                      username: field(data, "username"),
                      role: field(data, "role"),
                      review_eligible: data.get("review_eligible") === "on",
                    },
                  });
                  setGrantModal(false);
                });
              }}
              error={save.error}
              busy={save.isPending}
            >
              <label>
                用户名
                <input name="username" required placeholder="输入成员用户名" />
              </label>
              <label>
                角色
                <select name="role" defaultValue="reader">
                  <option value="reader">读者</option>
                  <option value="collaborator">协作者</option>
                  <option value="developer">开发者</option>
                  <option value="maintainer">维护者</option>
                  <option value="admin">管理员</option>
                </select>
              </label>
              <label className="inline-check">
                <input type="checkbox" name="review_eligible" />
                允许作为评审人批准变更
              </label>
            </Modal>
          )}
        </div>
      )}
      {tab === "events" && (
        <div className="repo-tab-card">
          <Feedback error={events.error} loading={events.isPending} />
          <div className="record-table">
            <table>
              <thead>
                <tr>
                  <th>类型</th>
                  <th>引用 / 事件</th>
                  <th>操作人</th>
                  <th>时间</th>
                </tr>
              </thead>
              <tbody>
                {events.data?.map((event) => (
                  <tr key={event.id}>
                    <td>{event.kind}</td>
                    <td className="mono">
                      {typeof event.payload === "object" && event.payload && "ref" in event.payload
                        ? String((event.payload as Record<string, unknown>).ref)
                        : event.event_key}
                    </td>
                    <td>{event.actor_name ?? event.actor_username ?? "系统"}</td>
                    <td>{formatTime(event.created_at)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            {events.data?.length === 0 && <p className="text-center p-10 muted">暂无事件</p>}
          </div>
        </div>
      )}
      {fileModal && (
        <Modal
          title="新建或更新文件"
          close={() => setFileModal(false)}
          error={save.error}
          busy={save.isPending}
          onSave={() => {
            const form = document.getElementById("file-commit-form") as HTMLFormElement | null;
            if (!form) return;
            const data = new FormData(form);
            const branch = field(data, "branch");
            const filePath = field(data, "path") || uploadName;
            save.mutate(async () => {
              await api.POST("/api/v1/repositories/{id}/file", {
                params: { path: { id: current.id } },
                body: {
                  branch,
                  path: filePath,
                  content: uploadContent ?? field(data, "content"),
                  encoding: uploadContent !== null ? "base64" : "text",
                  message: field(data, "message"),
                },
              });
              setFileModal(false);
              setUploadContent(null);
              setUploadName("");
              updateParams({ ref: branch, path: filePath, view: "file" });
            });
          }}
        >
          <form id="file-commit-form" className="grid gap-3">
            <label>
              分支
              <input name="branch" defaultValue={selectedRef} required />
            </label>
            <label>
              文件路径
              <input
                name="path"
                defaultValue={path}
                required={uploadContent === null}
                placeholder="docs/guide.md"
              />
            </label>
            <label>
              上传文件
              <input
                type="file"
                onChange={async (event) => {
                  const selected = event.target.files?.[0];
                  if (!selected) {
                    setUploadContent(null);
                    setUploadName("");
                    return;
                  }
                  const encoded = await new Promise<string>((resolve, reject) => {
                    const reader = new FileReader();
                    reader.onload = () => {
                      const value = String(reader.result ?? "");
                      resolve(value.includes(",") ? value.slice(value.indexOf(",") + 1) : value);
                    };
                    reader.onerror = () => reject(reader.error);
                    reader.readAsDataURL(selected);
                  });
                  setUploadContent(encoded);
                  setUploadName(selected.name);
                }}
              />
              {uploadName && <span className="muted text-sm">已选择：{uploadName}</span>}
            </label>
            <label>
              文件内容
              <textarea
                name="content"
                rows={8}
                placeholder={uploadContent !== null ? "使用上传文件内容" : "输入文件内容"}
                disabled={uploadContent !== null}
              />
            </label>
            <label>
              提交说明
              <input name="message" required placeholder="更新 README" />
            </label>
          </form>
        </Modal>
      )}
      {tab === "settings" && canManage && (
        <div className="repo-tab-card">
          <SettingsTab me={me} repo={current} />
          <DeleteRepository repo={current} value={deleteInput} onChange={setDeleteInput} />
        </div>
      )}
    </div>
  );
}

function SettingsTab({ repo }: Props & { repo: Repo }) {
  const save = useSave(undefined, ["repositories"], ["repository"], ["repository-tokens"], ["ssh-keys"], ["repositories-trash"], ["repository-tree"], ["repository-file"], ["repository-branches"], ["repository-tags"], ["repository-rules"], ["repository-grants"], ["repository-events"]);
  function saveInfo(data: FormData) {
    save.mutate(async () => {
      await api.PATCH("/api/v1/repositories/{id}", {
        params: { path: { id: repo.id } },
        body: {
          name: field(data, "name"),
          description: field(data, "description"),
          visibility: field(data, "visibility"),
          default_branch: field(data, "default_branch"),
          artifact_retention_days: Number(field(data, "artifact_retention_days")),
        },
      });
    });
  }
  return (
    <div className="repo-settings">
      <form
        className="grid gap-4"
        onSubmit={(e: FormEvent<HTMLFormElement>) => {
          e.preventDefault();
          saveInfo(new FormData(e.currentTarget));
        }}
      >
        <h3>基本信息</h3>
        <label>
          名称
          <input name="name" defaultValue={repo.name} required maxLength={80} />
        </label>
        <label>
          描述
          <textarea name="description" defaultValue={repo.description} rows={2} maxLength={500} />
        </label>
        <div className="form-grid">
          <label>
            可见范围
            <select name="visibility" defaultValue={repo.visibility}>
              <option value="private">私有</option>
              <option value="tenant">租户内可读</option>
              <option value="public">公开</option>
            </select>
          </label>
          <label>
            默认分支
            <input name="default_branch" defaultValue={repo.default_branch} />
          </label>
          <label>
            制品保留天数
            <input
              name="artifact_retention_days"
              type="number"
              min={1}
              max={365}
              defaultValue={repo.artifact_retention_days}
            />
          </label>
        </div>
        <Feedback error={save.error} />
        <div className="row gap-2">
          <Button type="submit" disabled={save.isPending}>
            保存基本信息
          </Button>
          <Button
            type="button"
            variant="outline"
            onClick={() =>
              save.mutate(async () => {
                await api.PATCH("/api/v1/repositories/{id}", {
                  params: { path: { id: repo.id } },
                  body: { archived: !repo.archived },
                });
              })
            }
          >
            {repo.archived ? "取消归档" : "归档仓库"}
          </Button>
        </div>
        <p className="muted text-sm">归档后保留读取和克隆，停止推送、合并与新任务。</p>
      </form>
      <RenamePanel repo={repo} />
      <MirrorPanel repoId={repo.id} />
      <PublicationPanel repoId={repo.id} />
      <ExportPanel repoId={repo.id} />
    </div>
  );
}

function DeleteRepository({
  repo,
  value,
  onChange,
}: {
  repo: Repo;
  value: string;
  onChange: (value: string) => void;
}) {
  const save = useSave(undefined, ["repositories"], ["repository"], ["repository-tokens"], ["ssh-keys"], ["repositories-trash"], ["repository-tree"], ["repository-file"], ["repository-branches"], ["repository-tags"], ["repository-rules"], ["repository-grants"], ["repository-events"]);
  const navigate = useNavigate();
  return (
    <div className="repo-settings repo-danger">
      <h3>删除仓库</h3>
      <p className="muted text-sm">
        仓库将进入回收站，保留读取权限与 Git 历史；恢复时重新核对路径与权限。删除前请核对仓库全名。
      </p>
      <div className="row gap-2">
        <input
          aria-label="仓库全名"
          placeholder={repo.full_name}
          value={value}
          onChange={(e) => onChange(e.target.value)}
        />
        <Button
          variant="outline"
          disabled={value !== repo.full_name || save.isPending}
          onClick={() =>
            save.mutate(async () => {
              await api.DELETE("/api/v1/repositories/{id}", {
                params: { path: { id: repo.id } },
                body: { confirm: value },
              });
              navigate("/repositories");
            })
          }
        >
          移入回收站
        </Button>
      </div>
      <Feedback error={save.error} />
    </div>
  );
}
