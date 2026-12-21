import { useMutation, useQuery } from "@tanstack/react-query";
import {
  BookOpen,
  Building2,
  FilePlus2,
  FileText,
  Download,
  FolderKanban,
  History,
  LibraryBig,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
  Upload,
  X,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Feedback, field, Modal } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models as Schema, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";
import type { Props } from "./members";

type BaseScope = "all" | "project" | "tenant";
type DocumentStatus = "all" | "indexed" | "pending" | "failed";
type DocumentSort = "recent" | "name" | "version";

function documentStatus(status: string) {
  if (status === "indexed") return { label: "文件就绪", className: "status enabled" };
  if (status === "failed") return { label: "文件异常", className: "status rejected" };
  return { label: "待写入", className: "status" };
}

function VersionContent({ baseId, documentId, version }: { baseId: string; documentId: string; version: number }) {
  const content = useQuery({
    queryKey: ["document-content", baseId, documentId, version],
    queryFn: async () =>
      (
        await api.GET("/api/v1/knowledge-bases/{id}/documents/{document}/content", {
          params: { path: { id: baseId, document: documentId }, query: { version } },
        })
      ).data,
  });
  return (
    <>
      <Feedback error={content.error} loading={content.isPending} />
      {content.data && <pre className="text-xs whitespace-pre-wrap">{content.data.content}</pre>}
    </>
  );
}

