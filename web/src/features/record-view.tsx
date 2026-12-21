import { useInfiniteQuery, useQueries } from "@tanstack/react-query";
import {
  CalendarClock,
  ChevronDown,
  ChevronRight,
  CircleCheck,
  CircleUserRound,
  CornerDownRight,
  FilePenLine,
  FileText,
  GitBranch,
  Layers3,
  Send,
  Undo2,
} from "lucide-react";
import { type ReactNode, useState } from "react";
import { Link } from "react-router-dom";
import { api, type Models } from "../lib/api";
import { displayValue, formatTime, statusLabels } from "../lib/fields";
import { markdownToPlainText } from "../lib/markdown";
import { recordsQuery, referenceQuery } from "./record-queries";
import "./record-view.css";

type Row = Models["RecordSummary"];
type Task = Models["TaskView"];

const filters = [
  { key: "", label: "全部记录", icon: Layers3 },
  { key: "draft", label: statusLabels.draft, icon: FilePenLine },
  { key: "submitted", label: statusLabels.submitted, icon: Send },
  { key: "returned", label: statusLabels.returned, icon: Undo2 },
  { key: "approved", label: statusLabels.approved, icon: CircleCheck },
];

export function RecordOverview({
  projectId,
  view,
  query,
  sort,
  status,
  onStatus,
  children,
}: {
  projectId: string;
  view: Models["ViewDetail"];
  query: string;
  sort: string;
  status: string;
  children: ReactNode;
  onStatus: (status: string) => void;
}) {
  // Share the unfiltered list with the table. Partially loaded lists need server totals.
  const all = useInfiniteQuery(recordsQuery(projectId, view.key, query, sort));
  const total = all.data?.pages[0].total;
  const items = all.data?.pages.flatMap((page) => page.items) ?? [];
  const partial = total !== undefined && items.length < total;
  const totals = useQueries({
    queries: partial
      ? filters.slice(1).map(({ key }) => ({
          queryKey: ["records", projectId, view.key, "status-count", query, key],
          queryFn: async () =>
            (
              await api.GET("/api/v1/projects/{id}/views/{key}/records", {
                params: {
                  path: { id: projectId, key: view.key },
                  query: { status: key, q: query || undefined, limit: 1 },
                },
              })
            ).data?.total,
        }))
      : [],
  });
  function count(key: string, index: number) {
    if (!key || total === undefined) return total;
    if (partial) return totals[index - 1]?.data;
    return items.filter((row) => row.status === key).length;
  }
  return (
    <div className="rv-overview">
      <div className="rv-banner">
        <div className="rv-heading">
          <h2>{view.name}</h2>
          {children}
        </div>
        {view.description && <p>{view.description}</p>}
      </div>
      <fieldset className="rv-filters" aria-label="按记录状态筛选">
        {filters.map(({ key, label, icon: Icon }, index) => (
          <button
            type="button"
            key={key}
            aria-pressed={key === status}
            data-state={key}
            onClick={() => onStatus(key)}
          >
            <span className="rv-filter-icon">
              <Icon size={17} />
            </span>
            <span>{label}</span>
            <strong>{count(key, index) ?? "—"}</strong>
          </button>
        ))}
      </fieldset>
    </div>
  );
}

type TableProps = {
  projectId: string;
  projectName?: string;
  tenant: string;
  rows: Row[];
  view: Models["ViewDetail"];
  visibleViews: Models["ViewSummary"][];
  display: string;
  members: Map<string, string>;
  tasksByRecord: Map<string, Task[] | undefined>;
  onOpen: (id: string) => void;
  onStartFlow?: (id: string) => void;
  renderTask: (row: Row, task: Task) => ReactNode;
};

function treeRows(rows: Row[]) {
  const children = new Map<string, Row[]>();
  const ids = new Set(rows.map((row) => row.id));
  const result: { row: Row; depth: number }[] = [];
  for (const row of rows) {
    const parent = row.parent_id && ids.has(row.parent_id) ? row.parent_id : "";
    const group = children.get(parent) ?? [];
    group.push(row);
    children.set(parent, group);
  }
  function visit(row: Row, depth: number) {
    if (!ids.delete(row.id)) return;
    result.push({ row, depth });
    for (const child of children.get(row.id) ?? []) visit(child, depth + 1);
  }
  for (const root of children.get("") ?? []) visit(root, 0);
  for (const row of rows) if (ids.has(row.id)) visit(row, 0);
  return result;
}

type Column = Models["FieldDef"];

export function RecordsTable(props: TableProps) {
  const { projectId, view, display, rows, visibleViews } = props;
  const fields = new Map(view.fields.map((field) => [field.key, field]));
  const keys = view.preferences.length ? view.preferences : view.default_columns;
  const columns = keys.flatMap((key) => fields.get(key) ?? []);
  const refViews = [
    ...new Set(
      columns.flatMap(({ type, ref_view }) =>
        type === "record" && ref_view && visibleViews.some((item) => item.key === ref_view)
          ? [ref_view]
          : [],
      ),
    ),
  ];
  const references = useQueries({
    queries: refViews.map((key) => referenceQuery(projectId, key)),
  });
  const titles = new Map(
    refViews.map((key, index) => [
      key,
      new Map(references[index].data?.items.map((ref) => [ref.id, ref.title])),
    ]),
  );
  const entries = display === "tree" ? treeRows(rows) : rows.map((row) => ({ row, depth: 0 }));
  return (
    <div className={`rv-results ${display === "grid" ? "record-grid" : "record-table"}`}>
      <table aria-label={view.name}>
        <thead>
          <tr>
            {columns.map((field) => (
              <th key={field.key} scope="col" data-field={field.key} data-type={field.type}>
                {field.name}
              </th>
            ))}
            <th scope="col" className="rv-actions-head">
              操作
            </th>
          </tr>
        </thead>
        {entries.map(({ row, depth }) => (
          <RecordRow
            key={row.id}
            row={row}
            depth={depth}
            table={props}
            columns={columns}
            titles={titles}
          />
        ))}
      </table>
    </div>
  );
}

