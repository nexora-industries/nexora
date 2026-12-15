import {
  useInfiniteQuery,
  useMutation,
  useQueries,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import {
  Archive,
  ArrowLeft,
  Clock,
  Columns3,
  GitBranch,
  History,
  LayoutGrid,
  Link2,
  List,
  ListTree,
  MessageSquare,
  Paperclip,
  Pencil,
  Play,
  Plus,
  RefreshCw,
  Search,
  Trash2,
  Upload,
  UserPlus,
  UsersRound,
  X,
} from "lucide-react";
import { type ComponentType, useEffect, useMemo, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { Feedback, Modal } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import {
  actionLabels,
  displayModes,
  displayValue,
  formatTime,
  roleLabels,
  roles,
  statusLabels,
  taskModeLabels,
  taskStatusLabels,
  waitKindLabels,
} from "../lib/fields";

type View = Models["ViewDetail"];
type Row = Models["RecordSummary"];
type Def = Models["RecordDetail"];

function useMemberOptions() {
  return useQuery({
    queryKey: ["member-options"],
    queryFn: async () => (await api.GET("/api/v1/member-options")).data,
  });
}

function memberMap(options: Models["MemberOption"][] | undefined) {
  return new Map((options ?? []).map((m) => [m.id, m.name]));
}

function recordsQuery(projectId: string, viewKey: string, q: string, sort: string) {
  return {
    queryKey: ["records", projectId, viewKey, q, sort],
    queryFn: async ({ pageParam }: { pageParam: string | undefined }) => {
      const res = await api.GET("/api/v1/projects/{id}/views/{key}/records", {
        params: {
          path: { id: projectId, key: viewKey },
          query: {
            cursor: pageParam,
            limit: 20,
            q: q || undefined,
            sort,
          },
        },
      });
      if (!res.data) throw new Error("加载记录失败");
      return res.data;
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last: Models["RecordPage"]) => last.next_cursor ?? undefined,
  };
}

function RecordsTable({
  rows,
  view,
  members,
  display,
  onOpen,
}: {
  rows: Row[];
  view: View;
  members: Map<string, string>;
  display: string;
  onOpen: (id: string) => void;
}) {
  const fields = new Map(view.fields.map((f) => [f.key, f]));
  const columns = view.preferences.length ? view.preferences : view.default_columns;
  const byId = new Map(rows.map((r) => [r.id, r]));
  function depth(record: Row) {
    let count = 0;
    let parent = record.parent_id;
    while (parent && count < 20) {
      count += 1;
      parent = byId.get(parent)?.parent_id ?? null;
    }
    return count;
  }
  function cell(key: string, record: Row) {
    if (key === "title")
      return (
        <button type="button" className="link-button" onClick={() => onOpen(record.id)}>
          {display === "tree" ? `${"— ".repeat(depth(record))}${record.title || "未命名"}` : record.title || "未命名"}
        </button>
      );
    if (key === "status")
      return (
        <span className={`tag status-${record.status}`}>
          {statusLabels[record.status] ?? record.status}
        </span>
      );
    if (key === "created_by") return record.created_by;
    if (key === "updated_by") return record.updated_by;
    if (key === "created_at") return formatTime(record.created_at);
    if (key === "updated_at") return formatTime(record.updated_at);
    if (key === "version") return record.revision;
    if (key === "body") return record.body ? <span className="truncate">{record.body}</span> : "—";
    if (key === "parent") return record.parent_title ?? "—";
    if (key === "project" || key === "tenant" || key === "current_flow" || key === "current_node" || key === "assignee")
      return "—";
    const field = fields.get(key);
    if (!field) return "—";
    const data = (record.data ?? {}) as Record<string, unknown>;
    return displayValue(field, data[field.key], members);
  }
  if (display === "grid")
    return (
      <div className="record-grid">
        {rows.map((record) => (
          <button type="button" key={record.id} className="record-card" onClick={() => onOpen(record.id)}>
            <strong>{record.title || "未命名"}</strong>
            <span className={`tag status-${record.status}`}>
              {statusLabels[record.status] ?? record.status}
            </span>
            <dl>
              {columns
                .filter((key) => key !== "title")
                .slice(0, 4)
                .map((key) => (
                  <div key={key}>
                    <dt>{fields.get(key)?.name ?? key}</dt>
                    <dd>{cell(key, record)}</dd>
                  </div>
                ))}
            </dl>
            <span className="muted text-xs">
              {record.updated_by} · {formatTime(record.updated_at)}
            </span>
          </button>
        ))}
      </div>
    );
  return (
    <div className="records record-table">
      <table>
        <thead>
          <tr>
            {columns.map((key) => (
              <th key={key}>{fields.get(key)?.name ?? key}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((record) => (
            <tr key={record.id}>
              {columns.map((key) => (
                <td key={key}>{cell(key, record)}</td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function RecordForm({
  projectId,
  viewKey,
  view,
  record,
  onClose,
}: {
  projectId: string;
  viewKey: string;
  view: View;
  record?: Row;
  onClose: () => void;
}) {
  const client = useQueryClient();
  const members = useMemberOptions();
  const names = memberMap(members.data);
  const fields = view.fields;
  const custom = fields.filter((f) => !f.system);
  const [title, setTitle] = useState(record?.title ?? "");
  const [body, setBody] = useState(record?.body ?? "");
  const [parentId, setParentId] = useState(record?.parent_id ?? "");
  const [data, setData] = useState<Record<string, unknown>>(
    () => ({ ...((record?.data ?? {}) as Record<string, unknown>) }),
  );
  const refViews = Array.from(
    new Set(
      custom
        .filter((f) => f.type === "record" && f.ref_view)
        .map((f) => f.ref_view as string),
    ),
  );
  const refQueries = useQueries({
    queries: refViews.map((key) => ({
      queryKey: ["records-ref", projectId, key],
      queryFn: async () => {
        const res = await api.GET("/api/v1/projects/{id}/views/{key}/records", {
          params: { path: { id: projectId, key }, query: { limit: 100 } },
        });
        return res.data;
      },
    })),
  });
  const refOptions = (key: string) =>
    refQueries[refViews.indexOf(key)]?.data?.items ?? [];
  const parentOptions = useQuery({
    queryKey: ["record-options", projectId, viewKey],
    queryFn: async () => {
      const res = await api.GET("/api/v1/projects/{id}/views/{key}/records", {
        params: { path: { id: projectId, key: viewKey }, query: { limit: 100 } },
      });
      return res.data?.items ?? [];
    },
  });
  const save = useMutation({
    mutationFn: async () => {
      const payload = {
        title,
        body,
        parent_id: parentId || null,
        data: Object.fromEntries(
          custom.map((f) => {
            const value = data[f.key];
            if (value === undefined || value === "") return [f.key, null];
            return [f.key, value];
          }),
        ),
      };
      if (record) {
        return api.PATCH("/api/v1/projects/{id}/records/{record}", {
          params: { path: { id: projectId, record: record.id } },
          body: { ...payload, expected_revision: record.revision },
        });
      }
      return api.POST("/api/v1/projects/{id}/views/{key}/records", {
        params: { path: { id: projectId, key: viewKey } },
        body: payload,
      });
    },
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["records", projectId] });
      await client.invalidateQueries({ queryKey: ["record-detail", projectId] });
      await client.invalidateQueries({ queryKey: ["project-overview", projectId] });
      await client.invalidateQueries({ queryKey: ["iteration-board", projectId] });
      onClose();
    },
  });
  function setValue(key: string, value: unknown) {
    setData((current) => ({ ...current, [key]: value }));
  }
  function renderInput(field: Models["FieldDef"]) {
    const value = data[field.key];
    switch (field.type) {
      case "number":
        return (
          <input
            type="number"
            value={value === undefined || value === null ? "" : String(value)}
            onChange={(e) => setValue(field.key, e.target.value === "" ? undefined : Number(e.target.value))}
          />
        );
      case "date":
        return (
          <input
            type="date"
            value={typeof value === "string" ? value.slice(0, 10) : ""}
            onChange={(e) => setValue(field.key, e.target.value || undefined)}
          />
        );
      case "boolean":
        return (
          <input
            type="checkbox"
            checked={Boolean(value)}
            onChange={(e) => setValue(field.key, e.target.checked)}
          />
        );
      case "select":
        return (
          <select
            value={typeof value === "string" ? value : ""}
            onChange={(e) => setValue(field.key, e.target.value || undefined)}
          >
            <option value="">未选择</option>
            {(field.options ?? []).map((option) => (
              <option key={option} value={option}>
                {option}
              </option>
            ))}
          </select>
        );
      case "multiselect": {
        const selected = Array.isArray(value) ? (value as string[]) : [];
        return (
          <div className="row gap-3 wrap">
            {(field.options ?? []).map((option) => (
              <label key={option} className="inline-check">
                <input
                  type="checkbox"
                  checked={selected.includes(option)}
                  onChange={(e) =>
                    setValue(
                      field.key,
                      e.target.checked
                        ? [...selected, option]
                        : selected.filter((item) => item !== option),
                    )
                  }
                />
                {option}
              </label>
            ))}
          </div>
        );
      }
      case "member":
        return (
          <select
            value={typeof value === "string" ? value : ""}
            onChange={(e) => setValue(field.key, e.target.value || undefined)}
          >
            <option value="">未选择</option>
            {members.data?.map((m) => (
              <option key={m.id} value={m.id}>
                {m.name} · {m.username}
              </option>
            ))}
          </select>
        );
      case "record":
        return (
          <select
            value={typeof value === "string" ? value : ""}
            onChange={(e) => setValue(field.key, e.target.value || undefined)}
          >
            <option value="">未选择</option>
            {refOptions(field.ref_view ?? "").map((item) => (
              <option key={item.id} value={item.id}>
                {item.title || "未命名"}
              </option>
            ))}
          </select>
        );
      default:
        return (
          <input
            value={typeof value === "string" ? value : ""}
            onChange={(e) => setValue(field.key, e.target.value || undefined)}
          />
        );
    }
  }
  return (
    <Modal
      title={record ? "编辑记录" : "新增记录"}
      close={onClose}
      busy={save.isPending}
      error={save.error}
      onSave={() => save.mutate()}
    >
      <label>
        标题
        <input
          required
          value={title}
          maxLength={200}
          onChange={(e) => setTitle(e.target.value)}
        />
      </label>
      <label>
        正文
        <textarea rows={4} value={body} onChange={(e) => setBody(e.target.value)} />
      </label>
      <div className="form-grid two">
        {custom.map((field) => (
          // biome-ignore lint/a11y/noLabelWithoutControl: the control is rendered by field type
          <label key={field.key} className={field.type === "multiselect" ? "span-2" : ""}>
            {field.name}
            {field.required && <span className="negative"> *</span>}
            {renderInput(field)}
          </label>
        ))}
        <label>
          父级记录
          <select value={parentId} onChange={(e) => setParentId(e.target.value)}>
            <option value="">无</option>
            {parentOptions.data
              ?.filter((item) => item.id !== record?.id)
              .map((item) => (
                <option key={item.id} value={item.id}>
                  {item.title || "未命名"}
                </option>
              ))}
          </select>
        </label>
      </div>
      {names.size === 0 && members.isError && <Feedback error={members.error} />}
    </Modal>
  );
}

function RevisionSnapshot({
  projectId,
  recordId,
  revision,
  view,
  current,
}: {
  projectId: string;
  recordId: string;
  revision: number;
  view: View;
  current?: Row | null;
}) {
  const query = useQuery({
    queryKey: ["revision", projectId, recordId, revision],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/records/{record}/revisions/{revision}", {
          params: { path: { id: projectId, record: recordId, revision } },
        })
      ).data,
  });
  return (
    <div className="revision-snapshot">
      <Feedback error={query.error} loading={query.isPending} />
      {query.data && (
        <>
          <p>
            <strong>标题</strong> {query.data.title}
          </p>
          <p className="muted text-sm">
            <strong>状态</strong> {statusLabels[query.data.status] ?? query.data.status}
          </p>
          {query.data.body && <pre>{query.data.body}</pre>}
          <pre>{JSON.stringify(query.data.data, null, 2)}</pre>
          {current && (
            <div className="revision-diff">
              <h4>与当前版本 v{current.revision} 的差异</h4>
              <ul className="text-sm">
                {current.title !== query.data.title && (
                  <li>
                    <strong>标题：</strong>
                    {query.data.title || "—"} → {current.title || "—"}
                  </li>
                )}
                {current.body !== query.data.body && (
                  <li>
                    <strong>正文：</strong>
                    {(query.data.body || "—").slice(0, 100)} →{" "}
                    {(current.body || "—").slice(0, 100)}
                  </li>
                )}
                {current.status !== query.data.status && (
                  <li>
                    <strong>状态：</strong>
                    {statusLabels[query.data.status] ?? query.data.status} →{" "}
                    {statusLabels[current.status] ?? current.status}
                  </li>
                )}
                {(() => {
                  const before = (query.data.data ?? {}) as Record<string, unknown>;
                  const after = (current.data ?? {}) as Record<string, unknown>;
                  const keys = new Set([...Object.keys(before), ...Object.keys(after)]);
                  return [...keys]
                    .filter(
                      (key) =>
                        JSON.stringify(before[key] ?? null) !==
                        JSON.stringify(after[key] ?? null),
                    )
                    .map((key) => (
                      <li key={key}>
                        <strong>
                          {view.fields.find((field) => field.key === key)?.name ?? key}：
                        </strong>
                        {JSON.stringify(before[key] ?? null)} →{" "}
                        {JSON.stringify(after[key] ?? null)}
                      </li>
                    ));
                })()}
              </ul>
            </div>
          )}
        </>
      )}
    </div>
  );
}

function TaskActions({
  projectId,
  record,
  task,
}: {
  projectId: string;
  record: Row;
  task: Models["TaskView"];
}) {
  const client = useQueryClient();
  const [returning, setReturning] = useState(false);
  const [target, setTarget] = useState(task.return_targets[0]?.key ?? "");
  const [reason, setReason] = useState("");
  const [transferring, setTransferring] = useState(false);
  const [transferTarget, setTransferTarget] = useState("");
  const members = useMemberOptions();
  const approvalCheckTargets: Record<string, string> = {
    requirements: "requirement_approval",
    changes: "change_approval",
    releases: "release_approval",
    acceptances: "acceptance_approval",
  };
  const approvalTarget = task.allowed_actions.includes("approve")
    ? approvalCheckTargets[record.view_key]
    : undefined;
  const precheck = useQuery({
    queryKey: ["approval-check", projectId, record.id, record.revision, approvalTarget],
    enabled: Boolean(approvalTarget),
    queryFn: async () =>
      (
        await api.POST("/api/v1/projects/{id}/checks", {
          params: { path: { id: projectId } },
          body: {
            target: approvalTarget ?? "",
            record_id: record.id,
            expected_revision: record.revision,
          },
        })
      ).data,
  });
  const act = useMutation({
    mutationFn: async (action: string) => {
      const body: Models["TaskActionInput"] = {
        action,
        expected_task_version: task.version,
      };
      if (action === "submit" || action === "approve" || action === "return") {
        body.record_id = record.id;
        body.expected_record_revision = record.revision;
      }
      if (action === "return") {
        body.target_node_key = target;
        body.reason = reason;
      }
      if (action === "transfer") {
        body.assignee_membership_id = transferTarget;
      }
      return api.POST("/api/v1/projects/{id}/tasks/{task}/actions", {
        params: { path: { id: projectId, task: task.id } },
        headers: { "Idempotency-Key": crypto.randomUUID() },
        body,
      });
    },
    onSuccess: async () => {
      setReturning(false);
      setReason("");
      setTransferring(false);
      setTransferTarget("");
      await client.invalidateQueries({ queryKey: ["record-detail", projectId] });
      await client.invalidateQueries({ queryKey: ["records", projectId] });
      await client.invalidateQueries({ queryKey: ["inbox"] });
    },
  });
  if (!task.allowed_actions.length) return null;
  return (
    <div className="task-actions">
      {precheck.data && !precheck.data.allowed && (
        <p className="notice warn">
          审批前检查未通过：
          {precheck.data.blockers.map((blocker) => blocker.message).join("；")}
        </p>
      )}
      <div className="row gap-2 wrap">
        {task.allowed_actions
          .filter((action) => action !== "return" && action !== "transfer")
          .map((action) => (
            <Button
              key={action}
              variant={action === "claim" ? "default" : "outline"}
              disabled={act.isPending || (action === "approve" && precheck.data?.allowed === false)}
              onClick={() => {
                if (action === "terminate" && !window.confirm("确认终止该流程？")) return;
                act.mutate(action);
              }}
            >
              {actionLabels[action] ?? action}
            </Button>
          ))}
        {task.allowed_actions.includes("return") && (
          <Button variant="outline" onClick={() => setReturning(!returning)}>
            {actionLabels.return}
          </Button>
        )}
        {task.allowed_actions.includes("transfer") && (
          <Button variant="outline" onClick={() => setTransferring(!transferring)}>
            {actionLabels.transfer}
          </Button>
        )}
      </div>
      {returning && (
        <div className="return-form">
          <label>
            退回目标
            <select value={target} onChange={(event) => setTarget(event.target.value)}>
              {task.return_targets.map((item) => (
                <option key={item.key} value={item.key}>
                  {item.name}
                </option>
              ))}
            </select>
          </label>
          <label>
            退回原因
            <textarea
              rows={2}
              value={reason}
              placeholder="说明需要补充或修正的内容"
              onChange={(event) => setReason(event.target.value)}
            />
          </label>
          <Button
            disabled={!target || !reason.trim() || act.isPending}
            onClick={() => act.mutate("return")}
          >
            确认退回
          </Button>
        </div>
      )}
      {transferring && (
        <div className="return-form">
          <label>
            转交对象
            <select
              value={transferTarget}
              onChange={(event) => setTransferTarget(event.target.value)}
            >
              <option value="">选择项目成员</option>
              {members.data?.map((member) => (
                <option key={member.id} value={member.id}>
                  {member.name} · {member.username}
                </option>
              ))}
            </select>
          </label>
          <Button
            disabled={!transferTarget || act.isPending}
            onClick={() => act.mutate("transfer")}
          >
            确认转交
          </Button>
        </div>
      )}
      <Feedback error={act.error} />
    </div>
  );
}

function RecordSheet({
  projectId,
  view,
  recordId,
  members,
  onClose,
  onEdit,
}: {
  projectId: string;
  view: View;
  recordId: string;
  members: Map<string, string>;
  onClose: () => void;
  onEdit: (record: Row) => void;
}) {
  const client = useQueryClient();
  const detail = useQuery({
    queryKey: ["record-detail", projectId, recordId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/records/{record}/detail", {
          params: { path: { id: projectId, record: recordId } },
        })
      ).data,
  });
  const [comment, setComment] = useState("");
  const [linkTarget, setLinkTarget] = useState("");
  const [linkKind, setLinkKind] = useState("related");
  const [linkRevision, setLinkRevision] = useState("");
  const [revision, setRevision] = useState<number | null>(null);
  const options = useQuery({
    queryKey: ["record-options", projectId, view.key],
    queryFn: async () => {
      const res = await api.GET("/api/v1/projects/{id}/views/{key}/records", {
        params: { path: { id: projectId, key: view.key }, query: { limit: 100 } },
      });
      return res.data?.items ?? [];
    },
  });
  const invalidate = async () => {
    await client.invalidateQueries({ queryKey: ["record-detail", projectId] });
    await client.invalidateQueries({ queryKey: ["records", projectId] });
    await client.invalidateQueries({ queryKey: ["project-overview", projectId] });
    await client.invalidateQueries({ queryKey: ["iteration-board", projectId] });
  };
  const remove = useMutation({
    mutationFn: async () =>
      api.DELETE("/api/v1/projects/{id}/records/{record}", {
        params: { path: { id: projectId, record: recordId } },
      }),
    onSuccess: async () => {
      await invalidate();
      onClose();
    },
  });
  const addComment = useMutation({
    mutationFn: async () =>
      api.POST("/api/v1/projects/{id}/records/{record}/comments", {
        params: { path: { id: projectId, record: recordId } },
        body: { body: comment },
      }),
    onSuccess: async () => {
      setComment("");
      await invalidate();
    },
  });
  const addLink = useMutation({
    mutationFn: async () =>
      api.POST("/api/v1/projects/{id}/records/{record}/links", {
        params: { path: { id: projectId, record: recordId } },
        body: {
          to_record_id: linkTarget,
          kind: linkKind,
          to_revision: linkRevision ? Number(linkRevision) : undefined,
        },
      }),
    onSuccess: async () => {
      setLinkTarget("");
      setLinkKind("related");
      setLinkRevision("");
      await invalidate();
    },
  });
  const removeLink = useMutation({
    mutationFn: async (linkId: string) =>
      api.DELETE("/api/v1/projects/{id}/records/{record}/links/{link}", {
        params: { path: { id: projectId, record: recordId, link: linkId } },
      }),
    onSuccess: invalidate,
  });
  const removeComment = useMutation({
    mutationFn: async (commentId: string) =>
      api.DELETE("/api/v1/projects/{id}/records/{record}/comments/{comment}", {
        params: { path: { id: projectId, record: recordId, comment: commentId } },
      }),
    onSuccess: invalidate,
  });
  const upload = useMutation({
    mutationFn: async (file: File) => {
      const bytes = new Uint8Array(await file.arrayBuffer());
      let binary = "";
      const chunk = 0x8000;
      for (let i = 0; i < bytes.length; i += chunk) {
        binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
      }
      return api.POST("/api/v1/projects/{id}/records/{record}/attachments", {
        params: { path: { id: projectId, record: recordId } },
        body: {
          name: file.name,
          content_type: file.type || "application/octet-stream",
          data: btoa(binary),
        },
      });
    },
    onSuccess: invalidate,
  });
  const removeAttachment = useMutation({
    mutationFn: async (attachmentId: string) =>
      api.DELETE("/api/v1/projects/{id}/attachments/{attachment}", {
        params: { path: { id: projectId, attachment: attachmentId } },
      }),
    onSuccess: invalidate,
  });
  const releaseWait = useMutation({
    mutationFn: async (wait: { id: string; instance_id: string }) =>
      api.POST(
        "/api/v1/projects/{id}/instances/{instance}/waits/{wait}/release",
        {
          params: {
            path: {
              id: projectId,
              instance: wait.instance_id,
              wait: wait.id,
            },
          },
        },
      ),
    onSuccess: invalidate,
  });

  const data = detail.data as Def | undefined;
  const record = data?.record;
  const canEdit = record?.allowed_actions.includes("update") ?? false;
  const canDelete = record?.allowed_actions.includes("delete") ?? false;
  const fields = view.fields;
  const custom = fields.filter((f) => !f.system);
  if (detail.isPending)
    return (
      <div className="sheet-backdrop">
        <button type="button" className="sheet-overlay" aria-label="关闭" onClick={onClose} />
        <aside className="sheet">
          <p className="p-6 muted">加载中…</p>
        </aside>
      </div>
    );
  return (
    <div className="sheet-backdrop">
      <button type="button" className="sheet-overlay" aria-label="关闭" onClick={onClose} />
      <aside className="sheet" aria-label="记录详情">
        <header className="sheet-head">
          <div className="row gap-2">
            <Button variant="ghost" onClick={onClose} title="关闭">
              <X size={18} />
            </Button>
            <h2>{record?.title || "记录详情"}</h2>
          </div>
          <div className="row gap-2">
            {canEdit && record && (
              <Button variant="outline" onClick={() => onEdit(record)}>
                <Pencil size={15} />
                编辑
              </Button>
            )}
            {canDelete && record && (
              <Button
                variant="outline"
                className="negative"
                onClick={() => {
                  if (window.confirm("确认删除该记录？历史版本与审计仍保留。")) remove.mutate();
                }}
              >
                <Trash2 size={15} />
                删除
              </Button>
            )}
          </div>
        </header>
        <Feedback error={detail.error ?? remove.error} />
        {record && data && (
          <div className="sheet-body">
            <div className="row gap-2 wrap">
              <span className={`tag status-${record.status}`}>
                {statusLabels[record.status] ?? record.status}
              </span>
              <span className="muted text-sm">版本 v{record.revision}</span>
              <span className="muted text-sm">创建人 {record.created_by}</span>
              <span className="muted text-sm">创建于 {formatTime(record.created_at)}</span>
              <span className="muted text-sm">最后编辑 {record.updated_by}</span>
              <span className="muted text-sm">更新于 {formatTime(record.updated_at)}</span>
            </div>
            {data.waits.length > 0 && (
              <section className="detail-section">
                <h3>
                  <Clock size={15} /> 等待事项
                </h3>
                {data.waits.map((wait) => (
                  <div className="task-card" key={wait.id}>
                    <div className="row gap-2 wrap">
                      <strong>{wait.flow_name}</strong>
                      <span className="tag">{waitKindLabels[wait.kind] ?? wait.kind}</span>
                      <span className={wait.overdue ? "tag status-returned" : "tag"}>
                        {wait.overdue ? "已超期" : "等待中"}
                      </span>
                      {wait.follower && (
                        <span className="muted text-xs">跟进人 {wait.follower}</span>
                      )}
                      {wait.due_at && (
                        <span className="muted text-xs">
                          预计解除 {formatTime(wait.due_at)}
                        </span>
                      )}
                    </div>
                    {wait.description && <p className="muted text-sm">{wait.description}</p>}
                    {wait.can_release && (
                      <Button
                        variant="outline"
                        disabled={releaseWait.isPending}
                        onClick={() => releaseWait.mutate(wait)}
                      >
                        解除等待
                      </Button>
                    )}
                  </div>
                ))}
                <Feedback error={releaseWait.error} />
              </section>
            )}
            {data.tasks.length > 0 && (
              <section className="detail-section">
                <h3>
                  <GitBranch size={15} /> 流程任务
                </h3>
                {data.tasks.map((task) => (
                  <div className="task-card" key={task.id}>
                    <div className="row gap-2 wrap">
                      <strong>{task.flow_name}</strong>
                      <span className="tag">{task.node_name}</span>
                      <span className="tag">{taskModeLabels[task.mode] ?? task.mode}</span>
                      <span className="tag">
                        {taskStatusLabels[task.status] ?? task.status}
                      </span>
                      {task.assignee && (
                        <span className="muted text-xs">办理人 {task.assignee}</span>
                      )}
                      {task.due_at && (
                        <span className="muted text-xs">期限 {formatTime(task.due_at)}</span>
                      )}
                    </div>
                    {task.failure_reason && (
                      <p className="negative text-sm">失败原因：{task.failure_reason}</p>
                    )}
                    <TaskActions projectId={projectId} record={record} task={task} />
                  </div>
                ))}
              </section>
            )}
            {record.body && <p className="record-body">{record.body}</p>}
            <section className="detail-section">
              <h3>字段</h3>
              <dl className="detail-grid">
                {custom.map((field) => (
                  <div key={field.key}>
                    <dt>{field.name}</dt>
                    <dd>
                      {displayValue(
                        field,
                        ((record.data ?? {}) as Record<string, unknown>)[field.key],
                        members,
                      )}
                    </dd>
                  </div>
                ))}
                <div>
                  <dt>父级记录</dt>
                  <dd>{record.parent_title ?? "—"}</dd>
                </div>
                <div>
                  <dt>所属项目</dt>
                  <dd>{projectId}</dd>
                </div>
              </dl>
            </section>
            <section className="detail-section">
              <h3>
                <Link2 size={15} /> 关联记录
              </h3>
              {data.links.length === 0 && <p className="muted text-sm">暂无关联</p>}
              <ul className="link-list">
                {data.links.map((link) => (
                  <li key={link.id}>
                    <span className="tag">{link.direction === "out" ? "关联到" : "被关联"}</span>
                    {link.kind === "depends" && <span className="tag">依赖</span>}
                    {link.to_revision && <span className="tag">v{link.to_revision}</span>}
                    <span>{link.title || link.record_id}</span>
                    {canEdit && (
                      <Button variant="ghost" title="移除关联" onClick={() => removeLink.mutate(link.id)}>
                        <X size={14} />
                      </Button>
                    )}
                  </li>
                ))}
              </ul>
              {canEdit && (
                <div className="row gap-2">
                  <select
                    aria-label="关联类型"
                    value={linkKind}
                    onChange={(e) => setLinkKind(e.target.value)}
                  >
                    <option value="related">相关</option>
                    <option value="depends">依赖</option>
                  </select>
                  <input
                    aria-label="引用版本"
                    type="number"
                    min={1}
                    placeholder="版本"
                    value={linkRevision}
                    onChange={(e) => setLinkRevision(e.target.value)}
                    style={{ width: "5rem" }}
                  />
                  <select value={linkTarget} onChange={(e) => setLinkTarget(e.target.value)}>
                    <option value="">选择记录</option>
                    {options.data
                      ?.filter((item) => item.id !== recordId)
                      .map((item) => (
                        <option key={item.id} value={item.id}>
                          {item.title || "未命名"}
                        </option>
                      ))}
                  </select>
                  <Button
                    variant="outline"
                    disabled={!linkTarget || addLink.isPending}
                    onClick={() => addLink.mutate()}
                  >
                    <Plus size={15} />
                    添加关联
                  </Button>
                </div>
              )}
              <Feedback error={addLink.error ?? removeLink.error} />
            </section>
            <section className="detail-section">
              <h3>
                <Paperclip size={15} /> 附件
              </h3>
              {data.attachments.length === 0 && <p className="muted text-sm">暂无附件</p>}
              <ul className="link-list">
                {data.attachments.map((item) => (
                  <li key={item.id}>
                    <a
                      href={`/api/v1/projects/${projectId}/attachments/${item.id}`}
                      target="_blank"
                      rel="noreferrer"
                    >
                      {item.name}
                    </a>
                    <span className="tag">v{item.version}</span>
                    <span className="muted text-xs">
                      {item.uploaded_by} · {(item.size / 1024).toFixed(1)} KB
                    </span>
                    {canEdit && (
                      <Button
                        variant="ghost"
                        title="删除附件"
                        onClick={() => removeAttachment.mutate(item.id)}
                      >
                        <X size={14} />
                      </Button>
                    )}
                  </li>
                ))}
              </ul>
              {canEdit && (
                <label className="upload-label">
                  <Upload size={15} />
                  上传附件（最大 5MB）
                  <input
                    type="file"
                    className="sr-only"
                    onChange={(e) => {
                      const file = e.target.files?.[0];
                      if (file) upload.mutate(file);
                      e.target.value = "";
                    }}
                  />
                </label>
              )}
              <Feedback error={upload.error ?? removeAttachment.error} />
            </section>
            <section className="detail-section">
              <h3>
                <MessageSquare size={15} /> 评论
              </h3>
              {data.comments.length === 0 && <p className="muted text-sm">暂无评论</p>}
              <ul className="comment-list">
                {data.comments.map((item) => (
                  <li key={item.id}>
                    <div className="row justify-between">
                      <strong>{item.author}</strong>
                      <span className="muted text-xs">{formatTime(item.created_at)}</span>
                    </div>
                    <p>{item.body}</p>
                    <Button
                      variant="link"
                      className="negative text-xs"
                      onClick={() => removeComment.mutate(item.id)}
                    >
                      删除
                    </Button>
                  </li>
                ))}
              </ul>
              <div className="row gap-2 items-start">
                <textarea
                  rows={2}
                  placeholder="写下评论，其他人可在此跟进"
                  value={comment}
                  onChange={(e) => setComment(e.target.value)}
                />
                <Button
                  disabled={!comment.trim() || addComment.isPending}
                  onClick={() => addComment.mutate()}
                >
                  发送
                </Button>
              </div>
              <Feedback error={addComment.error ?? removeComment.error} />
            </section>
            <section className="detail-section">
              <h3>
                <History size={15} /> 流转历史
              </h3>
              <ul className="history-list">
                {data.history.map((item) => (
                  <li key={item.revision}>
                    <button type="button" onClick={() => setRevision(item.revision)}>
                      v{item.revision} · {item.title || "未命名"} · {item.created_by} ·{" "}
                      {formatTime(item.created_at)}
                    </button>
                  </li>
                ))}
              </ul>
              {revision !== null && record && (
                <RevisionSnapshot
                  projectId={projectId}
                  recordId={record.id}
                  revision={revision}
                  view={view}
                  current={data?.record}
                />
              )}
            </section>
          </div>
        )}
      </aside>
    </div>
  );
}

function ColumnsDialog({
  projectId,
  viewKey,
  view,
  onClose,
}: {
  projectId: string;
  viewKey: string;
  view: View;
  onClose: () => void;
}) {
  const client = useQueryClient();
  const [selected, setSelected] = useState<string[]>(
    view.preferences.length ? view.preferences : view.default_columns,
  );
  const save = useMutation({
    mutationFn: async () =>
      api.PUT("/api/v1/projects/{id}/views/{key}/preferences", {
        params: { path: { id: projectId, key: viewKey } },
        body: { columns: selected },
      }),
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["view", projectId, viewKey] });
      onClose();
    },
  });
  return (
    <Modal title="配置显示列" close={onClose} busy={save.isPending} error={save.error} onSave={() => save.mutate()}>
      <p className="muted text-sm">列只能来自当前视图的可选列。个人设置只影响自己。</p>
      <ul className="column-list">
        {view.columns.map((key) => {
          const index = selected.indexOf(key);
          const field = view.fields.find((f) => f.key === key);
          return (
            <li key={key}>
              <label className="inline-check">
                <input
                  type="checkbox"
                  checked={index >= 0}
                  onChange={(e) =>
                    setSelected(
                      e.target.checked
                        ? [...selected, key]
                        : selected.filter((item) => item !== key),
                    )
                  }
                />
                {field?.name ?? key}
              </label>
              {index >= 0 && (
                <div className="row gap-1">
                  <span className="tag">{index + 1}</span>
                  <Button
                    variant="ghost"
                    title="上移"
                    onClick={() => {
                      if (index <= 0) return;
                      const next = [...selected];
                      [next[index - 1], next[index]] = [next[index], next[index - 1]];
                      setSelected(next);
                    }}
                  >
                    ↑
                  </Button>
                  <Button
                    variant="ghost"
                    title="下移"
                    onClick={() => {
                      if (index >= selected.length - 1) return;
                      const next = [...selected];
                      [next[index + 1], next[index]] = [next[index], next[index + 1]];
                      setSelected(next);
                    }}
                  >
                    ↓
                  </Button>
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </Modal>
  );
}

function MembersDialog({
  projectId,
  role,
  archived,
  onClose,
}: {
  projectId: string;
  role: string;
  archived: boolean;
  onClose: () => void;
}) {
  const client = useQueryClient();
  const members = useQuery({
    queryKey: ["project-members", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/members", { params: { path: { id: projectId } } }))
        .data,
  });
  const options = useMemberOptions();
  const [memberId, setMemberId] = useState("");
  const [newRole, setNewRole] = useState("editor");
  const refresh = async () => {
    await client.invalidateQueries({ queryKey: ["project-members", projectId] });
    await client.invalidateQueries({ queryKey: ["project", projectId] });
    await client.invalidateQueries({ queryKey: ["projects"] });
  };
  const add = useMutation({
    mutationFn: async () =>
      api.POST("/api/v1/projects/{id}/members", {
        params: { path: { id: projectId } },
        body: { membership_id: memberId, role: newRole },
      }),
    onSuccess: async () => {
      setMemberId("");
      await refresh();
    },
  });
  const edit = useMutation({
    mutationFn: async (input: { id: string; role: string }) =>
      api.PATCH("/api/v1/projects/{id}/members/{member}", {
        params: { path: { id: projectId, member: input.id } },
        body: { role: input.role },
      }),
    onSuccess: refresh,
  });
  const remove = useMutation({
    mutationFn: async (id: string) =>
      api.DELETE("/api/v1/projects/{id}/members/{member}", {
        params: { path: { id: projectId, member: id } },
      }),
    onSuccess: refresh,
  });
  const archive = useMutation({
    mutationFn: async () =>
      api.PATCH("/api/v1/projects/{id}", {
        params: { path: { id: projectId } },
        body: { archived: !archived },
      }),
    onSuccess: async () => {
      await refresh();
      onClose();
    },
  });
  const owner = role === "owner";
  const existing = new Set(members.data?.map((m) => m.id));
  return (
    <Modal title="项目成员与设置" close={onClose} submit="">
      <Feedback error={members.error} loading={members.isPending} />
      <ul className="member-list">
        {members.data?.map((member) => (
          <li key={member.id}>
            <span>
              <strong>{member.name}</strong>
              <span className="muted text-xs"> {member.username}</span>
            </span>
            {owner ? (
              <div className="row gap-2">
                <select
                  aria-label="项目角色"
                  value={member.role}
                  onChange={(e) => edit.mutate({ id: member.id, role: e.target.value })}
                >
                  {roles.map((item) => (
                    <option key={item} value={item}>
                      {roleLabels[item]}
                    </option>
                  ))}
                </select>
                <Button variant="ghost" title="移除成员" onClick={() => remove.mutate(member.id)}>
                  <X size={15} />
                </Button>
              </div>
            ) : (
              <span className="tag">{roleLabels[member.role]}</span>
            )}
          </li>
        ))}
      </ul>
      {owner && (
        <div className="row gap-2 items-end">
          <label className="flex-1">
            添加成员
            <select value={memberId} onChange={(e) => setMemberId(e.target.value)}>
              <option value="">选择租户成员</option>
              {options.data
                ?.filter((item) => !existing.has(item.id))
                .map((item) => (
                  <option key={item.id} value={item.id}>
                    {item.name} · {item.username}
                  </option>
                ))}
            </select>
          </label>
          <label>
            角色
            <select value={newRole} onChange={(e) => setNewRole(e.target.value)}>
              {roles.map((item) => (
                <option key={item} value={item}>
                  {roleLabels[item]}
                </option>
              ))}
            </select>
          </label>
          <Button disabled={!memberId || add.isPending} onClick={() => add.mutate()}>
            <UserPlus size={15} />
            添加
          </Button>
        </div>
      )}
      <Feedback error={add.error ?? edit.error ?? remove.error ?? archive.error} />
      {owner && (
        <div className="row justify-between mt-3">
          <p className="muted text-sm">归档后项目只读，不能新增或修改记录。</p>
          <Button
            variant="outline"
            onClick={() => {
              if (window.confirm(archived ? "确认取消归档？" : "确认归档项目？"))
                archive.mutate();
            }}
          >
            <Archive size={15} />
            {archived ? "取消归档" : "归档项目"}
          </Button>
        </div>
      )}
    </Modal>
  );
}

function StartFlowDialog({
  projectId,
  flows,
  views,
  onClose,
  onStarted,
}: {
  projectId: string;
  flows: Models["FlowOption"][];
  views: Models["ViewSummary"][];
  onClose: () => void;
  onStarted: (data: Models["InstanceMutation"]) => void;
}) {
  const client = useQueryClient();
  const available = flows.filter((flow) => flow.manual_trigger_keys.length > 0);
  const [flowKey, setFlowKey] = useState(available[0]?.key ?? "");
  const [triggerKey, setTriggerKey] = useState(available[0]?.manual_trigger_keys[0] ?? "");
  const [recordIds, setRecordIds] = useState<string[]>([]);
  const flow = available.find((item) => item.key === flowKey);
  const records = useQuery({
    queryKey: ["record-options", projectId, flow?.input_view],
    queryFn: async () => {
      const res = await api.GET("/api/v1/projects/{id}/views/{key}/records", {
        params: {
          path: { id: projectId, key: flow?.input_view as string },
          query: { limit: 100 },
        },
      });
      return res.data?.items ?? [];
    },
    enabled: Boolean(flow?.input_view),
  });
  const start = useMutation({
    mutationFn: async () =>
      (
        await api.POST("/api/v1/projects/{id}/flows/{key}/instances", {
          params: { path: { id: projectId, key: flowKey } },
          headers: { "Idempotency-Key": crypto.randomUUID() },
          body: { trigger_key: triggerKey || undefined, record_ids: recordIds },
        })
      ).data,
    onSuccess: async (data) => {
      if (data) {
        await client.invalidateQueries({ queryKey: ["records", projectId] });
        await client.invalidateQueries({ queryKey: ["record-detail", projectId] });
        await client.invalidateQueries({ queryKey: ["inbox"] });
        onStarted(data);
      }
      onClose();
    },
  });
  const inputView = views.find((item) => item.key === flow?.input_view);
  return (
    <Modal
      title="发起流程"
      close={onClose}
      busy={start.isPending}
      error={start.error}
      submit="发起"
      onSave={flow ? () => start.mutate() : undefined}
    >
      {!available.length && <p className="muted text-sm">当前模板没有已启用的手动触发流程。</p>}
      {available.length > 0 && (
        <>
          <label>
            选择流程
            <select
              value={flowKey}
              onChange={(event) => {
                const nextKey = event.target.value;
                const next = available.find((item) => item.key === nextKey);
                setFlowKey(nextKey);
                setTriggerKey(next?.manual_trigger_keys[0] ?? "");
                setRecordIds([]);
              }}
            >
              {available.map((item) => (
                <option key={item.key} value={item.key}>
                  {item.name}
                </option>
              ))}
            </select>
          </label>
          {flow?.description ? <p className="muted text-sm">{flow.description}</p> : null}
          {flow && flow.manual_trigger_keys.length > 1 && (
            <label>
              触发规则
              <select value={triggerKey} onChange={(event) => setTriggerKey(event.target.value)}>
                {flow.manual_trigger_keys.map((key) => (
                  <option key={key} value={key}>
                    {key}
                  </option>
                ))}
              </select>
            </label>
          )}
          {flow?.input_view && (
            // biome-ignore lint/a11y/noLabelWithoutControl: the control depends on single/multiple input
            <label>
              输入记录（{inputView?.name ?? flow.input_view}）
              {flow.input_multiple ? (
                <div className="record-pick-list">
                  {records.data?.map((item) => (
                    <label key={item.id} className="inline-check">
                      <input
                        type="checkbox"
                        checked={recordIds.includes(item.id)}
                        onChange={(event) =>
                          setRecordIds(
                            event.target.checked
                              ? [...recordIds, item.id]
                              : recordIds.filter((id) => id !== item.id),
                          )
                        }
                      />
                      {item.title || "未命名"}
                    </label>
                  ))}
                </div>
              ) : (
                <select
                  value={recordIds[0] ?? ""}
                  onChange={(event) => setRecordIds(event.target.value ? [event.target.value] : [])}
                >
                  <option value="">
                    {flow.input_required ? "请选择记录" : "不传入记录"}
                  </option>
                  {records.data?.map((item) => (
                    <option key={item.id} value={item.id}>
                      {item.title || "未命名"}
                    </option>
                  ))}
                </select>
              )}
            </label>
          )}
          <Feedback error={records.error} loading={records.isPending} />
        </>
      )}
    </Modal>
  );
}

function UpgradeDialog({
  projectId,
  onClose,
}: {
  projectId: string;
  onClose: () => void;
}) {
  const client = useQueryClient();
  const preview = useQuery({
    queryKey: ["project-upgrade", projectId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/upgrade", {
          params: { path: { id: projectId } },
        })
      ).data,
  });
  const apply = useMutation({
    mutationFn: async (version: number) => {
      await api.POST("/api/v1/projects/{id}/upgrade", {
        params: { path: { id: projectId } },
        body: { version },
      });
    },
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["project", projectId] });
      await client.invalidateQueries({ queryKey: ["views", projectId] });
      await client.invalidateQueries({ queryKey: ["view", projectId] });
      onClose();
    },
  });
  const data = preview.data;
  const canApply = Boolean(data?.available && data.target_version && data.blockers.length === 0);
  return (
    <Modal
      title="升级项目模板"
      close={onClose}
      busy={apply.isPending}
      error={apply.error ?? preview.error}
      onSave={
        canApply
          ? () => {
              if (data?.target_version) apply.mutate(data.target_version);
            }
          : undefined
      }
      submit="确认升级"
    >
      <Feedback loading={preview.isPending} error={null} />
      {data && (
        <>
          <p>
            当前模板版本 v{data.current_version}
            {data.target_version ? `，可升级到 v${data.target_version}` : "，当前没有可升级版本"}
          </p>
          {data.changes.length > 0 && (
            <>
              <h3>字段与视图变化</h3>
              <ul className="text-sm">
                {data.changes.map((change) => (
                  <li key={change.path}>{change.message}</li>
                ))}
              </ul>
            </>
          )}
          {data.blockers.length > 0 && (
            <div className="notice warn">
              <strong>存在数据冲突，需先处理后再升级：</strong>
              <ul className="text-sm">
                {data.blockers.map((blocker) => (
                  <li key={blocker.path}>{blocker.message}</li>
                ))}
              </ul>
            </div>
          )}
          <p className="muted text-sm">
            升级后新流程使用新模板，在途流程保留原定义，同时继续遵守当前授权。
          </p>
        </>
      )}
    </Modal>
  );
}

function ProjectOverviewExtension({
  projectId,
  viewKey,
}: {
  projectId: string;
  viewKey: string;
}) {
  const overview = useQuery({
    queryKey: ["project-overview", projectId, viewKey],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/extensions/project_overview", {
          params: { path: { id: projectId }, query: { view: viewKey } },
        })
      ).data,
  });
  return (
    <section className="extension-card">
      <div className="row justify-between">
        <h3>项目概览</h3>
        {overview.data && (
          <span className="muted text-xs">{formatTime(overview.data.generated_at)}</span>
        )}
      </div>
      <Feedback error={overview.error} loading={overview.isPending} />
      {overview.data && (
        <>
          <div className="stats-grid">
            <div>
              <span>运行中流程</span>
              <strong>{overview.data.active_instances}</strong>
            </div>
            <div>
              <span>待办任务</span>
              <strong>{overview.data.pending_tasks}</strong>
            </div>
            <div>
              <span>失败任务</span>
              <strong>{overview.data.failed_tasks}</strong>
            </div>
            <div>
              <span>逾期任务</span>
              <strong>{overview.data.overdue_tasks}</strong>
            </div>
            <div>
              <span>等待项</span>
              <strong>{overview.data.waiting_items}</strong>
            </div>
          </div>
          <div className="row gap-2 flex-wrap mt-3">
            {overview.data.views.map((view) => (
              <span className="tag" key={view.key}>
                {view.name} · {view.records}
              </span>
            ))}
          </div>
        </>
      )}
    </section>
  );
}

