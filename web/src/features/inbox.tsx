import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Bell,
  CheckCircle2,
  ChevronRight,
  CircleDashed,
  Hand,
  Inbox as InboxIcon,
  Lightbulb,
  MailOpen,
  UserRound,
} from "lucide-react";
import { type KeyboardEvent, useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { Feedback, Modal, Pagination } from "../components/common";
import { useConfirm } from "../components/dialog-provider";
import { HtmlFieldViewer } from "../components/html-preview";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import { actionLabels, formatTime, statusLabels, taskModeLabels, taskStatusLabels } from "../lib/fields";
import type { Props } from "./members";

const PAGE_SIZE = 10;
const INBOX_TABS = ["notifications", "claimable", "pending", "done", "portrait", "cost"] as const;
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

function useInboxPagination<T>(items: T[], resetKey: string) {
  const [state, setState] = useState({ key: resetKey, page: 1 });
  const totalPages = Math.max(1, Math.ceil(items.length / PAGE_SIZE));
  const page = state.key === resetKey ? Math.min(state.page, totalPages) : 1;
  // 筛选条件变化或数据变少后同步页码，避免回到旧页码或出现空页。
  useEffect(() => {
    if (state.key !== resetKey || state.page !== page) {
      setState({ key: resetKey, page });
    }
  }, [state, resetKey, page]);
  const start = (page - 1) * PAGE_SIZE;
  return {
    page,
    totalPages,
    rows: items.slice(start, start + PAGE_SIZE),
    setPage: (next: number) => setState({ key: resetKey, page: next }),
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
      await client.invalidateQueries({ queryKey: ["records"] });
      await client.invalidateQueries({ queryKey: ["record-detail"] });
    },
  });
  if (!task.allowed_actions.length) return null;
  return (
    <div className="task-actions">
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

function inboxEntryKey(entry: Models["InboxEntry"], done = false) {
  return done ? `${entry.task.id}-${entry.acted_at ?? "done"}` : entry.task.id;
}

function TaskListItem({
  entry,
  done = false,
  selected,
  onSelect,
}: {
  entry: Models["InboxEntry"];
  done?: boolean;
  selected: boolean;
  onSelect: () => void;
}) {
  const task = entry.task;
  return (
    <button
      type="button"
      className={selected ? "inbox-list-item active" : "inbox-list-item"}
      aria-pressed={selected}
      onClick={onSelect}
    >
      <span className="inbox-list-item-top">
        <span>{entry.project_name}</span>
        <time>
          {done ? formatTime(entry.acted_at) : task.due_at ? `期限 ${formatTime(task.due_at)}` : ""}
        </time>
      </span>
      <strong>{entry.record_title || task.flow_name}</strong>
      <span className="inbox-list-item-subtitle">
        {task.flow_name}
        {task.range_key !== "full" ? ` · ${task.range_name}` : ""} · {task.node_name}
      </span>
      <span className="inbox-list-item-meta">
        <span className="tag">
          {done
            ? (actionLabels[entry.last_action ?? ""] ?? entry.last_action)
            : (taskModeLabels[task.mode] ?? task.mode)}
        </span>
        <span className="tag">{taskStatusLabels[task.status] ?? task.status}</span>
      </span>
      {(entry.note || task.failure_reason) && (
        <span className={task.failure_reason ? "inbox-list-item-note negative" : "inbox-list-item-note"}>
          {task.failure_reason || entry.note}
        </span>
      )}
      <ChevronRight className="inbox-list-item-arrow" size={16} />
    </button>
  );
}

function TaskCard({ entry, done = false }: { entry: Models["InboxEntry"]; done?: boolean }) {
  const task = entry.task;
  const [previewing, setPreviewing] = useState(false);
  return (
    <article className="task-card inbox-card inbox-detail-card">
      <header className="inbox-detail-heading">
        <div className="inbox-detail-kicker">
          <span>{entry.project_name}</span>
          {task.due_at && !done && <time>期限 {formatTime(task.due_at)}</time>}
          {done && <time>{formatTime(entry.acted_at)}</time>}
        </div>
        <h2>
          {task.flow_name}
          {task.range_key !== "full" ? ` · ${task.range_name}` : ""}
        </h2>
        <div className="row gap-2 wrap">
          <span className="tag">{task.node_name}</span>
          <span className="tag">{taskModeLabels[task.mode] ?? task.mode}</span>
          <span className="tag">{taskStatusLabels[task.status] ?? task.status}</span>
          {task.assignee && <span className="muted text-xs">办理人 {task.assignee}</span>}
        </div>
      </header>
      {entry.record_title && (
        <div className="inbox-record">
          <span className="tag">{statusLabels[entry.record_status ?? ""] ?? entry.record_status}</span>
          <span>{entry.record_title}</span>
          {entry.record_id && (
            <Button type="button" variant="link" className="text-xs" onClick={() => setPreviewing(true)}>
              查看记录
            </Button>
          )}
        </div>
      )}
      {task.failure_reason && <p className="negative text-sm">失败原因：{task.failure_reason}</p>}
      {done && (
        <dl className="inbox-done-details">
          <div>
            <dt>我的操作</dt>
            <dd>{actionLabels[entry.last_action ?? ""] ?? entry.last_action ?? "—"}</dd>
          </div>
          <div>
            <dt>处理时间</dt>
            <dd>{formatTime(entry.acted_at)}</dd>
          </div>
          <div>
            <dt>处理原因</dt>
            <dd>{entry.note || "—"}</dd>
          </div>
        </dl>
      )}
      <InboxTaskActions entry={entry} />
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

function InboxDetailEmpty({ hasItems }: { hasItems: boolean }) {
  return (
    <div className="inbox-detail-empty">
      <span className="inbox-empty-icon">
        <MailOpen size={22} />
      </span>
      <strong>{hasItems ? "选择一条内容查看详情" : "暂无内容"}</strong>
      <p className="muted text-sm">
        {hasItems
          ? "从中间列表选择任务或通知，正文会显示在这里。"
          : "当前分类和筛选条件下没有可显示的内容。"}
      </p>
    </div>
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

export function Inbox({ me }: Props) {
  const [project, setProject] = useState("");
  const [node, setNode] = useState("");
  const [due, setDue] = useState("");
  const [tab, setTab] = useState<InboxTab>("pending");
  const [selectedId, setSelectedId] = useState<string>();
  const projects = useQuery({
    queryKey: ["projects", "", "all"],
    queryFn: async () => (await api.GET("/api/v1/projects")).data,
    enabled: me.permissions.includes("projects"),
  });
  const inbox = useQuery({
    queryKey: ["inbox", project, node, due],
    queryFn: async () => {
      const dueBefore = due ? new Date(due).toISOString() : undefined;
      return (
        await api.GET("/api/v1/inbox", {
          params: {
            query: {
              project: project || undefined,
              node: node.trim() || undefined,
              due_before: dueBefore,
            },
          },
        })
      ).data;
    },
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
    const payload = item.payload as Record<string, unknown>;
    if (payload.pull_request_id) return `/repositories/${item.repository_id}?tab=pulls`;
    if (payload.issue_id) return `/repositories/${item.repository_id}?tab=issues`;
    if (payload.deployment_id || payload.environment_id) {
      return `/repositories/${item.repository_id}?tab=delivery`;
    }
    return `/repositories/${item.repository_id}?tab=events`;
  };
  const notificationItems = inbox.data?.repository_notifications ?? [];
  const allPending = inbox.data?.pending ?? [];
  const claimableItems = allPending.filter((entry) => entry.task.allowed_actions.includes("claim"));
  const pendingItems = allPending.filter((entry) => !entry.task.allowed_actions.includes("claim"));
  const doneItems = inbox.data?.done ?? [];
  const filterKey = `${project}\n${node}\n${due}`;
  const notifications = useInboxPagination(notificationItems, filterKey);
  const claimable = useInboxPagination(claimableItems, filterKey);
  const pending = useInboxPagination(pendingItems, filterKey);
  const done = useInboxPagination(doneItems, filterKey);
  const costItems = (costQ.data?.notifications ?? []).filter(
    (item) => !project || item.project_id === project,
  );
  const costPagination = useInboxPagination(costItems, filterKey);
  const portraitItems = portraitQ.data?.notifications ?? [];
  const portraitPagination = useInboxPagination(portraitItems, filterKey);
  const inboxTabs = [
    {
      key: "notifications" as const,
      label: "仓库通知",
      count: inbox.data?.repository_unread ?? 0,
      hint: "未读",
      icon: Bell,
    },
    { key: "claimable" as const, label: "待认领", count: claimableItems.length, icon: Hand },
    { key: "pending" as const, label: "待处理", count: pendingItems.length, icon: CircleDashed },
    { key: "done" as const, label: "已办", count: doneItems.length, icon: CheckCircle2 },
    {
      key: "portrait" as const,
      label: "画像提醒",
      count: portraitQ.data?.unread_count ?? 0,
      hint: "未读",
      icon: UserRound,
    },
    {
      key: "cost" as const,
      label: "降本提醒",
      count: costQ.data?.unread_count ?? 0,
      hint: "未读",
      icon: Lightbulb,
    },
  ];
  const activeTab = inboxTabs.find((item) => item.key === tab) ?? inboxTabs[2];
  const currentPagination =
    tab === "notifications"
      ? notifications
      : tab === "claimable"
        ? claimable
        : tab === "pending"
          ? pending
          : tab === "portrait"
            ? portraitPagination
          : tab === "cost"
            ? costPagination
            : done;
  const currentCount =
    tab === "notifications"
      ? notificationItems.length
      : tab === "claimable"
        ? claimableItems.length
        : tab === "pending"
          ? pendingItems.length
          : tab === "portrait"
            ? portraitItems.length
          : tab === "cost"
            ? costItems.length
            : doneItems.length;
  const entryRows =
    tab === "claimable"
      ? claimable.rows
      : tab === "pending"
        ? pending.rows
        : tab === "done"
          ? done.rows
          : undefined;
  const activeEntry = entryRows
    ? (entryRows.find((entry) => inboxEntryKey(entry, tab === "done") === selectedId) ?? entryRows[0])
    : undefined;
  const activeNotification =
    tab === "notifications"
      ? (notifications.rows.find((item) => item.id === selectedId) ?? notifications.rows[0])
      : undefined;
  const activeCost =
    tab === "cost"
      ? (costPagination.rows.find((item) => item.id === selectedId) ?? costPagination.rows[0])
      : undefined;
  const activePortrait =
    tab === "portrait"
      ? (portraitPagination.rows.find((item) => item.id === selectedId) ?? portraitPagination.rows[0])
      : undefined;
  const activeKey = activeEntry
    ? inboxEntryKey(activeEntry, tab === "done")
    : (activeNotification?.id ?? activePortrait?.id ?? activeCost?.id);

  function changeTab(next: InboxTab) {
    setTab(next);
    setSelectedId(undefined);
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
    <div className="inbox-layout">
      <div className="inbox-navigation">
        <div className="inbox-navigation-heading">
          <span className="inbox-navigation-icon">
            <InboxIcon size={20} />
          </span>
          <div>
            <h1>收件箱</h1>
            <p>集中处理待办与通知</p>
          </div>
        </div>
        <div
          className="tabs inbox-tabs"
          role="tablist"
          aria-label="收件箱分类"
          aria-orientation="vertical"
        >
          {inboxTabs.map((item) => {
            const selected = tab === item.key;
            return (
              <button
                key={item.key}
                id={`inbox-tab-${item.key}`}
                type="button"
                role="tab"
                aria-selected={selected}
                aria-controls={`inbox-panel-${item.key}`}
                tabIndex={selected ? 0 : -1}
                className={selected ? "active" : ""}
                onClick={() => changeTab(item.key)}
                onKeyDown={(event) => handleTabKeys(event, item.key)}
              >
                <item.icon size={17} />
                <span>{item.label}</span>
                <span
                  className={item.key !== "done" && item.count > 0 ? "count active" : "count"}
                  title={item.hint}
                >
                  {item.count}
                </span>
                {item.hint && <span className="sr-only">{item.hint}</span>}
              </button>
            );
          })}
        </div>
      </div>

      <section className="inbox-list-pane" aria-label={`${activeTab.label}列表`}>
        <div className="inbox-list-heading">
          <div>
            <h2>{activeTab.label}</h2>
            <p>{currentCount} 条内容</p>
          </div>
        </div>
        <div className="toolbar inbox-filters">
          {me.permissions.includes("projects") && (
            <label>
              项目
              <select
                aria-label="筛选项目"
                value={project}
                onChange={(event) => {
                  setProject(event.target.value);
                  setSelectedId(undefined);
                }}
              >
                <option value="">全部项目</option>
                {projects.data?.map((item) => (
                  <option key={item.id} value={item.id}>
                    {item.name}
                  </option>
                ))}
              </select>
            </label>
          )}
          <label>
            节点
            <input
              aria-label="按节点筛选"
              placeholder="节点标识或名称"
              value={node}
              onChange={(event) => {
                setNode(event.target.value);
                setSelectedId(undefined);
              }}
            />
          </label>
          <label>
            期限早于
            <input
              aria-label="按期限筛选"
              type="datetime-local"
              value={due}
              onChange={(event) => {
                setDue(event.target.value);
                setSelectedId(undefined);
              }}
            />
          </label>
          {(project || node || due) && (
            <Button
              type="button"
              variant="ghost"
              className="inbox-clear"
              onClick={() => {
                setProject("");
                setNode("");
                setDue("");
                setSelectedId(undefined);
              }}
            >
              清除筛选
            </Button>
          )}
        </div>
        <div className="inbox-list-scroll">
          <Feedback
            error={
              inbox.error ??
              projects.error ??
              (tab === "cost" ? costQ.error : tab === "portrait" ? portraitQ.error : null)
            }
            loading={
              inbox.isPending ||
              (tab === "cost" && me.permissions.includes("cost") && costQ.isPending) ||
              (tab === "portrait" && me.permissions.includes("portraits") && portraitQ.isPending)
            }
          />
          {!inbox.isPending &&
            !inbox.error &&
            tab === "notifications" &&
            (notificationItems.length === 0 ? (
              <div className="inbox-empty">
                <span className="inbox-empty-icon">
                  <Bell size={18} />
                </span>
                <div>
                  <strong>暂无仓库通知</strong>
                  <p className="muted text-sm">评审邀请、提及、检查失败和部署审批会显示在这里。</p>
                </div>
              </div>
            ) : (
              <div className="inbox-list-items">
                {notifications.rows.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    className={activeKey === item.id ? "inbox-list-item active" : "inbox-list-item"}
                    aria-pressed={activeKey === item.id}
                    onClick={() => setSelectedId(item.id)}
                  >
                    <span className="inbox-list-item-top">
                      <span className="inbox-notification-source">
                        {!item.read_at && (
                          <span className="inbox-unread-dot" role="img" aria-label="未读" />
                        )}
                        {item.repository_name}
                      </span>
                      <time>{formatTime(item.created_at)}</time>
                    </span>
                    <strong>{item.title}</strong>
                    {item.body && <span className="inbox-list-item-note">{item.body}</span>}
                    <ChevronRight className="inbox-list-item-arrow" size={16} />
                  </button>
                ))}
              </div>
            ))}
          {!inbox.isPending &&
            !inbox.error &&
            tab === "cost" &&
            (costItems.length === 0 ? (
              <div className="inbox-empty">
                <span className="inbox-empty-icon">
                  <Lightbulb size={18} />
                </span>
                <div>
                  <strong>{me.permissions.includes("cost") ? "暂无降本提醒" : "需要降本增效权限"}</strong>
                  <p className="muted text-sm">
                    {me.permissions.includes("cost")
                      ? "到期复盘、即将逾期的关键等待与达到阈值的趋势提醒会显示在这里。"
                      : "联系管理员授予降本增效权限后即可查看分给我的成本改进提醒。"}
                  </p>
                </div>
              </div>
            ) : (
              <div className="inbox-list-items">
                {costPagination.rows.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    className={activeKey === item.id ? "inbox-list-item active" : "inbox-list-item"}
                    aria-pressed={activeKey === item.id}
                    onClick={() => setSelectedId(item.id)}
                  >
                    <span className="inbox-list-item-top">
                      <span className="inbox-notification-source">
                        {!item.read_at && (
                          <span className="inbox-unread-dot" role="img" aria-label="未读" />
                        )}
                        {item.project_name}
                      </span>
                      <time>{formatTime(item.created_at)}</time>
                    </span>
                    <strong>{item.title}</strong>
                    {item.body && <span className="inbox-list-item-note">{item.body}</span>}
                    <ChevronRight className="inbox-list-item-arrow" size={16} />
                  </button>
                ))}
              </div>
            ))}
          {!inbox.isPending &&
            !inbox.error &&
            tab === "portrait" &&
            (portraitItems.length === 0 ? (
              <div className="inbox-empty">
                <span className="inbox-empty-icon">
                  <UserRound size={18} />
                </span>
                <div>
                  <strong>{me.permissions.includes("portraits") ? "暂无画像提醒" : "需要用户画像权限"}</strong>
                  <p className="muted text-sm">
                    {me.permissions.includes("portraits")
                      ? "改进项复盘、核实单处理进度和画像结果更新会显示在这里。"
                      : "联系管理员授予用户画像权限后即可查看本人提醒。"}
                  </p>
                </div>
              </div>
            ) : (
              <div className="inbox-list-items">
                {portraitPagination.rows.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    className={activeKey === item.id ? "inbox-list-item active" : "inbox-list-item"}
                    aria-pressed={activeKey === item.id}
                    onClick={() => setSelectedId(item.id)}
                  >
                    <span className="inbox-list-item-top">
                      <span className="inbox-notification-source">
                        {!item.read_at && (
                          <span className="inbox-unread-dot" role="img" aria-label="未读" />
                        )}
                        用户画像
                      </span>
                      <time>{formatTime(item.created_at)}</time>
                    </span>
                    <strong>{item.title}</strong>
                    {item.body && <span className="inbox-list-item-note">{item.body}</span>}
                    <ChevronRight className="inbox-list-item-arrow" size={16} />
                  </button>
                ))}
              </div>
            ))}
          {!inbox.isPending &&
            !inbox.error &&
            entryRows &&
            (entryRows.length === 0 ? (
              <div className="inbox-empty">
                <span className="inbox-empty-icon">
                  <InboxIcon size={18} />
                </span>
                <div>
                  <strong>
                    {tab === "claimable"
                      ? "暂无可认领任务"
                      : tab === "pending"
                        ? "没有待处理任务"
                        : "暂无已办记录"}
                  </strong>
                  <p className="muted text-sm">
                    {tab === "claimable"
                      ? "出现可认领的流程任务时会显示在这里。"
                      : tab === "pending"
                        ? "发起流程后，任务会出现在这里。"
                        : "完成流程任务后，处理记录会显示在这里。"}
                  </p>
                </div>
              </div>
            ) : (
              <div className="inbox-list-items">
                {entryRows.map((entry) => {
                  const key = inboxEntryKey(entry, tab === "done");
                  return (
                    <TaskListItem
                      key={key}
                      entry={entry}
                      done={tab === "done"}
                      selected={activeKey === key}
                      onSelect={() => setSelectedId(key)}
                    />
                  );
                })}
              </div>
            ))}
        </div>
        {currentCount > 0 && (
          <Pagination
            label={`${activeTab.label}分页`}
            className="inbox-pagination"
            page={currentPagination.page}
            totalPages={currentPagination.totalPages}
            onChange={(page) => {
              currentPagination.setPage(page);
              setSelectedId(undefined);
            }}
          />
        )}
      </section>

      <section
        id={`inbox-panel-${tab}`}
        role="tabpanel"
        aria-labelledby={`inbox-tab-${tab}`}
        className="inbox-section inbox-detail-pane"
      >
        {activeNotification && (
          <article className="inbox-card inbox-detail-card inbox-notification-detail">
            <header className="inbox-detail-heading">
              <div className="inbox-detail-kicker">
                <span>{activeNotification.repository_name}</span>
                <time>{formatTime(activeNotification.created_at)}</time>
              </div>
              <h2>{activeNotification.title}</h2>
              {!activeNotification.read_at && <span className="status">未读</span>}
            </header>
            <div className="inbox-notification-body">
              {activeNotification.body || "这条通知没有补充说明。"}
            </div>
            <div className="row gap-2 wrap">
              <Button asChild>
                <Link to={notificationTarget(activeNotification)}>前往查看</Link>
              </Button>
              {!activeNotification.read_at && (
                <Button
                  type="button"
                  variant="outline"
                  disabled={readNotification.isPending}
                  onClick={() => readNotification.mutate(activeNotification.id)}
                >
                  标记已读
                </Button>
              )}
            </div>
          </article>
        )}
        {activeCost && (
          <article className="inbox-card inbox-detail-card inbox-notification-detail">
            <header className="inbox-detail-heading">
              <div className="inbox-detail-kicker">
                <span>{activeCost.project_name}</span>
                <time>{formatTime(activeCost.created_at)}</time>
              </div>
              <h2>{activeCost.title}</h2>
              {!activeCost.read_at && <span className="status">未读</span>}
            </header>
            <div className="inbox-notification-body">
              {activeCost.body || "这条降本提醒没有补充说明。"}
            </div>
            <div className="row gap-2 wrap">
              <Button asChild>
                <Link to={costNotificationRoute(activeCost)}>前往处理</Link>
              </Button>
              {!activeCost.read_at && (
                <Button
                  type="button"
                  variant="outline"
                  disabled={readCostNotification.isPending}
                  onClick={() => readCostNotification.mutate(activeCost.id)}
                >
                  标记已读
                </Button>
              )}
            </div>
          </article>
        )}
        {activePortrait && (
          <article className="inbox-card inbox-detail-card inbox-notification-detail">
            <header className="inbox-detail-heading">
              <div className="inbox-detail-kicker">
                <span>用户画像 · {activePortrait.kind}</span>
                <time>{formatTime(activePortrait.created_at)}</time>
              </div>
              <h2>{activePortrait.title}</h2>
              {!activePortrait.read_at && <span className="status">未读</span>}
            </header>
            <div className="inbox-notification-body">
              {activePortrait.body || "这条画像提醒没有补充说明。"}
            </div>
            <div className="row gap-2 wrap">
              <Button asChild>
                <Link to="/portraits/me">查看我的画像</Link>
              </Button>
              {!activePortrait.read_at && (
                <Button
                  type="button"
                  variant="outline"
                  disabled={readPortraitNotification.isPending}
                  onClick={() => readPortraitNotification.mutate(activePortrait.id)}
                >
                  标记已读
                </Button>
              )}
            </div>
            <Feedback error={readPortraitNotification.error} />
          </article>
        )}
        {activeEntry && <TaskCard key={activeKey} entry={activeEntry} done={tab === "done"} />}
        {!activeEntry && !activeNotification && !activePortrait && !activeCost && (
          <InboxDetailEmpty hasItems={currentCount > 0} />
        )}
      </section>
    </div>
  );
}