export function Knowledge({ me }: Props) {
  const bases = useQuery({
    queryKey: ["knowledge-bases"],
    queryFn: async () => (await api.GET("/api/v1/knowledge-bases")).data,
  });
  const projects = useQuery({
    queryKey: ["projects", "", "all"],
    queryFn: async () => (await api.GET("/api/v1/projects")).data,
    enabled: me.permissions.includes("projects"),
  });
  const [selected, setSelected] = useState("");
  const [createOpen, setCreateOpen] = useState(false);
  const [uploadOpen, setUploadOpen] = useState(false);
  const [versionDoc, setVersionDoc] = useState<Schema["DocumentMeta"] | null>(null);
  const [historyDoc, setHistoryDoc] = useState<Schema["DocumentMeta"] | null>(null);
  const [query, setQuery] = useState("");
  const [baseQuery, setBaseQuery] = useState("");
  const [baseScope, setBaseScope] = useState<BaseScope>("all");
  const [documentQuery, setDocumentQuery] = useState("");
  const [statusFilter, setStatusFilter] = useState<DocumentStatus>("all");
  const [documentSort, setDocumentSort] = useState<DocumentSort>("recent");

  useEffect(() => {
    if (!bases.data?.length) {
      if (selected) setSelected("");
      return;
    }
    if (!bases.data.some((item) => item.id === selected)) setSelected(bases.data[0].id);
  }, [bases.data, selected]);

  const documents = useQuery({
    queryKey: ["documents", selected],
    queryFn: async () =>
      (
        await api.GET("/api/v1/knowledge-bases/{id}/documents", {
          params: { path: { id: selected } },
        })
      ).data,
    enabled: Boolean(selected),
  });
  const versions = useQuery({
    queryKey: ["document-versions", historyDoc?.id],
    queryFn: async () =>
      (
        await api.GET("/api/v1/knowledge-bases/{id}/documents/{document}/versions", {
          params: { path: { id: selected, document: historyDoc?.id as string } },
        })
      ).data,
    enabled: Boolean(historyDoc),
  });
  const search = useMutation({
    mutationFn: async () =>
      (
        await api.POST("/api/v1/knowledge-bases/{id}/query", {
          params: { path: { id: selected } },
          body: { query, context_lines: 1 },
        })
      ).data,
  });
  const editingContent = useQuery({
    queryKey: ["document-content", selected, versionDoc?.id, versionDoc?.version],
    queryFn: async () =>
      (
        await api.GET("/api/v1/knowledge-bases/{id}/documents/{document}/content", {
          params: { path: { id: selected, document: versionDoc?.id as string } },
        })
      ).data,
    enabled: Boolean(versionDoc),
  });
  const download = useMutation({
    mutationFn: async (doc: Schema["DocumentMeta"]) => {
      const response = await api.GET("/api/v1/knowledge-bases/{id}/documents/{document}/content", {
        params: { path: { id: selected, document: doc.id } },
      });
      if (!response.data) throw new Error("文档正文下载失败");
      const url = URL.createObjectURL(
        new Blob([response.data.content], { type: "text/markdown;charset=utf-8" }),
      );
      const anchor = document.createElement("a");
      anchor.href = url;
      anchor.download = doc.path.split("/").pop() || `${doc.name}.md`;
      anchor.click();
      URL.revokeObjectURL(url);
    },
  });
  const save = useSave(undefined, ["knowledge-bases"], ["documents"], ["document-versions"]);
  const [grantBase, setGrantBase] = useState<Schema["KnowledgeBaseSummary"] | null>(null);
  const grantSave = useSave(() => setGrantBase(null), ["knowledge-grants"]);
  const grants = useQuery({
    queryKey: ["knowledge-grants", grantBase?.id],
    queryFn: async () =>
      (
        await api.GET("/api/v1/knowledge-bases/{id}/grants", {
          params: { path: { id: grantBase?.id as string } },
        })
      ).data,
    enabled: Boolean(grantBase),
  });
  const memberOptions = useQuery({
    queryKey: ["member-options"],
    queryFn: async () => (await api.GET("/api/v1/member-options")).data,
    enabled: Boolean(grantBase),
  });

  const allBases = useMemo(() => bases.data ?? [], [bases.data]);
  const base = allBases.find((item) => item.id === selected);
  const visibleBases = useMemo(() => {
    const keyword = baseQuery.trim().toLocaleLowerCase();
    return allBases.filter((item) => {
      const inScope =
        baseScope === "all" ||
        (baseScope === "project" ? Boolean(item.project_id) : !item.project_id);
      const matchesKeyword =
        !keyword ||
        `${item.name} ${item.project_name ?? "租户"}`.toLocaleLowerCase().includes(keyword);
      return inScope && matchesKeyword;
    });
  }, [allBases, baseQuery, baseScope]);
  const totalDocuments = useMemo(
    () => allBases.reduce((total, item) => total + item.document_count, 0),
    [allBases],
  );
  const documentItems = useMemo(() => documents.data ?? [], [documents.data]);
  const visibleDocuments = useMemo(() => {
    const keyword = documentQuery.trim().toLocaleLowerCase();
    return documentItems
      .filter((doc) => {
        const matchesKeyword = !keyword || doc.name.toLocaleLowerCase().includes(keyword);
        const matchesStatus =
          statusFilter === "all" ||
          (statusFilter === "pending"
            ? doc.status !== "indexed" && doc.status !== "failed"
            : doc.status === statusFilter);
        return matchesKeyword && matchesStatus;
      })
      .sort((a, b) => {
        if (documentSort === "name") return a.name.localeCompare(b.name, "zh-CN");
        if (documentSort === "version") return b.version - a.version;
        return new Date(b.updated_at).getTime() - new Date(a.updated_at).getTime();
      });
  }, [documentItems, documentQuery, documentSort, statusFilter]);
  const indexedCount = documentItems.filter((doc) => doc.status === "indexed").length;
  const attentionCount = documentItems.filter((doc) => doc.status !== "indexed").length;
  const lineCount = documentItems.reduce((total, doc) => total + doc.line_count, 0);

  function selectBase(id: string) {
    setSelected(id);
    search.reset();
    setDocumentQuery("");
    setStatusFilter("all");
  }

  function openCreate() {
    save.reset();
    setCreateOpen(true);
  }

  function openUpload() {
    save.reset();
    setUploadOpen(true);
  }

  return (
    <>
      <Feedback error={bases.error} loading={bases.isPending} />
      <div className="knowledge-workspace">
        <aside className="knowledge-bases project-nav" aria-label="知识库导航">
          <div className="knowledge-base-tools">
            <div className="knowledge-base-search">
              <Search size={16} aria-hidden="true" />
              <input
                type="search"
                aria-label="搜索知识库"
                placeholder="查找知识库"
                value={baseQuery}
                onChange={(event) => setBaseQuery(event.target.value)}
              />
            </div>
            <Button
              type="button"
              className="knowledge-add-button"
              aria-label="新增"
              title="新增知识库"
              onClick={openCreate}
            >
              <Plus size={17} />
            </Button>
          </div>
          <fieldset className="knowledge-scope-tabs" aria-label="知识库范围">
            {(
              [
                ["all", "全部"],
                ["project", "项目"],
                ["tenant", "租户"],
              ] as const
            ).map(([value, label]) => (
              <button
                type="button"
                key={value}
                className={baseScope === value ? "active" : ""}
                aria-pressed={baseScope === value}
                onClick={() => setBaseScope(value)}
              >
                {label}
              </button>
            ))}
          </fieldset>
          <div className="knowledge-base-list">
            {visibleBases.map((item) => (
              <button
                type="button"
                key={item.id}
                className={item.id === selected ? "knowledge-base-item active" : "knowledge-base-item"}
                aria-current={item.id === selected ? "true" : undefined}
                onClick={() => selectBase(item.id)}
              >
                <span className="knowledge-base-item-top">
                  <span className="knowledge-base-icon">
                    <BookOpen size={16} aria-hidden="true" />
                  </span>
                  <strong>{item.name}</strong>
                  <span className="knowledge-base-count">{item.document_count}</span>
                </span>
                <span className="knowledge-base-meta">
                  {item.project_id ? <FolderKanban size={12} /> : <Building2 size={12} />}
                  <span>{item.project_name ?? "租户知识库"}</span>
                </span>
              </button>
            ))}
            {!bases.isPending && visibleBases.length === 0 && (
              <div className="knowledge-base-empty">
                <Search size={20} />
                <p>{allBases.length ? "没有匹配的知识库" : "暂无知识库"}</p>
                {allBases.length > 0 && (
                  <button
                    type="button"
                    onClick={() => {
                      setBaseQuery("");
                      setBaseScope("all");
                    }}
                  >
                    清除筛选
                  </button>
                )}
              </div>
            )}
          </div>
          <div className="knowledge-base-summary">
            <span>{allBases.length} 个知识库</span>
            <span>{totalDocuments} 篇文档</span>
          </div>
        </aside>

        <section className="knowledge-documents" aria-label="文档管理">
          {!base && (
            <div className="knowledge-empty knowledge-empty-main">
              <LibraryBig size={30} />
              <strong>{allBases.length ? "选择一个知识库" : "创建第一个知识库"}</strong>
              <p>{allBases.length ? "从左侧选择后开始管理文档。" : "集中整理团队文档，并快速检索引用。"}</p>
              {!allBases.length && (
                <Button type="button" onClick={openCreate}>
                  <Plus size={16} />
                  新增知识库
                </Button>
              )}
            </div>
          )}
          {base && (
            <>
              <div className="knowledge-context-bar">
                <div className="knowledge-current-base">
                  <BookOpen size={17} aria-hidden="true" />
                  <select
                    aria-label="当前知识库"
                    value={selected}
                    title={base.description || base.name}
                    onChange={(event) => selectBase(event.target.value)}
                  >
                    {allBases.map((item) => (
                      <option key={item.id} value={item.id}>
                        {item.name}
                      </option>
                    ))}
                  </select>
                </div>
                <span className="knowledge-scope-badge">
                  {base.project_id ? <FolderKanban size={12} /> : <Building2 size={12} />}
                  {base.project_name ?? "租户"}
                </span>
                <div className="knowledge-context-actions">
                  {base.can_manage && (
                    <Button
                      type="button"
                      variant="ghost"
                      onClick={() => {
                        grantSave.reset();
                        setGrantBase(base);
                      }}
                    >
                      <ShieldCheck size={15} />
                      授权
                    </Button>
                  )}
                  {base.can_edit && (
                    <Button type="button" onClick={openUpload}>
                      <Upload size={15} />
                      上传文档
                    </Button>
                  )}
                </div>
              </div>

              <dl className="knowledge-stats" aria-label="知识库统计">
                <div>
                  <dt>全部文档</dt>
                  <dd>{documents.data ? documentItems.length : "—"}</dd>
                </div>
                <div>
                  <dt>文件就绪</dt>
                  <dd>{documents.data ? indexedCount : "—"}</dd>
                </div>
                <div>
                  <dt>需处理</dt>
                  <dd className={attentionCount ? "needs-attention" : ""}>
                    {documents.data ? attentionCount : "—"}
                  </dd>
                </div>
                <div>
                  <dt>正文行数</dt>
                  <dd>{documents.data ? lineCount : "—"}</dd>
                </div>
              </dl>

              <div className="knowledge-document-tools">
                <div className="knowledge-document-search">
                  <Search size={16} aria-hidden="true" />
                  <input
                    type="search"
                    aria-label="筛选文档"
                    placeholder="筛选当前文档"
                    value={documentQuery}
                    onChange={(event) => setDocumentQuery(event.target.value)}
                  />
                </div>
                <select
                  aria-label="筛选文件状态"
                  value={statusFilter}
                  onChange={(event) => setStatusFilter(event.target.value as DocumentStatus)}
                >
                  <option value="all">全部状态</option>
                  <option value="indexed">文件就绪</option>
                  <option value="pending">待写入</option>
                  <option value="failed">文件异常</option>
                </select>
                <select
                  aria-label="文档排序"
                  value={documentSort}
                  onChange={(event) => setDocumentSort(event.target.value as DocumentSort)}
                >
                  <option value="recent">最近更新</option>
                  <option value="name">按名称</option>
                  <option value="version">按版本</option>
                </select>
              </div>

              <Feedback error={documents.error} loading={documents.isPending} />
              <Feedback error={download.error} />
              {!documents.isPending && visibleDocuments.length > 0 && (
                <ul className="knowledge-document-list">
                  {visibleDocuments.map((doc) => {
                    const status = documentStatus(doc.status);
                    return (
                      <li className="knowledge-document-row" key={doc.id}>
                        <div className="knowledge-document-main">
                          <span className="knowledge-document-icon">
                            <FileText size={18} aria-hidden="true" />
                          </span>
                          <div className="knowledge-document-copy">
                            <strong title={doc.name}>{doc.name}</strong>
                            <div className="knowledge-document-meta">
                              <span className="knowledge-version">v{doc.version}</span>
                              <span title={doc.path}>{doc.path}</span>
                              <span>{doc.line_count} 行</span>
                              <span>{formatTime(doc.updated_at)}</span>
                            </div>
                          </div>
                        </div>
                        <div className="knowledge-document-index">
                          <span className={status.className}>{status.label}</span>
                          <span>{doc.size} 字节</span>
                        </div>
                        <div className="knowledge-document-actions">
                          {base.can_edit && (
                            <Button
                              type="button"
                              variant="ghost"
                              onClick={() => {
                                save.reset();
                                setVersionDoc(doc);
                              }}
                            >
                              <FilePlus2 size={14} />
                              新版本
                            </Button>
                          )}
                          <Button type="button" variant="ghost" onClick={() => setHistoryDoc(doc)}>
                            <History size={14} />
                            版本历史
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            disabled={download.isPending}
                            onClick={() => download.mutate(doc)}
                          >
                            <Download size={14} />
                            下载
                          </Button>
                        </div>
                      </li>
                    );
                  })}
                </ul>
              )}
              {!documents.isPending && visibleDocuments.length === 0 && (
                <div className="knowledge-empty knowledge-documents-empty">
                  {documentItems.length ? <Search size={25} /> : <FileText size={25} />}
                  <strong>{documentItems.length ? "没有匹配的文档" : "这个知识库还没有文档"}</strong>
                  <p>
                    {documentItems.length
                      ? "调整关键词或文件状态后再试。"
                      : "新建第一篇 Markdown 文档后即可跨文件检索。"}
                  </p>
                  {documentItems.length > 0 && (
                    <Button
                      type="button"
                      variant="outline"
                      onClick={() => {
                        setDocumentQuery("");
                        setStatusFilter("all");
                      }}
                    >
                      清除筛选
                    </Button>
                  )}
                </div>
              )}
              {documentItems.length > 0 && (
                <div className="knowledge-document-footer">
                  <span>
                    显示 {visibleDocuments.length} / {documentItems.length} 篇文档
                  </span>
                  {(documentQuery || statusFilter !== "all") && (
                    <button
                      type="button"
                      onClick={() => {
                        setDocumentQuery("");
                        setStatusFilter("all");
                      }}
                    >
                      重置筛选
                    </button>
                  )}
                </div>
              )}
            </>
          )}
        </section>

        <aside className="knowledge-search-panel" aria-label="知识检索">
          <form
            className="knowledge-search-form"
            onSubmit={(event) => {
              event.preventDefault();
              if (query.trim() && base) search.mutate();
            }}
          >
            <div className="knowledge-query-input">
              <Search size={18} aria-hidden="true" />
              <input
                type="search"
                aria-label="检索知识库"
                placeholder={base ? "输入问题或关键词" : "请先选择知识库"}
                disabled={!base}
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
                  event.preventDefault();
                  if (query.trim() && base && !search.isPending) search.mutate();
                }}
              />
            </div>
            <Button type="submit" disabled={!base || !query.trim() || search.isPending}>
              检索
            </Button>
          </form>
          <div className="knowledge-search-content">
            <Feedback error={search.error} />
            {search.isPending && (
              <output className="knowledge-search-loading">
                <RefreshCw size={20} />
                正在查找相关内容…
              </output>
            )}
            {!search.data && !search.isPending && (
              <div className="knowledge-empty knowledge-search-empty">
                <Search size={26} />
                <strong>从团队知识中找到答案</strong>
                <p>输入关键词后，将跨当前知识库文件返回路径、行号与上下文。</p>
              </div>
            )}
            {search.data && !search.isPending && (
              <>
                <div className="knowledge-results-head">
                  <div>
                    <strong>{search.data.hits.length} 条检索结果</strong>
                    <span title={search.data.query}>“{search.data.query}”</span>
                  </div>
                  <Button
                    type="button"
                    variant="ghost"
                    aria-label="清除检索结果"
                    title="清除检索结果"
                    onClick={() => search.reset()}
                  >
                    <X size={16} />
                  </Button>
                </div>
                {search.data.hits.length === 0 && (
                  <div className="knowledge-empty knowledge-search-empty">
                    <Search size={24} />
                    <strong>没有找到相关内容</strong>
                    <p>尝试更短的关键词，或描述你想查找的内容。</p>
                  </div>
                )}
                <div className="task-list knowledge-search-results">
                  {search.data.hits.map((hit) => (
                    <article
                      className="task-card knowledge-hit"
                      key={`${hit.document_id}-${hit.document_version}-${hit.line}-${hit.column}`}
                    >
                      <div className="knowledge-hit-source">
                        <span className="knowledge-hit-icon">
                          <FileText size={15} aria-hidden="true" />
                        </span>
                        <strong>{hit.document_name}</strong>
                        <span className="knowledge-hit-score">{hit.path}</span>
                      </div>
                      <div className="knowledge-hit-meta">
                        <span>v{hit.document_version}</span>
                        <span>第 {hit.line} 行，第 {hit.column} 列</span>
                      </div>
                      {hit.before.length > 0 && (
                        <pre className="muted whitespace-pre-wrap text-xs">{hit.before.join("\n")}</pre>
                      )}
                      <p>{hit.content}</p>
                      {hit.after.length > 0 && (
                        <pre className="muted whitespace-pre-wrap text-xs">{hit.after.join("\n")}</pre>
                      )}
                    </article>
                  ))}
                </div>
              </>
            )}
          </div>
        </aside>
      </div>
      {createOpen && (
        <Modal
          title="新增知识库"
          close={() => setCreateOpen(false)}
          busy={save.isPending}
          error={save.error}
          onSave={(data) => {
            const projectId = field(data, "project_id");
            save.mutate(
              () =>
                api.POST("/api/v1/knowledge-bases", {
                  body: {
                    name: field(data, "name"),
                    description: field(data, "description"),
                    project_id: projectId || null,
                  },
                }),
              { onSuccess: () => setCreateOpen(false) },
            );
          }}
        >
          <label>
            知识库名称
            <input required name="name" maxLength={80} />
          </label>
          <label>
            说明
            <textarea name="description" rows={2} maxLength={300} />
          </label>
          <label>
            作用域
            <select name="project_id" defaultValue="">
              <option value="">租户知识库</option>
              {projects.data?.map((project) => (
                <option key={project.id} value={project.id}>
                  项目：{project.name}
                </option>
              ))}
            </select>
          </label>
        </Modal>
      )}
      {uploadOpen && (
        <Modal
          title="新建 Markdown 文档"
          close={() => setUploadOpen(false)}
          busy={save.isPending}
          error={save.error}
          onSave={(data) =>
            save.mutate(
              () =>
                api.POST("/api/v1/knowledge-bases/{id}/documents", {
                  params: { path: { id: selected } },
                  body: {
                    name: field(data, "name"),
                    path: field(data, "path"),
                    content: field(data, "content"),
                  },
                }),
              { onSuccess: () => setUploadOpen(false) },
            )
          }
        >
          <label>
            从本地 Markdown 读取（可选）
            <input
              type="file"
              accept=".md,text/markdown"
              onChange={async (event) => {
                const file = event.currentTarget.files?.[0];
                const form = event.currentTarget.form;
                if (!file || !form) return;
                const name = form.elements.namedItem("name") as HTMLInputElement;
                const path = form.elements.namedItem("path") as HTMLInputElement;
                const content = form.elements.namedItem("content") as HTMLTextAreaElement;
                name.value = file.name.replace(/\.md$/i, "");
                path.value = `uploads/${file.name}`;
                content.value = await file.text();
              }}
            />
          </label>
          <label>
            文档名称
            <input required name="name" maxLength={200} />
          </label>
          <label>
            逻辑路径
            <input required name="path" defaultValue="guides/new-document.md" pattern=".+\.md" />
          </label>
          <label>
            Markdown 正文
            <textarea required name="content" rows={8} />
          </label>
        </Modal>
      )}
      {versionDoc && (
        <Modal
          title={`新增版本 · ${versionDoc.name}`}
          close={() => setVersionDoc(null)}
          busy={save.isPending || editingContent.isPending}
          error={save.error ?? editingContent.error}
          onSave={(data) =>
            save.mutate(
              () =>
                api.POST("/api/v1/knowledge-bases/{id}/documents/{document}/versions", {
                  params: { path: { id: selected, document: versionDoc.id } },
                  body: {
                    expected_version: versionDoc.version,
                    content: field(data, "content"),
                    change_summary: field(data, "change_summary"),
                  },
                }),
              { onSuccess: () => setVersionDoc(null) },
            )
          }
        >
          <p className="muted text-sm">
            基于 v{versionDoc.version} 创建不可变新版本；若文件已被他人更新，保存会提示版本冲突。
          </p>
          <label>
            版本说明
            <input name="change_summary" maxLength={300} />
          </label>
          <label>
            新版本内容
            <textarea
              key={`${versionDoc.id}-${versionDoc.version}`}
              required
              name="content"
              rows={12}
              defaultValue={editingContent.data?.content ?? ""}
            />
          </label>
        </Modal>
      )}
      {historyDoc && (
        <Modal title={`版本历史 · ${historyDoc.name}`} close={() => setHistoryDoc(null)}>
          <Feedback error={versions.error} loading={versions.isPending} />
          <div className="task-list">
            {versions.data?.map((version) => (
              <article className="task-card" key={version.version}>
                <div className="row gap-2">
                  <strong>v{version.version}</strong>
                  <span className="muted text-xs">{formatTime(version.created_at)}</span>
                </div>
                <div className="muted text-xs">
                  {version.line_count} 行 · {version.size} 字节 · {version.source}
                  {version.change_summary ? ` · ${version.change_summary}` : ""}
                </div>
                <VersionContent baseId={selected} documentId={historyDoc.id} version={version.version} />
              </article>
            ))}
          </div>
        </Modal>
      )}
      {grantBase && (
        <Modal
          title={`知识库授权 · ${grantBase.name}`}
          close={() => setGrantBase(null)}
          busy={grantSave.isPending || grants.isPending || memberOptions.isPending}
          error={grantSave.error ?? grants.error ?? memberOptions.error}
          onSave={(data) => {
            const assignments = (memberOptions.data ?? [])
              .map((member) => ({
                membership_id: member.id,
                access: field(data, `grant_${member.id}`),
              }))
              .filter((grant) => grant.access);
            grantSave.mutate(() =>
              api.PUT("/api/v1/knowledge-bases/{id}/grants", {
                params: { path: { id: grantBase.id } },
                body: { grants: assignments },
              }),
            );
          }}
        >
          <p className="muted text-sm">
            租户知识库默认只对创建者和租户管理员可见；为成员选择查看或编辑后即可访问。项目知识库沿用项目成员授权。
          </p>
          <Feedback
            error={grants.error ?? memberOptions.error}
            loading={grants.isPending || memberOptions.isPending}
          />
          {memberOptions.data?.map((member) => (
            <label key={member.id}>
              {member.name} · {member.username}
              <select
                name={`grant_${member.id}`}
                defaultValue={
                  grants.data?.grants.find((grant) => grant.membership_id === member.id)?.access ?? ""
                }
              >
                <option value="">无权限</option>
                <option value="view">查看</option>
                <option value="edit">编辑</option>
              </select>
            </label>
          ))}
        </Modal>
      )}
    </>
  );
}