function IterationBoardExtension({
  projectId,
  viewKey,
}: {
  projectId: string;
  viewKey: string;
}) {
  const client = useQueryClient();
  const board = useQuery({
    queryKey: ["iteration-board", projectId, viewKey],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/extensions/iteration_board", {
          params: { path: { id: projectId }, query: { view: viewKey } },
        })
      ).data,
  });
  const move = useMutation({
    mutationFn: async ({
      card,
      iteration,
    }: {
      card: Models["IterationCard"];
      iteration: string;
    }) => {
      const data =
        typeof card.data === "object" && card.data !== null && !Array.isArray(card.data)
          ? { ...(card.data as Record<string, unknown>), iteration }
          : { iteration };
      await api.PATCH("/api/v1/projects/{id}/records/{record}", {
        params: { path: { id: projectId, record: card.id } },
        body: { expected_revision: card.revision, data },
      });
    },
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["iteration-board", projectId, viewKey] });
      await client.invalidateQueries({ queryKey: ["records", projectId] });
    },
  });
  function drop(iteration: string, cardId: string) {
    if (!cardId || !board.data?.can_update) return;
    const card = board.data.columns
      .flatMap((column) => column.records)
      .find((item) => item.id === cardId);
    if (!card || card.iteration === iteration) return;
    move.mutate({ card, iteration });
  }
  return (
    <section className="extension-card">
      <h3>迭代看板</h3>
      <Feedback error={board.error ?? move.error} loading={board.isPending} />
      {board.data && (
        <>
          {board.data.cycles.length > 0 && (
            <p className="notice warn">
              检测到循环依赖：{board.data.cycles.map((cycle) => cycle.join(" ↔ ")).join("；")}
            </p>
          )}
          <div className="iteration-board">
          {board.data.columns.map((column) => (
            <fieldset
              className="iteration-column"
              key={column.name}
              onDragOver={(event) => event.preventDefault()}
              onDrop={(event) => {
                event.preventDefault();
                drop(column.name, event.dataTransfer.getData("text/plain"));
              }}
            >
              <legend>{column.name}</legend>
              {column.records.map((card) => (
                <article
                  className="iteration-card"
                  key={card.id}
                  draggable={board.data?.can_update}
                  onDragStart={(event) => {
                    event.dataTransfer.setData("text/plain", card.id);
                  }}
                >
                  <span>{card.title || "未命名"}</span>
                  <small className="muted">
                    {statusLabels[card.status] ?? card.status} · v{card.revision}
                  </small>
                </article>
              ))}
            </fieldset>
          ))}
          </div>
        </>
      )}
    </section>
  );
}

