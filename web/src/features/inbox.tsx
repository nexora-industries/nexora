import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  ArrowRightLeft,
  ArrowUpRight,
  Ban,
  Bell,
  CalendarClock,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ClipboardList,
  Clock3,
  FileText,
  FolderOpen,
  GitBranch,
  Hand,
  History,
  Inbox as InboxIcon,
  Info,
  Lightbulb,
  ListFilter,
  RefreshCw,
  RotateCcw,
  Search,
  Send,
  Undo2,
  UserRound,
  Workflow,
} from "lucide-react";
import { type KeyboardEvent, useEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { Feedback, Modal, Pagination } from "../components/common";
import { useConfirm } from "../components/dialog-provider";
import { HtmlFieldViewer } from "../components/html-preview";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import { actionLabels, formatTime, statusLabels, taskModeLabels, taskStatusLabels } from "../lib/fields";
import type { Props } from "./members";
import "./inbox.css";

type Entry = Models["InboxEntry"];
const PAGE_SIZE = 10;
const INBOX_TABS = ["pending", "claimable", "done", "notifications", "portrait", "cost"] as const;
type InboxTab = (typeof INBOX_TABS)[number];
type CostInboxNotification = {
  id: string;
  project_id: string;
  project_name: string;
  kind: string;
  title: string;
  body: string;
  payload: Record<string, unknown>;
  read_at: string | null;
  created_at: string;
};
type CostInboxResult = { unread_count: number; notifications: CostInboxNotification[] };

function costNotificationRoute(item: CostInboxNotification) {
  const route = item.payload.route;
  return typeof route === "string" && route.startsWith("/")
    ? route
    : `/projects/${item.project_id}/costs`;
}

function useInboxPagination<T>(items: T[], tab: InboxTab, resetKey: string) {
  const [state, setState] = useState<{ key: string; pages: Partial<Record<InboxTab, number>> }>({
    key: resetKey,
    pages: {},
  });
  const totalPages = Math.max(1, Math.ceil(items.length / PAGE_SIZE));
  const page = state.key === resetKey ? Math.min(state.pages[tab] ?? 1, totalPages) : 1;
  // 筛选条件变化或数据变少后同步页码，避免回到旧页码或出现空页。
  useEffect(() => {
    if (state.key !== resetKey) setState({ key: resetKey, pages: {} });
    else if ((state.pages[tab] ?? 1) !== page)
      setState({ ...state, pages: { ...state.pages, [tab]: page } });
  }, [state, resetKey, tab, page]);
  const start = (page - 1) * PAGE_SIZE;
  return {
    page,
    totalPages,
    rows: items.slice(start, start + PAGE_SIZE),
    setPage: (next: number) => setState({ key: resetKey, pages: { ...state.pages, [tab]: next } }),
  };
}

function InboxTaskActions({ entry }: { entry: Models["InboxEntry"] }) {
  const client = useQueryClient();
  const confirm = useConfirm();
  const task = entry.task;
  const [returning, setReturning] = useState(false);
  const [target, setTarget] = useState(task.return_targets[0]?.key ?? "");
  const [reason, setReason] = useState("");
  const [transferring, setTransferring] = useState(false);
  const [transferTarget, setTransferTarget] = useState("");
  const members = useQuery({
    queryKey: ["member-options"],
    enabled: transferring,
    queryFn: async () => (await api.GET("/api/v1/member-options")).data,
  });
  const act = useMutation({
    mutationFn: async (action: string) => {
      const body: Models["TaskActionInput"] = {
        action,
        expected_task_version: task.version,
      };
      if (action === "return") {
        body.target_node_key = target;
        body.reason = reason;
      }
      if (action === "transfer") {
        body.assignee_membership_id = transferTarget;
      }
      return api.POST("/api/v1/projects/{id}/tasks/{task}/actions", {
        params: { path: { id: entry.task.project_id, task: task.id } },
        headers: { "Idempotency-Key": crypto.randomUUID() },
        body,
      });
    },
    onSuccess: async () => {
      setReturning(false);
      setReason("");
      setTransferring(false);
      setTransferTarget("");
      await client.invalidateQueries({ queryKey: ["inbox"] });
      await client.invalidateQueries({ queryKey: ["instances", task.project_id, task.instance_id] });
      await client.invalidateQueries({ queryKey: ["dashboard"] });
      await client.invalidateQueries({ queryKey: ["records"] });
      await client.invalidateQueries({ queryKey: ["record-detail"] });
    },
  });
  if (!task.allowed_actions.length) return null;
  return (
    <div className="task-actions inbox-actions">
      <div className="row gap-2 wrap">
        {task.allowed_actions
          .filter((action) => action !== "return" && action !== "transfer")
          .map((action) => (
            <Button
              key={action}
              className={action === "terminate" ? "inbox-terminate" : undefined}
              variant={
                ["claim", "submit", "approve"].includes(action)
                  ? "default"
                  : action === "terminate"
                    ? "ghost"
                    : "outline"
              }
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
              {action === "submit" && <Send size={15} />}
              {action === "approve" && <Check size={16} />}
              {action === "claim" && <Hand size={16} />}
              {action === "terminate" && <Ban size={15} />}
              {actionLabels[action] ?? action}
            </Button>
          ))}
        {task.allowed_actions.includes("return") && (
          <Button
            variant="outline"
            disabled={act.isPending}
            aria-expanded={returning}
            onClick={() => {
              setTransferring(false);
              setReturning(!returning);
            }}
          >
            <Undo2 size={15} /> {actionLabels.return}
          </Button>
        )}
        {task.allowed_actions.includes("transfer") && (
          <Button
            variant="outline"
            disabled={act.isPending}
            aria-expanded={transferring}
            onClick={() => {
              setReturning(false);
              setTransferring(!transferring);
            }}
          >
            <ArrowRightLeft size={15} /> {actionLabels.transfer}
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
          <Feedback error={members.error} loading={members.isPending} />
          <Button disabled={!transferTarget || act.isPending} onClick={() => act.mutate("transfer")}>
            确认转交
          </Button>
        </div>
      )}
      <Feedback error={act.error} />
    </div>
  );
}

function inboxEntryKey(entry: Models["InboxEntry"], done = false) {
  return done ? `${entry.task.id}-${entry.acted_at ?? "done"}` : entry.task.id;
}

function overdue(entry: Entry) {
  return !!entry.task.due_at && Date.parse(entry.task.due_at) < Date.now();
}

function shortTime(value: string) {
  const date = new Date(value);
  const time = date.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false });
  if (date.toDateString() === new Date().toDateString()) return `今天 ${time}`;
  return `${date.getMonth() + 1}月${date.getDate()}日 ${time}`;
}

