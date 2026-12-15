import {
  ArrowRight,
  Building2,
  CalendarDays,
  ChevronRight,
  LogIn,
  LogOut,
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
import { api } from "../lib/api";
import { labels, type nav } from "./nav";
import { Dipper, Starfield } from "./sky";

function Recent() {
  const logs = useLogs({});
  return (
    <section className="summary">
      <div className="row">
        <h2>最近操作</h2>
        <Link to="/admin/audit">
          全部日志 <ChevronRight size={14} />
        </Link>
      </div>
      <Feedback error={logs.error} loading={logs.isPending} />
      {logs.data?.length === 0 && <p className="muted py-6">暂无操作记录</p>}
      {logs.data?.slice(0, 12).map((log) => {
        const denied = log.result === "denied";
        const Icon = denied
          ? ShieldX
          : log.action === "sessions.login"
            ? LogIn
            : log.action === "sessions.logout"
              ? LogOut
              : Settings2;
        return (
          <div className="summary-line" key={log.id}>
            <span className={denied ? "activity rejected" : "activity"}>
              <Icon size={16} />
            </span>
            <strong className="truncate">{log.actor}</strong>
            <span className="muted truncate">{labels[log.action] ?? log.action}</span>
            {denied && <span className="negative">拒绝</span>}
            <time dateTime={log.created_at} title={new Date(log.created_at).toLocaleString("zh-CN")}>
              {new Date(log.created_at).toLocaleString("zh-CN", {
                month: "2-digit",
                day: "2-digit",
                hour: "2-digit",
                minute: "2-digit",
                hour12: false,
              })}
            </time>
          </div>
        );
      })}
    </section>
  );
}
function Members() {
  const members = useMembers();
  return (
    <section className="summary">
      <div className="row">
        <h2>空间成员 {members.data && <span className="count">{members.data.length}</span>}</h2>
        <Link to="/admin/users">
          用户管理 <ChevronRight size={14} />
        </Link>
      </div>
      <Feedback error={members.error} loading={members.isPending} />
      {members.data?.slice(0, 12).map((m) => (
        <div className="summary-line" key={m.id}>
          <span className="avatar">{m.name[0]}</span>
          <div className="flex-1 min-w-0">
            <strong className="block truncate">{m.name}</strong>
            <span className="muted text-xs block truncate">{m.roles.join("、") || "未分配角色"}</span>
          </div>
          <Badge active={m.active} />
        </div>
      ))}
    </section>
  );
}
function Personal({ me }: Props) {
  return (
    <section className="summary personal">
      <div className="row">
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
function MyWork() {
  const data = useQuery({
    queryKey: ["dashboard"],
    queryFn: async () => (await api.GET("/api/v1/dashboard")).data,
  });
  if (data.isError) return <Feedback error={data.error} />;
  const dashboard = data.data;
  if (!dashboard) return null;
  const flowAnomalies = dashboard.anomalous_flows as {
    instance_id?: string;
    project_id?: string;
    project?: string;
    flow_name?: string;
    current_node?: string | null;
  }[];
  const agentAnomalies = dashboard.agent_anomalies as {
    task_id?: string;
    instance_id?: string;
    project_id?: string;
    project?: string;
    flow_name?: string;
    node_name?: string;
    reason?: string | null;
  }[];
  if (
    dashboard.pending_count === 0 &&
    dashboard.recent_projects.length === 0 &&
    dashboard.due_tasks.length === 0 &&
    flowAnomalies.length === 0 &&
    agentAnomalies.length === 0
  )
    return null;
  return (
    <section className="summary work-board">
      <div className="row">
        <h2>我的工作</h2>
        <Link to="/inbox">
          收件箱 <ChevronRight size={14} />
        </Link>
      </div>
      <div className="work-line">
        <span className="count">待办 {dashboard.pending_count}</span>
        <span className="count">逾期 {dashboard.overdue_count}</span>
        <span className="count">运行中流程 {dashboard.running_flows}</span>
      </div>
      {dashboard.pending_tasks.slice(0, 4).map((entry) => (
        <div className="summary-line" key={entry.task.id}>
          <strong className="truncate">{entry.task.flow_name}</strong>
          <span className="muted truncate">
            {entry.task.node_name} · {entry.project_name}
          </span>
          {entry.record_title && <span className="truncate">{entry.record_title}</span>}
          <Link to="/inbox">处理</Link>
        </div>
      ))}
      {dashboard.due_tasks.length > 0 && (
        <>
          <h3>临期事项</h3>
          {dashboard.due_tasks.map((entry) => (
            <div className="summary-line" key={entry.task.id}>
              <strong className="truncate">{entry.task.node_name}</strong>
              <span className="muted truncate">
                {entry.project_name} · {entry.task.flow_name}
              </span>
              {entry.task.due_at && (
                <time dateTime={entry.task.due_at}>
                  {new Date(entry.task.due_at).toLocaleString("zh-CN", {
                    month: "2-digit",
                    day: "2-digit",
                    hour: "2-digit",
                    minute: "2-digit",
                    hour12: false,
                  })}
                </time>
              )}
              <Link to="/inbox">处理</Link>
            </div>
          ))}
        </>
      )}
      {flowAnomalies.length > 0 && (
        <>
          <h3>异常流程</h3>
          {flowAnomalies.map((flow) => (
            <div className="summary-line" key={flow.instance_id}>
              <strong className="truncate">{flow.flow_name}</strong>
              <span className="muted truncate">
                {flow.project} · {flow.current_node || "无待办节点"}
              </span>
              {flow.project_id && (
                <Link to={`/projects/${flow.project_id}`}>查看</Link>
              )}
            </div>
          ))}
        </>
      )}
      {agentAnomalies.length > 0 && (
        <>
          <h3>智能体异常</h3>
          {agentAnomalies.map((anomaly) => (
            <div className="summary-line" key={anomaly.task_id}>
              <strong className="truncate">{anomaly.flow_name}</strong>
              <span className="muted truncate">
                {anomaly.project} · {anomaly.node_name}
              </span>
              <span className="negative truncate">{anomaly.reason || "执行失败"}</span>
              <Link to="/inbox">处理</Link>
            </div>
          ))}
        </>
      )}
      {dashboard.recent_projects.length > 0 && (
        <div className="work-projects">
          {dashboard.recent_projects.map((project) => (
            <Link key={project.id} to={`/projects/${project.id}`}>
              {project.name}
              <ChevronRight size={13} />
            </Link>
          ))}
        </div>
      )}
    </section>
  );
}
export function Shortcuts({ items }: { items: typeof nav }) {
  return (
    <div className="shortcuts">
      {items.map((m) => (
        <Link key={m.key} to={m.path} className="shortcut" data-item={m.key}>
          <span>
            <m.icon size={20} />
          </span>
          {m.name}
          <ArrowRight size={15} />
        </Link>
      ))}
    </div>
  );
}
export function Overview({ me, items }: Props & { items: typeof nav }) {
  const today = new Date();
  const audit = me.permissions.includes("audit");
  const users = me.permissions.includes("users");
  return (
    <div className="overview">
      <section className="welcome sky">
        <Starfield />
        <Dipper />
        <div className="flex gap-2 items-center">
          <CalendarDays size={15} />
          {today.toLocaleDateString("zh-CN", {
            year: "numeric",
            month: "long",
            day: "numeric",
          })}{" "}
          {today.toLocaleDateString("zh-CN", { weekday: "long" })}
        </div>
        <h1>你好，{me.name}</h1>
        <p>
          {me.tenant} <span> / </span> {me.roles.join("、") || "未分配角色"}
        </p>
      </section>
      {items.length > 0 && (
        <section className="launchpad">
          <h2>快捷入口</h2>
          <Shortcuts items={items} />
        </section>
      )}
      <MyWork />
      <div className="summaries">
        {audit ? <Recent /> : <Personal me={me} />}
        {users ? (
          <Members />
        ) : audit ? (
          <Personal me={me} />
        ) : (
          <section className="summary">
            <div className="row">
              <h2>我的权限</h2>
            </div>
            <Permissions items={me.permissions} />
          </section>
        )}
      </div>
    </div>
  );
}
