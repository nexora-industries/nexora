import { useQuery } from "@tanstack/react-query";
import { ArrowLeft, Plus } from "lucide-react";
import { useState } from "react";
import { Feedback, Modal, field } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models as Schema, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";

type Issue = Schema["IssueSummary"];
type Pull = Schema["PullSummary"];

const kindText: Record<string, string> = {
  bug: "缺陷",
  suggestion: "建议",
  task: "任务",
  other: "其他",
};
const stateText: Record<string, string> = {
  open: "开放",
  closed: "已关闭",
  merged: "已合并",
};
const verdictText: Record<string, string> = {
  approve: "批准",
  request_changes: "要求修改",
  comment: "评论",
};

function splitLabels(value: string) {
  return value
    .split(/[,，]/)
    .map((item) => item.trim())
    .filter(Boolean);
}

export function IssuesPanel({
  repoId,
  canCollaborate,
  canMaintain,
}: {
  repoId: string;
  canCollaborate: boolean;
  canMaintain: boolean;
}) {
  const [state, setState] = useState("open");
  const [selected, setSelected] = useState<number | null>(null);
  const [creating, setCreating] = useState(false);
  const [managingTemplates, setManagingTemplates] = useState(false);
  const [editingTemplateId, setEditingTemplateId] = useState<string | null>(null);
  const [recordProjectId, setRecordProjectId] = useState("");
  const [recordViewKey, setRecordViewKey] = useState("");
  const [recordId, setRecordId] = useState("");
  const [recordPreview, setRecordPreview] = useState<Schema["IssueRecordPreview"] | null>(null);
  const [recordError, setRecordError] = useState<Error | null>(null);
  const save = useSave(undefined, ["issues"], ["issue"], ["milestones"], ["pulls"], ["pull"], ["pull-diff"], ["repository-branches"]);
  const issues = useQuery({
    queryKey: ["issues", repoId, state],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/issues", {
          params: { path: { id: repoId }, query: { state } },
        })
      ).data ?? [],
  });
  const milestones = useQuery({
    queryKey: ["milestones", repoId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}/milestones", { params: { path: { id: repoId } } }))
        .data ?? [],
    enabled: creating,
  });
  const templates = useQuery({
    queryKey: ["issue-templates", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/issue-templates", {
          params: { path: { id: repoId } },
        })
      ).data ?? [],
    enabled: creating || managingTemplates,
  });
  const detail = useQuery({
    queryKey: ["issue", repoId, selected],
    queryFn: async () => {
      if (selected === null) return null;
      return (
        await api.GET("/api/v1/repositories/{id}/issues/{number}", {
          params: { path: { id: repoId, number: selected } },
        })
      ).data;
    },
    enabled: selected !== null,
  });
  const projects = useQuery({
    queryKey: ["issue-record-projects"],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects", {
          params: { query: {} },
        })
      ).data ?? [],
    enabled: selected !== null && canCollaborate,
  });
  const projectViews = useQuery({
    queryKey: ["issue-record-views", recordProjectId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/views", {
          params: { path: { id: recordProjectId } },
        })
      ).data ?? [],
    enabled: Boolean(recordProjectId) && selected !== null && canCollaborate,
  });
  const projectRecords = useQuery({
    queryKey: ["issue-record-records", recordProjectId, recordViewKey],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/views/{key}/records", {
          params: {
            path: { id: recordProjectId, key: recordViewKey },
            query: { limit: 100 },
          },
        })
      ).data?.items ?? [],
    enabled: Boolean(recordProjectId && recordViewKey) && selected !== null && canCollaborate,
  });
  async function previewIssueRecord() {
    if (selected === null || !recordProjectId || !recordViewKey) return;
    setRecordError(null);
    try {
      const res = await api.GET(
        "/api/v1/repositories/{id}/issues/{number}/project-record-preview",
        {
          params: {
            path: { id: repoId, number: selected },
            query: { project_id: recordProjectId, view_key: recordViewKey },
          },
        },
      );
      setRecordPreview(res.data ?? null);
    } catch (error) {
      setRecordError(error as Error);
    }
  }
  function convertIssueRecord() {
    if (selected === null || !recordProjectId) return;
    save.mutate(async () => {
      await api.POST("/api/v1/repositories/{id}/issues/{number}/project-record", {
        params: { path: { id: repoId, number: selected } },
        body: {
          project_id: recordProjectId,
          view_key: recordId ? undefined : recordViewKey,
          record_id: recordId || undefined,
        },
      });
      await previewIssueRecord();
    });
  }
  function createIssue(data: FormData) {
    save.mutate(async () => {
      const res = await api.POST("/api/v1/repositories/{id}/issues", {
        params: { path: { id: repoId } },
        body: {
          title: field(data, "title"),
          body: field(data, "body") || undefined,
          kind: field(data, "kind") || undefined,
          labels: splitLabels(field(data, "labels")),
          assignee: field(data, "assignee") || undefined,
          milestone_id: field(data, "milestone_id") || undefined,
        },
      });
      setCreating(false);
      if (res.data) setSelected(res.data.number);
    });
  }
  if (selected !== null) {
    return (
      <div className="repo-panel">
        <button type="button" className="link-button" onClick={() => setSelected(null)}>
          <ArrowLeft size={14} /> 返回议题列表
        </button>
        <Feedback error={detail.error} loading={detail.isPending} />
        {detail.data && (
          <div className="repo-issue">
            <div className="row gap-2">
              <h3>
                #{detail.data.number} {detail.data.title}
              </h3>
              <span className="status">{stateText[detail.data.state] ?? detail.data.state}</span>
              <span className="muted text-sm">{kindText[detail.data.kind] ?? detail.data.kind}</span>
            </div>
            <p className="muted text-sm">
              {detail.data.author_name} 创建于 {formatTime(detail.data.created_at)}
              {detail.data.assignee_username ? ` · 负责人 ${detail.data.assignee_name ?? detail.data.assignee_username}` : ""}
              {detail.data.milestone_title ? ` · 里程碑 ${detail.data.milestone_title}` : ""}
            </p>
            {detail.data.labels.length > 0 && (
              <div className="row gap-2">
                {detail.data.labels.map((label) => (
                  <span className="status" key={label}>
                    {label}
                  </span>
                ))}
              </div>
            )}
            {detail.data.source_path && (
              <p className="muted text-sm mono">
                来源：{detail.data.source_path}
                {detail.data.source_line ? `:${detail.data.source_line}` : ""}
                {detail.data.source_oid ? ` @ ${detail.data.source_oid.slice(0, 10)}` : ""}
              </p>
            )}
            {(detail.data.blocked_by.length > 0 || detail.data.blocking.length > 0) && (
              <p className="muted text-sm">
                {detail.data.blocked_by.length > 0 && `被 #${detail.data.blocked_by.join("、#")} 阻塞`}
                {detail.data.blocked_by.length > 0 && detail.data.blocking.length > 0 ? "；" : ""}
                {detail.data.blocking.length > 0 && `阻塞 #${detail.data.blocking.join("、#")}`}
              </p>
            )}
            <pre className="repo-file">{detail.data.body || "（无正文）"}</pre>
            {detail.data.subtasks.length > 0 && (
              <p className="muted text-sm">子任务：#{detail.data.subtasks.join("、#")}</p>
            )}
            {canCollaborate && detail.data.state === "open" && (
              <div className="row gap-2">
                <Button
                  variant="outline"
                  onClick={() =>
                    save.mutate(async () => {
                      await api.POST("/api/v1/repositories/{id}/issues/{number}/close", {
                        params: { path: { id: repoId, number: detail.data?.number as number } },
                      });
                    })
                  }
                >
                  关闭议题
                </Button>
              </div>
            )}
            {canCollaborate && detail.data.state === "closed" && (
              <div className="row gap-2">
                <Button
                  variant="outline"
                  onClick={() =>
                    save.mutate(async () => {
                      await api.POST("/api/v1/repositories/{id}/issues/{number}/reopen", {
                        params: { path: { id: repoId, number: detail.data?.number as number } },
                      });
                    })
                  }
                >
                  重新打开议题
                </Button>
              </div>
            )}
            {canCollaborate && (
              <section className="detail-section">
                <h3>项目记录</h3>
                <div className="row gap-2 link-add-row wrap">
                  <select
                    aria-label="目标项目"
                    value={recordProjectId}
                    onChange={(event) => {
                      setRecordProjectId(event.target.value);
                      setRecordViewKey("");
                      setRecordId("");
                      setRecordPreview(null);
                    }}
                  >
                    <option value="">选择项目</option>
                    {projects.data?.map((project) => (
                      <option key={project.id} value={project.id}>
                        {project.name}
                      </option>
                    ))}
                  </select>
                  <select
                    aria-label="目标视图"
                    value={recordViewKey}
                    onChange={(event) => {
                      setRecordViewKey(event.target.value);
                      setRecordId("");
                      setRecordPreview(null);
                    }}
                    disabled={!recordProjectId}
                  >
                    <option value="">选择视图</option>
                    {projectViews.data?.map((view) => (
                      <option key={view.key} value={view.key}>
                        {view.name}
                      </option>
                    ))}
                  </select>
                  <select
                    aria-label="关联已有记录"
                    value={recordId}
                    onChange={(event) => setRecordId(event.target.value)}
                    disabled={!recordViewKey}
                  >
                    <option value="">转为新记录</option>
                    {projectRecords.data?.map((record) => (
                      <option key={record.id} value={record.id}>
                        关联已有：{record.title || "未命名"}
                      </option>
                    ))}
                  </select>
                  <Button
                    variant="outline"
                    disabled={!recordProjectId || !recordViewKey || save.isPending}
                    onClick={() => void previewIssueRecord()}
                  >
                    预览映射
                  </Button>
                  <Button
                    disabled={
                      !recordProjectId || (!recordId && !recordViewKey) || save.isPending
                    }
                    onClick={convertIssueRecord}
                  >
                    {recordId ? "关联已有记录" : "转为项目记录"}
                  </Button>
                </div>
                <Feedback error={recordError ?? save.error} />
                {recordPreview && (
                  <div className="card">
                    {recordPreview.linked_record_id && (
                      <p className="text-sm">
                        该议题已关联项目记录 {recordPreview.linked_record_id}。
                      </p>
                    )}
                    <p className="text-sm">
                      目标视图：{recordPreview.view_name} · 标题：{recordPreview.title}
                    </p>
                    {!recordPreview.can_convert && (
                      <p className="text-sm negative">{recordPreview.blockers.join("；")}</p>
                    )}
                  </div>
                )}
              </section>
            )}
            <h3>讨论</h3>
            {detail.data.comments.length === 0 && <p className="muted text-sm">暂无评论</p>}
            {detail.data.comments.map((comment) => (
              <div key={comment.id} className="repo-comment">
                <p className="muted text-sm">
                  {comment.author_name} · {formatTime(comment.created_at)}
                </p>
                <pre className="repo-file">{comment.body}</pre>
              </div>
            ))}
            {canCollaborate && (
              <form
                className="repo-comment-form"
                onSubmit={(event) => {
                  event.preventDefault();
                  const data = new FormData(event.currentTarget);
                  const text = field(data, "body");
                  save.mutate(async () => {
                    await api.POST("/api/v1/repositories/{id}/issues/{number}/comments", {
                      params: { path: { id: repoId, number: detail.data?.number as number } },
                      body: { body: text },
                    });
                  });
                  event.currentTarget.reset();
                }}
              >
                <textarea name="body" rows={3} placeholder="写下讨论内容" required />
                <Button type="submit">发表评论</Button>
              </form>
            )}
            <Feedback error={save.error} />
          </div>
        )}
      </div>
    );
  }
  return (
    <div className="repo-panel">
      <div className="toolbar">
        <select aria-label="筛选议题状态" value={state} onChange={(e) => setState(e.target.value)}>
          <option value="open">开放</option>
          <option value="closed">已关闭</option>
          <option value="all">全部</option>
        </select>
        {canCollaborate && (
          <Button
            onClick={() => {
              save.reset();
              setCreating(true);
            }}
          >
            <Plus size={14} />
            新建议题
          </Button>
        )}
        {canMaintain && (
          <Button
            variant="outline"
            onClick={() => {
              save.reset();
              setManagingTemplates((value) => !value);
            }}
          >
            模板管理
          </Button>
        )}
      </div>
      {managingTemplates && canMaintain && (
        <div className="repo-issue">
          <h3>议题模板</h3>
          <form
            key={editingTemplateId ?? "new-template"}
            className="grid gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              const form = event.currentTarget;
              const data = new FormData(form);
              const editingId = editingTemplateId;
              save.mutate(async () => {
                const body = {
                  name: field(data, "name"),
                  kind: field(data, "kind") || undefined,
                  title: field(data, "title"),
                  labels: splitLabels(field(data, "labels")),
                  body: field(data, "body"),
                };
                if (editingId) {
                  await api.PATCH(
                    "/api/v1/repositories/{id}/issue-templates/{template_id}",
                    {
                      params: {
                        path: { id: repoId, template_id: editingId },
                      },
                      body,
                    },
                  );
                  setEditingTemplateId(null);
                } else {
                  await api.POST("/api/v1/repositories/{id}/issue-templates", {
                    params: { path: { id: repoId } },
                    body,
                  });
                  form.reset();
                }
              });
            }}
          >
            <label>
              模板名称
              <input
                name="name"
                required
                maxLength={80}
                defaultValue={
                  templates.data?.find((item) => item.id === editingTemplateId)?.name ?? ""
                }
              />
            </label>
            <div className="form-grid">
              <label>
                类型
                <select
                  name="kind"
                  defaultValue={
                    templates.data?.find((item) => item.id === editingTemplateId)?.kind ??
                    "task"
                  }
                >
                  <option value="bug">缺陷</option>
                  <option value="suggestion">建议</option>
                  <option value="task">任务</option>
                  <option value="other">其他</option>
                </select>
              </label>
              <label>
                标题
                <input
                  name="title"
                  maxLength={200}
                  defaultValue={
                    templates.data?.find((item) => item.id === editingTemplateId)?.title ?? ""
                  }
                />
              </label>
            </div>
            <label>
              标签（逗号分隔）
              <input
                name="labels"
                defaultValue={
                  templates.data
                    ?.find((item) => item.id === editingTemplateId)
                    ?.labels.join(",") ?? ""
                }
              />
            </label>
            <label>
              正文
              <textarea
                name="body"
                rows={3}
                defaultValue={
                  templates.data?.find((item) => item.id === editingTemplateId)?.body ?? ""
                }
              />
            </label>
            <div className="flex gap-3 justify-end">
              {editingTemplateId && (
                <Button
                  type="button"
                  variant="outline"
                  onClick={() => setEditingTemplateId(null)}
                >
                  取消编辑
                </Button>
              )}
              <Button type="submit" disabled={save.isPending}>
                {editingTemplateId ? "更新模板" : "保存模板"}
              </Button>
            </div>
            <Feedback error={save.error} />
          </form>
          {templates.data && templates.data.length > 0 ? (
            <div className="record-table">
              <table>
                <thead>
                  <tr>
                    <th>模板</th>
                    <th>类型</th>
                    <th>标题</th>
                    <th>操作</th>
                  </tr>
                </thead>
                <tbody>
                  {templates.data.map((template) => (
                    <tr key={template.id}>
                      <td>{template.name}</td>
                      <td>{kindText[template.kind] ?? template.kind}</td>
                      <td>{template.title || "（无）"}</td>
                      <td>
                        <Button
                          variant="outline"
                          onClick={() => {
                            save.reset();
                            setEditingTemplateId(template.id);
                          }}
                        >
                          编辑
                        </Button>
                        <Button
                          variant="outline"
                          disabled={save.isPending}
                          onClick={() =>
                            save.mutate(async () => {
                              await api.DELETE(
                                "/api/v1/repositories/{id}/issue-templates/{template_id}",
                                {
                                  params: {
                                    path: { id: repoId, template_id: template.id },
                                  },
                                },
                              );
                            })
                          }
                        >
                          删除
                        </Button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="muted text-sm">暂无模板</p>
          )}
        </div>
      )}
      <Feedback error={issues.error} loading={issues.isPending} />
      <div className="record-table">
        <table>
          <thead>
            <tr>
              <th>议题</th>
              <th>类型</th>
              <th>状态</th>
              <th>负责人</th>
              <th>评论</th>
              <th>更新</th>
            </tr>
          </thead>
          <tbody>
            {issues.data?.map((issue: Issue) => (
              <tr key={issue.id}>
                <td>
                  <button type="button" className="link-button" onClick={() => setSelected(issue.number)}>
                    #{issue.number} {issue.title}
                  </button>
                  {issue.labels.length > 0 && (
                    <span className="muted text-xs"> · {issue.labels.join("、")}</span>
                  )}
                </td>
                <td>{kindText[issue.kind] ?? issue.kind}</td>
                <td>{stateText[issue.state] ?? issue.state}</td>
                <td>{issue.assignee ?? "未分配"}</td>
                <td>{issue.comment_count}</td>
                <td>{formatTime(issue.updated_at)}</td>
              </tr>
            ))}
          </tbody>
        </table>
        {issues.data?.length === 0 && <p className="text-center p-10 muted">暂无议题</p>}
      </div>
      {creating && (
        <Modal
          title="新建议题"
          close={() => setCreating(false)}
          onSave={createIssue}
          error={save.error}
          busy={save.isPending}
        >
          <label>
            模板
            <select
              defaultValue=""
              onChange={(event) => {
                const template = templates.data?.find(
                  (item) => item.id === event.target.value,
                );
                const form = event.currentTarget.form;
                if (!template || !form) return;
                const setValue = (name: string, value: string) => {
                  const element = form.elements.namedItem(name);
                  if (
                    element instanceof HTMLInputElement ||
                    element instanceof HTMLTextAreaElement ||
                    element instanceof HTMLSelectElement
                  ) {
                    element.value = value;
                  }
                };
                setValue("kind", template.kind);
                setValue("title", template.title);
                setValue("labels", template.labels.join(","));
                setValue("body", template.body);
              }}
            >
              <option value="">不使用模板</option>
              {templates.data?.map((template) => (
                <option key={template.id} value={template.id}>
                  {template.name}
                </option>
              ))}
            </select>
          </label>
          <label>
            标题
            <input name="title" required maxLength={200} />
          </label>
          <div className="form-grid">
            <label>
              类型
              <select name="kind" defaultValue="task">
                <option value="bug">缺陷</option>
                <option value="suggestion">建议</option>
                <option value="task">任务</option>
                <option value="other">其他</option>
              </select>
            </label>
            <label>
              负责人用户名
              <input name="assignee" placeholder="留空不分配" />
            </label>
          </div>
          <label>
            标签（逗号分隔）
            <input name="labels" placeholder="权限,回归" />
          </label>
          <label>
            里程碑
            <select name="milestone_id" defaultValue="">
              <option value="">不关联</option>
              {milestones.data?.map((milestone) => (
                <option key={milestone.id} value={milestone.id}>
                  {milestone.title}
                </option>
              ))}
            </select>
          </label>
          <label>
            正文
            <textarea name="body" rows={5} />
          </label>
        </Modal>
      )}
    </div>
  );
}

