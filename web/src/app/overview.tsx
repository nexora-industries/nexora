import {
  ArrowRight,
  Building2,
  CalendarDays,
  ChartNoAxesCombined,
  CheckCheck,
  ChevronRight,
  FileText,
  Folder,
  FolderOpen,
  LogIn,
  LogOut,
  type LucideIcon,
  ScanFace,
  Settings2,
  ShieldCheck,
  ShieldX,
  UserRound,
} from "lucide-react";
import { useQuery } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { Badge, Feedback } from "../components/common";
import { useLogs } from "../features/audit";
import { Permissions, type Props, useMembers } from "../features/members";
import { api, type Models } from "../lib/api";
import { labels, type nav } from "./nav";
import { Dipper, Starfield } from "./sky";

type Dashboard = Models["Dashboard"];
type InboxEntry = Dashboard["pending_tasks"][number];

const homeIcons: Record<string, LucideIcon> = {
  "cost.manage": ChartNoAxesCombined,
  "portraits.admin": ScanFace,
};

function relativeTime(value: string) {
  const date = new Date(value);
  const seconds = Math.round((date.getTime() - Date.now()) / 1000);
  const formatter = new Intl.RelativeTimeFormat("zh-CN", { numeric: "auto" });
  if (Math.abs(seconds) < 60) return "刚刚";
  const minutes = Math.round(seconds / 60);
  if (Math.abs(minutes) < 60) return formatter.format(minutes, "minute");
  const hours = Math.round(minutes / 60);
  if (Math.abs(hours) < 24) return formatter.format(hours, "hour");
  const days = Math.round(hours / 24);
  if (Math.abs(days) < 7) return formatter.format(days, "day");
  return date.toLocaleDateString("zh-CN", { month: "2-digit", day: "2-digit" });
}

function readableTitle(value: string) {
  return value.replace(/\s*\d{10,}$/g, "").trim() || value;
}

function activityText(action: string) {
  if (labels[action]) return labels[action];
  if (action === "portrait.view.overview") return "查看了用户画像";
  const [resource, verb] = action.split(".");
  const resources: Record<string, string> = {
    portrait: "用户画像",
    user: "成员",
    role: "角色权限",
    project: "项目",
    repository: "代码库",
    knowledge: "知识内容",
  };
  const verbs: Record<string, string> = {
    view: "查看了",
    create: "创建了",
    update: "更新了",
    delete: "删除了",
  };
  if (resources[resource] && verbs[verb]) return `${verbs[verb]}${resources[resource]}`;
  return "完成了一项操作";
}

function SummaryHeading({ title, to, action }: { title: string; to: string; action: string }) {
  return (
    <div className="summary-heading">
      <h2>{title}</h2>
      <Link to={to}>
        {action} <ChevronRight size={14} />
      </Link>
    </div>
  );
}

function Recent() {
  const logs = useLogs({});
  return (
    <section className="summary recent-activity">
      <SummaryHeading title="最近操作" to="/admin/audit" action="全部日志" />
      <Feedback error={logs.error} loading={logs.isPending} />
      {logs.data?.length === 0 && <p className="summary-empty">暂无操作记录</p>}
      <div className="activity-list">
        {logs.data?.slice(0, 5).map((log) => {
          const denied = log.result === "denied";
          const Icon = denied
            ? ShieldX
            : log.action === "sessions.login"
              ? LogIn
              : log.action === "sessions.logout"
                ? LogOut
                : Settings2;
          return (
            <div className="summary-line activity-line" key={log.id}>
              <span className={denied ? "activity rejected" : "activity"}>
                <Icon size={15} />
              </span>
              <div className="activity-copy">
                <p>
                  <strong>{log.actor}</strong>
                  <span>{activityText(log.action)}</span>
                  {denied && <span className="negative">（已拒绝）</span>}
                </p>
                <time
                  dateTime={log.created_at}
                  title={new Date(log.created_at).toLocaleString("zh-CN")}
                >
                  {relativeTime(log.created_at)}
                </time>
              </div>
            </div>
          );
        })}
      </div>
    </section>
  );
}

function Members() {
  const members = useMembers();
  return (
    <section className="summary members-panel">
      <SummaryHeading
        title={members.data ? `空间成员 (${members.data.length})` : "空间成员"}
        to="/admin/users"
        action="用户管理"
      />
      <Feedback error={members.error} loading={members.isPending} />
      {members.data?.length === 0 && <p className="summary-empty">暂无成员</p>}
      {members.data?.slice(0, 5).map((member) => (
        <div className="summary-line" key={member.id}>
          <span className="avatar">{member.name[0]}</span>
          <div className="flex-1 min-w-0">
            <strong className="block truncate">{member.name}</strong>
            <span className="muted text-xs block truncate">{member.roles.join("、") || "未分配角色"}</span>
          </div>
          <Badge active={member.active} />
        </div>
      ))}
    </section>
  );
}

