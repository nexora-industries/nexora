import { useQuery } from "@tanstack/react-query";
import {
  Archive,
  ArrowRight,
  CalendarDays,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  CircleAlert,
  Clock3,
  FileText,
  Files,
  LayoutGrid,
  List,
  ListTree,
  PanelsTopLeft,
  Settings2,
  ShieldCheck,
  TriangleAlert,
  UserRound,
  UsersRound,
} from "lucide-react";
import { type ReactNode, useState } from "react";
import { Link } from "react-router-dom";
import { Feedback } from "../components/common";
import { api, type Models } from "../lib/api";
import { displayModeLabel, formatTime, roleLabels, statusLabels } from "../lib/fields";

type Plan = Models["PlanOverview"];
type View = Models["ViewSummary"];

const planStateLabels: Record<string, string> = {
  planned: "已排期",
  scheduled: "已排期",
  unscheduled: "待排期",
  tentative: "待定",
  in_progress: "进行中",
  at_risk: "有风险",
  overdue: "已逾期",
  done: "已完成",
  condition_met: "条件达成",
};

function formatDay(value?: string | null) {
  // Planned days are calendar dates, independent of the browser's time zone.
  return value ? value.slice(5).replace("-", "/") : "待定";
}

function formatRecent(value: string) {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString("zh-CN", {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
}

function SectionHead({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <div className="overview-section-head">
      <h2>{title}</h2>
      {children}
    </div>
  );
}

function ProjectSummary({
  detail,
  viewCount,
  riskCount,
}: {
  detail: Models["ProjectDetail"];
  viewCount?: number;
  riskCount?: number;
}) {
  const suffix = detail.name.match(/^(.+?\D)(\s*\d{10,})$/);
  const stats = [
    { title: "项目记录", count: detail.record_count, icon: Files, tone: "blue" },
    { title: "业务视图", count: viewCount, icon: LayoutGrid, tone: "violet" },
    { title: "项目成员", count: detail.member_count, icon: UsersRound, tone: "teal" },
    { title: "计划风险", count: riskCount, icon: TriangleAlert, tone: "amber" },
  ];
  return (
    <section className="overview-command" aria-labelledby="project-overview-title">
      <div className="overview-banner">
        <div className="overview-title-line">
          <h2 id="project-overview-title">
            {suffix?.[1] ?? detail.name}
            {suffix && <span>{suffix[2]}</span>}
          </h2>
          <span className={detail.archived ? "overview-status is-archived" : "overview-status"}>
            {detail.archived && <Archive size={13} />}
            {detail.archived ? "已归档" : "进行中"}
          </span>
        </div>
        {detail.description && <p className="overview-description">{detail.description}</p>}
        <div className="overview-facts">
          <span>
            <PanelsTopLeft size={15} /> {detail.template_name} · v{detail.template_version}
          </span>
          <span>
            <UserRound size={15} /> {roleLabels[detail.role] ?? detail.role}
          </span>
          <span>
            <Clock3 size={15} />
            <time dateTime={detail.updated_at}>{formatTime(detail.updated_at)} 更新</time>
          </span>
        </div>
        <Link
          to={`/projects/${detail.id}/settings`}
          className="overview-settings-link"
          aria-label="项目设置"
        >
          <Settings2 size={16} />
          <span>项目设置</span>
        </Link>
      </div>
      <div className="overview-stat-strip">
        {stats.map(({ title, count, icon: Icon, tone }) => (
          <div className="overview-stat" data-tone={tone} key={title}>
            <span className="overview-symbol">
              <Icon size={23} />
            </span>
            <span>{title}</span>
            <strong>{count ?? "—"}</strong>
          </div>
        ))}
      </div>
    </section>
  );
}

function PlanProgress({ plan }: { plan: Plan }) {
  const { summary } = plan;
  const href = `/projects/${plan.project_id}/plan`;
  if (!summary.total_items) {
    const editable = plan.can_manage && !plan.archived;
    return (
      <section className="overview-section overview-plan-empty" aria-label="项目计划">
        <SectionHead title="项目计划" />
        <p>
          {editable ? (
            <>
              设定阶段和里程碑，
              <br />
              跟踪项目进度与风险。
            </>
          ) : (
            "暂无可见的计划项"
          )}
        </p>
        <Link to={href} className="overview-empty-action">
          {editable ? "建立计划" : "查看计划"} <ArrowRight size={15} />
        </Link>
      </section>
    );
  }

  const completion = Math.round((summary.done_items / summary.total_items) * 100);
  const keyItems = plan.items
    .filter((item) => item.item_type === "stage" || item.item_type === "milestone")
    .sort((a, b) => {
      if (a.done !== b.done) return Number(a.done) - Number(b.done);
      return (a.planned_end ?? "9999-12-31").localeCompare(b.planned_end ?? "9999-12-31");
    })
    .slice(0, 4);
  return (
    <section className="overview-section overview-plan" aria-label="计划进展">
      <SectionHead title="计划进展">
        <Link to={href} className="overview-link">
          查看完整计划 <ChevronRight size={15} />
        </Link>
      </SectionHead>
      <div className="overview-plan-progress">
        <strong>{completion}%</strong>
        <span>
          已完成 {summary.done_items} / {summary.total_items} 项
        </span>
        <span>{summary.unscheduled_items} 项待排期</span>
        <progress aria-label="项目计划完成度" value={completion} max={100} />
      </div>
      {keyItems.map((item) => (
        <Link to={href} className="overview-stage" key={item.id} data-state={item.state}>
          <span className="overview-stage-body">
            <strong title={item.title}>{item.title}</strong>
            <span>
              {item.item_type === "stage" ? "阶段" : "里程碑"} · {item.owner_name || "未指派负责人"}
            </span>
          </span>
          <span className="overview-stage-date">
            <CalendarDays size={14} />
            {formatDay(item.planned_start)} — {formatDay(item.planned_end)}
          </span>
          <span className="overview-stage-state">{planStateLabels[item.state] ?? item.state}</span>
        </Link>
      ))}
    </section>
  );
}

function PlanRisks({ plan }: { plan: Plan }) {
  const { summary } = plan;
  const risks = [...plan.risks]
    .sort((a, b) => Number(b.severity === "blocker") - Number(a.severity === "blocker"))
    .slice(0, 3);
  return (
    <section className="overview-section overview-attention" aria-label="需要关注">
      <SectionHead title="需要关注">
        <Link to={`/projects/${plan.project_id}/plan`} className="overview-link">
          查看计划 <ChevronRight size={15} />
        </Link>
      </SectionHead>
      <div className="overview-risk-stats">
        <span>
          阻塞<strong>{summary.blocker_count}</strong>
        </span>
        <span>
          逾期<strong>{summary.overdue_count}</strong>
        </span>
        <span>
          预警<strong>{summary.warning_count}</strong>
        </span>
      </div>
      {!summary.risk_count && (
        <p className="overview-health">
          <ShieldCheck size={18} /> 当前计划暂无风险
        </p>
      )}
      {risks.map((risk) => (
        <Link
          to={`/projects/${plan.project_id}/plan`}
          className="overview-risk"
          data-severity={risk.severity}
          key={`${risk.item_id}-${risk.kind}-${risk.predecessor_id ?? ""}`}
        >
          <CircleAlert size={16} />
          <span>
            <strong>{risk.item_title}</strong>
            <small>{risk.message}</small>
          </span>
          <ChevronRight size={15} />
        </Link>
      ))}
    </section>
  );
}

const pageSize = 6;

function RecentRecords({
  plan,
  views,
  recordCount,
}: {
  plan: Plan;
  views: View[];
  recordCount: number;
}) {
  const [filter, setFilter] = useState("");
  const [page, setPage] = useState(1);
  const selected = views.find((view) => view.key === filter);
  const records = plan.record_options
    .filter((record) => !selected || record.view_key === selected.key)
    .sort((a, b) => b.updated_at.localeCompare(a.updated_at));
  const pageCount = Math.ceil(records.length / pageSize);
  const current = Math.min(page, pageCount || 1);
  const start = (current - 1) * pageSize;
  const view = selected ?? views[0];
  const partial = plan.record_options.length < recordCount;

  return (
    <section className="overview-section overview-activity" aria-label="最近动态">
      <SectionHead title="最近动态">
        {views.length > 1 && (
          <span className="overview-filter">
            <select
              aria-label="按业务视图筛选最近动态"
              value={selected?.key ?? ""}
              onChange={(event) => {
                setFilter(event.target.value);
                setPage(1);
              }}
            >
              <option value="">全部视图</option>
              {views.map((item) => (
                <option key={item.key} value={item.key}>
                  {item.name}
                </option>
              ))}
            </select>
            <ChevronDown size={15} />
          </span>
        )}
      </SectionHead>
      {records.length === 0 ? (
        <div className="overview-inline-empty">
          <FileText size={26} />
          <p>{selected ? "此视图暂无最近动态" : "暂无可见的记录"}</p>
          {view && (
            <Link to={`/projects/${plan.project_id}/views/${view.key}`} className="overview-link">
              进入{view.name} <ArrowRight size={15} />
            </Link>
          )}
        </div>
      ) : (
        <>
          <div className="overview-record-head" aria-hidden="true">
            <span>记录名称</span>
            <span>所属视图</span>
            <span>状态</span>
            <span>更新时间</span>
          </div>
          {records.slice(start, start + pageSize).map((record) => (
            <Link
              key={record.id}
              to={`/projects/${plan.project_id}/views/${record.view_key}?record=${record.id}`}
              className="overview-record"
              title={record.title}
            >
              <span className="overview-record-title">
                <FileText size={17} />
                <strong>{record.title || "未命名记录"}</strong>
                <small>v{record.revision}</small>
              </span>
              <span className="overview-record-view">{record.view_name}</span>
              <span className="overview-record-status" data-state={record.status}>
                {statusLabels[record.status] ?? record.status}
              </span>
              <time dateTime={record.updated_at} title={formatTime(record.updated_at)}>
                {formatRecent(record.updated_at)}
              </time>
              <ChevronRight size={15} />
            </Link>
          ))}
          <div className="overview-pagination">
            <span aria-live="polite">
              {partial ? "最近可见" : "共"} {records.length} 条记录
            </span>
            {pageCount > 1 && (
              <>
                <button
                  type="button"
                  aria-label="上一页"
                  disabled={current === 1}
                  onClick={() => setPage(current - 1)}
                >
                  <ChevronLeft size={16} />
                </button>
                <span aria-current="page">
                  {current} / {pageCount}
                </span>
                <button
                  type="button"
                  aria-label="下一页"
                  disabled={current === pageCount}
                  onClick={() => setPage(current + 1)}
                >
                  <ChevronRight size={16} />
                </button>
              </>
            )}
          </div>
        </>
      )}
    </section>
  );
}

function BusinessViews({ views, projectId }: { views: View[]; projectId: string }) {
  return (
    <section className="overview-section overview-views" aria-label="业务视图">
      <SectionHead title="业务视图" />
      {views.length === 0 && <p className="muted text-sm">当前角色没有可查看的视图。</p>}
      <div className="overview-view-list">
        {views.map((view) => {
          const Icon = view.display === "grid" ? LayoutGrid : view.display === "tree" ? ListTree : List;
          return (
            <Link
              key={view.key}
              to={`/projects/${projectId}/views/${view.key}`}
              className="overview-view-link"
              title={view.description || view.name}
            >
              <span className="overview-symbol">
                <Icon size={18} />
              </span>
              <strong>{view.name}</strong>
              <small>{displayModeLabel(view.display)}</small>
              <ChevronRight size={15} />
            </Link>
          );
        })}
      </div>
    </section>
  );
}

function Members({ projectId }: { projectId: string }) {
  const members = useQuery({
    queryKey: ["project-members", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/members", { params: { path: { id: projectId } } })).data,
  });
  return (
    <section className="overview-section overview-team" aria-label="项目成员">
      <SectionHead title="项目成员">
        <Link to={`/projects/${projectId}/settings/members`} className="overview-link">
          管理成员 <ChevronRight size={15} />
        </Link>
      </SectionHead>
      <Feedback error={members.error} loading={members.isPending} />
      {members.data?.slice(0, 5).map((member) => (
        <div className="overview-member-row" key={member.id}>
          <span className="avatar">{member.name[0]}</span>
          <strong>{member.name}</strong>
          <small>@{member.username}</small>
          <span className="overview-member-role">{roleLabels[member.role] ?? member.role}</span>
        </div>
      ))}
      {members.data?.length === 0 && <p className="muted text-sm">暂无成员</p>}
    </section>
  );
}

export function ProjectOverviewPage({ projectId }: { projectId: string }) {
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
  const plan = useQuery({
    queryKey: ["project-plan-overview", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/plan", { params: { path: { id: projectId } } })).data,
  });
  const detail = project.data;
  if (!detail) return <Feedback error={project.error} loading={project.isPending} />;
  const hasPlan = Boolean(plan.data?.summary.total_items);

  return (
    <div className="overview-page project-overview">
      <ProjectSummary
        detail={detail}
        viewCount={views.data?.length}
        riskCount={plan.data?.summary.risk_count}
      />
      {plan.data?.visibility?.partial && (
        <p className="overview-visibility">{plan.data.visibility.note}</p>
      )}
      <div className="overview-workspace">
        <div className="overview-primary">
          <Feedback error={plan.error} loading={plan.isPending} />
          {plan.data && hasPlan && <PlanProgress plan={plan.data} />}
          {plan.data && (
            <RecentRecords
              key={projectId}
              plan={plan.data}
              views={views.data ?? []}
              recordCount={detail.record_count}
            />
          )}
        </div>
        <div className="overview-secondary">
          {plan.data && (hasPlan ? <PlanRisks plan={plan.data} /> : <PlanProgress plan={plan.data} />)}
          <Feedback error={views.error} loading={views.isPending} />
          {views.data && <BusinessViews projectId={projectId} views={views.data} />}
          <Members projectId={projectId} />
        </div>
      </div>
      <p className="overview-created">项目创建于 {formatTime(detail.created_at)}</p>
    </div>
  );
}
