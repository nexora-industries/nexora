import {
  useInfiniteQuery,
  useMutation,
  useQueries,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import {
  Archive,
  Bot,
  Check,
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
  Plus,
  RefreshCw,
  Search,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { type ReactNode, useCallback, useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { Feedback, Modal } from "../components/common";
import { useConfirm } from "../components/dialog-provider";
import {
  HtmlFieldEditor,
  HtmlFieldViewer,
  HtmlPreviewNewTabButton,
  InlineHtmlField,
} from "../components/html-preview";
import { MarkdownEditor } from "../components/markdown-editor";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import {
  actionLabels,
  displayModes,
  displayValue,
  formatTime,
  statusLabels,
  taskModeLabels,
  taskStatusLabels,
  waitKindLabels,
} from "../lib/fields";
import { markdownToPlainText } from "../lib/markdown";
import { RecordCostSection } from "./cost";
import { RecordPlanSection } from "./record-plan";
import { TaskDelegationActions } from "./task-delegation";

type View = Models["ViewDetail"];
type Row = Models["RecordSummary"];
const codeKindLabels: Record<string, string> = {
  branch: "分支",
  commit: "提交",
  pull_request: "合并请求",
  issue: "议题",
  build: "流水线运行",
  deployment: "部署",
};

type Def = Models["RecordDetail"];

function isHtmlReference(value: unknown) {
  return Boolean(
    value &&
      typeof value === "object" &&
      (value as { kind?: unknown }).kind === "html_file" &&
      typeof (value as { version_id?: unknown }).version_id === "string",
  );
}

async function fetchRecordHtml(
  projectId: string,
  recordId: string,
  fieldKey: string,
  revision?: number,
) {
  const response = await api.GET("/api/v1/projects/{id}/records/{record}/html/{fieldKey}", {
    params: {
      path: { id: projectId, record: recordId, fieldKey },
      query: { revision },
    },
  });
  if (!response.data) throw new Error("加载 HTML 内容失败");
  return response.data.content;
}

function useMemberOptions() {
  return useQuery({
    queryKey: ["member-options"],
    queryFn: async () => (await api.GET("/api/v1/member-options")).data,
  });
}

function memberMap(options: Models["MemberOption"][] | undefined) {
  return new Map((options ?? []).map((m) => [m.id, m.name]));
}

async function fileToBase64(file: File) {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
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
  projectId,
  rows,
  view,
  members,
  display,
  onOpen,
  tasksByRecord,
  onStartFlow,
}: {
  projectId: string;
  rows: Row[];
  view: View;
  members: Map<string, string>;
  display: string;
  onOpen: (id: string) => void;
  tasksByRecord: Map<string, Models["TaskView"][] | undefined>;
  onStartFlow?: (recordId: string) => void;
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
          {display === "tree"
            ? `${"— ".repeat(depth(record))}${record.title || "未命名"}`
            : record.title || "未命名"}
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
    if (key === "body") {
      const summary = record.body ? markdownToPlainText(record.body) : "";
      return summary ? <span className="truncate">{summary}</span> : "—";
    }
    if (key === "parent") return record.parent_title ?? "—";
    if (
      key === "project" ||
      key === "tenant" ||
      key === "current_flow" ||
      key === "current_node" ||
      key === "assignee"
    )
      return "—";
    const field = fields.get(key);
    if (!field) return "—";
    const data = (record.data ?? {}) as Record<string, unknown>;
    if (field.type === "html") {
      const value = data[field.key];
      const present = isHtmlReference(value) || (typeof value === "string" && value.trim());
      if (!present) return "—";
      if (display === "grid") return "预览";
      return (
        <button type="button" className="link-button" onClick={() => onOpen(record.id)}>
          预览
        </button>
      );
    }
    return displayValue(field, data[field.key], members);
  }
  if (display === "grid")
    return (
      <div className="record-grid">
        {rows.map((record) => (
          <button
            type="button"
            key={record.id}
            className="record-card"
            onClick={() => onOpen(record.id)}
          >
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
            <th className="record-actions-column">操作</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((record) => (
            <tr key={record.id}>
              {columns.map((key) => (
                <td key={key}>{cell(key, record)}</td>
              ))}
              <td className="record-actions-cell">
                <RecordRowActions
                  projectId={projectId}
                  record={record}
                  tasks={tasksByRecord.get(record.id)}
                  onStartFlow={onStartFlow ? () => onStartFlow(record.id) : undefined}
                />
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function RecordRowActions({
  projectId,
  record,
  tasks,
  onStartFlow,
}: {
  projectId: string;
  record: Row;
  tasks: Models["TaskView"][] | undefined;
  onStartFlow?: () => void;
}) {
  if (!tasks) return <span className="muted text-xs">加载中…</span>;
  if (!tasks.length) {
    if (onStartFlow)
      return (
        <Button variant="outline" className="record-row-start" onClick={onStartFlow}>
          发起流程
        </Button>
      );
    return (
      <span className="muted" title="该记录当前没有进行中的流程任务">
        —
      </span>
    );
  }
  return (
    <div className="record-row-actions">
      {tasks.map((task) => (
        <div className="record-row-task" key={task.id}>
          <span className="tag record-row-node">{task.node_name}</span>
          <TaskActions projectId={projectId} record={record} task={task} />
        </div>
      ))}
    </div>
  );
}

function RecordForm({
  projectId,
  viewKey,
  view,
  record,
  variant = "modal",
  canEdit = true,
  actionsHost,
  sections,
  onClose,
}: {
  projectId: string;
  viewKey: string;
  view: View;
  record?: Row;
  variant?: "modal" | "sheet";
  canEdit?: boolean;
  actionsHost?: HTMLElement | null;
  sections?: ReactNode;
  onClose?: () => void;
}) {
  const client = useQueryClient();
  const navigate = useNavigate();
  const members = useMemberOptions();
  const names = memberMap(members.data);
  const fields = view.fields;
  const custom = fields.filter((f) => !f.system);
  const formKeys = view.form?.length ? view.form : custom.map((field) => field.key);
  const formFields = custom
    .filter((field) => formKeys.includes(field.key))
    .sort((left, right) => formKeys.indexOf(left.key) - formKeys.indexOf(right.key));
  const formId = variant === "sheet" ? "record-sheet-form" : undefined;
  const formFieldsForSide =
    variant === "sheet" ? formFields.filter((field) => field.type !== "html") : formFields;
  const readOnlyFields = custom.filter(
    (field) => !formKeys.includes(field.key) && field.type !== "html",
  );
  const htmlFields = custom.filter((field) => field.type === "html");
  const recordData = (record?.data ?? {}) as Record<string, unknown>;
  const [htmlDrafts, setHtmlDrafts] = useState<Record<string, string>>({});
  const htmlContent = useQueries({
    queries: htmlFields.map((field) => ({
      queryKey: [
        "record-html",
        projectId,
        record?.id,
        field.key,
        record?.revision,
        isHtmlReference(recordData[field.key])
          ? (recordData[field.key] as { version_id: string }).version_id
          : "legacy",
      ],
      queryFn: () => fetchRecordHtml(projectId, record?.id as string, field.key),
      enabled: Boolean(record),
    })),
  });
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new saved revision starts a new draft baseline
  useEffect(() => {
    setHtmlDrafts({});
  }, [record?.id, record?.revision]);
  const savedHtmlSource = (key: string) => {
    const index = htmlFields.findIndex((field) => field.key === key);
    const loaded = index >= 0 ? htmlContent[index]?.data : undefined;
    if (loaded !== undefined) return loaded;
    const saved = recordData[key];
    return typeof saved === "string" ? saved : "";
  };
  const htmlSource = (key: string): string =>
    htmlDrafts[key] ??
    (record
      ? savedHtmlSource(key)
      : typeof data[key] === "string"
        ? (data[key] as string)
        : "");
  const [title, setTitle] = useState(record?.title ?? "");
  const [body, setBody] = useState(record?.body ?? "");
  const [parentId, setParentId] = useState(record?.parent_id ?? "");
  const [data, setData] = useState<Record<string, unknown>>(() => ({ ...recordData }));
  const [htmlFieldModes, setHtmlFieldModes] = useState<Record<string, "preview" | "source">>({});
  const savedData = recordData;
  const refViews = Array.from(
    new Set(custom.filter((f) => f.type === "record" && f.ref_view).map((f) => f.ref_view as string)),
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
  const refOptions = (key: string) => refQueries[refViews.indexOf(key)]?.data?.items ?? [];
  const parentOptions = useQuery({
    queryKey: ["record-options", projectId, viewKey],
    queryFn: async () => {
      const res = await api.GET("/api/v1/projects/{id}/views/{key}/records", {
        params: { path: { id: projectId, key: viewKey }, query: { limit: 100 } },
      });
      return res.data?.items ?? [];
    },
  });
  const recordId = record?.id;
  const uploadBodyImage = useCallback(
    async (file: File) => {
      if (!recordId) throw new Error("请先保存记录后再插入图片");
      const params = { path: { id: projectId, record: recordId } } as const;
      const before = await api.GET("/api/v1/projects/{id}/records/{record}/detail", { params });
      const known = new Set((before.data?.attachments ?? []).map((item) => item.id));
      const name = file.name || `图片-${Date.now()}.png`;
      await api.POST("/api/v1/projects/{id}/records/{record}/attachments", {
        params,
        body: {
          name,
          content_type: file.type || "image/png",
          data: await fileToBase64(file),
        },
      });
      const after = await api.GET("/api/v1/projects/{id}/records/{record}/detail", { params });
      const added = after.data?.attachments.find(
        (item) => item.name === name && !known.has(item.id),
      );
      if (!added) throw new Error("图片已上传，但未找到对应附件，请刷新后重试");
      await client.invalidateQueries({ queryKey: ["record-detail", projectId] });
      return `/api/v1/projects/${projectId}/attachments/${added.id}`;
    },
    [client, projectId, recordId],
  );
  const save = useMutation({
    mutationFn: async () => {
      const payload = {
        title,
        body,
        parent_id: parentId || null,
        data: Object.fromEntries(
          formFields.flatMap((f) => {
            if (f.type === "html") {
              const draft = htmlDrafts[f.key];
              if (record && draft === undefined) return [];
              const value = draft ?? data[f.key];
              return [[f.key, value === undefined || value === "" ? null : value] as const];
            }
            const value = data[f.key];
            if (value === undefined || value === "") return [[f.key, null] as const];
            return [[f.key, value] as const];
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
      if (variant !== "sheet") onClose?.();
    },
  });
  function hasUnsavedChanges() {
    if (!record) return true;
    if (
      title !== record.title ||
      body !== record.body ||
      (parentId || null) !== record.parent_id
    )
      return true;
    return formFields.some((field) => {
      if (field.type === "html") {
        const draft = htmlDrafts[field.key];
        return draft !== undefined && draft !== savedHtmlSource(field.key);
      }
      const normalize = (value: unknown) => (value === undefined || value === "" ? null : value);
      return JSON.stringify(normalize(data[field.key])) !== JSON.stringify(normalize(savedData[field.key]));
    });
  }
  const agentEdit = useMutation({
    mutationFn: async (fieldKey: string) => {
      if (!record) throw new Error("请先保存记录，再使用智能体编辑");
      if (hasUnsavedChanges()) await save.mutateAsync();
      const response = await api.POST(
        "/api/v1/projects/{id}/records/{record}/html/{fieldKey}/agent-session",
        { params: { path: { id: projectId, record: record.id, fieldKey } } },
      );
      if (!response.data) throw new Error("创建智能体编辑会话失败");
      return response.data;
    },
    onSuccess: (session) => {
      navigate(`/agent-workspaces/${session.workspace_id}/sessions/${session.session_id}`);
    },
  });
  function setValue(key: string, value: unknown) {
    setData((current) => ({ ...current, [key]: value }));
  }
  function setHtmlSource(key: string, value: string) {
    setHtmlDrafts((current) => ({ ...current, [key]: value }));
  }
  function renderInput(field: Models["FieldDef"]) {
    const value = data[field.key];
    switch (field.type) {
      case "number":
        return (
          <input
            type="number"
            form={formId}
            disabled={!canEdit}
            value={value === undefined || value === null ? "" : String(value)}
            onChange={(e) =>
              setValue(field.key, e.target.value === "" ? undefined : Number(e.target.value))
            }
          />
        );
      case "date":
        return (
          <input
            type="date"
            form={formId}
            disabled={!canEdit}
            value={typeof value === "string" ? value.slice(0, 10) : ""}
            onChange={(e) => setValue(field.key, e.target.value || undefined)}
          />
        );
      case "boolean":
        return (
          <input
            type="checkbox"
            form={formId}
            disabled={!canEdit}
            checked={Boolean(value)}
            onChange={(e) => setValue(field.key, e.target.checked)}
          />
        );
      case "select":
        return (
          <select
            form={formId}
            disabled={!canEdit}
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
                  form={formId}
                  disabled={!canEdit}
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
            form={formId}
            disabled={!canEdit}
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
            form={formId}
            disabled={!canEdit}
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
      case "html":
        return (
          <textarea
            className="html-source-input"
            form={formId}
            rows={10}
            disabled={!canEdit}
            spellCheck={false}
            value={htmlSource(field.key)}
            onChange={(e) => setHtmlSource(field.key, e.target.value)}
          />
        );
      default:
        return (
          <input
            form={formId}
            disabled={!canEdit}
            value={typeof value === "string" ? value : ""}
            onChange={(e) => setValue(field.key, e.target.value || undefined)}
          />
        );
    }
  }
  const titleBody = (
    <>
      <label>
        <span className="form-label">标题</span>
        <input
          required
          disabled={!canEdit}
          value={title}
          maxLength={200}
          onChange={(e) => setTitle(e.target.value)}
        />
      </label>
      <div className="markdown-field">
        <span className="form-label">正文</span>
        <MarkdownEditor
          ariaLabel="正文"
          value={body}
          onChange={setBody}
          disabled={!canEdit}
          onUploadImage={record ? uploadBodyImage : undefined}
          placeholder="输入正文，支持标题、列表、图片等；可直接粘贴图片"
        />
      </div>
    </>
  );
  const fieldsSection = (
    <>
      <div className="form-grid two">
        {formFieldsForSide.map((field) => {
          if (field.type === "html") {
            return (
              <HtmlFieldEditor
                key={field.key}
                field={field}
                value={htmlSource(field.key)}
                savedValue={savedHtmlSource(field.key)}
                versionLabel={record ? `记录版本 v${record.revision}` : "新建记录"}
                disabled={!canEdit}
                onChange={(value) => setHtmlSource(field.key, value)}
              />
            );
          }
          return (
            // biome-ignore lint/a11y/noLabelWithoutControl: the control is rendered by field type
            <label key={field.key} className={field.type === "multiselect" ? "span-2" : ""}>
              <span className="form-label">
                {field.name}
                {field.required && <span className="negative"> *</span>}
              </span>
              {renderInput(field)}
            </label>
          );
        })}
        <label>
          <span className="form-label">父级记录</span>
          <select
            form={formId}
            disabled={!canEdit}
            value={parentId}
            onChange={(e) => setParentId(e.target.value)}
          >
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
    </>
  );
  if (variant === "sheet") {
    const saveButton = canEdit ? (
      <Button
        type="submit"
        form={formId}
        className="sheet-save-button"
        title="保存记录"
        disabled={save.isPending || agentEdit.isPending}
      >
        <Check size={16} strokeWidth={2.6} aria-hidden />
        {save.isPending ? "保存中…" : "保存"}
      </Button>
    ) : null;
    return (
      <>
        <div className="record-form-layout">
          <div className="record-form-main">
            <form
              id={formId}
              className="record-form"
              onSubmit={(e) => {
                e.preventDefault();
                save.mutate();
              }}
            >
              {titleBody}
              {htmlFields.map((field, fieldIndex) => {
                const source = htmlSource(field.key);
                const savedSource = savedHtmlSource(field.key);
                const dirty = htmlDrafts[field.key] !== undefined && source !== savedSource;
                const inForm = formKeys.includes(field.key);
                const contentQuery = htmlContent[fieldIndex];
                const mode = htmlFieldModes[field.key] ?? "preview";
                const previewTitle = record?.title ? `${field.name} - ${record.title}` : field.name;
                const agentButton = canEdit && record && inForm ? (
                  <Button
                    type="button"
                    variant="outline"
                    disabled={agentEdit.isPending || save.isPending || contentQuery?.isPending}
                    onClick={() => agentEdit.mutate(field.key)}
                  >
                    <Bot size={14} aria-hidden />
                    {agentEdit.isPending && agentEdit.variables === field.key
                      ? "正在打开…"
                      : "使用智能体编辑"}
                  </Button>
                ) : null;
                const toggleMode = () =>
                  setHtmlFieldModes((current) => ({
                    ...current,
                    [field.key]: mode === "preview" ? "source" : "preview",
                  }));
                return (
                  <div key={field.key} className="sheet-html-field">
                    {mode === "preview" ? (
                      <InlineHtmlField
                        field={field}
                        source={source}
                        versionLabel={`记录版本 v${record?.revision ?? 1}`}
                        draft={dirty}
                        actions={
                          <>
                            {agentButton}
                            <Button type="button" variant="outline" onClick={toggleMode}>
                              切换 HTML
                            </Button>
                            <HtmlPreviewNewTabButton
                              source={source}
                              title={previewTitle}
                              interactive={field.html_preview === "interactive"}
                            />
                          </>
                        }
                      />
                    ) : (
                      <HtmlFieldEditor
                        field={field}
                        value={source}
                        savedValue={savedSource}
                        versionLabel={`记录版本 v${record?.revision ?? 1}`}
                        disabled={!canEdit || !inForm || contentQuery?.isPending}
                        onChange={(next) => setHtmlSource(field.key, next)}
                        actions={
                          <>
                            {agentButton}
                            <Button type="button" variant="outline" onClick={toggleMode}>
                              查看预览
                            </Button>
                            <HtmlPreviewNewTabButton
                              source={source}
                              title={previewTitle}
                              interactive={field.html_preview === "interactive"}
                            />
                          </>
                        }
                      />
                    )}
                    <Feedback
                      error={contentQuery?.error ?? null}
                      loading={Boolean(record && contentQuery?.isPending)}
                    />
                  </div>
                );
              })}
            </form>
            {sections && (
              <div className="record-form-sections">{sections}</div>
            )}
          </div>
          <aside className="record-form-side">
            <h3>其他属性字段</h3>
            {fieldsSection}
            {readOnlyFields.length > 0 && (
              <>
                <h3>只读字段</h3>
                <dl className="sheet-field-list">
                  {readOnlyFields.map((field) => (
                    <div key={field.key}>
                      <dt>{field.name}</dt>
                      <dd>{displayValue(field, savedData[field.key], names)}</dd>
                    </div>
                  ))}
                </dl>
              </>
            )}
            {!canEdit && <p className="muted text-sm">当前角色只能查看此记录。</p>}
            <Feedback error={save.error ?? agentEdit.error} />
            {!actionsHost && saveButton && (
              <div className="row gap-2 justify-end">{saveButton}</div>
            )}
          </aside>
        </div>
        {actionsHost && saveButton ? createPortal(saveButton, actionsHost) : null}
      </>
    );
  }
  return (
    <Modal
      title="新增记录"
      close={onClose ?? (() => {})}
      busy={save.isPending}
      error={save.error}
      onSave={() => save.mutate()}
    >
      {titleBody}
      {fieldsSection}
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
  const htmlFields = view.fields.filter((field) => field.type === "html" && !field.system);
  const historicalHtml = useQueries({
    queries: htmlFields.map((field) => ({
      queryKey: ["record-html", projectId, recordId, field.key, revision],
      queryFn: () => fetchRecordHtml(projectId, recordId, field.key, revision),
      enabled: Boolean(query.data),
    })),
  });
  const currentHtml = useQueries({
    queries: htmlFields.map((field) => ({
      queryKey: ["record-html", projectId, recordId, field.key, current?.revision],
      queryFn: () => fetchRecordHtml(projectId, recordId, field.key),
      enabled: Boolean(current),
    })),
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
          <pre>
            {JSON.stringify(
              Object.fromEntries(
                Object.entries((query.data.data ?? {}) as Record<string, unknown>).filter(
                  ([key]) => !htmlFields.some((field) => field.key === key),
                ),
              ),
              null,
              2,
            )}
          </pre>
          {htmlFields.map((field, index) => {
            const content = historicalHtml[index];
            const value = content?.data ?? "";
            return (
              <div key={field.key} className="revision-html-field">
                <strong>{field.name}</strong>
                <Feedback error={content?.error ?? null} loading={content?.isPending} />
                {value.trim() && (
                  <HtmlFieldViewer
                    field={field}
                    value={value}
                    versionLabel={`历史版本 v${revision}`}
                  />
                )}
              </div>
            );
          })}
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
                    {(query.data.body || "—").slice(0, 100)} → {(current.body || "—").slice(0, 100)}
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
                        JSON.stringify(before[key] ?? null) !== JSON.stringify(after[key] ?? null),
                    )
                    .map((key) => {
                      const field = view.fields.find((item) => item.key === key);
                      if (field?.type === "html") {
                        const index = htmlFields.findIndex((item) => item.key === key);
                        const oldText = historicalHtml[index]?.data ?? "";
                        const newText = currentHtml[index]?.data ?? "";
                        return (
                          <li key={key}>
                            <strong>{field.name}：</strong>
                            <Feedback
                              error={historicalHtml[index]?.error ?? currentHtml[index]?.error ?? null}
                              loading={Boolean(
                                historicalHtml[index]?.isPending || currentHtml[index]?.isPending,
                              )}
                            />
                            <div className="revision-source-compare">
                              <pre>{oldText}</pre>
                              <pre>{newText}</pre>
                            </div>
                          </li>
                        );
                      }
                      return (
                        <li key={key}>
                          <strong>{field?.name ?? key}：</strong>
                          {JSON.stringify(before[key] ?? null)} → {JSON.stringify(after[key] ?? null)}
                        </li>
                      );
                    });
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
  const confirm = useConfirm();
  const [returning, setReturning] = useState(false);
  const [target, setTarget] = useState(task.return_targets[0]?.key ?? "");
  const [reason, setReason] = useState("");
  const [transferring, setTransferring] = useState(false);
  const [transferTarget, setTransferTarget] = useState("");
  const members = useMemberOptions();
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
  if (!task.allowed_actions.length && !task.can_delegate && !task.latest_delegation) return null;
  return (
    <div className="task-actions">
      <TaskDelegationActions projectId={projectId} record={record} task={task} />
      <div className="row gap-2 wrap">
        {task.allowed_actions
          .filter((action) => action !== "return" && action !== "transfer")
          .map((action) => (
            <Button
              key={action}
              variant={action === "claim" ? "default" : "outline"}
              disabled={act.isPending}
              onClick={async () => {
                if (action === "terminate") {
                  const confirmed = await confirm({
                    title: "确认终止该流程？",
                    confirmText: "终止流程",
                    destructive: true,
                  });
                  if (!confirmed) return;
                }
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
            <select value={transferTarget} onChange={(event) => setTransferTarget(event.target.value)}>
              <option value="">选择项目成员</option>
              {members.data?.map((member) => (
                <option key={member.id} value={member.id}>
                  {member.name} · {member.username}
                </option>
              ))}
            </select>
          </label>
          <Button disabled={!transferTarget || act.isPending} onClick={() => act.mutate("transfer")}>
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
  onClose,
}: {
  projectId: string;
  view: View;
  recordId: string;
  onClose: () => void;
}) {
  const client = useQueryClient();
  const confirm = useConfirm();
  const detail = useQuery({
    queryKey: ["record-detail", projectId, recordId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/records/{record}/detail", {
          params: { path: { id: projectId, record: recordId } },
        })
      ).data,
  });
  const [actionsHost, setActionsHost] = useState<HTMLDivElement | null>(null);
  const actionsRef = useCallback((node: HTMLDivElement | null) => setActionsHost(node), []);
  const [comment, setComment] = useState("");
  const [linkTarget, setLinkTarget] = useState("");
  const [linkKind, setLinkKind] = useState("related");
  const [linkRevision, setLinkRevision] = useState("");
  const [revision, setRevision] = useState<number | null>(null);
  const [codeRepositoryId, setCodeRepositoryId] = useState("");
  const [codeKind, setCodeKind] = useState("branch");
  const [codeReference, setCodeReference] = useState("");
  const [codeTitle, setCodeTitle] = useState("");
  const options = useQuery({
    queryKey: ["record-options", projectId, view.key],
    queryFn: async () => {
      const res = await api.GET("/api/v1/projects/{id}/views/{key}/records", {
        params: { path: { id: projectId, key: view.key }, query: { limit: 100 } },
      });
      return res.data?.items ?? [];
    },
  });
  const codeRepositories = useQuery({
    queryKey: ["project-code-repositories", projectId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/repositories", {
          params: { path: { id: projectId } },
        })
      ).data ?? [],
  });
  const codeLinks = useQuery({
    queryKey: ["record-code-links", projectId, recordId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/records/{record_id}/code-links", {
          params: { path: { id: projectId, record_id: recordId } },
        })
      ).data ?? [],
  });
  const codeEvidence = useQuery({
    queryKey: ["record-code-evidence", projectId, recordId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/records/{record_id}/code-evidence", {
          params: { path: { id: projectId, record_id: recordId } },
        })
      ).data,
  });
  const invalidate = async () => {
    await client.invalidateQueries({ queryKey: ["record-detail", projectId] });
    await client.invalidateQueries({ queryKey: ["record-code-links", projectId, recordId] });
    await client.invalidateQueries({ queryKey: ["record-code-evidence", projectId, recordId] });
    await client.invalidateQueries({ queryKey: ["records", projectId] });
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
  const addCodeLink = useMutation({
    mutationFn: async () =>
      api.POST("/api/v1/projects/{id}/records/{record_id}/code-links", {
        params: { path: { id: projectId, record_id: recordId } },
        body: {
          repository_id: codeRepositoryId,
          kind: codeKind,
          reference: codeReference.trim(),
          title: codeTitle.trim() || undefined,
        },
      }),
    onSuccess: async () => {
      setCodeReference("");
      setCodeTitle("");
      await client.invalidateQueries({ queryKey: ["record-code-links", projectId, recordId] });
      await client.invalidateQueries({ queryKey: ["record-code-evidence", projectId, recordId] });
    },
  });
  const removeCodeLink = useMutation({
    mutationFn: async (linkId: string) =>
      api.DELETE("/api/v1/projects/{id}/records/{record_id}/code-links/{link_id}", {
        params: { path: { id: projectId, record_id: recordId, link_id: linkId } },
      }),
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["record-code-links", projectId, recordId] });
      await client.invalidateQueries({ queryKey: ["record-code-evidence", projectId, recordId] });
    },
  });
  const removeComment = useMutation({
    mutationFn: async (commentId: string) =>
      api.DELETE("/api/v1/projects/{id}/records/{record}/comments/{comment}", {
        params: { path: { id: projectId, record: recordId, comment: commentId } },
      }),
    onSuccess: invalidate,
  });
  const upload = useMutation({
    mutationFn: async (file: File) =>
      api.POST("/api/v1/projects/{id}/records/{record}/attachments", {
        params: { path: { id: projectId, record: recordId } },
        body: {
          name: file.name,
          content_type: file.type || "application/octet-stream",
          data: await fileToBase64(file),
        },
      }),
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
      api.POST("/api/v1/projects/{id}/instances/{instance}/waits/{wait}/release", {
        params: {
          path: {
            id: projectId,
            instance: wait.instance_id,
            wait: wait.id,
          },
        },
      }),
    onSuccess: invalidate,
  });

  const data = detail.data as Def | undefined;
  const record = data?.record;
  const canEdit = record?.allowed_actions.includes("update") ?? false;
  const canDelete = record?.allowed_actions.includes("delete") ?? false;
  const metadata = record && (
    <div
      className="sheet-meta"
      title={`创建人 ${record.created_by} · 创建于 ${formatTime(record.created_at)} · 最后编辑 ${record.updated_by} · 更新于 ${formatTime(record.updated_at)}`}
    >
      <span className={`tag status-${record.status}`}>
        {statusLabels[record.status] ?? record.status}
      </span>
      <span className="muted text-xs">版本 v{record.revision}</span>
      <span className="muted text-xs">
        最后编辑 {record.updated_by} · {formatTime(record.updated_at)}
      </span>
    </div>
  );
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
          <div className="row gap-2 sheet-head-actions">
            <div className="row gap-2" ref={actionsRef} />
            {canDelete && record && (
              <Button
                variant="outline"
                className="negative sheet-delete-button"
                title="删除记录"
                onClick={async () => {
                  const confirmed = await confirm({
                    title: "确认删除该记录？",
                    description: "历史版本与审计仍保留。",
                    confirmText: "删除记录",
                    destructive: true,
                  });
                  if (confirmed) remove.mutate();
                }}
              >
                <Trash2 size={15} aria-hidden />
                删除
              </Button>
            )}
          </div>
        </header>
        <Feedback error={detail.error ?? remove.error} />
        {record && data && (
          <div className="sheet-body">
            {metadata}
            <RecordForm
              key={record.id}
              projectId={projectId}
              viewKey={view.key}
              view={view}
              record={record}
              variant="sheet"
              canEdit={canEdit}
              actionsHost={actionsHost}
              sections={
                <>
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
                            <Button
                              variant="ghost"
                              title="移除关联"
                              onClick={() => removeLink.mutate(link.id)}
                            >
                              <X size={14} />
                            </Button>
                          )}
                        </li>
                      ))}
                    </ul>
                    {canEdit && (
                      <div className="row gap-2 link-add-row">
                        <select
                          aria-label="关联类型"
                          className="link-kind-select"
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
                      <GitBranch size={15} /> 代码关联
                    </h3>
                    {codeEvidence.data && (
                      <p className="muted text-sm">
                        托管证据：{codeEvidence.data.ready ? "已满足" : "待补齐"}
                        {codeEvidence.data.required_repositories > 0
                          ? `（必需仓库 ${codeEvidence.data.required_repositories} 个）`
                          : "（无必需仓库）"}
                        {codeEvidence.data.repositories
                          .filter((repo) => repo.require_hosted_evidence && !repo.ready)
                          .map((repo) => ` ${repo.repository_full_name}：${repo.missing.join("、")}`)
                          .join("")}
                      </p>
                    )}
                    {codeLinks.data?.length === 0 && (
                      <p className="muted text-sm">暂无代码关联</p>
                    )}
                    <ul className="link-list">
                      {codeLinks.data?.map((link) => (
                        <li key={link.id}>
                          <span className="tag">{codeKindLabels[link.kind] ?? link.kind}</span>
                          <span className="mono">{link.reference}</span>
                          {link.title && <span>{link.title}</span>}
                          <span className="muted text-xs">{link.repository_full_name}</span>
                          {canEdit && (
                            <Button
                              variant="ghost"
                              title="移除代码关联"
                              onClick={() => removeCodeLink.mutate(link.id)}
                            >
                              <X size={14} />
                            </Button>
                          )}
                        </li>
                      ))}
                    </ul>
                    {canEdit && (
                      <div className="row gap-2 link-add-row wrap">
                        <select
                          aria-label="关联仓库"
                          value={codeRepositoryId}
                          onChange={(event) => setCodeRepositoryId(event.target.value)}
                        >
                          <option value="">选择仓库</option>
                          {codeRepositories.data
                            ?.filter((item) => item.status === "active")
                            .map((item) => (
                              <option key={item.repository_id} value={item.repository_id}>
                                {item.repository_full_name}
                              </option>
                            ))}
                        </select>
                        <select
                          aria-label="代码对象类型"
                          value={codeKind}
                          onChange={(event) => setCodeKind(event.target.value)}
                        >
                          {Object.entries(codeKindLabels).map(([value, label]) => (
                            <option key={value} value={value}>
                              {label}
                            </option>
                          ))}
                        </select>
                        <input
                          aria-label="代码对象引用"
                          placeholder="分支、提交、编号或 UUID"
                          value={codeReference}
                          onChange={(event) => setCodeReference(event.target.value)}
                        />
                        <input
                          aria-label="代码对象名称"
                          placeholder="标题（可选）"
                          value={codeTitle}
                          onChange={(event) => setCodeTitle(event.target.value)}
                        />
                        <Button
                          variant="outline"
                          disabled={!codeRepositoryId || !codeReference.trim() || addCodeLink.isPending}
                          onClick={() => addCodeLink.mutate()}
                        >
                          <Plus size={15} />
                          添加代码关联
                        </Button>
                      </div>
                    )}
                    <Feedback error={addCodeLink.error ?? removeCodeLink.error} />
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
                          {wait.description && (
                            <p className="muted text-sm">{wait.description}</p>
                          )}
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
                            <strong>
                              {task.flow_name}
                              {task.range_key !== "full" ? ` · ${task.range_name}` : ""}
                            </strong>
                            <span className="tag">{task.node_name}</span>
                            <span className="tag">{taskModeLabels[task.mode] ?? task.mode}</span>
                            <span className="tag">
                              {taskStatusLabels[task.status] ?? task.status}
                            </span>
                            {task.assignee && (
                              <span className="muted text-xs">办理人 {task.assignee}</span>
                            )}
                            {task.due_at && (
                              <span className="muted text-xs">
                                期限 {formatTime(task.due_at)}
                              </span>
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
                  <RecordPlanSection
                    key={record.id}
                    projectId={projectId}
                    recordId={record.id}
                    viewKey={view.key}
                    recordTitle={record.title}
                    recordRevision={record.revision}
                    canEdit={canEdit}
                  />
                  <RecordCostSection projectId={projectId} recordId={record.id} />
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
                </>
              }
            />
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
    <Modal
      title="配置显示列"
      close={onClose}
      busy={save.isPending}
      error={save.error}
      onSave={() => save.mutate()}
    >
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
                      e.target.checked ? [...selected, key] : selected.filter((item) => item !== key),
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

function StartFlowDialog({
  projectId,
  flows,
  views,
  initialRecordId,
  initialViewKey,
  onClose,
  onStarted,
}: {
  projectId: string;
  flows: Models["FlowOption"][];
  views: Models["ViewSummary"][];
  initialRecordId?: string;
  initialViewKey?: string;
  onClose: () => void;
  onStarted: (data: Models["InstanceMutation"]) => void;
}) {
  const client = useQueryClient();
  const available = flows.filter((flow) => flow.manual_trigger_keys.length > 0);
  const presetFlow =
    initialRecordId && initialViewKey
      ? available.find((flow) => flow.input_view === initialViewKey)
      : undefined;
  const firstFlow = presetFlow ?? available[0];
  const [flowKey, setFlowKey] = useState(firstFlow?.key ?? "");
  const [triggerKey, setTriggerKey] = useState(firstFlow?.manual_trigger_keys[0] ?? "");
  const [recordIds, setRecordIds] = useState<string[]>(
    presetFlow && initialRecordId ? [initialRecordId] : [],
  );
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
          body: {
            trigger_key: triggerKey || undefined,
            range_key: flow?.range_key,
            record_ids: recordIds,
          },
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
                  {item.is_full ? `${item.name}（全程）` : `${item.name}（局部）`}
                </option>
              ))}
            </select>
          </label>
          {flow?.description ? <p className="muted text-sm">{flow.description}</p> : null}
          {flow && (
            <p className="muted text-sm">
              入口：{flow.start_node_name}
              {flow.exits.length > 0 &&
                ` · 完成：${flow.exits
                  .map((exit) => `${exit.node}${exit.action === "*" ? "" : `/${exit.action}`}`)
                  .join("、")}`}
            </p>
          )}
          {flow?.result ? (
            <p className="muted text-sm">
              写回结果：<code>{JSON.stringify(flow.result)}</code>
            </p>
          ) : null}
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
                  <option value="">{flow.input_required ? "请选择记录" : "不传入记录"}</option>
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

export function ProjectWorkspace({ projectId, viewKey }: { projectId: string; viewKey?: string }) {
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const sourceInstance = searchParams.get("instance");
  const recordParam = searchParams.get("record");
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
  const linkedRecord = useQuery({
    queryKey: ["record-detail", projectId, recordParam],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/records/{record}/detail", {
          params: { path: { id: projectId, record: recordParam as string } },
        })
      ).data,
    enabled: Boolean(recordParam),
  });
  const linkedRecordView = linkedRecord.data?.record.view_key;
  const members = useMemberOptions();
  const names = useMemo(() => memberMap(members.data), [members.data]);
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState("updated");
  const [q, setQ] = useState("");
  const [display, setDisplay] = useState("list");
  const layoutName = searchParams.get("layout");
  const layout = view.data?.layouts?.find((item) => item.name === layoutName);
  const configured = (form: "create_form" | "edit_form") => {
    const base = view.data as View;
    if (!layout) return base;
    const fields = layout[form];
    return {
      ...base,
      preferences: layout.columns?.length ? layout.columns : base.preferences,
      form: fields?.length ? fields : base.form,
    };
  };
  const [columnsOpen, setColumnsOpen] = useState(false);
  const [flowOpen, setFlowOpen] = useState(false);
  const [flowPresetRecord, setFlowPresetRecord] = useState<string | null>(null);
  const [started, setStarted] = useState<Models["InstanceMutation"] | null>(null);
  const [creating, setCreating] = useState(false);
  const [selected, setSelected] = useState<string | null>(() => searchParams.get("record"));
  const list = useInfiniteQuery({
    ...recordsQuery(projectId, viewKey ?? "", q, sort),
    enabled: Boolean(viewKey && view.data),
  });
  useEffect(() => {
    if (!views.data) return;
    if (!views.data.length) return;
    if (!viewKey || !views.data.some((item) => item.key === viewKey)) {
      const params = new URLSearchParams();
      if (sourceInstance) params.set("instance", sourceInstance);
      if (recordParam) params.set("record", recordParam);
      const query = params.toString();
      navigate(`/projects/${projectId}/views/${views.data[0].key}${query ? `?${query}` : ""}`, {
        replace: true,
      });
    }
  }, [views.data, viewKey, navigate, projectId, sourceInstance, recordParam]);
  // Keep the open sheet in sync with `?record=<uuid>` so record links open the
  // right sheet directly and the URL can be shared while it is open.
  useEffect(() => {
    setSelected(recordParam);
  }, [recordParam]);
  // A record link may point at a view different from the one in the URL; open
  // the record in its own view so the sheet uses the right fields and actions.
  useEffect(() => {
    if (!recordParam || !viewKey || !views.data || !linkedRecordView) return;
    if (linkedRecordView === viewKey) return;
    if (!views.data.some((item) => item.key === linkedRecordView)) return;
    const params = new URLSearchParams();
    if (sourceInstance) params.set("instance", sourceInstance);
    params.set("record", recordParam);
    navigate(`/projects/${projectId}/views/${linkedRecordView}?${params.toString()}`, {
      replace: true,
    });
  }, [recordParam, viewKey, views.data, linkedRecordView, sourceInstance, navigate, projectId]);
  useEffect(() => {
    if (view.data) setDisplay(layout?.display ?? view.data.display);
  }, [view.data, layout]);
  const rows = list.data?.pages.flatMap((page) => page.items) ?? [];
  const rowDetails = useQueries({
    queries: rows.map((record) => ({
      queryKey: ["record-detail", projectId, record.id],
      queryFn: async () =>
        (
          await api.GET("/api/v1/projects/{id}/records/{record}/detail", {
            params: { path: { id: projectId, record: record.id } },
          })
        ).data,
    })),
  });
  const tasksByRecord = new Map(
    rows.map((record, index) => [record.id, rowDetails[index]?.data?.tasks] as const),
  );
  const canStartFlowFromRows = Boolean(
    flows.data?.some(
      (flow) => flow.manual_trigger_keys.length > 0 && flow.input_view === viewKey,
    ),
  );
  const canCreate = view.data?.allowed_actions.includes("create") ?? false;
  const client = useQueryClient();
  const renderView = viewKey && view.data;
  return (
    <>
      <Feedback error={project.error ?? views.error} />
      {started && (
        <p className="notice ok">
          流程已发起，当前节点：{started.current_node}。<Link to="/inbox">前往收件箱处理</Link>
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
        <section className="project-content">
          <div className="view-title">
            <div>
              <h2>{view.data?.name}</h2>
              {view.data?.description && <p className="muted text-sm">{view.data.description}</p>}
            </div>
            <div className="row gap-2">
              <Button variant="outline" onClick={() => client.invalidateQueries()}>
                <RefreshCw size={15} />
                刷新
              </Button>
              {Boolean(view.data?.layouts?.length) && (
                <select
                  aria-label="切换业务视图"
                  value={layout?.name ?? ""}
                  onChange={(event) => {
                    const next = new URLSearchParams(searchParams);
                    if (event.target.value) next.set("layout", event.target.value);
                    else next.delete("layout");
                    setSearchParams(next);
                  }}
                >
                  <option value="">默认视图</option>
                  {view.data?.layouts?.map((item) => (
                    <option key={item.name} value={item.name}>
                      {item.name}
                    </option>
                  ))}
                </select>
              )}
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
              <Button
                variant="outline"
                disabled={Boolean(layout?.columns?.length)}
                title={layout?.columns?.length ? "列由模板布局指定" : undefined}
                onClick={() => setColumnsOpen(true)}
              >
                <Columns3 size={15} />
                显示列
              </Button>
              {canCreate && (
                <Button
                  onClick={() => {
                    setCreating(true);
                  }}
                >
                  <Plus size={15} />
                  新增记录
                </Button>
              )}
            </div>
          </div>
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
            {list.data && <span className="muted text-sm">共 {list.data.pages[0]?.total ?? 0} 条</span>}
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
              projectId={projectId}
              rows={rows}
              view={configured("edit_form")}
              members={names}
              display={display}
              onOpen={(recordId) => {
                setSelected(recordId);
                setSearchParams(
                  (previous) => {
                    const next = new URLSearchParams(previous);
                    next.set("record", recordId);
                    return next;
                  },
                  { replace: true },
                );
              }}
              tasksByRecord={tasksByRecord}
              onStartFlow={
                canStartFlowFromRows
                  ? (recordId) => {
                      setFlowPresetRecord(recordId);
                      setFlowOpen(true);
                    }
                  : undefined
              }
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
      )}
      {columnsOpen && view.data && viewKey && (
        <ColumnsDialog
          projectId={projectId}
          viewKey={viewKey}
          view={view.data}
          onClose={() => setColumnsOpen(false)}
        />
      )}
      {flowOpen && flows.data && (
        <StartFlowDialog
          projectId={projectId}
          flows={flows.data}
          views={views.data ?? []}
          initialRecordId={flowPresetRecord ?? undefined}
          initialViewKey={viewKey}
          onClose={() => {
            setFlowOpen(false);
            setFlowPresetRecord(null);
          }}
          onStarted={(data) => setStarted(data)}
        />
      )}
      {creating && view.data && viewKey && (
        <RecordForm
          projectId={projectId}
          viewKey={viewKey}
          view={configured("create_form")}
          onClose={() => setCreating(false)}
        />
      )}
      {selected && view.data && (
        <RecordSheet
          projectId={projectId}
          view={configured("edit_form")}
          recordId={selected}
          onClose={() => {
            setSelected(null);
            setSearchParams(
              (previous) => {
                const next = new URLSearchParams(previous);
                next.delete("record");
                return next;
              },
              { replace: true },
            );
          }}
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
      {sourceInstance && (
        <SourceTaskSheet
          projectId={projectId}
          instanceId={sourceInstance}
          onClose={() => {
            const next = new URLSearchParams(searchParams);
            next.delete("instance");
            setSearchParams(next, { replace: true });
          }}
        />
      )}
    </>
  );
}

function SourceTaskSheet({
  projectId,
  instanceId,
  onClose,
}: {
  projectId: string;
  instanceId: string;
  onClose: () => void;
}) {
  const detail = useQuery({
    queryKey: ["workspace-source-task", projectId, instanceId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/instances/{instance}", {
          params: { path: { id: projectId, instance: instanceId } },
        })
      ).data,
  });
  const data = detail.data;
  return (
    <Modal title="来源任务" close={onClose}>
      <Feedback error={detail.error ?? null} loading={detail.isPending} />
      {data && (
        <>
          <dl className="info-grid">
            <div>
              <dt>流程</dt>
              <dd>
                {data.flow_name} · {data.range_name}
              </dd>
            </div>
            <div>
              <dt>状态</dt>
              <dd>{data.status}</dd>
            </div>
            <div>
              <dt>当前节点</dt>
              <dd>{data.current_node_name ?? data.current_node ?? "—"}</dd>
            </div>
            <div>
              <dt>发起人</dt>
              <dd>{data.started_by}</dd>
            </div>
            <div>
              <dt>创建时间</dt>
              <dd>{formatTime(data.created_at)}</dd>
            </div>
            <div>
              <dt>更新时间</dt>
              <dd>{formatTime(data.updated_at)}</dd>
            </div>
          </dl>
          <h3>节点任务</h3>
          {data.tasks.length === 0 ? (
            <p className="muted text-sm">暂无任务记录。</p>
          ) : (
            <ul className="history-list">
              {data.tasks.map((task) => (
                <li key={task.id}>
                  <strong>{task.node_name}</strong> · {task.status}
                  {task.assignee ? ` · ${task.assignee}` : ""}
                  {task.failure_reason ? ` · ${task.failure_reason}` : ""}
                </li>
              ))}
            </ul>
          )}
          <h3>关联记录</h3>
          {data.records.length === 0 ? (
            <p className="muted text-sm">暂无关联记录。</p>
          ) : (
            <ul className="history-list">
              {data.records.map((record) => (
                <li key={`${record.kind}-${record.record_id}`}>
                  {record.title || "未命名记录"} · v{record.revision} · {record.status}
                </li>
              ))}
            </ul>
          )}
        </>
      )}
    </Modal>
  );
}