function Personal({ me }: Props) {
  return (
    <section className="summary personal">
      <div className="summary-heading">
        <h2>我的工作空间</h2>
      </div>
      <div className="summary-line">
        <Building2 size={17} />
        当前租户<strong>{me.tenant}</strong>
      </div>
      <div className="summary-line">
        <UserRound size={17} />
        登录账号<strong>{me.username}</strong>
      </div>
      <div className="summary-line">
        <ShieldCheck size={17} />
        我的角色<strong>{me.roles.join("、") || "未分配角色"}</strong>
      </div>
    </section>
  );
}

function dueText(value: string) {
  const date = new Date(value);
  const today = new Date();
  const start = new Date(today.getFullYear(), today.getMonth(), today.getDate()).getTime();
  const day = new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
  const days = Math.round((day - start) / 86_400_000);
  const time = date.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false });
  if (days === 0) return `今天 ${time}`;
  if (days === 1) return `明天 ${time}`;
  if (days === -1) return `昨天 ${time}`;
  return date.toLocaleDateString("zh-CN", { month: "long", day: "numeric" });
}

function WorkTask({ entry }: { entry: InboxEntry }) {
  const overdue = entry.task.due_at ? new Date(entry.task.due_at).getTime() < Date.now() : false;
  return (
    <Link
      to="/inbox"
      className="work-task"
      title={`${entry.record_title || entry.task.node_name} · 任务编号 ${entry.task.id}`}
    >
      <span className="work-task-main">
        <FileText size={17} aria-hidden="true" />
        <strong>{readableTitle(entry.record_title || entry.task.node_name)}</strong>
        <small>
          {readableTitle(entry.project_name)} · {entry.task.flow_name}
          {entry.record_title ? ` / ${entry.task.node_name}` : ""}
        </small>
      </span>
      <span className="work-due">
        {entry.task.due_at ? (
          <time dateTime={entry.task.due_at} title={new Date(entry.task.due_at).toLocaleString("zh-CN")}>
            {dueText(entry.task.due_at)}
          </time>
        ) : (
          "无截止时间"
        )}
      </span>
      <span className={overdue ? "work-status overdue" : "work-status"}>{overdue ? "已逾期" : "待处理"}</span>
      <span className="work-task-action">
        处理 <ChevronRight size={14} />
      </span>
    </Link>
  );
}

function MyWork({
  dashboard,
  error,
  loading,
}: {
  dashboard?: Dashboard;
  error: Error | null;
  loading: boolean;
}) {
  const flowAnomalies = (dashboard?.anomalous_flows ?? []) as {
    instance_id?: string;
    project_id?: string;
    project?: string;
    flow_name?: string;
    current_node?: string | null;
  }[];
  const agentAnomalies = (dashboard?.agent_anomalies ?? []) as {
    task_id?: string;
    instance_id?: string;
    project_id?: string;
    project?: string;
    flow_name?: string;
    node_name?: string;
    reason?: string | null;
  }[];
  const tasks = [...(dashboard?.pending_tasks ?? []), ...(dashboard?.due_tasks ?? [])]
    .filter(
      (entry, index, all) => all.findIndex((candidate) => candidate.task.id === entry.task.id) === index,
    )
    .sort((a, b) => {
      if (!a.task.due_at) return b.task.due_at ? 1 : 0;
      if (!b.task.due_at) return -1;
      return new Date(a.task.due_at).getTime() - new Date(b.task.due_at).getTime();
    });
  return (
    <section className="summary work-board">
      <SummaryHeading title="我的工作" to="/inbox" action="查看全部" />
      <Feedback error={error} loading={loading} />
      {dashboard && (
        <>
          <dl className="work-stats" aria-label="工作统计">
            <div className="work-pending">
              <dt>待办任务</dt>
              <dd>{dashboard.pending_count}</dd>
            </div>
            <div className="work-overdue">
              <dt>已逾期</dt>
              <dd className={dashboard.overdue_count > 0 ? "negative" : undefined}>
                {dashboard.overdue_count}
              </dd>
            </div>
            <div className="work-running">
              <dt>运行中流程</dt>
              <dd>{dashboard.running_flows}</dd>
            </div>
          </dl>
          {tasks.length > 0 && (
            <div className="work-task-list">
              <div className="work-task-head" aria-hidden="true">
                <span>任务 / 项目</span>
                <span>截止时间</span>
                <span>状态</span>
                <span>操作</span>
              </div>
              {tasks.slice(0, 5).map((entry) => (
                <WorkTask entry={entry} key={entry.task.id} />
              ))}
            </div>
          )}
          {!tasks.length && !flowAnomalies.length && !agentAnomalies.length && (
            <p className="summary-empty">
              <CheckCheck size={24} /> 暂无待办任务
            </p>
          )}
          {(flowAnomalies.length > 0 || agentAnomalies.length > 0) && (
            <div className="work-alerts">
              {flowAnomalies.slice(0, 2).map((flow) => (
                <Link key={flow.instance_id} to={flow.project_id ? `/projects/${flow.project_id}` : "/inbox"}>
                  <ShieldX size={15} />
                  <span>
                    <strong>{flow.flow_name || "异常流程"}</strong>
                    <small>
                      {flow.project} · {flow.current_node || "无待办节点"}
                    </small>
                  </span>
                  <ChevronRight size={14} />
                </Link>
              ))}
              {agentAnomalies.slice(0, 2).map((anomaly) => (
                <Link key={anomaly.task_id} to="/inbox">
                  <ShieldX size={15} />
                  <span>
                    <strong>{anomaly.flow_name || "智能体执行异常"}</strong>
                    <small>{anomaly.reason || anomaly.node_name || "执行失败"}</small>
                  </span>
                  <ChevronRight size={14} />
                </Link>
              ))}
            </div>
          )}
        </>
      )}
    </section>
  );
}

