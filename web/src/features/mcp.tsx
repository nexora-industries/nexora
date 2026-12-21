import { useQuery } from "@tanstack/react-query";
import {
  Check,
  Copy,
  KeyRound,
  PlugZap,
  Plus,
  RefreshCw,
  ShieldCheck,
  Trash2,
  Wrench,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Feedback, field, Modal, RecordFilters, Table } from "../components/common";
import { useConfirm } from "../components/dialog-provider";
import { Button } from "../components/ui/button";
import { api, type Models, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";
import type { Props } from "./members";
import "./mcp.css";

type TokenView = Models["McpTokenView"];
type ToolView = Models["McpToolView"];
type TokenState = "active" | "expired" | "revoked";
type ScopeKey = "project_ids" | "repository_ids" | "knowledge_base_ids" | "workspace_ids";
type ScopeNames = Record<ScopeKey, Map<string, string>>;
type ScopeFieldState = {
  options: { id: string; label: string }[];
  loading: boolean;
  error: Error | null;
  unavailable?: string;
};

const recordWriteTools = new Set<string>(["create_record", "update_record"]);
const knowledgeWriteTools = new Set<string>([
  "create_knowledge_document",
  "update_knowledge_document",
]);

const toolSourceLabels: Record<ToolView["source"], string> = {
  user_token: "用户 Token 可授予",
  workflow_task: "仅流程任务",
  workspace_session: "仅工作空间会话",
  task_completion: "仅流程 / 委托任务完成",
};

const scopes: {
  key: ScopeKey;
  label: string;
  legend: string;
  empty: string;
}[] = [
  { key: "project_ids", label: "项目", legend: "项目", empty: "暂无可选项目" },
  { key: "repository_ids", label: "仓库", legend: "Git 仓库", empty: "暂无可选仓库" },
  { key: "knowledge_base_ids", label: "知识库", legend: "知识库", empty: "暂无可选知识库" },
  {
    key: "workspace_ids",
    label: "工作空间",
    legend: "Agent 工作空间",
    empty: "暂无可选 Agent 工作空间",
  },
];

const stateLabels: Record<TokenState, string> = {
  active: "有效",
  expired: "已过期",
  revoked: "已撤销",
};

const stateFilters = [
  { value: "all", label: "全部状态" },
  { value: "active", label: "有效" },
  { value: "expired", label: "已过期" },
  { value: "revoked", label: "已撤销" },
];

function toolLabel(value: string, catalog: ToolView[] | undefined) {
  return catalog?.find((tool) => tool.name === value)?.title ?? value;
}

function tokenState(token: TokenView): TokenState {
  if (token.revoked_at) return "revoked";
  if (token.expires_at && new Date(token.expires_at).getTime() <= Date.now()) return "expired";
  return "active";
}

function shortId(id: string) {
  return id.length > 10 ? `${id.slice(0, 8)}…` : id;
}

function parseIds(data: FormData, key: ScopeKey) {
  return data.getAll(key).map(String).filter(Boolean);
}

function CopyButton({ value, label = "复制" }: { value: string; label?: string }) {
  const [status, setStatus] = useState<"idle" | "copied" | "failed">("idle");
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => {
    clearTimeout(timer.current);
    return () => clearTimeout(timer.current);
  }, []);
  async function copy() {
    try {
      await navigator.clipboard.writeText(value);
      setStatus("copied");
    } catch {
      setStatus("failed");
    }
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setStatus("idle"), 1800);
  }
  return (
    <Button type="button" variant="outline" onClick={copy}>
      {status === "copied" ? <Check size={14} /> : <Copy size={14} />}
      {status === "copied" ? "已复制" : status === "failed" ? "复制失败，请手动复制" : label}
    </Button>
  );
}

function ScopeSummary({ token, names }: { token: TokenView; names: ScopeNames }) {
  const selected = scopes.filter((scope) => token[scope.key].length > 0);
  if (selected.length === 0)
    return (
      <span className="tag" title="不额外限制资源范围，Token 仅受创建者当前权限约束">
        不额外限制
      </span>
    );
  return (
    <div className="mcp-scope-summary">
      {selected.map((scope) => {
        const items = token[scope.key].map((id) => names[scope.key].get(id) ?? shortId(id));
        const shown =
          items.length <= 2 ? items.join("、") : `${items.slice(0, 2).join("、")} 等 ${items.length} 个`;
        return (
          <div key={scope.key} className="mcp-scope-line" title={`${scope.label}：${items.join("、")}`}>
            <span className="mcp-scope-label">{scope.label}</span>
            <span className="mcp-scope-value">{shown}</span>
          </div>
        );
      })}
    </div>
  );
}