export function PullsPanel({
  repoId,
  canCreate,
  canReview,
  canMaintain,
  username,
}: {
  repoId: string;
  canCreate: boolean;
  canReview: boolean;
  canMaintain: boolean;
  username: string;
}) {
  const [state, setState] = useState("open");
  const [selected, setSelected] = useState<number | null>(null);
  const [creating, setCreating] = useState(false);
  const [reviewBody, setReviewBody] = useState("");
  const [commentText, setCommentText] = useState("");
  const [commentPath, setCommentPath] = useState("");
  const [commentLine, setCommentLine] = useState("1");
  const [commentBlocking, setCommentBlocking] = useState(false);
  const [mergeMethod, setMergeMethod] = useState("merge");
  const [deleteSource, setDeleteSource] = useState(false);
  const [resolving, setResolving] = useState<string | null>(null);
  const [error, setError] = useState<Error | null>(null);
  const save = useSave(undefined, ["issues"], ["issue"], ["milestones"], ["pulls"], ["pull"], ["pull-diff"], ["repository-branches"]);
  const branches = useQuery({
    queryKey: ["repository-branches", repoId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}/branches", { params: { path: { id: repoId } } }))
        .data ?? [],
    enabled: creating,
  });
  const pulls = useQuery({
    queryKey: ["pulls", repoId, state],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/pulls", {
          params: { path: { id: repoId }, query: { state } },
        })
      ).data ?? [],
  });
  const detail = useQuery({
    queryKey: ["pull", repoId, selected],
    queryFn: async () => {
      if (selected === null) return null;
      return (
        await api.GET("/api/v1/repositories/{id}/pulls/{number}", {
          params: { path: { id: repoId, number: selected } },
        })
      ).data;
    },
    enabled: selected !== null,
  });
  const diff = useQuery({
    queryKey: ["pull-diff", repoId, selected],
    queryFn: async () => {
      if (selected === null) return null;
      return (
        await api.GET("/api/v1/repositories/{id}/pulls/{number}/diff", {
          params: { path: { id: repoId, number: selected } },
        })
      ).data;
    },
    enabled: selected !== null,
  });
  function createPull(data: FormData) {
    save.mutate(async () => {
      const reviewers = field(data, "reviewers")
        .split(/[,，\s]+/)
        .map((item) => item.trim())
        .filter(Boolean);
      const res = await api.POST("/api/v1/repositories/{id}/pulls", {
        params: { path: { id: repoId } },
        body: {
          title: field(data, "title"),
          body: field(data, "body") || undefined,
          source_branch: field(data, "source_branch"),
          target_branch: field(data, "target_branch"),
          draft: data.get("draft") === "on",
          reviewers,
          labels: splitLabels(field(data, "labels")),
        },
      });
      setCreating(false);
      if (res.data) setSelected(res.data.number);
    });
  }
  if (selected !== null) {
    return (
      <div className="repo-panel">
        <button type="button" className="link-button" onClick={() => setSelected(null)}>
          <ArrowLeft size={14} /> 返回合并请求列表
        </button>
        <Feedback error={detail.error} loading={detail.isPending} />
        <Feedback error={error} />
        {detail.data && (
          <div className="repo-issue">
            <div className="row gap-2">
              <h3>
                #{detail.data.number} {detail.data.title}
              </h3>
              <span className="status">{stateText[detail.data.state] ?? detail.data.state}</span>
              {detail.data.draft && <span className="status">草稿</span>}
            </div>
            <p className="muted text-sm">
              {detail.data.author_name} · {detail.data.source_branch} → {detail.data.target_branch} ·{" "}
              {detail.data.files_changed} 个文件 +{detail.data.additions} -{detail.data.deletions}
            </p>
            <p className="muted text-sm">
              批准 {detail.data.approvals_count} / {detail.data.approvals_required}
              {detail.data.changes_requested ? " · 有修改要求" : ""}
              {detail.data.mergeable ? " · 可合并" : ""}
            </p>
            {detail.data.labels.length > 0 && (
              <div className="row gap-2">
                {detail.data.labels.map((label) => (
                  <span className="status" key={label}>
                    {label}
                  </span>
                ))}
              </div>
            )}
            <pre className="repo-file">{detail.data.body || "（无正文）"}</pre>
            {detail.data.blockers.length > 0 && (
              <div className="notice">
                <strong>不可合并的原因</strong>
                <ul>
                  {detail.data.blockers.map((blocker) => (
                    <li key={blocker.code + blocker.message}>
                      {blocker.message}
                      {blocker.owner ? `（负责人：${blocker.owner}）` : ""}
                    </li>
                  ))}
                </ul>
              </div>
            )}
            <h3>差异</h3>
            <Feedback error={diff.error} loading={diff.isPending} />
            {diff.data && (
              <>
                <p className="muted text-sm mono">
                  {diff.data.base_oid.slice(0, 10)} → {diff.data.head_oid.slice(0, 10)}
                  {diff.data.truncated ? " · 差异已截断" : ""}
                </p>
                {diff.data.files.length > 0 && (
                  <div className="row gap-2">
                    {diff.data.files.map((path) => (
                      <label key={path}>
                        <input
                          type="checkbox"
                          checked={diff.data?.viewed.includes(path) ?? false}
                          onChange={(event) =>
                            save.mutate(async () => {
                              await api.POST(
                                "/api/v1/repositories/{id}/pulls/{number}/files/view",
                                {
                                  params: { path: { id: repoId, number: selected } },
                                  body: { path, viewed: event.target.checked },
                                },
                              );
                            })
                          }
                        />
                        <span className="mono">{path}</span>
                      </label>
                    ))}
                  </div>
                )}
                <pre className="repo-file">{diff.data.diff || "（无差异）"}</pre>
              </>
            )}
            {detail.data.state === "open" && (
              <div className="row gap-2">
                {(username === detail.data.author_username || canMaintain) && (
                  <>
                    <Button
                      variant="outline"
                      onClick={() =>
                        save.mutate(async () => {
                          await api.POST("/api/v1/repositories/{id}/pulls/{number}/refresh", {
                            params: { path: { id: repoId, number: detail.data?.number as number } },
                          });
                        })
                      }
                    >
                      刷新版本
                    </Button>
                    <Button
                      variant="outline"
                      onClick={() =>
                        save.mutate(async () => {
                          await api.POST("/api/v1/repositories/{id}/pulls/{number}/close", {
                            params: { path: { id: repoId, number: detail.data?.number as number } },
                          });
                        })
                      }
                    >
                      关闭
                    </Button>
                  </>
                )}
              </div>
            )}
            {detail.data.state === "closed" && (
              <Button
                variant="outline"
                onClick={() =>
                  save.mutate(async () => {
                    await api.POST("/api/v1/repositories/{id}/pulls/{number}/reopen", {
                      params: { path: { id: repoId, number: detail.data?.number as number } },
                    });
                  })
                }
              >
                重新打开
              </Button>
            )}
            {canMaintain && detail.data.state === "open" && (
              <div className="repo-merge-box">
                <h3>合并</h3>
                <div className="row gap-2">
                  <select
                    aria-label="合并方式"
                    value={mergeMethod}
                    onChange={(e) => setMergeMethod(e.target.value)}
                  >
                    <option value="merge">合并提交</option>
                    <option value="squash">压缩合并</option>
                    <option value="rebase">变基合并</option>
                  </select>
                  <label className="inline-check">
                    <input
                      type="checkbox"
                      checked={deleteSource}
                      onChange={(e) => setDeleteSource(e.target.checked)}
                    />
                    合并后删除源分支
                  </label>
                  <Button
                    disabled={!detail.data.mergeable || save.isPending}
                    onClick={() => {
                      setError(null);
                      save.mutate(async () => {
                        try {
                          await api.POST("/api/v1/repositories/{id}/pulls/{number}/merge", {
                            params: { path: { id: repoId, number: detail.data?.number as number } },
                            body: {
                              method: mergeMethod,
                              expected_head_oid: detail.data?.head_oid,
                              expected_base_oid: detail.data?.base_oid,
                              delete_source_branch: deleteSource,
                            },
                          });
                        } catch (failure) {
                          setError(failure as Error);
                          throw failure;
                        }
                      });
                    }}
                  >
                    合并
                  </Button>
                  <Button
                    variant="outline"
                    disabled={save.isPending}
                    onClick={() =>
                      save.mutate(async () => {
                        await api.POST("/api/v1/repositories/{id}/pulls/{number}/auto-merge", {
                          params: { path: { id: repoId, number: detail.data?.number as number } },
                          body: {
                            enabled: !detail.data?.auto_merge,
                            method: mergeMethod,
                            delete_source_branch: deleteSource,
                          },
                        });
                      })
                    }
                  >
                    {detail.data.auto_merge ? "取消自动合并" : "条件自动合并"}
                  </Button>
                </div>
                {detail.data.auto_merge && (
                  <p className="muted text-sm">
                    条件满足后将自动合并。
                    {detail.data.auto_merge_error
                      ? ` 当前阻塞：${detail.data.auto_merge_error}`
                      : ""}
                  </p>
                )}
              </div>
            )}
            {canReview &&
              detail.data.state === "open" &&
              !detail.data.draft &&
              detail.data.author_username !== username && (
                <div className="repo-review-box">
                  <h3>提交评审</h3>
                  <textarea
                    aria-label="评审说明"
                    rows={2}
                    value={reviewBody}
                    onChange={(e) => setReviewBody(e.target.value)}
                    placeholder="评审结论说明"
                  />
                  <div className="row gap-2">
                    {(
                      [
                        ["approve", "批准"],
                        ["request_changes", "要求修改"],
                        ["comment", "评论"],
                      ] as const
                    ).map(([verdict, label]) => (
                      <Button
                        key={verdict}
                        variant="outline"
                        disabled={save.isPending}
                        onClick={() => {
                          const body = reviewBody;
                          save.mutate(async () => {
                            await api.POST("/api/v1/repositories/{id}/pulls/{number}/reviews", {
                              params: {
                                path: { id: repoId, number: detail.data?.number as number },
                              },
                              body: { verdict, body: body || undefined },
                            });
                          });
                          setReviewBody("");
                        }}
                      >
                        {label}
                      </Button>
                    ))}
                  </div>
                  <h4>行级批注</h4>
                  <div className="form-grid">
                    <label>
                      文件路径
                      <input
                        value={commentPath}
                        onChange={(e) => setCommentPath(e.target.value)}
                        placeholder="src/main.rs"
                      />
                    </label>
                    <label>
                      行号
                      <input
                        type="number"
                        min={1}
                        value={commentLine}
                        onChange={(e) => setCommentLine(e.target.value)}
                      />
                    </label>
                  </div>
                  <textarea
                    aria-label="批注内容"
                    rows={2}
                    value={commentText}
                    onChange={(e) => setCommentText(e.target.value)}
                    placeholder="批注内容"
                  />
                  <div className="row gap-2">
                    <label className="inline-check">
                      <input
                        type="checkbox"
                        checked={commentBlocking}
                        onChange={(e) => setCommentBlocking(e.target.checked)}
                      />
                      阻塞意见
                    </label>
                    <Button
                      variant="outline"
                      disabled={save.isPending}
                      onClick={() => {
                        const path = commentPath;
                        const line = Number(commentLine) || 1;
                        const body = commentText;
                        save.mutate(async () => {
                          await api.POST("/api/v1/repositories/{id}/pulls/{number}/comments", {
                            params: { path: { id: repoId, number: detail.data?.number as number } },
                            body: {
                              path,
                              side: "new",
                              start_line: line,
                              end_line: line,
                              body,
                              blocking: commentBlocking,
                            },
                          });
                        });
                        setCommentText("");
                      }}
                    >
                      添加批注
                    </Button>
                  </div>
                </div>
              )}
            <h3>评审</h3>
            {detail.data.reviews.length === 0 && <p className="muted text-sm">暂无评审</p>}
            {detail.data.reviews.map((review) => (
              <p className="muted text-sm" key={review.id}>
                第 {review.round} 轮 · {review.reviewer_name} · {verdictText[review.verdict] ?? review.verdict}
                {review.body ? ` · ${review.body}` : ""}
              </p>
            ))}
            <h3>讨论与批注</h3>
            {detail.data.comments.length === 0 && <p className="muted text-sm">暂无批注</p>}
            {detail.data.comments.map((comment) => (
              <div key={comment.id} className="repo-comment">
                <p className="muted text-sm">
                  第 {comment.round} 轮 · {comment.author_name} · {comment.path}:{comment.start_line}
                  {comment.end_line > comment.start_line ? `-${comment.end_line}` : ""} ·{" "}
                  {formatTime(comment.created_at)}
                  {comment.blocking ? " · 阻塞" : ""}
                </p>
                <pre className="repo-file">{comment.body}</pre>
                {comment.resolved_at ? (
                  <p className="muted text-sm">
                    已由 {comment.resolved_by_username ?? "成员"} 解决：{comment.resolution_note || "无说明"}
                  </p>
                ) : (
                  (canMaintain || comment.author_username === username || username === detail.data?.author_username) && (
                    <Button variant="outline" onClick={() => setResolving(comment.id)}>
                      解决
                    </Button>
                  )
                )}
              </div>
            ))}
            {resolving && (
              <Modal
                title="解决批注"
                close={() => setResolving(null)}
                onSave={(data) => {
                  const note = field(data, "resolution_note");
                  const id = resolving;
                  save.mutate(async () => {
                    await api.POST(
                      "/api/v1/repositories/{id}/pulls/{number}/comments/{comment_id}/resolve",
                      {
                        params: {
                          path: {
                            id: repoId,
                            number: detail.data?.number as number,
                            comment_id: id,
                          },
                        },
                        body: { resolution_note: note },
                      },
                    );
                    setResolving(null);
                  });
                }}
                error={save.error}
                busy={save.isPending}
              >
                <label>
                  解决说明
                  <textarea name="resolution_note" rows={3} required={false} />
                </label>
              </Modal>
            )}
            <Feedback error={save.error} />
          </div>
        )}
      </div>
    );
  }
  return (
    <div className="repo-panel">
      <div className="toolbar">
        <select aria-label="筛选合并请求状态" value={state} onChange={(e) => setState(e.target.value)}>
          <option value="open">开放</option>
          <option value="closed">已关闭</option>
          <option value="merged">已合并</option>
          <option value="all">全部</option>
        </select>
        {canCreate && (
          <Button
            onClick={() => {
              save.reset();
              setCreating(true);
            }}
          >
            <Plus size={14} />
            新建合并请求
          </Button>
        )}
      </div>
      <Feedback error={pulls.error} loading={pulls.isPending} />
      <div className="record-table">
        <table>
          <thead>
            <tr>
              <th>合并请求</th>
              <th>来源 → 目标</th>
              <th>状态</th>
              <th>作者</th>
              <th>变更</th>
              <th>更新</th>
            </tr>
          </thead>
          <tbody>
            {pulls.data?.map((pull: Pull) => (
              <tr key={pull.id}>
                <td>
                  <button type="button" className="link-button" onClick={() => setSelected(pull.number)}>
                    #{pull.number} {pull.title}
                  </button>
                </td>
                <td className="mono">
                  {pull.source_branch} → {pull.target_branch}
                </td>
                <td>
                  {stateText[pull.state] ?? pull.state}
                  {pull.draft ? " · 草稿" : ""}
                </td>
                <td>{pull.author_name}</td>
                <td>
                  {pull.files_changed} 文件 +{pull.additions} -{pull.deletions}
                </td>
                <td>{formatTime(pull.updated_at)}</td>
              </tr>
            ))}
          </tbody>
        </table>
        {pulls.data?.length === 0 && <p className="text-center p-10 muted">暂无合并请求</p>}
      </div>
      {creating && (
        <Modal
          title="新建合并请求"
          close={() => setCreating(false)}
          onSave={createPull}
          error={save.error}
          busy={save.isPending}
        >
          <label>
            标题
            <input name="title" required maxLength={200} />
          </label>
          <div className="form-grid">
            <label>
              来源分支
              <select name="source_branch" required defaultValue="">
                <option value="" disabled>
                  选择来源分支
                </option>
                {branches.data?.map((branch) => (
                  <option key={branch.name} value={branch.name}>
                    {branch.name}
                  </option>
                ))}
              </select>
            </label>
            <label>
              目标分支
              <select name="target_branch" required defaultValue="main">
                {branches.data?.map((branch) => (
                  <option key={branch.name} value={branch.name}>
                    {branch.name}
                  </option>
                ))}
              </select>
            </label>
          </div>
          <label>
            评审人（逗号分隔用户名）
            <input name="reviewers" placeholder="输入评审人用户名" />
          </label>
          <label>
            标签（逗号分隔）
            <input name="labels" />
          </label>
          <label>
            说明
            <textarea name="body" rows={5} placeholder="说明改动、测试方式，并可用 Closes #1 关联议题" />
          </label>
          <label className="inline-check">
            <input type="checkbox" name="draft" />
            先保存为草稿
          </label>
        </Modal>
      )}
    </div>
  );
}