function RecordRow({
  row,
  depth,
  table,
  columns,
  titles,
}: {
  row: Row;
  depth: number;
  table: TableProps;
  columns: Column[];
  titles: Map<string, Map<string, string>>;
}) {
  const { projectId, tasksByRecord, onStartFlow, onOpen, renderTask, members } = table;
  const [expanded, setExpanded] = useState(false);
  const tasks = tasksByRecord.get(row.id);
  const data = (row.data ?? {}) as Record<string, unknown>;
  const title = row.title || "未命名";
  const active = Boolean(tasks?.length);
  const actionable = tasks?.some(
    (task) => task.allowed_actions.length || task.can_delegate || task.latest_delegation,
  );
  function cell(field: Column) {
    const { key, type, ref_view } = field;
    const value = data[key];
    if (key === "title")
      return (
        <div className="rv-name" style={{ paddingInlineStart: Math.min(depth, 5) * 14 }}>
          {depth > 0 && <CornerDownRight size={15} />}
          <div>
            <button type="button" title={title} onClick={() => onOpen(row.id)}>
              {title}
            </button>
            <div className="rv-meta">
              {active && !columns.some((f) => f.key === "current_node") && (
                <span>
                  <GitBranch size={13} />
                  {tasks?.map((task) => task.node_name).join("、")}
                </span>
              )}
              {!columns.some((f) => f.key === "updated_at") && (
                <span title={formatTime(row.updated_at)}>
                  {row.updated_by} · {formatTime(row.updated_at).slice(5)} 更新
                </span>
              )}
            </div>
          </div>
        </div>
      );
    if (key === "status")
      return (
        <span className="rv-state" data-state={row.status}>
          {statusLabels[row.status] ?? row.status}
        </span>
      );
    if (key === "assignee") {
      const names = [...new Set(tasks?.map((task) => task.assignee).filter(Boolean))];
      if (!active) return "—";
      return (
        <span className="rv-person">
          <CircleUserRound size={16} />
          {names.join("、") || "未分配"}
        </span>
      );
    }
    if (key === "current_node" || key === "current_flow") {
      return (
        tasks?.map((task) => (key === "current_node" ? task.node_name : task.flow_name)).join("、") ||
        "—"
      );
    }
    if (key === "parent") return row.parent_title || "—";
    if (key === "project") return table.projectName ?? "—";
    if (key === "tenant") return table.tenant;
    if (key === "created_by" || key === "updated_by") return row[key];
    if (key === "created_at" || key === "updated_at") return formatTime(row[key]);
    if (key === "version") return row.revision;
    if (key === "body") {
      const summary = row.body ? markdownToPlainText(row.body) : "";
      return summary ? <span className="rv-summary">{summary}</span> : "—";
    }
    if (type === "html") {
      if (!value || (typeof value === "string" && !value.trim())) return "—";
      return (
        <button type="button" className="link-button" onClick={() => onOpen(row.id)}>
          预览
        </button>
      );
    }
    if (type === "date" && typeof value === "string" && /^\d{4}-\d{2}-\d{2}$/.test(value)) return value;
    if (type === "record" && ref_view && typeof value === "string" && value && titles.has(ref_view)) {
      const label = titles.get(ref_view)?.get(value) || value.slice(0, 8);
      return (
        <Link
          className="rv-reference"
          title={label}
          to={`/projects/${projectId}/views/${encodeURIComponent(ref_view)}?record=${encodeURIComponent(value)}`}
        >
          <FileText size={15} />
          <span>{label}</span>
        </Link>
      );
    }
    return displayValue(field, value, members);
  }
  return (
    <tbody className={expanded && active ? "is-expanded" : undefined}>
      <tr className="rv-row">
        {columns.map((field) => (
          <td key={field.key} data-field={field.key} data-type={field.type} data-label={field.name}>
            {cell(field)}
          </td>
        ))}
        <td className="rv-actions-cell">
          <div className="rv-actions">
            {active ? (
              <button
                type="button"
                className="rv-process"
                aria-expanded={expanded}
                onClick={() => setExpanded(!expanded)}
              >
                {actionable ? "办理" : "流程"} <ChevronDown size={14} />
              </button>
            ) : (
              tasks &&
              onStartFlow && (
                <button type="button" className="rv-process" onClick={() => onStartFlow(row.id)}>
                  发起流程
                </button>
              )
            )}
            <button type="button" className="rv-detail" onClick={() => onOpen(row.id)}>
              详情 <ChevronRight size={14} />
            </button>
          </div>
        </td>
      </tr>
      {active && (
        <tr hidden={!expanded} className="rv-flow">
          <td colSpan={columns.length + 1}>
            <div className="record-row-actions">
              {tasks?.map((task) => (
                <div key={task.id} className="record-row-task">
                  <span className="tag">
                    {task.flow_name} · {task.node_name}
                  </span>
                  {task.due_at && (
                    <span className="rv-node-due">
                      <CalendarClock size={14} />
                      节点期限 {formatTime(task.due_at)}
                    </span>
                  )}
                  {renderTask(row, task)}
                </div>
              ))}
            </div>
          </td>
        </tr>
      )}
    </tbody>
  );
}
