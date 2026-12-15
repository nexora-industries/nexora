import { useMutation, useQuery } from "@tanstack/react-query";
import { Plus, Search } from "lucide-react";
import { useEffect, useState } from "react";
import { Feedback, field, Modal, Table } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models as Schema, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";
import type { Props } from "./members";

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
  useEffect(() => {
    if (!selected && bases.data?.length) setSelected(bases.data[0].id);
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
          body: { query },
        })
      ).data,
  });
  const save = useSave();
  const base = bases.data?.find((item) => item.id === selected);
  return (
    <>
      <div className="page-head">
        <div>
          <h1>知识中心</h1>
          <p className="muted">维护租户与项目知识库，上传文档、保留版本、索引并检索引用。</p>
        </div>
      </div>
      <Feedback error={bases.error} loading={bases.isPending} />
      <div className="project-layout">
        <aside className="project-nav">
          <div className="row gap-2 mb-2">
            <strong>知识库</strong>
            <Button
              variant="outline"
              onClick={() => {
                save.reset();
                setCreateOpen(true);
              }}
            >
              <Plus size={14} />
              新增
            </Button>
          </div>
          <ul>
            {bases.data?.map((item) => (
              <li key={item.id}>
                <button
                  type="button"
                  className={item.id === selected ? "active nav-button" : "nav-button"}
                  onClick={() => {
                    setSelected(item.id);
                    search.reset();
                  }}
                >
                  {item.name}
                  <span className="muted text-xs"> {item.project_name ?? "租户"} · {item.document_count}</span>
                </button>
              </li>
            ))}
          </ul>
          {bases.data?.length === 0 && <p className="muted text-sm">暂无知识库</p>}
        </aside>
        <section className="project-content">
          {!base && <div className="empty"><h2>请选择知识库</h2></div>}
          {base && (
            <>
              <div className="view-title">
                <div>
                  <h2>{base.name}</h2>
                  <p className="muted text-sm">
                    {base.description || "暂无说明"} · {base.project_name ?? "租户知识库"}
                  </p>
                </div>
                <div className="row gap-2">
                  <Button
                    onClick={() => {
                      save.reset();
                      setUploadOpen(true);
                    }}
                  >
                    <Plus size={15} />
                    上传文档
                  </Button>
                </div>
              </div>
              <Feedback error={documents.error} loading={documents.isPending} />
              <Table
                kind="documents"
                heads={["文档", "版本", "索引状态", "分段数", "更新时间", "操作"]}
                empty={documents.data?.length === 0}
              >
                {documents.data?.map((doc) => (
                  <tr key={doc.id}>
                    <td>
                      <strong>{doc.name}</strong>
                    </td>
                    <td>v{doc.version}</td>
                    <td>
                      <span className={doc.status === "indexed" ? "status enabled" : "status"}>
                        {doc.status === "indexed" ? "已索引" : doc.status === "failed" ? "失败" : "待索引"}
                      </span>
                    </td>
                    <td>{doc.chunk_count}</td>
                    <td>{formatTime(doc.updated_at)}</td>
                    <td>
                      <div className="row gap-2">
                        <Button
                          variant="link"
                          onClick={() => {
                            save.reset();
                            setVersionDoc(doc);
                          }}
                        >
                          新版本
                        </Button>
                        <Button variant="link" onClick={() => setHistoryDoc(doc)}>
                          版本历史
                        </Button>
                        <Button
                          variant="link"
                          onClick={() =>
                            save.mutate(() =>
                              api.POST(
                                "/api/v1/knowledge-bases/{id}/documents/{document}/reindex",
                                {
                                  params: {
                                    path: { id: selected, document: doc.id },
                                  },
                                },
                              ),
                            )
                          }
                        >
                          重建索引
                        </Button>
                      </div>
                    </td>
                  </tr>
                ))}
              </Table>
              <section className="detail-section mt-4">
                <h3>
                  <Search size={15} /> 检索与引用
                </h3>
                <form
                  className="row gap-2"
                  onSubmit={(event) => {
                    event.preventDefault();
                    if (query.trim()) search.mutate();
                  }}
                >
                  <input
                    aria-label="检索知识库"
                    placeholder="输入关键词，回车检索"
                    value={query}
                    onChange={(event) => setQuery(event.target.value)}
                  />
                  <Button type="submit" disabled={!query.trim() || search.isPending}>
                    检索
                  </Button>
                </form>
                <Feedback error={search.error} />
                {search.data && (
                  <div className="task-list">
                    {search.data.hits.length === 0 && (
                      <p className="muted text-sm">没有命中内容。</p>
                    )}
                    {search.data.hits.map((hit) => (
                      <article
                        className="task-card"
                        key={`${hit.document_id}-${hit.document_version}-${hit.position}`}
                      >
                        <div className="row gap-2 wrap">
                          <strong>{hit.document_name}</strong>
                          <span className="tag">v{hit.document_version}</span>
                          <span className="tag">分段 {hit.position + 1}</span>
                          <span className="muted text-xs">命中 {hit.score}</span>
                        </div>
                        <p className="text-sm">{hit.content}</p>
                      </article>
                    ))}
                  </div>
                )}
              </section>
            </>
          )}
        </section>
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
          title="上传文档"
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
                    content_type: field(data, "content_type") || "text/plain",
                    content: field(data, "content"),
                  },
                }),
              { onSuccess: () => setUploadOpen(false) },
            )
          }
        >
          <label>
            文档名称
            <input required name="name" maxLength={200} />
          </label>
          <label>
            文档类型
            <input name="content_type" defaultValue="text/plain" />
          </label>
          <label>
            文档内容
            <textarea required name="content" rows={8} />
          </label>
        </Modal>
      )}
      {versionDoc && (
        <Modal
          title={`新增版本 · ${versionDoc.name}`}
          close={() => setVersionDoc(null)}
          busy={save.isPending}
          error={save.error}
          onSave={(data) =>
            save.mutate(
              () =>
                api.POST("/api/v1/knowledge-bases/{id}/documents/{document}/versions", {
                  params: { path: { id: selected, document: versionDoc.id } },
                  body: { content: field(data, "content") },
                }),
              { onSuccess: () => setVersionDoc(null) },
            )
          }
        >
          <p className="muted text-sm">当前版本 v{versionDoc.version}，保存后将生成新版本并重建索引。</p>
          <label>
            新版本内容
            <textarea required name="content" rows={8} />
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
                <pre className="text-xs whitespace-pre-wrap">{version.content}</pre>
              </article>
            ))}
          </div>
        </Modal>
      )}
    </>
  );
}