function ScopeField({
  scope,
  options,
  loading,
  error,
  unavailable,
}: ScopeFieldState & { scope: (typeof scopes)[number] }) {
  return (
    <fieldset className="mcp-scope-field">
      <legend>
        {scope.legend}
        <span className="mcp-field-optional">不选表示不额外限制</span>
      </legend>
      {unavailable ? (
        <p className="mcp-scope-empty">{unavailable}</p>
      ) : loading ? (
        <p className="mcp-scope-empty">加载中…</p>
      ) : error ? (
        <p role="alert" className="mcp-scope-empty negative">
          列表加载失败：{error.message}
        </p>
      ) : options.length === 0 ? (
        <p className="mcp-scope-empty">{scope.empty}</p>
      ) : (
        <div className="mcp-scope-options">
          {options.map((option) => (
            <label key={option.id} className="mcp-scope-option">
              <input type="checkbox" name={scope.key} value={option.id} />
              <span>{option.label}</span>
            </label>
          ))}
        </div>
      )}
    </fieldset>
  );
}

function ToolCard({ tool }: { tool: ToolView }) {
  return (
    <li className="mcp-tool-card">
      <div className="mcp-tool-card-head">
        <strong>{tool.title}</strong>
        <code className="mono">{tool.name}</code>
      </div>
      <div className="mcp-tool-card-tags">
        <span className={tool.read_only ? "tag" : "tag mcp-tool-write"}>
          {tool.read_only ? "只读" : "写入"}
        </span>
        {!tool.grantable && <span className="tag">{toolSourceLabels[tool.source]}</span>}
      </div>
      <p className="muted text-sm mcp-tool-card-desc">{tool.description}</p>
      <details className="mcp-tool-schema">
        <summary>参数结构</summary>
        <pre className="mono">{JSON.stringify(tool.input_schema, null, 2)}</pre>
      </details>
    </li>
  );
}