function RecentProjects({ projects }: { projects: Dashboard["recent_projects"] }) {
  return (
    <section className="summary recent-projects">
      <SummaryHeading title="最近项目" to="/projects" action="项目空间" />
      {projects.slice(0, 4).map((project) => (
        <Link
          className="summary-line project-line"
          key={project.id}
          to={`/projects/${project.id}`}
          title={project.name}
        >
          <span className="project-icon">
            <Folder size={22} fill="currentColor" strokeWidth={1.5} />
          </span>
          <span className="project-copy">
            <strong>{readableTitle(project.name)}</strong>
            <small>{project.template_name}</small>
          </span>
          <time dateTime={project.updated_at}>{relativeTime(project.updated_at)}</time>
        </Link>
      ))}
      {projects.length === 0 && <p className="summary-empty">暂无最近项目</p>}
    </section>
  );
}

export function Shortcuts({ items }: { items: typeof nav }) {
  return (
    <div className="shortcuts">
      {items.map((item) => (
        <Link key={item.key} to={item.path} className="shortcut" data-item={item.key}>
          <span>
            <item.icon size={20} />
          </span>
          {item.name}
        </Link>
      ))}
    </div>
  );
}

export function Overview({ me, items }: Props & { items: typeof nav }) {
  const today = new Date();
  const audit = me.permissions.includes("audit");
  const users = me.permissions.includes("users");
  const dashboard = useQuery({
    queryKey: ["dashboard"],
    queryFn: async () => (await api.GET("/api/v1/dashboard")).data,
  });
  const hour = today.getHours();
  const greeting = hour < 6 ? "夜深了" : hour < 11 ? "早上好" : hour < 14 ? "中午好" : hour < 18 ? "下午好" : "晚上好";
  return (
    <div className="overview">
      <section className="welcome sky">
        <Starfield />
        <Dipper />
        <div className="welcome-content">
          <div className="welcome-date">
            <CalendarDays size={15} />
            {today.toLocaleDateString("zh-CN", { year: "numeric", month: "long", day: "numeric" })}
            <span>{today.toLocaleDateString("zh-CN", { weekday: "long" })}</span>
          </div>
          <h1 title={me.name}>{greeting}，{me.name}</h1>
          <div className="welcome-actions">
            <Link to="/inbox">
              查看待办 <ArrowRight size={16} />
            </Link>
            <Link to="/projects">
              <FolderOpen size={16} /> 进入项目空间
            </Link>
          </div>
        </div>
      </section>
      <div className="summaries">
        <div className="home-primary">
          <MyWork dashboard={dashboard.data} error={dashboard.error} loading={dashboard.isPending} />
          {audit ? <Recent /> : <Personal me={me} />}
        </div>
        <div className="home-secondary">
          {items.length > 0 && (
            <section className="summary launchpad">
              {me.permissions.includes("admin") ? (
                <SummaryHeading title="常用应用" to="/admin" action="系统管理" />
              ) : (
                <div className="summary-heading">
                  <h2>常用应用</h2>
                </div>
              )}
              <Shortcuts items={items.map((item) => ({ ...item, icon: homeIcons[item.key] ?? item.icon }))} />
            </section>
          )}
          {dashboard.data && <RecentProjects projects={dashboard.data.recent_projects} />}
          {users ? (
            <Members />
          ) : audit ? (
            <Personal me={me} />
          ) : (
            <section className="summary">
              <div className="summary-heading">
                <h2>我的权限</h2>
              </div>
              <Permissions items={me.permissions} />
            </section>
          )}
        </div>
      </div>
    </div>
  );
}