function VerificationReleaseExtension({
  projectId,
  viewKey,
}: {
  projectId: string;
  viewKey: string;
}) {
  const report = useQuery({
    queryKey: ["verification-release", projectId, viewKey],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/extensions/verification_release", {
          params: { path: { id: projectId }, query: { view: viewKey } },
        })
      ).data,
  });
  return (
    <section className="extension-card">
      <h3>验证与发布</h3>
      <Feedback error={report.error} loading={report.isPending} />
      {report.data && (
        <>
          <div className="record-table">
            <table>
              <thead>
                <tr>
                  <th>构建</th>
                  <th>用例</th>
                  <th>通过</th>
                  <th>未通过</th>
                  <th>阻塞缺陷</th>
                  <th>发布</th>
                  <th>回退</th>
                  <th>放行</th>
                  <th>阻塞项</th>
                </tr>
              </thead>
              <tbody>
                {report.data.builds.map((build) => (
                  <tr key={build.build}>
                    <td>{build.build}</td>
                    <td>{build.total_tests}</td>
                    <td>{build.passed}</td>
                    <td>{build.failed + build.blocked + build.pending}</td>
                    <td>{build.blocking_defects}</td>
                    <td>{build.approved_release ? "已批准" : build.release_count ? "待批准" : "未申请"}</td>
                    <td>{build.rollback ? "有" : "无"}</td>
                    <td>
                      <span className={`tag ${build.allowed ? "status-approved" : "status-returned"}`}>
                        {build.allowed ? "可放行" : "阻塞"}
                      </span>
                    </td>
                    <td>{build.blockers.length ? build.blockers.join("；") : "无"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {report.data.builds.length === 0 && (
            <p className="muted text-sm">暂无构建验证数据。</p>
          )}
        </>
      )}
    </section>
  );
}

function RequirementChangeExtension({
  projectId,
  viewKey,
}: {
  projectId: string;
  viewKey: string;
}) {
  const report = useQuery({
    queryKey: ["requirement-change", projectId, viewKey],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/extensions/requirement_change", {
          params: { path: { id: projectId }, query: { view: viewKey } },
        })
      ).data,
  });
  return (
    <section className="extension-card">
      <h3>需求与变更</h3>
      <Feedback error={report.error} loading={report.isPending} />
      {report.data && (
        <div className="record-table">
          <table>
            <thead>
              <tr>
                <th>记录</th>
                <th>修订</th>
                <th>变更字段</th>
                <th>工期</th>
                <th>费用</th>
                <th>双方确认</th>
                <th>影响项</th>
              </tr>
            </thead>
            <tbody>
              {report.data.items.map((item) => (
                <tr key={item.id}>
                  <td>{item.title || "未命名"}</td>
                  <td>
                    {item.previous_revision
                      ? `v${item.previous_revision} → v${item.revision}`
                      : `v${item.revision}`}
                  </td>
                  <td>{item.changed_fields.length ? item.changed_fields.join("、") : "—"}</td>
                  <td>{item.effort_days == null ? "—" : String(item.effort_days)}</td>
                  <td>{item.cost == null ? "—" : String(item.cost)}</td>
                  <td>
                    {item.confirmed ? "已确认" : "未确认"}
                    {item.confirmation ? ` · ${item.confirmation}` : ""}
                  </td>
                  <td>{item.links.length ? item.links.map((link) => link.title).join("、") : "无"}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {report.data.items.length === 0 && (
            <p className="muted text-sm">暂无可对比的需求或变更记录。</p>
          )}
        </div>
      )}
    </section>
  );
}

function BatchAcceptanceExtension({
  projectId,
  viewKey,
}: {
  projectId: string;
  viewKey: string;
}) {
  const report = useQuery({
    queryKey: ["batch-acceptance", projectId, viewKey],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/extensions/batch_acceptance", {
          params: { path: { id: projectId }, query: { view: viewKey } },
        })
      ).data,
  });
  return (
    <section className="extension-card">
      <h3>批次与验收</h3>
      <Feedback error={report.error} loading={report.isPending} />
      {report.data?.batches.map((batch) => (
        <div key={batch.batch} className="batch-block">
          <h4>
            {batch.batch} · 已签 {batch.signed}/{batch.total}
          </h4>
          <div className="record-table">
            <table>
              <thead>
                <tr>
                  <th>验收单</th>
                  <th>状态</th>
                  <th>验收项</th>
                  <th>遗留项</th>
                  <th>复验日期</th>
                  <th>关联发布</th>
                  <th>影响项</th>
                </tr>
              </thead>
              <tbody>
                {batch.items.map((item) => (
                  <tr key={item.id}>
                    <td>
                      {item.title || "未命名"} · v{item.revision}
                    </td>
                    <td>{item.signed ? "已签收" : "未签收"}</td>
                    <td>{item.items || "—"}</td>
                    <td>{item.leftovers || "—"}</td>
                    <td>
                      {item.recheck_date || "—"}
                      {item.recheck_overdue && <span className="tag status-returned">已超期</span>}
                    </td>
                    <td>{item.release_title || "—"}</td>
                    <td>
                      {item.links.length
                        ? item.links.map((link) => link.title).join("、")
                        : "无"}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      ))}
      {report.data?.batches.length === 0 && (
        <p className="muted text-sm">暂无验收单。</p>
      )}
    </section>
  );
}

function ContractPerformanceExtension({
  projectId,
  viewKey,
}: {
  projectId: string;
  viewKey: string;
}) {
  const report = useQuery({
    queryKey: ["contract-performance", projectId, viewKey],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/extensions/contract_performance", {
          params: { path: { id: projectId }, query: { view: viewKey } },
        })
      ).data,
  });
  return (
    <section className="extension-card">
      <h3>合同履约</h3>
      <Feedback error={report.error} loading={report.isPending} />
      {report.data && (
        <>
          <div className="stats-grid">
            <div>
              <span>合同总额</span>
              <strong>{report.data.total_amount}</strong>
            </div>
            <div>
              <span>应收</span>
              <strong>{report.data.total_receivable}</strong>
            </div>
            <div>
              <span>实收</span>
              <strong>{report.data.total_received}</strong>
            </div>
            <div>
              <span>未收</span>
              <strong>{report.data.total_outstanding}</strong>
            </div>
          </div>
          <div className="record-table">
            <table>
              <thead>
                <tr>
                  <th>合同</th>
                  <th>阶段</th>
                  <th>应收</th>
                  <th>实收</th>
                  <th>未收</th>
                  <th>到期日</th>
                  <th>责任人</th>
                  <th>未履行项</th>
                  <th>凭证</th>
                </tr>
              </thead>
              <tbody>
                {report.data.items.map((item) => (
                  <tr key={item.id}>
                    <td>{item.title || "未命名"}</td>
                    <td>{item.stage || "—"}</td>
                    <td>{item.receivable == null ? "—" : String(item.receivable)}</td>
                    <td>{item.received == null ? "—" : String(item.received)}</td>
                    <td>{item.outstanding == null ? "—" : String(item.outstanding)}</td>
                    <td>{item.due_date || "—"}</td>
                    <td>{item.owner ?? "—"}</td>
                    <td>{item.obligations || "—"}</td>
                    <td>{item.voucher || "—"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            {report.data.items.length === 0 && (
              <p className="muted text-sm">暂无合同记录。</p>
            )}
          </div>
        </>
      )}
    </section>
  );
}

const extensionComponents: Record<
  string,
  ComponentType<{ projectId: string; viewKey: string }>
> = {
  project_overview: ProjectOverviewExtension,
  iteration_board: IterationBoardExtension,
  verification_release: VerificationReleaseExtension,
  requirement_change: RequirementChangeExtension,
  batch_acceptance: BatchAcceptanceExtension,
  contract_performance: ContractPerformanceExtension,
};

function ViewExtension({
  extension,
  projectId,
  viewKey,
}: {
  extension: string;
  projectId: string;
  viewKey: string;
}) {
  const Component = extensionComponents[extension];
  if (!Component) {
    return <p className="notice warn">缺少可选展示组件：{extension}</p>;
  }
  return <Component projectId={projectId} viewKey={viewKey} />;
}

export function ProjectWorkspace({
  projectId,
  viewKey,
}: {
  projectId: string;
  viewKey?: string;
}) {
  const navigate = useNavigate();
  const project = useQuery({
    queryKey: ["project", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}", { params: { path: { id: projectId } } })).data,
  });
  const views = useQuery({
    queryKey: ["views", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/views", { params: { path: { id: projectId } } })).data,
  });
  const flows = useQuery({
    queryKey: ["project-flows", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/flows", { params: { path: { id: projectId } } })).data,
  });
  const view = useQuery({
    queryKey: ["view", projectId, viewKey],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/views/{key}", {
          params: { path: { id: projectId, key: viewKey as string } },
        })
      ).data,
    enabled: Boolean(viewKey),
  });
  const members = useMemberOptions();
  const names = useMemo(() => memberMap(members.data), [members.data]);
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState("updated");
  const [q, setQ] = useState("");
  const [display, setDisplay] = useState("list");
  const [columnsOpen, setColumnsOpen] = useState(false);
  const [membersOpen, setMembersOpen] = useState(false);
  const [flowOpen, setFlowOpen] = useState(false);
  const [upgradeOpen, setUpgradeOpen] = useState(false);
  const [started, setStarted] = useState<Models["InstanceMutation"] | null>(null);
  const [editing, setEditing] = useState<{ record?: Row } | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const list = useInfiniteQuery({
    ...recordsQuery(projectId, viewKey ?? "", q, sort),
    enabled: Boolean(viewKey && view.data),
  });
  useEffect(() => {
    if (!views.data) return;
    if (!views.data.length) return;
    if (!viewKey || !views.data.some((item) => item.key === viewKey)) {
      navigate(`/projects/${projectId}/views/${views.data[0].key}`, { replace: true });
    }
  }, [views.data, viewKey, navigate, projectId]);
  useEffect(() => {
    if (view.data) setDisplay(view.data.display);
  }, [view.data]);
  const rows = list.data?.pages.flatMap((page) => page.items) ?? [];
  const canCreate = view.data?.allowed_actions.includes("create") ?? false;
  const client = useQueryClient();
  const renderView = viewKey && view.data;
  return (
    <>
      <div className="page-head project-head">
        <div className="row gap-3">
          <Button variant="outline" asChild>
            <Link to="/projects">
              <ArrowLeft size={16} />
              项目空间
            </Link>
          </Button>
          <div>
            <h1>
              {project.data?.name ?? "项目"}
              {project.data?.archived && <span className="tag">已归档</span>}
            </h1>
            <p className="muted text-sm">
              {project.data?.template_name} · 模板版本 v{project.data?.template_version} ·{" "}
              {roleLabels[project.data?.role ?? ""] ?? project.data?.role}
            </p>
          </div>
        </div>
        <div className="row gap-2">
          <Button variant="outline" onClick={() => client.invalidateQueries()}>
            <RefreshCw size={15} />
            刷新
          </Button>
          {flows.data?.some((flow) => flow.manual_trigger_keys.length > 0) && (
            <Button variant="outline" onClick={() => setFlowOpen(true)}>
              <Play size={15} />
              发起流程
            </Button>
          )}
          <Button variant="outline" onClick={() => setMembersOpen(true)}>
            <UsersRound size={15} />
            成员与设置
          </Button>
          {project.data?.role === "owner" && (
            <Button variant="outline" onClick={() => setUpgradeOpen(true)}>
              <Upload size={15} />
              升级模板
            </Button>
          )}
        </div>
      </div>
      <Feedback error={project.error ?? views.error} />
      {started && (
        <p className="notice ok">
          流程已发起，当前节点：{started.current_node}。
          <Link to="/inbox">前往收件箱处理</Link>
        </p>
      )}
      {views.isPending && <Feedback error={null} loading />}
      {views.data?.length === 0 && (
        <div className="empty">
          <ListTree size={26} />
          <h2>暂无可见视图</h2>
          <p className="muted">当前角色没有任何视图的查看权限，请联系项目所有者。</p>
        </div>
      )}
      {renderView && (
        <div className="project-layout">
          <aside className="project-nav">
            <p className="muted text-xs uppercase mb-2">视图</p>
            <ul>
              {views.data?.map((item) => (
                <li key={item.key}>
                  <Link
                    to={`/projects/${projectId}/views/${item.key}`}
                    className={item.key === viewKey ? "active" : ""}
                  >
                    {item.name}
                  </Link>
                </li>
              ))}
            </ul>
          </aside>
          <section className="project-content">
            <div className="view-title">
              <div>
                <h2>{view.data?.name}</h2>
                {view.data?.description && <p className="muted text-sm">{view.data.description}</p>}
              </div>
              <div className="row gap-2">
                <div className="segmented">
                  {displayModes.map((mode) => (
                    <button
                      key={mode.value}
                      type="button"
                      className={display === mode.value ? "active" : ""}
                      onClick={() => setDisplay(mode.value)}
                      title={mode.label}
                    >
                      {mode.value === "list" && <List size={15} />}
                      {mode.value === "grid" && <LayoutGrid size={15} />}
                      {mode.value === "tree" && <ListTree size={15} />}
                      {mode.label}
                    </button>
                  ))}
                </div>
                <Button variant="outline" onClick={() => setColumnsOpen(true)}>
                  <Columns3 size={15} />
                  显示列
                </Button>
                {canCreate && (
                  <Button
                    onClick={() => {
                      setEditing({});
                    }}
                  >
                    <Plus size={15} />
                    新增记录
                  </Button>
                )}
              </div>
            </div>
            {view.data?.extensions?.map((extension) => (
              <ViewExtension
                key={extension}
                extension={extension}
                projectId={projectId}
                viewKey={viewKey ?? ""}
              />
            ))}
            <div className="toolbar">
              <form
                className="inputIcon"
                onSubmit={(e) => {
                  e.preventDefault();
                  setQ(search.trim());
                }}
              >
                <Search size={15} />
                <input
                  type="search"
                  aria-label="搜索记录"
                  placeholder="搜索标题或正文，回车查询"
                  value={search}
                  onChange={(e) => {
                    setSearch(e.target.value);
                    if (!e.target.value) setQ("");
                  }}
                />
              </form>
              <select aria-label="排序" value={sort} onChange={(e) => setSort(e.target.value)}>
                <option value="updated">最近更新</option>
                <option value="created">最近创建</option>
                <option value="title">按标题</option>
              </select>
              {list.data && (
                <span className="muted text-sm">
                  共 {list.data.pages[0]?.total ?? 0} 条
                </span>
              )}
            </div>
            <Feedback error={list.error} loading={list.isPending} />
            {rows.length === 0 && !list.isPending && (
              <div className="empty">
                <h2>暂无记录</h2>
                <p className="muted">
                  {q ? "没有匹配的记录，试试其他关键词。" : "点击“新增记录”开始第一条数据。"}
                </p>
              </div>
            )}
            {rows.length > 0 && (
              <RecordsTable
                rows={rows}
                view={view.data as View}
                members={names}
                display={display}
                onOpen={setSelected}
              />
            )}
            {list.hasNextPage && (
              <div className="center mt-4">
                <Button
                  variant="outline"
                  disabled={list.isFetchingNextPage}
                  onClick={() => list.fetchNextPage()}
                >
                  {list.isFetchingNextPage ? "加载中…" : "加载更多"}
                </Button>
              </div>
            )}
          </section>
        </div>
      )}
      {columnsOpen && view.data && viewKey && (
        <ColumnsDialog
          projectId={projectId}
          viewKey={viewKey}
          view={view.data}
          onClose={() => setColumnsOpen(false)}
        />
      )}
      {membersOpen && project.data && (
        <MembersDialog
          projectId={projectId}
          role={project.data.role}
          archived={project.data.archived}
          onClose={() => setMembersOpen(false)}
        />
      )}
      {flowOpen && flows.data && (
        <StartFlowDialog
          projectId={projectId}
          flows={flows.data}
          views={views.data ?? []}
          onClose={() => setFlowOpen(false)}
          onStarted={(data) => setStarted(data)}
        />
      )}
      {upgradeOpen && <UpgradeDialog projectId={projectId} onClose={() => setUpgradeOpen(false)} />}
      {editing && view.data && viewKey && (
        <RecordForm
          projectId={projectId}
          viewKey={viewKey}
          view={view.data}
          record={editing.record}
          onClose={() => setEditing(null)}
        />
      )}
      {selected && view.data && (
        <RecordSheet
          projectId={projectId}
          view={view.data}
          recordId={selected}
          members={names}
          onClose={() => setSelected(null)}
          onEdit={(record) => setEditing({ record })}
        />
      )}
      {project.data?.archived && (
        <p className="notice mt-4">
          <Archive size={15} /> 项目已归档，当前仅可浏览。
        </p>
      )}
      {!renderView && !views.isPending && views.data && views.data.length > 0 && (
        <p className="muted">正在打开视图…</p>
      )}
    </>
  );
}