function taskStatus(task: Entry["task"]) {
  if (task.status === "failed") return "执行失败";
  if (task.allowed_actions.includes("claim")) return "待认领";
  return taskStatusLabels[task.status] ?? task.status;
}

function TaskListItem({
  entry,
  done,
  selected,
  onSelect,
}: {
  entry: Entry;
  done: boolean;
  selected: boolean;
  onSelect: () => void;
}) {
  const { task } = entry;
  const late = !done && overdue(entry);
  const time = done ? entry.acted_at : task.due_at;
  const title = entry.record_title || task.flow_name;
  const name = title.match(/^(.+?\D)(\s*\d{10,})$/);
  return (
    <button type="button" className="inbox-list-item" aria-pressed={selected} onClick={onSelect}>
      <span className="inbox-item-title" title={title}>
        <strong>{name?.[1] ?? title}</strong>
        {name && <small>{name[2]}</small>}
        <span className="inbox-item-tag" data-state={done ? "done" : late ? "overdue" : task.status}>
          {done
            ? (actionLabels[entry.last_action ?? ""] ?? entry.last_action ?? "已办")
            : late
              ? "已逾期"
              : taskStatus(task)}
        </span>
      </span>
      <span className="inbox-item-path">
        <GitBranch size={14} /> {task.flow_name}
        {task.range_key !== "full" ? ` · ${task.range_name}` : ""} / {task.node_name}
      </span>
      <span className="inbox-item-foot">
        <span title={entry.project_name}>{entry.project_name}</span>
        {time && (
          <time dateTime={time} title={formatTime(time)} className={late ? "is-late" : undefined}>
            <Clock3 size={13} /> {shortTime(time)}
          </time>
        )}
      </span>
      {(entry.note || task.failure_reason) && (
        <span className={task.failure_reason ? "inbox-list-item-note negative" : "inbox-list-item-note"}>
          {task.failure_reason || entry.note}
        </span>
      )}
    </button>
  );
}