export function Mcp({ me }: Props) {
  const [search, setSearch] = useState("");
  const [status, setStatus] = useState("all");
  const [creating, setCreating] = useState(false);
  const [formError, setFormError] = useState<Error | null>(null);
  const [secret, setSecret] = useState<Models["McpTokenCreated"] | null>(null);
  const secretPanel = useRef<HTMLElement>(null);
  const confirm = useConfirm();
  const save = useSave(undefined, ["mcp-tokens"]);

  const canProjects = me.permissions.includes("projects");
  const canRepositories = me.permissions.includes("repositories");
  const canKnowledge = me.permissions.includes("knowledge");
  const canWorkspaces = me.permissions.includes("agent-workspaces") || canProjects;

  const tokens = useQuery({
    queryKey: ["mcp-tokens"],
    queryFn: async () => (await api.GET("/api/v1/mcp-tokens")).data ?? [],
  });
  const toolCatalog = useQuery({
    queryKey: ["mcp-tools"],
    queryFn: async () => (await api.GET("/api/v1/mcp-tools")).data ?? [],
  });
  const toolData = toolCatalog.data;
  const grantableTools =
    toolData?.filter((tool) => tool.grantable).sort((a, b) => Number(b.read_only) - Number(a.read_only)) ??
    [];
  const runtimeTools = toolData?.filter((tool) => !tool.grantable) ?? [];
  const projectList = useQuery({
    queryKey: ["mcp-scope-projects"],
    queryFn: async () => (await api.GET("/api/v1/projects")).data ?? [],
    enabled: canProjects,
  });
  const repositoryList = useQuery({
    queryKey: ["mcp-scope-repositories"],
    queryFn: async () => (await api.GET("/api/v1/repositories", { params: { query: {} } })).data ?? [],
    enabled: canRepositories,
  });
  const knowledgeList = useQuery({
    queryKey: ["mcp-scope-knowledge"],
    queryFn: async () => (await api.GET("/api/v1/knowledge-bases")).data ?? [],
    enabled: canKnowledge,
  });
  const workspaceList = useQuery({
    queryKey: ["mcp-scope-workspaces"],
    queryFn: async () => (await api.GET("/api/v1/agent-workspaces")).data ?? [],
    enabled: canWorkspaces,
  });

  useEffect(() => {
    if (secret) secretPanel.current?.scrollIntoView({ block: "nearest" });
  }, [secret]);

  const names: ScopeNames = {
    project_ids: new Map((projectList.data ?? []).map((item) => [item.id, item.name])),
    repository_ids: new Map((repositoryList.data ?? []).map((item) => [item.id, item.full_name])),
    knowledge_base_ids: new Map((knowledgeList.data ?? []).map((item) => [item.id, item.name])),
    workspace_ids: new Map((workspaceList.data ?? []).map((item) => [item.id, item.name])),
  };
  const scopeFields: Record<ScopeKey, ScopeFieldState> = {
    project_ids: {
      options: (projectList.data ?? []).map((item) => ({ id: item.id, label: item.name })),
      loading: projectList.isPending,
      error: projectList.error,
      unavailable: canProjects
        ? undefined
        : "当前账号没有「项目空间」菜单权限，无法从列表选择；不选择即不额外限制。",
    },
    repository_ids: {
      options: (repositoryList.data ?? []).map((item) => ({ id: item.id, label: item.full_name })),
      loading: repositoryList.isPending,
      error: repositoryList.error,
      unavailable: canRepositories
        ? undefined
        : "当前账号没有「Git 代码库」菜单权限，无法从列表选择；不选择即不额外限制。",
    },
    knowledge_base_ids: {
      options: (knowledgeList.data ?? []).map((item) => ({ id: item.id, label: item.name })),
      loading: knowledgeList.isPending,
      error: knowledgeList.error,
      unavailable: canKnowledge
        ? undefined
        : "当前账号没有「知识中心」菜单权限，无法从列表选择；不选择即不额外限制。",
    },
    workspace_ids: {
      options: (workspaceList.data ?? []).map((item) => ({ id: item.id, label: item.name })),
      loading: workspaceList.isPending,
      error: workspaceList.error,
      unavailable: canWorkspaces
        ? undefined
        : "当前账号没有「Agent 工作空间」或「项目空间」菜单权限，无法从列表选择；不选择即不额外限制。",
    },
  };

  const keyword = search.trim().toLowerCase();
  const rows = tokens.data?.filter((token) => {
    if (status !== "all" && tokenState(token) !== status) return false;
    if (!keyword) return true;
    return `${token.name} ${token.token_prefix} ${token.owner_name} ${token.allowed_tools.join(" ")} ${token.allowed_tools.map((tool) => toolLabel(tool, toolData)).join(" ")}`
      .toLowerCase()
      .includes(keyword);
  });

  const endpoint = `${window.location.origin}/mcp`;
  const configTemplate = `{
  "mcpServers": {
    "nexora": {
      "type": "http",
      "url": "${endpoint}",
      "headers": {
        "Authorization": "Bearer <在此填入完整 MCP Token>"
      }
    }
  }
}`;

  function openCreate() {
    save.reset();
    setFormError(null);
    setCreating(true);
  }

  function closeCreate() {
    if (save.isPending) return;
    setCreating(false);
    setFormError(null);
    save.reset();
  }

  function create(data: FormData) {
    if (save.isPending) return;
    setFormError(null);
    const name = field(data, "name").trim();
    const allowed_tools = data.getAll("tools").map(String);
    const project_ids = parseIds(data, "project_ids");
    const knowledge_base_ids = parseIds(data, "knowledge_base_ids");
    const expiry = field(data, "expires_at");
    if (!name) {
      setFormError(new Error("请填写 Token 名称"));
      return;
    }
    if (allowed_tools.length === 0) {
      setFormError(new Error("请至少选择一项允许的工具"));
      return;
    }
    if (allowed_tools.some((tool) => recordWriteTools.has(tool)) && project_ids.length === 0) {
      setFormError(new Error("使用新增或修改记录工具时，必须显式选择至少一个项目范围"));
      return;
    }
    if (
      allowed_tools.some((tool) => knowledgeWriteTools.has(tool)) &&
      knowledge_base_ids.length === 0
    ) {
      setFormError(new Error("使用创建或更新知识文档工具时，必须显式选择至少一个知识库范围"));
      return;
    }
    let expires: string | undefined;
    if (expiry) {
      const date = new Date(expiry);
      if (Number.isNaN(date.getTime()) || date.getTime() <= Date.now()) {
        setFormError(new Error("到期时间必须晚于当前时间"));
        return;
      }
      expires = date.toISOString();
    }
    const body: Models["McpTokenInput"] = {
      name,
      allowed_tools,
      project_ids,
      repository_ids: parseIds(data, "repository_ids"),
      workspace_ids: parseIds(data, "workspace_ids"),
      knowledge_base_ids,
      ...(expires ? { expires_at: expires } : {}),
    };
    save.mutate(async () => {
      const response = await api.POST("/api/v1/mcp-tokens", { body });
      if (!response.data) throw new Error("创建失败：服务端未返回 Token");
      setSecret(response.data);
      setCreating(false);
    });
  }

  async function rotate(token: TokenView) {
    const confirmed = await confirm({
      title: `轮换 Token「${token.name}」？`,
      description:
        "轮换后旧 Token 立即失效，新 Token 沿用当前名称、允许工具与资源范围；完整 Token 仅展示一次，请准备好更新客户端配置。",
      confirmText: "轮换 Token",
    });
    if (!confirmed) return;
    save.reset();
    save.mutate(async () => {
      const response = await api.POST("/api/v1/mcp-tokens/{id}/rotate", {
        params: { path: { id: token.id } },
      });
      if (!response.data) throw new Error("轮换失败：服务端未返回新 Token");
      setSecret(response.data);
    });
  }

  async function revoke(token: TokenView) {
    const confirmed = await confirm({
      title: `撤销 Token「${token.name}」？`,
      description:
        "撤销后，使用该 Token 的 MCP 客户端会立即失去访问能力；此操作不可恢复，已撤销的 Token 无法再次启用。",
      confirmText: "撤销 Token",
      destructive: true,
    });
    if (!confirmed) return;
    save.reset();
    save.mutate(async () => {
      await api.DELETE("/api/v1/mcp-tokens/{id}", { params: { path: { id: token.id } } });
      setSecret((current) => (current?.id === token.id ? null : current));
    });
  }

  return (
    <div className="mcp-page">
      <section className="mcp-guide" aria-labelledby="mcp-guide-title">
        <div className="mcp-guide-copy">
          <span className="mcp-guide-icon" aria-hidden="true">
            <PlugZap size={20} />
          </span>
          <div>
            <h2 id="mcp-guide-title">连接 MCP 客户端</h2>
            <p className="muted text-sm">
              使用 Bearer Token 通过 MCP Streamable HTTP 接入 NEXORA。Token
              代表创建者本人，只能收窄其当前权限；完整 Token 仅在创建或轮换时展示一次。
            </p>
          </div>
        </div>
        <dl className="mcp-connection">
          <div className="mcp-connection-item">
            <dt>MCP 端点</dt>
            <dd>
              <code className="mono">{endpoint}</code>
              <CopyButton value={endpoint} label="复制端点" />
            </dd>
          </div>
          <div className="mcp-connection-item">
            <dt>鉴权请求头</dt>
            <dd>
              <code className="mono">Authorization: Bearer &lt;Token&gt;</code>
            </dd>
          </div>
        </dl>
        <details className="mcp-config">
          <summary>客户端配置示例</summary>
          <div className="mcp-config-body">
            <pre className="mono">{configTemplate}</pre>
            <div className="mcp-config-foot">
              <span className="muted text-xs">
                将占位内容替换为新建 Token 的完整值；不要把 Token 写入仓库或日志。
              </span>
              <CopyButton value={configTemplate} label="复制配置模板" />
            </div>
          </div>
        </details>
      </section>

      {secret && (
        <section ref={secretPanel} className="mcp-secret notice ok" aria-live="polite">
          <div className="mcp-secret-head">
            <div className="mcp-secret-title">
              <ShieldCheck size={18} />
              <div>
                <strong>新 Token「{secret.name}」已生成，完整 Token 仅展示这一次</strong>
                <p className="muted text-sm">
                  请立即复制并妥善保存。关闭此提示后将无法再次查看完整 Token，只能看到前缀{" "}
                  {secret.token_prefix}…；如有遗失请轮换 Token。
                </p>
              </div>
            </div>
            <Button type="button" variant="outline" onClick={() => setSecret(null)}>
              我已保存，关闭
            </Button>
          </div>
          <div className="mcp-secret-value">
            <input
              readOnly
              aria-label="完整 MCP Token"
              autoComplete="off"
              spellCheck={false}
              value={secret.token}
              onFocus={(event) => event.currentTarget.select()}
              onClick={(event) => event.currentTarget.select()}
            />
            <CopyButton key={secret.token} value={secret.token} label="复制 Token" />
          </div>
          <div className="mcp-secret-meta muted text-xs">
            <span>
              前缀 <code className="mono">{secret.token_prefix}…</code>
            </span>
            <span>
              允许工具：{secret.allowed_tools.map((tool) => toolLabel(tool, toolData)).join("、")}
            </span>
            <span>到期时间：{secret.expires_at ? formatTime(secret.expires_at) : "长期有效"}</span>
          </div>
        </section>
      )}

      <section className="mcp-catalog" aria-labelledby="mcp-catalog-title">
        <div className="mcp-guide-copy">
          <span className="mcp-guide-icon" aria-hidden="true">
            <Wrench size={20} />
          </span>
          <div>
            <h2 id="mcp-catalog-title">MCP 提供的工具</h2>
            <p className="muted text-sm">
              {toolData
                ? `当前共 ${toolData.length} 项工具，其中 ${grantableTools.length} 项可授予 Token。`
                : ""}
              清单来自服务端当前工具定义，与 MCP tools/list 的描述一致；客户端实际可见的工具还会按
              Token 的允许列表与调用来源筛选。实际调用仍会校验资源范围与成员实时权限。
            </p>
          </div>
        </div>
        {toolCatalog.isPending && <p className="muted text-sm">正在加载工具清单…</p>}
        {toolCatalog.error && (
          <p role="alert" className="text-sm negative">
            工具清单加载失败：{toolCatalog.error.message}
          </p>
        )}
        {toolData && (
          <>
            <div className="mcp-tool-group">
              <div className="mcp-tool-group-head">
                <h3>
                  Token 可授予 <span className="count">{grantableTools.length}</span>
                </h3>
                <p className="muted text-xs">
                  在「新建 Token」中可勾选的工具；写入工具还需选择对应的项目或知识库范围。
                </p>
              </div>
              <ul className="mcp-tool-cards">
                {grantableTools.map((tool) => (
                  <ToolCard key={tool.name} tool={tool} />
                ))}
              </ul>
            </div>
            {runtimeTools.length > 0 && (
              <div className="mcp-tool-group">
                <div className="mcp-tool-group-head">
                  <h3>
                    仅运行时 <span className="count">{runtimeTools.length}</span>
                  </h3>
                  <p className="muted text-xs">
                    这些工具不会出现在用户 Token
                    的允许工具中，只对对应来源的 Agent 运行可见。
                  </p>
                </div>
                <ul className="mcp-tool-cards">
                  {runtimeTools.map((tool) => (
                    <ToolCard key={tool.name} tool={tool} />
                  ))}
                </ul>
              </div>
            )}
          </>
        )}
      </section>

      <div className="record-tools">
        <RecordFilters
          subject="Token"
          placeholder="搜索名称、前缀、创建者或工具"
          search={search}
          onSearch={setSearch}
          filter={status}
          onFilter={setStatus}
          count={rows?.length}
          options={stateFilters}
        />
        <Button className="ml-auto" disabled={save.isPending} onClick={openCreate}>
          <Plus size={16} />
          新建 Token
        </Button>
      </div>
      {!creating && <Feedback error={save.error} />}
      <Feedback error={tokens.error} loading={tokens.isPending} />
      <Table
        kind="repository-tokens"
        heads={[
          "名称",
          "前缀",
          "创建者",
          "允许工具",
          "资源范围",
          "到期时间",
          "最近使用",
          "状态",
          "操作",
        ]}
        empty={rows?.length === 0}
        emptyText={
          tokens.data?.length
            ? "没有符合条件的 MCP Token"
            : "暂无 MCP Token，点击右上角「新建 Token」开始接入"
        }
      >
        {rows?.map((token) => {
          const state = tokenState(token);
          return (
            <tr key={token.id}>
              <td>
                <span className="record-icon">
                  <KeyRound size={17} />
                </span>
                <span className="mcp-token-name">{token.name}</span>
              </td>
              <td data-label="前缀" className="mono mcp-token-prefix">
                {token.token_prefix}…
              </td>
              <td data-label="创建者">{token.owner_name || "—"}</td>
              <td data-label="允许工具">
                {token.allowed_tools.length ? (
                  <div className="mcp-tool-tags">
                    {token.allowed_tools.map((tool) => (
                      <span className="tag" key={tool} title={tool}>
                        {toolLabel(tool, toolData)}
                      </span>
                    ))}
                  </div>
                ) : (
                  "—"
                )}
              </td>
              <td data-label="资源范围">
                <ScopeSummary token={token} names={names} />
              </td>
              <td data-label="到期时间">
                {token.expires_at ? formatTime(token.expires_at) : "长期有效"}
              </td>
              <td data-label="最近使用">
                {token.last_used_at ? formatTime(token.last_used_at) : "尚未使用"}
              </td>
              <td data-label="状态">
                <span className={state === "active" ? "status enabled" : "status rejected"}>
                  {stateLabels[state]}
                </span>
                {state === "revoked" && token.revoked_at && (
                  <small className="mcp-status-note muted">撤销于 {formatTime(token.revoked_at)}</small>
                )}
              </td>
              <td>
                {state === "revoked" ? (
                  <span className="muted">—</span>
                ) : (
                  <div className="mcp-row-actions">
                    {state === "active" && (
                      <Button variant="link" disabled={save.isPending} onClick={() => rotate(token)}>
                        <RefreshCw size={13} />
                        轮换
                      </Button>
                    )}
                    <Button variant="danger" disabled={save.isPending} onClick={() => revoke(token)}>
                      <Trash2 size={13} />
                      撤销
                    </Button>
                  </div>
                )}
              </td>
            </tr>
          );
        })}
      </Table>

      {creating && (
        <Modal
          title="新建 MCP Token"
          close={closeCreate}
          onSave={create}
          error={formError ?? save.error}
          busy={save.isPending}
          submit="创建 Token"
        >
          <div
            className="form-grid two"
            onChange={() => {
              setFormError(null);
              if (save.error) save.reset();
            }}
          >
            <label>
              Token 名称
              <input
                required
                name="name"
                maxLength={80}
                placeholder="例如：本机代码助手"
                autoComplete="off"
              />
            </label>
            <div className="mcp-field">
              <label>
                到期时间（可选）
                <input type="datetime-local" name="expires_at" />
              </label>
              <p className="muted text-xs mcp-field-hint">
                留空表示长期有效；到期后 Token 自动失效，需要新建。
              </p>
            </div>
            <fieldset className="mcp-tools-field span-2">
              <legend>
                允许的工具
                <span className="mcp-field-optional">至少选择一项</span>
              </legend>
              {toolCatalog.isPending ? (
                <p className="mcp-scope-empty">工具列表加载中…</p>
              ) : toolCatalog.error ? (
                <p role="alert" className="mcp-scope-empty negative">
                  工具列表加载失败：{toolCatalog.error.message}
                </p>
              ) : grantableTools.length === 0 ? (
                <p className="mcp-scope-empty">当前没有可授予 Token 的 MCP 工具</p>
              ) : (
                <div className="mcp-tool-options">
                  {grantableTools.map((tool) => (
                    <label key={tool.name} className="mcp-tool-option">
                      <input
                        type="checkbox"
                        name="tools"
                        value={tool.name}
                        defaultChecked={tool.read_only}
                      />
                      <span className="mcp-tool-copy">
                        <span className="mcp-tool-title">
                          <strong>{tool.title}</strong>
                          {!tool.read_only && <span className="tag">写入</span>}
                          <code className="mono">{tool.name}</code>
                        </span>
                        <small className="muted">{tool.description}</small>
                      </span>
                    </label>
                  ))}
                </div>
              )}
            </fieldset>
            <div className="mcp-scope-intro span-2">
              <h3>资源范围（可选）</h3>
              <p className="muted text-xs">
                只读工具不勾选表示不额外限制，勾选后仅能访问所选资源；使用新增或修改记录工具时，必须显式选择项目。Token
                始终以创建者本人的实时权限为上限，不能访问未授权项目、绕过视图权限或修改归档项目；使用创建或更新知识文档工具时，必须显式选择知识库。
              </p>
            </div>
            {scopes.map((scope) => (
              <ScopeField key={scope.key} scope={scope} {...scopeFields[scope.key]} />
            ))}
          </div>
        </Modal>
      )}
    </div>
  );
}
