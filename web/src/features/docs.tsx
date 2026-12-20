import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";

export function DiscussionsPanel({
  repoId,
  membershipId,
  canCollaborate,
  canMaintain,
}: {
  repoId: string;
  membershipId: string;
  canCollaborate: boolean;
  canMaintain: boolean;
}) {
  const [selected, setSelected] = useState<number | null>(null);
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [category, setCategory] = useState("general");
  const [reply, setReply] = useState("");
  const [syncKnowledgeBaseId, setSyncKnowledgeBaseId] = useState("");
  const save = useSave(undefined, ["discussions"], ["discussion"], ["discussion-knowledge-links"], ["wiki"], ["wiki-revisions"], ["wiki-knowledge-links"]);
  const knowledgeBases = useQuery({
    queryKey: ["discussion-knowledge-bases"],
    queryFn: async () => (await api.GET("/api/v1/knowledge-bases")).data ?? [],
    enabled: canMaintain && selected !== null,
  });
  const knowledgeLinks = useQuery({
    queryKey: ["discussion-knowledge-links", repoId, selected],
    queryFn: async () => {
      if (selected === null) return [];
      return (
        await api.GET("/api/v1/repositories/{id}/discussions/{number}/knowledge-links", {
          params: { path: { id: repoId, number: selected } },
        })
      ).data ?? [];
    },
    enabled: canMaintain && selected !== null,
  });
  const topics = useQuery({
    queryKey: ["discussions", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/discussions", {
          params: { path: { id: repoId } },
        })
      ).data ?? [],
  });
  const detail = useQuery({
    queryKey: ["discussion", repoId, selected],
    queryFn: async () => {
      if (selected === null) return null;
      return (
        await api.GET("/api/v1/repositories/{id}/discussions/{number}", {
          params: { path: { id: repoId, number: selected } },
        })
      ).data;
    },
    enabled: selected !== null,
  });
  return (
    <div className="repo-panel">
      <Feedback error={save.error} />
      {canCollaborate && (
        <div className="repo-issue">
          <h3>发起讨论</h3>
          <div className="row gap-2">
            <label>
              标题
              <input value={title} onChange={(event) => setTitle(event.target.value)} />
            </label>
            <label>
              分类
              <input value={category} onChange={(event) => setCategory(event.target.value)} />
            </label>
          </div>
          <textarea
            aria-label="讨论正文"
            className="repo-rules"
            rows={3}
            value={body}
            onChange={(event) => setBody(event.target.value)}
            placeholder="正文"
          />
          <Button
            disabled={save.isPending || !title.trim()}
            onClick={() =>
              save.mutate(async () => {
                const response = await api.POST("/api/v1/repositories/{id}/discussions", {
                  params: { path: { id: repoId } },
                  body: { title, body, category },
                });
                if (response.data) setSelected(response.data.number);
                setTitle("");
                setBody("");
                setCategory("general");
              })
            }
          >
            发布讨论
          </Button>
        </div>
      )}
      {selected !== null && (
        <div className="repo-issue">
          <button type="button" className="link-button" onClick={() => setSelected(null)}>
            返回讨论列表
          </button>
          <Feedback error={detail.error} loading={detail.isPending} />
          {detail.data && (
            <>
              <div className="row gap-2">
                <h3>
                  #{detail.data.number} {detail.data.title}
                </h3>
                <span className="status">{detail.data.category}</span>
                {detail.data.pinned && <span className="status">置顶</span>}
                {detail.data.issue_id && <span className="status">已转议题</span>}
              </div>
              <p className="muted text-sm">
                {detail.data.author_name} · {formatTime(detail.data.created_at)}
              </p>
              <p>{detail.data.body}</p>
              <div className="row gap-2">
                {canMaintain && (
                  <Button
                    variant="outline"
                    disabled={save.isPending}
                    onClick={() =>
                      save.mutate(async () => {
                        await api.POST(
                          "/api/v1/repositories/{id}/discussions/{number}/pin",
                          {
                            params: { path: { id: repoId, number: selected } },
                            body: { pinned: !detail.data?.pinned },
                          },
                        );
                      })
                    }
                  >
                    {detail.data.pinned ? "取消置顶" : "置顶"}
                  </Button>
                )}
                {canCollaborate && !detail.data.issue_id && (
                  <Button
                    variant="outline"
                    disabled={save.isPending}
                    onClick={() =>
                      save.mutate(async () => {
                        await api.POST(
                          "/api/v1/repositories/{id}/discussions/{number}/to-issue",
                          {
                            params: { path: { id: repoId, number: selected } },
                          },
                        );
                      })
                    }
                  >
                    转为议题
                  </Button>
                )}
              </div>
              {canMaintain && (
                <div className="row gap-2">
                  <select
                    aria-label="讨论目标知识库"
                    value={syncKnowledgeBaseId}
                    onChange={(event) => setSyncKnowledgeBaseId(event.target.value)}
                  >
                    <option value="">选择知识库</option>
                    {knowledgeBases.data?.map((base) => (
                      <option key={base.id} value={base.id}>
                        {base.name}
                      </option>
                    ))}
                  </select>
                  <Button
                    variant="outline"
                    disabled={save.isPending || !syncKnowledgeBaseId}
                    onClick={() =>
                      save.mutate(async () => {
                        await api.POST(
                          "/api/v1/repositories/{id}/discussions/{number}/sync-knowledge",
                          {
                            params: { path: { id: repoId, number: selected } },
                            body: { knowledge_base_id: syncKnowledgeBaseId },
                          },
                        );
                      })
                    }
                  >
                    同步到知识中心
                  </Button>
                </div>
              )}
              {canMaintain && (
                <>
                  <Feedback error={knowledgeLinks.error} loading={knowledgeLinks.isPending} />
                  {knowledgeLinks.data?.map((link) => (
                    <p key={link.document_id} className="muted text-sm">
                      已同步到 {link.knowledge_base_name} · 文档 v{link.document_version} ·
                      来源回复 {link.source_post_count}
                    </p>
                  ))}
                </>
              )}
              <h3>回复</h3>
              {detail.data.posts.map((post) => (
                <div key={post.id} className="repo-comment">
                  <div className="row gap-2">
                    <strong>{post.author_name}</strong>
                    <span className="muted text-sm">{formatTime(post.created_at)}</span>
                    {post.accepted && <span className="status">已采纳</span>}
                    {(canMaintain || detail.data?.created_by === membershipId) &&
                      !post.accepted && (
                        <button
                          type="button"
                          className="link-button"
                          onClick={() =>
                            save.mutate(async () => {
                              await api.POST(
                                "/api/v1/repositories/{id}/discussions/{number}/accept",
                                {
                                  params: { path: { id: repoId, number: selected } },
                                  body: { post_id: post.id },
                                },
                              );
                            })
                          }
                        >
                          采纳答案
                        </button>
                      )}
                  </div>
                  <p>{post.body}</p>
                </div>
              ))}
              {canCollaborate && (
                <>
                  <textarea
                    aria-label="回复内容"
                    className="repo-rules"
                    rows={3}
                    value={reply}
                    onChange={(event) => setReply(event.target.value)}
                  />
                  <Button
                    disabled={save.isPending || !reply.trim()}
                    onClick={() =>
                      save.mutate(async () => {
                        await api.POST(
                          "/api/v1/repositories/{id}/discussions/{number}/posts",
                          {
                            params: { path: { id: repoId, number: selected } },
                            body: { body: reply },
                          },
                        );
                        setReply("");
                      })
                    }
                  >
                    回复
                  </Button>
                </>
              )}
            </>
          )}
        </div>
      )}
      <div className="repo-issue">
        <h3>讨论</h3>
        <Feedback error={topics.error} loading={topics.isPending} />
        <div className="record-table">
          <table>
            <thead>
              <tr>
                <th>编号</th>
                <th>标题</th>
                <th>分类</th>
                <th>回复</th>
                <th>已采纳</th>
                <th>创建</th>
              </tr>
            </thead>
            <tbody>
              {topics.data?.map((topic) => (
                <tr key={topic.id}>
                  <td>#{topic.number}</td>
                  <td>
                    <button
                      type="button"
                      className="link-button"
                      onClick={() => setSelected(topic.number)}
                    >
                      {topic.pinned ? "[置顶] " : ""}
                      {topic.title}
                    </button>
                  </td>
                  <td>{topic.category}</td>
                  <td>{topic.reply_count}</td>
                  <td>{topic.accepted_post_id ? "是" : "否"}</td>
                  <td>{formatTime(topic.created_at)}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {topics.data?.length === 0 && <p className="text-center p-8 muted">暂无讨论</p>}
        </div>
      </div>
    </div>
  );
}

export function WikiPanel({
  repoId,
  canCollaborate,
  canMaintain,
}: {
  repoId: string;
  canCollaborate: boolean;
  canMaintain: boolean;
}) {
  const [slug, setSlug] = useState("");
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [sourceOid, setSourceOid] = useState("");
  const [selected, setSelected] = useState<string | null>(null);
  const [syncKnowledgeBaseId, setSyncKnowledgeBaseId] = useState("");
  const save = useSave(undefined, ["discussions"], ["discussion"], ["discussion-knowledge-links"], ["wiki"], ["wiki-revisions"], ["wiki-knowledge-links"]);
  const knowledgeBases = useQuery({
    queryKey: ["wiki-knowledge-bases"],
    queryFn: async () =>
      (await api.GET("/api/v1/knowledge-bases")).data ?? [],
    enabled: canMaintain && Boolean(selected),
  });
  const knowledgeLinks = useQuery({
    queryKey: ["wiki-knowledge-links", repoId, selected],
    queryFn: async () => {
      if (!selected) return [];
      return (
        await api.GET("/api/v1/repositories/{id}/wiki/{slug}/knowledge-links", {
          params: { path: { id: repoId, slug: selected } },
        })
      ).data ?? [];
    },
    enabled: canMaintain && Boolean(selected),
  });
  const pages = useQuery({
    queryKey: ["wiki", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/wiki", {
          params: { path: { id: repoId } },
        })
      ).data ?? [],
  });
  const revisions = useQuery({
    queryKey: ["wiki-revisions", repoId, selected],
    queryFn: async () => {
      if (!selected) return [];
      return (
        (
          await api.GET("/api/v1/repositories/{id}/wiki/{slug}/revisions", {
            params: { path: { id: repoId, slug: selected } },
          })
        ).data ?? []
      );
    },
    enabled: Boolean(selected),
  });
  function openPage(pageSlug: string) {
    setSelected(pageSlug);
    save.mutate(async () => {
      const response = await api.GET("/api/v1/repositories/{id}/wiki/{slug}", {
        params: { path: { id: repoId, slug: pageSlug } },
      });
      if (response.data) {
        setSlug(response.data.slug);
        setTitle(response.data.title);
        setBody(response.data.body);
        setSourceOid(response.data.source_commit_oid ?? "");
      }
    });
  }
  return (
    <div className="repo-panel">
      <Feedback error={save.error} />
      <div className="repo-issue">
        <h3>Wiki 页面</h3>
        <div className="row gap-2">
          <label>
            标识
            <input
              value={slug}
              onChange={(event) => setSlug(event.target.value)}
              disabled={!canCollaborate}
            />
          </label>
          <label>
            标题
            <input
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              disabled={!canCollaborate}
            />
          </label>
          <label>
            固定提交
            <input
              value={sourceOid}
              onChange={(event) => setSourceOid(event.target.value)}
              disabled={!canCollaborate}
              placeholder="可选"
            />
          </label>
        </div>
        <textarea
          aria-label="Wiki 正文"
          className="repo-rules"
          rows={10}
          value={body}
          onChange={(event) => setBody(event.target.value)}
          readOnly={!canCollaborate}
        />
        {canCollaborate && (
          <div className="row gap-2">
            <Button
              disabled={save.isPending || !slug.trim() || !title.trim()}
              onClick={() =>
                save.mutate(async () => {
                  const response = await api.PUT("/api/v1/repositories/{id}/wiki/{slug}", {
                    params: { path: { id: repoId, slug: slug.trim() } },
                    body: {
                      title,
                      body,
                      source_commit_oid: sourceOid || undefined,
                    },
                  });
                  if (response.data) setSelected(response.data.slug);
                })
              }
            >
              保存页面
            </Button>
            <Button
              variant="outline"
              onClick={() => {
                setSlug("");
                setTitle("");
                setBody("");
                setSourceOid("");
                setSelected(null);
              }}
            >
              新建页面
            </Button>
          </div>
        )}
      </div>
      {canMaintain && selected && (
        <div className="repo-issue">
          <h3>同步到知识中心</h3>
          <div className="row gap-2">
            <select
              aria-label="目标知识库"
              value={syncKnowledgeBaseId}
              onChange={(event) => setSyncKnowledgeBaseId(event.target.value)}
            >
              <option value="">选择知识库</option>
              {knowledgeBases.data?.map((base) => (
                <option key={base.id} value={base.id}>
                  {base.name}
                </option>
              ))}
            </select>
            <Button
              disabled={save.isPending || !syncKnowledgeBaseId}
              onClick={() =>
                save.mutate(async () => {
                  await api.POST(
                    "/api/v1/repositories/{id}/wiki/{slug}/sync-knowledge",
                    {
                      params: { path: { id: repoId, slug: selected } },
                      body: { knowledge_base_id: syncKnowledgeBaseId },
                    },
                  );
                })
              }
            >
              同步当前版本
            </Button>
          </div>
          <Feedback error={knowledgeLinks.error} loading={knowledgeLinks.isPending} />
          {knowledgeLinks.data?.map((link) => (
            <p key={link.document_id} className="muted text-sm">
              已同步到 {link.knowledge_base_name} · 文档 v{link.document_version} · 来源
              v{link.source_version}
              {link.source_commit_oid ? ` @ ${link.source_commit_oid.slice(0, 10)}` : ""}
            </p>
          ))}
        </div>
      )}
      {selected && (
        <div className="repo-issue">
          <h3>版本历史 · {selected}</h3>
          <Feedback error={revisions.error} loading={revisions.isPending} />
          <div className="record-table">
            <table>
              <thead>
                <tr>
                  <th>版本</th>
                  <th>标题</th>
                  <th>固定提交</th>
                  <th>作者</th>
                  <th>创建</th>
                  <th>操作</th>
                </tr>
              </thead>
              <tbody>
                {revisions.data?.map((revision) => (
                  <tr key={revision.id}>
                    <td>v{revision.version}</td>
                    <td>{revision.title}</td>
                    <td className="mono">
                      {revision.source_commit_oid?.slice(0, 10) ?? "—"}
                    </td>
                    <td>{revision.author_name}</td>
                    <td>{formatTime(revision.created_at)}</td>
                    <td>
                      {canCollaborate && (
                        <button
                          type="button"
                          className="link-button"
                          onClick={() =>
                            save.mutate(async () => {
                              await api.POST(
                                "/api/v1/repositories/{id}/wiki/{slug}/revert",
                                {
                                  params: { path: { id: repoId, slug: selected } },
                                  body: { version: revision.version },
                                },
                              );
                            })
                          }
                        >
                          回退
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}
      <div className="repo-issue">
        <h3>全部页面</h3>
        <Feedback error={pages.error} loading={pages.isPending} />
        <div className="record-table">
          <table>
            <thead>
              <tr>
                <th>标识</th>
                <th>标题</th>
                <th>版本</th>
                <th>更新</th>
              </tr>
            </thead>
            <tbody>
              {pages.data?.map((page) => (
                <tr key={page.id}>
                  <td>
                    <button
                      type="button"
                      className="link-button"
                      onClick={() => openPage(page.slug)}
                    >
                      {page.slug}
                    </button>
                  </td>
                  <td>{page.title}</td>
                  <td>v{page.version}</td>
                  <td>{formatTime(page.updated_at)}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {pages.data?.length === 0 && <p className="text-center p-8 muted">暂无页面</p>}
        </div>
      </div>
    </div>
  );
}