const nodeStatus: Record<string, string> = {
  active: "进行中",
  completed: "已完成",
  cancelled: "已取消",
  returned: "已退回",
  superseded: "已替代",
};

function FlowHistory({ task }: { task: Entry["task"] }) {
  const instance = useQuery({
    queryKey: ["instances", task.project_id, task.instance_id],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/instances/{instance}", {
          params: { path: { id: task.project_id, instance: task.instance_id } },
        })
      ).data,
  });
  const flow = instance.data;
  return (
    <section className="inbox-block">
      <h3>
        <History size={17} /> 流程动态
      </h3>
      <Feedback error={instance.error} loading={instance.isPending} />
      {flow && (
        <ol className="inbox-history">
          <li>
            <span>{flow.started_by} 发起流程</span>
            <time dateTime={flow.created_at}>{formatTime(flow.created_at)}</time>
          </li>
          {flow.nodes.map((node) => (
            <li key={`${node.node_key}-${node.round}-${node.created_at}`} data-state={node.status}>
              <span>
                {node.node_name}
                {node.round > 1 && ` · 第 ${node.round} 轮`}
              </span>
              <small>{nodeStatus[node.status] ?? node.status}</small>
              <time dateTime={node.completed_at ?? node.created_at}>
                {formatTime(node.completed_at ?? node.created_at)}
              </time>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}

function TaskCard({
  entry,
  done,
  canViewProjects,
}: {
  entry: Entry;
  done: boolean;
  canViewProjects: boolean;
}) {
  const task = entry.task;
  const late = !done && overdue(entry);
  const [previewing, setPreviewing] = useState(false);
  const project = canViewProjects ? (
    <Link to={`/projects/${task.project_id}`}>
      <span title={entry.project_name}>{entry.project_name}</span> <ArrowUpRight size={14} />
    </Link>
  ) : (
    <span title={entry.project_name}>{entry.project_name}</span>
  );
  return (
    <article className="inbox-card">
      <div className="inbox-detail-heading">
        <div className="inbox-detail-title">
          <h2 title={task.node_name}>{task.node_name}</h2>
          <span className="inbox-item-tag" data-state={task.status}>
            {taskStatus(task)}
          </span>
        </div>
        <div className="inbox-origin">
          <FolderOpen size={16} />
          {project}
        </div>
      </div>
      <div className="inbox-body">
        <section className="inbox-block">
          <h3>
            <Info size={17} />
            任务信息
          </h3>
          <dl className="inbox-fields">
            <div>
              <dt>
                <Workflow size={15} />
                所属流程
              </dt>
              <dd>
                {task.flow_name}
                {task.range_key !== "full" && ` · ${task.range_name}`}
              </dd>
            </div>
            <div>
              <dt>
                <UserRound size={15} />
                办理人
              </dt>
              <dd>{task.assignee || "未指定"}</dd>
            </div>
            <div>
              <dt>
                <Hand size={15} />
                办理方式
              </dt>
              <dd>{taskModeLabels[task.mode] ?? task.mode}</dd>
            </div>
            <div>
              <dt>
                <CalendarClock size={15} />
                截止时间
              </dt>
              <dd className={late ? "is-late" : undefined}>
                {task.due_at ? formatTime(task.due_at) : "未设置"}
                {late && (
                  <span className="inbox-item-tag" data-state="overdue">
                    已逾期
                  </span>
                )}
              </dd>
            </div>
          </dl>
          {task.failure_reason && <p className="negative">失败原因 {task.failure_reason}</p>}
        </section>
        {(entry.record_title || entry.record_id) && (
          <section className="inbox-block">
            <h3>
              <FileText size={17} />
              关联记录
            </h3>
            <div className="inbox-record">
              <span className="inbox-record-icon">
                <FileText size={19} />
              </span>
              <strong title={entry.record_title ?? undefined}>
                {entry.record_title || "未命名记录"}
              </strong>
              {entry.record_status && (
                <span className="tag">{statusLabels[entry.record_status] ?? entry.record_status}</span>
              )}
              {entry.record_id && (
                <Button type="button" variant="link" onClick={() => setPreviewing(true)}>
                  查看记录 <ChevronRight size={15} />
                </Button>
              )}
            </div>
          </section>
        )}
        {done && (
          <section className="inbox-block">
            <h3>
              <CheckCircle2 size={17} />
              办理记录
            </h3>
            <dl className="inbox-fields">
              <div>
                <dt>我的操作</dt>
                <dd>{actionLabels[entry.last_action ?? ""] ?? entry.last_action ?? "—"}</dd>
              </div>
              <div>
                <dt>处理时间</dt>
                <dd>{formatTime(entry.acted_at)}</dd>
              </div>
              {entry.note && (
                <div className="inbox-reason">
                  <dt>处理原因</dt>
                  <dd>{entry.note}</dd>
                </div>
              )}
            </dl>
          </section>
        )}
        {canViewProjects && <FlowHistory task={task} />}
      </div>
      {!done && <InboxTaskActions entry={entry} />}
      {previewing && entry.record_id && (
        <InboxRecordPreview
          entry={entry}
          recordId={entry.record_id}
          onClose={() => setPreviewing(false)}
        />
      )}
    </article>
  );
}

function InboxRecordPreview({
  entry,
  recordId,
  onClose,
}: {
  entry: Models["InboxEntry"];
  recordId: string;
  onClose: () => void;
}) {
  const projectId = entry.task.project_id;
  const detail = useQuery({
    queryKey: ["record-detail", projectId, recordId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/records/{record}/detail", {
          params: { path: { id: projectId, record: recordId } },
        })
      ).data,
  });
  const viewKey = detail.data?.record.view_key;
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
  const record = detail.data?.record;
  const htmlFields = (view.data?.fields ?? []).filter((field) => field.type === "html" && !field.system);
  const data = (record?.data ?? {}) as Record<string, unknown>;
  return (
    <Modal title="记录预览" close={onClose}>
      <Feedback error={detail.error ?? view.error} loading={detail.isPending} />
      {record && (
        <div className="inbox-record-preview">
          <p>
            <strong>{record.title || "未命名"}</strong>
            <span className={`tag status-${record.status}`}>
              {statusLabels[record.status] ?? record.status}
            </span>
            <span className="muted text-xs">记录版本 v{record.revision}</span>
          </p>
          {record.body && <pre className="html-source">{record.body}</pre>}
          {view.data && htmlFields.length === 0 && (
            <p className="muted text-sm">该视图没有 HTML 自定义字段。</p>
          )}
          {htmlFields.map((field) => (
            <div key={field.key} className="revision-html-field">
              <strong>{field.name}</strong>
              <HtmlFieldViewer
                field={field}
                value={data[field.key]}
                versionLabel={`记录版本 v${record.revision}`}
              />
            </div>
          ))}
        </div>
      )}
    </Modal>
  );
}

type Notice = {
  id: string;
  title: string;
  body: string;
  source: string;
  created_at: string;
  read_at?: string | null;
  link: string;
  action: string;
};

const emptyLabels: Record<InboxTab, string> = {
  pending: "没有待处理任务",
  claimable: "暂无可认领任务",
  done: "暂无已办记录",
  notifications: "暂无仓库通知",
  portrait: "暂无画像提醒",
  cost: "暂无降本提醒",
};

const emptyHints: Record<InboxTab, string> = {
  pending: "分配给你的流程任务会显示在这里。",
  claimable: "可认领的流程任务会显示在这里。",
  done: "完成任务后，可以在这里查看办理记录。",
  notifications: "评审邀请、提及、检查失败和部署审批会显示在这里。",
  portrait: "改进项复盘、核实单进度和画像更新会显示在这里。",
  cost: "到期复盘、关键等待和成本趋势提醒会显示在这里。",
};

function NoticeCard({
  item,
  read,
  busy,
  error,
}: {
  item: Notice;
  read: () => void;
  busy: boolean;
  error: Error | null;
}) {
  return (
    <article className="inbox-card">
      <div className="inbox-detail-heading">
        <h2 title={item.title}>{item.title}</h2>
        <div className="inbox-origin">
          <span title={item.source}>{item.source}</span>
          {!item.read_at && <span className="inbox-item-tag">未读</span>}
          <time dateTime={item.created_at}>{formatTime(item.created_at)}</time>
        </div>
      </div>
      <div className="inbox-body">
        <p className="inbox-notification-body">{item.body || "这条通知没有补充说明。"}</p>
        <Feedback error={error} />
      </div>
      <div className="inbox-actions">
        <div className="row">
          <Button asChild>
            <Link to={item.link}>
              {item.action}
              <ArrowUpRight size={15} />
            </Link>
          </Button>
          {!item.read_at && (
            <Button variant="outline" disabled={busy} onClick={read}>
              标记已读
            </Button>
          )}
        </div>
      </div>
    </article>
  );
}

export function Inbox({ me }: Props) {
  const [project, setProject] = useState("");
  const [node, setNode] = useState("");
  const [due, setDue] = useState("");
  const [tab, setTab] = useState<InboxTab>("pending");
  const [selectedId, setSelectedId] = useState<string>();
  const [detailOpen, setDetailOpen] = useState(false);
  const projects = useQuery({
    queryKey: ["projects", "", "all"],
    queryFn: async () => (await api.GET("/api/v1/projects")).data,
    enabled: me.permissions.includes("projects"),
  });
  const [onlyLate, setOnlyLate] = useState(false);
  const [onlyUnread, setOnlyUnread] = useState(false);
  const [noticeSearch, setNoticeSearch] = useState("");
  const [filtersOpen, setFiltersOpen] = useState(false);
  const listRef = useRef<HTMLDivElement>(null);
  const detailRef = useRef<HTMLElement>(null);
  const canViewProjects = me.permissions.includes("projects");
  const inbox = useQuery({
    queryKey: ["inbox", project],
    queryFn: async () =>
      (
        await api.GET("/api/v1/inbox", {
          params: { query: { project: project || undefined } },
        })
      ).data,
  });
  const costQ = useQuery({
    queryKey: ["cost-inbox-notifications"],
    enabled: me.permissions.includes("cost"),
    queryFn: async (): Promise<CostInboxResult> => {
      const response = await fetch("/api/v1/costs/notifications?limit=200");
      if (response.status === 403) return { unread_count: 0, notifications: [] };
      if (!response.ok) throw new Error(`降本提醒加载失败（${response.status}）`);
      return (await response.json()) as CostInboxResult;
    },
  });
  const portraitQ = useQuery({
    queryKey: ["portrait-inbox-notifications"],
    enabled: me.permissions.includes("portraits"),
    queryFn: async (): Promise<Models["PortraitNotificationList"]> => {
      const response = await api.GET("/api/v1/portraits/notifications");
      if (response.response.status === 404 || response.response.status === 403) {
        return { unread_count: 0, notifications: [] };
      }
      if (response.error) throw response.error;
      if (!response.data) throw new Error("画像提醒加载失败");
      return response.data;
    },
  });
  const client = useQueryClient();
  const readNotification = useMutation({
    mutationFn: async (id: string) => {
      await api.POST("/api/v1/notifications/{id}/read", {
        params: { path: { id } },
      });
    },
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["inbox"] });
    },
  });
  const readCostNotification = useMutation({
    mutationFn: async (id: string) => {
      const response = await fetch(`/api/v1/costs/notifications/${id}/read`, { method: "POST" });
      if (!response.ok) throw new Error(`标记已读失败（${response.status}）`);
    },
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["cost-inbox-notifications"] });
      await client.invalidateQueries({ queryKey: ["cost", "reminders"] });
    },
  });
  const readPortraitNotification = useMutation({
    mutationFn: async (id: string) => {
      const response = await api.POST("/api/v1/portraits/notifications/{id}/read", {
        params: { path: { id } },
      });
      if (response.error) throw response.error;
    },
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["portrait-inbox-notifications"] });
    },
  });
  const notificationTarget = (item: Models["NotificationView"]) => {
    const payload = (item.payload ?? {}) as Record<string, unknown>;
    if (payload.pull_request_id) return `/repositories/${item.repository_id}?tab=pulls`;
    if (payload.issue_id) return `/repositories/${item.repository_id}?tab=issues`;
    if (payload.deployment_id || payload.environment_id) {
      return `/repositories/${item.repository_id}?tab=delivery`;
    }
    return `/repositories/${item.repository_id}?tab=events`;
  };
  const taskTab = tab === "pending" || tab === "claimable" || tab === "done";
  const supportsDue = tab === "pending" || tab === "claimable";
  const supportsProject = canViewProjects && (taskTab || tab === "cost");
  const term = node.trim().toLowerCase();
  const before = due ? Date.parse(due) : null;
  const matchesTask = ({ task, record_title }: Entry) =>
    !term ||
    [task.node_key, task.node_name, task.flow_name, record_title].some((value) =>
      value?.toLowerCase().includes(term),
    );
  const allPending = (inbox.data?.pending ?? []).filter(
    (entry) =>
      matchesTask(entry) &&
      (before === null || (entry.task.due_at && Date.parse(entry.task.due_at) < before)),
  );
  const claimableItems = allPending.filter((entry) => entry.task.allowed_actions.includes("claim"));
  const pendingItems = allPending.filter((entry) => !entry.task.allowed_actions.includes("claim"));
  const doneItems = (inbox.data?.done ?? []).filter(matchesTask);
  const tasks = tab === "done" ? doneItems : tab === "pending" ? pendingItems : claimableItems;
  const filteredTasks = supportsDue && onlyLate ? tasks.filter(overdue) : tasks;

  const notices: Notice[] = taskTab
    ? []
    : tab === "cost"
      ? (costQ.data?.notifications ?? [])
          .filter((item) => !project || item.project_id === project)
          .map((item) => ({
            ...item,
            source: item.project_name,
            link: costNotificationRoute(item),
            action: "前往处理",
          }))
      : tab === "portrait"
        ? (portraitQ.data?.notifications ?? []).map((item) => ({
            ...item,
            source: "用户画像",
            link: "/portraits/me",
            action: "查看我的画像",
          }))
        : (inbox.data?.repository_notifications ?? []).map((item) => ({
            ...item,
            source: item.repository_name,
            link: notificationTarget(item),
            action: "前往查看",
          }));
  const noticeTerm = noticeSearch.trim().toLowerCase();
  const filteredNotices = notices.filter(
    (item) =>
      (!onlyUnread || !item.read_at) &&
      (!noticeTerm ||
        [item.title, item.body, item.source].some((value) => value?.toLowerCase().includes(noticeTerm))),
  );
  const inboxTabs = {
    pending: { label: "待处理", count: pendingItems.length, icon: ClipboardList },
    claimable: { label: "待认领", count: claimableItems.length, icon: Hand },
    done: { label: "已办", count: doneItems.length, icon: CheckCircle2 },
    notifications: { label: "仓库通知", count: inbox.data?.repository_unread ?? 0, icon: Bell },
    portrait: { label: "画像提醒", count: portraitQ.data?.unread_count ?? 0, icon: UserRound },
    cost: { label: "降本提醒", count: costQ.data?.unread_count ?? 0, icon: Lightbulb },
  };
  const activeTab = inboxTabs[tab];
  const query = tab === "cost" ? costQ : tab === "portrait" ? portraitQ : inbox;
  const read =
    tab === "cost"
      ? readCostNotification
      : tab === "portrait"
        ? readPortraitNotification
        : readNotification;
  const filters =
    (supportsProject && !!project) ||
    (taskTab ? !!node || (supportsDue && (!!due || onlyLate)) : !!noticeSearch || onlyUnread);
  const rows = taskTab
    ? filteredTasks.map((entry) => ({ id: inboxEntryKey(entry, tab === "done"), entry }))
    : filteredNotices;
  const filterKey = JSON.stringify([project, node, due, onlyLate, onlyUnread, noticeSearch]);
  const pagination = useInboxPagination<Notice | { id: string; entry: Entry }>(rows, tab, filterKey);
  const selected = pagination.rows.find((item) => item.id === selectedId);
  const active = selected ?? pagination.rows[0];
  const denied =
    tab === "cost" && !me.permissions.includes("cost")
      ? "需要降本增效权限"
      : tab === "portrait" && !me.permissions.includes("portraits")
        ? "需要用户画像权限"
        : null;
  const error = query.error ?? (supportsProject ? projects.error : null);
  const loading = !denied && query.isPending;

  function selectItem(id: string) {
    setDetailOpen(true);
    setSelectedId(id);
    requestAnimationFrame(() => {
      const back = detailRef.current?.querySelector<HTMLButtonElement>(".inbox-back");
      if (back?.offsetWidth) back.focus();
    });
  }
  function backToList() {
    setDetailOpen(false);
    requestAnimationFrame(() =>
      listRef.current?.querySelector<HTMLButtonElement>('[aria-pressed="true"]')?.focus(),
    );
  }
  function resetFilters() {
    setSelectedId(undefined);
    if (supportsProject) setProject("");
    if (taskTab) {
      setNode("");
      setDue("");
      setOnlyLate(false);
    } else {
      setOnlyUnread(false);
      setNoticeSearch("");
    }
  }
  function changeTab(next: InboxTab) {
    setTab(next);
    setDetailOpen(false);
    setSelectedId(undefined);
    setFiltersOpen(false);
  }
  function handleTabKeys(event: KeyboardEvent<HTMLButtonElement>, current: InboxTab) {
    const index = INBOX_TABS.indexOf(current);
    let next: InboxTab | undefined;
    if (event.key === "ArrowDown" || event.key === "ArrowRight")
      next = INBOX_TABS[(index + 1) % INBOX_TABS.length];
    else if (event.key === "ArrowUp" || event.key === "ArrowLeft")
      next = INBOX_TABS[(index - 1 + INBOX_TABS.length) % INBOX_TABS.length];
    else if (event.key === "Home") next = INBOX_TABS[0];
    else if (event.key === "End") next = INBOX_TABS[INBOX_TABS.length - 1];
    if (!next) return;
    event.preventDefault();
    changeTab(next);
    document.getElementById(`inbox-tab-${next}`)?.focus();
  }

  return (
    <div className="inbox-layout" data-detail={detailOpen && !!selected}>
      <div className="inbox-navigation">
        <div className="inbox-tabs" role="tablist" aria-label="收件箱分类">
          {INBOX_TABS.map((key) => {
            const item = inboxTabs[key];
            const unread = key === "notifications" || key === "portrait" || key === "cost";
            return (
              <button
                key={key}
                id={`inbox-tab-${key}`}
                type="button"
                role="tab"
                aria-selected={tab === key}
                aria-controls="inbox-content"
                tabIndex={tab === key ? 0 : -1}
                onClick={() => changeTab(key)}
                onKeyDown={(event) => handleTabKeys(event, key)}
              >
                <item.icon size={17} />
                {item.label}
                <span title={unread ? "未读" : undefined}>{item.count}</span>
                {unread && <span className="sr-only">未读</span>}
              </button>
            );
          })}
        </div>
        <button
          type="button"
          className="inbox-refresh"
          title="刷新当前分类"
          disabled={query.isFetching || !!denied}
          onClick={() => {
            void query.refetch();
            if (active && "entry" in active)
              void client.invalidateQueries({
                queryKey: ["instances", active.entry.task.project_id, active.entry.task.instance_id],
              });
          }}
        >
          <RefreshCw size={16} />
        </button>
      </div>
      <div
        className="inbox-content"
        id="inbox-content"
        role="tabpanel"
        aria-labelledby={`inbox-tab-${tab}`}
      >
        <section
          className="inbox-list-pane"
          onChangeCapture={() => setSelectedId(undefined)}
          aria-label={`${activeTab.label}列表`}
        >
          <div className="inbox-list-tools">
            <div className="inbox-search">
              <Search size={16} />
              <input
                type="search"
                aria-label={taskTab ? "按节点筛选" : "搜索通知"}
                placeholder={taskTab ? "搜索任务、流程或节点" : "搜索通知标题、来源或内容"}
                value={taskTab ? node : noticeSearch}
                onChange={(event) => (taskTab ? setNode : setNoticeSearch)(event.target.value)}
              />
            </div>
            {(supportsProject || supportsDue) && (
              <button
                type="button"
                className="inbox-filter-toggle"
                aria-expanded={filtersOpen}
                onClick={() => setFiltersOpen(!filtersOpen)}
              >
                <ListFilter size={16} />
                筛选
              </button>
            )}
            {(supportsProject || supportsDue) && (
              <div className="inbox-filters" data-open={filtersOpen}>
                {supportsProject && (
                  <div className="inbox-project-filter">
                    <FolderOpen size={15} />
                    <select
                      aria-label="筛选项目"
                      value={project}
                      onChange={(event) => setProject(event.target.value)}
                    >
                      <option value="">全部项目</option>
                      {projects.data?.map((item) => (
                        <option key={item.id} value={item.id}>
                          {item.name}
                        </option>
                      ))}
                    </select>
                    <ChevronDown size={14} />
                  </div>
                )}
                {supportsDue && (
                  <label className="inbox-due-filter">
                    <CalendarClock size={15} />
                    {!due && <span>截止时间早于</span>}
                    <input
                      type="datetime-local"
                      aria-label="按期限筛选"
                      title="截止时间早于"
                      value={due}
                      onChange={(event) => setDue(event.target.value)}
                    />
                  </label>
                )}
              </div>
            )}
          </div>
          <div className="inbox-list-heading">
            <h2>
              {taskTab ? "任务列表" : "通知列表"} <span>{rows.length}</span>
            </h2>
            {filters && (
              <button type="button" className="inbox-clear" onClick={resetFilters}>
                <RotateCcw size={13} />
                清除筛选
              </button>
            )}
            {tab !== "done" && (
              <label>
                <input
                  type="checkbox"
                  checked={taskTab ? onlyLate : onlyUnread}
                  onChange={(event) => (taskTab ? setOnlyLate : setOnlyUnread)(event.target.checked)}
                />
                {taskTab ? "仅看逾期" : "仅看未读"}
              </label>
            )}
          </div>
          <div className="inbox-list-scroll" key={tab + filterKey + pagination.page} ref={listRef}>
            <Feedback error={error} loading={loading} />
            {!loading && !error && !rows.length && (
              <div className="inbox-empty">
                <InboxIcon size={28} />
                <strong>{denied || emptyLabels[tab]}</strong>
                {denied && <p>请联系管理员开通权限。</p>}
              </div>
            )}
            {pagination.rows.map((item) =>
              "entry" in item ? (
                <TaskListItem
                  key={item.id}
                  entry={item.entry}
                  done={tab === "done"}
                  selected={active.id === item.id}
                  onSelect={() => selectItem(item.id)}
                />
              ) : (
                <button
                  key={item.id}
                  type="button"
                  className="inbox-list-item"
                  aria-pressed={active.id === item.id}
                  onClick={() => selectItem(item.id)}
                >
                  <span className="inbox-item-title" title={item.title}>
                    {!item.read_at && <span className="inbox-unread-dot" role="img" aria-label="未读" />}
                    <strong>{item.title}</strong>
                  </span>
                  {item.body && <span className="inbox-list-item-note">{item.body}</span>}
                  <span className="inbox-item-foot">
                    <span>{item.source}</span>
                    <time dateTime={item.created_at}>{shortTime(item.created_at)}</time>
                  </span>
                </button>
              ),
            )}
          </div>
          {pagination.totalPages > 1 && (
            <Pagination
              label={`${activeTab.label}分页`}
              className="inbox-pagination"
              page={pagination.page}
              totalPages={pagination.totalPages}
              onChange={(next) => {
                setSelectedId(undefined);
                pagination.setPage(next);
              }}
            />
          )}
        </section>
        <section
          className="inbox-detail-pane"
          aria-label={taskTab ? "任务详情" : "通知详情"}
          ref={detailRef}
        >
          <button type="button" className="inbox-back" onClick={backToList}>
            <ArrowLeft size={16} />
            返回列表
          </button>
          {active ? (
            "entry" in active ? (
              <TaskCard
                key={active.id}
                entry={active.entry}
                done={tab === "done"}
                canViewProjects={canViewProjects}
              />
            ) : (
              <NoticeCard
                key={active.id}
                item={active}
                read={() => read.mutate(active.id)}
                busy={read.isPending}
                error={read.variables === active.id ? read.error : null}
              />
            )
          ) : (
            <div className="inbox-empty inbox-empty-detail">
              <strong>
                {loading
                  ? "正在加载…"
                  : error
                    ? "暂时无法加载内容"
                    : filters
                      ? "没有符合条件的内容"
                      : activeTab.label}
              </strong>
              {!loading && !error && !filters && <p>{denied || emptyHints[tab]}</p>}
              {!loading && !denied && !error && filters && (
                <Button variant="link" onClick={resetFilters}>
                  查看全部
                </Button>
              )}
            </div>
          )}
        </section>
      </div>
    </div>
  );
}
