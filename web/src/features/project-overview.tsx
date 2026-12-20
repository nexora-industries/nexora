import { useQuery } from "@tanstack/react-query";
import {
  Archive,
  ArrowRight,
  CalendarDays,
  ChartGantt,
  ChevronRight,
  CircleAlert,
  CircleDashed,
  FileText,
  FolderOpen,
  LayoutGrid,
  List,
  ListTree,
  Settings2,
  ShieldCheck,
} from "lucide-react";
import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { Feedback } from "../components/common";
import { api, type Models } from "../lib/api";
import { displayModes, formatTime, roleLabels, roles, statusLabels } from "../lib/fields";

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

const planTypeLabels: Record<string, string> = {
  stage: "阶段",
  milestone: "里程碑",
  record: "记录",
  node: "节点",
};

function displayLabel(value: string) {
  return displayModes.find((mode) => mode.value === value)?.label ?? value;
}

function formatDay(value?: string | null) {
  if (!value) return "待定";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleDateString("zh-CN", { month: "2-digit", day: "2-digit" });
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

function SectionHead({
  title,
  description,
  action,
}: {
  title: string;
  description?: string;
  action?: ReactNode;
}) {
  return (
    <div className="overview-section-head">
      <div>
        <h2>{title}</h2>
        {description && <p>{description}</p>}
      </div>
      {action}
    </div>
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
  const members = useQuery({
    queryKey: ["project-members", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/members", { params: { path: { id: projectId } } })).data,
  });
  const plan = useQuery({
    queryKey: ["project-plan-overview", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/plan", { params: { path: { id: projectId } } })).data,
  });

  const detail: Models["ProjectDetail"] | undefined = project.data;
  const memberGroups = roles
    .map((role) => ({
      role,
      label: roleLabels[role] ?? role,
      members: (members.data ?? []).filter((member) => member.role === role),
    }))
    .filter((group) => group.members.length > 0);
  const memberRoles = new Map(
    memberGroups.flatMap((group) => group.members.map((member) => [member.id, group.label])),
  );
  const summary = plan.data?.summary;
  const hasPlan = Boolean(summary?.total_items);
  const completion = summary?.total_items
    ? Math.round((summary.done_items / summary.total_items) * 100)
    : 0;
  const keyItems = (plan.data?.items ?? [])
    .filter((item) => item.item_type === "stage" || item.item_type === "milestone")
    .sort((a, b) => {
      if (a.done !== b.done) return Number(a.done) - Number(b.done);
      return (a.planned_end ?? "9999-12-31").localeCompare(b.planned_end ?? "9999-12-31");
    })
    .slice(0, 4);
  const risks = [...(plan.data?.risks ?? [])]
    .sort((a, b) => Number(b.severity === "blocker") - Number(a.severity === "blocker"))
    .slice(0, 3);
  const recentRecords = [...(plan.data?.record_options ?? [])]
    .sort((a, b) => b.updated_at.localeCompare(a.updated_at))
    .slice(0, 6);
  const firstView = views.data?.[0];

  return (
    <>
      <Feedback error={project.error ?? views.error} loading={project.isPending} />
      {detail && (
        <div className="overview-page">
          <section className="overview-command" aria-labelledby="project-overview-title">
            <div className="overview-command-main">
              <div className="overview-project">
                <span className="overview-project-cover">{detail.name[0] || "项"}</span>
                <div className="overview-project-main">
                  <div className="overview-title-line">
                    <h2 id="project-overview-title">{detail.name}</h2>
                    <span className={`overview-status${detail.archived ? " is-archived" : ""}`}>
                      {detail.archived ? <Archive size={13} /> : <FolderOpen size={13} />}
                      {detail.archived ? "已归档" : "进行中"}
                    </span>
                  </div>
                  <p
                    className={
                      detail.description ? "overview-description" : "overview-description muted"
                    }
                  >
                    {detail.description || "暂无项目描述"}
                  </p>
                </div>
              </div>
              <Link to={`/projects/${projectId}/settings`} className="overview-settings-link">
                <Settings2 size={16} />
                项目设置
              </Link>
            </div>
            <dl className="overview-facts">
              <div>
                <dt>项目模板</dt>
                <dd>
                  {detail.template_name} · v{detail.template_version}
                </dd>
              </div>
              <div>
                <dt>我的角色</dt>
                <dd>{roleLabels[detail.role] ?? detail.role}</dd>
              </div>
              <div>
                <dt>最近更新</dt>
                <dd>{formatTime(detail.updated_at)}</dd>
              </div>
            </dl>
            <div className="overview-stat-strip">
              <div className="overview-stat">
                <span>项目记录</span>
                <strong>{detail.record_count}</strong>
                <small>
                  {firstView ? `分布于 ${views.data?.length ?? 0} 个业务视图` : "暂无业务视图"}
                </small>
              </div>
              <div className="overview-stat">
                <span>计划进展</span>
                <strong>{hasPlan ? `${completion}%` : "未规划"}</strong>
                <small>
                  {hasPlan
                    ? `${summary?.done_items ?? 0} / ${summary?.total_items ?? 0} 项已完成`
                    : "尚未创建计划项"}
                </small>
              </div>
              <div className={`overview-stat${summary?.risk_count ? " has-risk" : ""}`}>
                <span>计划风险</span>
                <strong>{summary?.risk_count ?? "—"}</strong>
                <small>
                  {summary?.blocker_count ? `${summary.blocker_count} 项阻塞需要处理` : "无阻塞事项"}
                </small>
              </div>
              <div className="overview-stat">
                <span>项目成员</span>
                <strong>{detail.member_count}</strong>
                <small>{memberGroups.length} 类项目角色</small>
              </div>
            </div>
          </section>

          <div className="overview-workspace">
            <div className="overview-primary">
              <section className="overview-section overview-plan" aria-label="计划进展">
                <SectionHead
                  title="计划进展"
                  description={
                    hasPlan ? "优先展示未完成且临近到期的阶段与里程碑" : "明确阶段、负责人和交付节点"
                  }
                  action={
                    <Link to={`/projects/${projectId}/plan`} className="overview-link">
                      {hasPlan ? "查看完整计划" : "建立项目计划"}
                      <ArrowRight size={14} />
                    </Link>
                  }
                />
                <Feedback error={plan.error} loading={plan.isPending} />
                {plan.data && !hasPlan && (
                  <div className="overview-plan-empty">
                    <span className="overview-empty-icon">
                      <ChartGantt size={24} />
                    </span>
                    <div>
                      <h3>这个项目还没有计划</h3>
                      <p>创建阶段和里程碑后，即可在这里集中查看完成度、近期节点与交付风险。</p>
                    </div>
                    <Link to={`/projects/${projectId}/plan`} className="overview-empty-action">
                      去规划
                      <ArrowRight size={15} />
                    </Link>
                  </div>
                )}
                {plan.data && hasPlan && summary && (
                  <>
                    <div className="overview-plan-progress">
                      <div className="overview-progress-value">
                        <strong>{completion}%</strong>
                        <span>整体完成度</span>
                      </div>
                      <div className="overview-progress-track">
                        <div className="overview-progress-labels">
                          <span>
                            {summary.done_items} 项已完成 · 共 {summary.total_items} 项
                          </span>
                          <span>{summary.unscheduled_items} 项待排期</span>
                        </div>
                        <div
                          className="overview-progress-bar"
                          role="progressbar"
                          aria-label="项目计划完成度"
                          aria-valuemin={0}
                          aria-valuemax={100}
                          aria-valuenow={completion}
                        >
                          <span style={{ width: `${completion}%` }} />
                        </div>
                      </div>
                    </div>
                    <div className="overview-stage-list">
                      {keyItems.map((item) => (
                        <Link
                          to={`/projects/${projectId}/plan`}
                          className="overview-stage"
                          key={item.id}
                        >
                          <span className={`overview-stage-dot is-${item.state}`} />
                          <span className="overview-stage-body">
                            <strong>{item.title}</strong>
                            <span>
                              {planTypeLabels[item.item_type] ?? item.item_type} ·{" "}
                              {item.owner_name || "未指派负责人"}
                            </span>
                          </span>
                          <span className="overview-stage-date">
                            <CalendarDays size={14} />
                            {formatDay(item.planned_start)} — {formatDay(item.planned_end)}
                          </span>
                          <span className={`overview-stage-state is-${item.state}`}>
                            {planStateLabels[item.state] ?? item.state}
                          </span>
                        </Link>
                      ))}
                    </div>
                  </>
                )}
              </section>

              <section className="overview-section" aria-label="最近动态">
                <SectionHead
                  title="最近动态"
                  description="按记录更新时间排序"
                  action={
                    firstView && (
                      <Link
                        to={`/projects/${projectId}/views/${firstView.key}`}
                        className="overview-link"
                      >
                        查看全部记录
                        <ArrowRight size={14} />
                      </Link>
                    )
                  }
                />
                {plan.data && recentRecords.length === 0 && (
                  <div className="overview-inline-empty">
                    <FileText size={20} />
                    <span>还没有项目记录，进入业务视图创建第一条记录。</span>
                  </div>
                )}
                <div className="overview-record-list">
                  {recentRecords.map((record) => (
                    <Link
                      key={record.id}
                      to={`/projects/${projectId}/views/${record.view_key}?record=${record.id}`}
                      className="overview-record"
                    >
                      <span className="overview-record-icon">
                        <FileText size={16} />
                      </span>
                      <span className="overview-record-body">
                        <strong>{record.title || "未命名记录"}</strong>
                        <span>
                          {record.view_name} · 版本 v{record.revision}
                        </span>
                      </span>
                      <span className={`tag status-${record.status}`}>
                        {statusLabels[record.status] ?? record.status}
                      </span>
                      <time>{formatRecent(record.updated_at)}</time>
                      <ChevronRight size={15} />
                    </Link>
                  ))}
                </div>
              </section>
            </div>

            <div className="overview-secondary">
              <section className="overview-section overview-attention" aria-label="需要关注">
                <SectionHead
                  title="需要关注"
                  description={summary?.risk_count ? "优先处理阻塞与逾期" : "计划风险一览"}
                />
                <div className="overview-risk-stats">
                  <div>
                    <strong>{summary?.blocker_count ?? 0}</strong>
                    <span>阻塞</span>
                  </div>
                  <div>
                    <strong>{summary?.overdue_count ?? 0}</strong>
                    <span>逾期</span>
                  </div>
                  <div>
                    <strong>{summary?.warning_count ?? 0}</strong>
                    <span>预警</span>
                  </div>
                </div>
                {plan.data && !hasPlan && (
                  <div className="overview-health is-neutral">
                    <CircleDashed size={20} />
                    <div>
                      <strong>暂无可跟踪的计划风险</strong>
                      <p>建立计划后，可跟踪阻塞、逾期和依赖问题。</p>
                    </div>
                  </div>
                )}
                {plan.data && hasPlan && risks.length === 0 && (
                  <div className="overview-health is-healthy">
                    <ShieldCheck size={20} />
                    <div>
                      <strong>计划运行正常</strong>
                      <p>当前没有阻塞、逾期或其他风险项。</p>
                    </div>
                  </div>
                )}
                <div className="overview-risk-list">
                  {risks.map((risk) => (
                    <Link
                      to={`/projects/${projectId}/plan`}
                      className="overview-risk"
                      key={`${risk.item_id}-${risk.kind}`}
                    >
                      <CircleAlert size={17} />
                      <span>
                        <strong>{risk.item_title}</strong>
                        <small>{risk.message}</small>
                      </span>
                      <ChevronRight size={14} />
                    </Link>
                  ))}
                </div>
              </section>

              <section className="overview-section" aria-label="项目成员">
                <SectionHead
                  title="项目成员"
                  description={`${detail.member_count} 人参与协作`}
                  action={
                    <Link to={`/projects/${projectId}/settings/members`} className="overview-link">
                      管理
                      <ChevronRight size={14} />
                    </Link>
                  }
                />
                <Feedback error={members.error} loading={members.isPending} />
                <div className="overview-member-list">
                  {(members.data ?? []).slice(0, 5).map((member) => (
                    <div className="overview-member-row" key={member.id}>
                      <span className="avatar">{member.name[0]}</span>
                      <span>
                        <strong>{member.name}</strong>
                        <small>@{member.username}</small>
                      </span>
                      <span className="overview-member-role">
                        {memberRoles.get(member.id) ?? member.role}
                      </span>
                    </div>
                  ))}
                </div>
              </section>

              <section className="overview-section overview-views" aria-label="业务视图">
                <SectionHead title="业务视图" description={`${views.data?.length ?? 0} 个工作入口`} />
                {views.isPending && <Feedback error={null} loading />}
                {views.data?.length === 0 && <p className="muted text-sm">当前角色没有可查看的视图。</p>}
                <div className="overview-view-list">
                  {views.data?.map((view) => {
                    const Icon =
                      view.display === "grid" ? LayoutGrid : view.display === "tree" ? ListTree : List;
                    return (
                      <Link
                        key={view.key}
                        to={`/projects/${projectId}/views/${view.key}`}
                        className="overview-view-link"
                        title={view.description || view.name}
                      >
                        <Icon size={17} />
                        <span>
                          <strong>{view.name}</strong>
                          <small>{displayLabel(view.display)}</small>
                        </span>
                        <ChevronRight size={15} />
                      </Link>
                    );
                  })}
                </div>
              </section>
            </div>
          </div>
          <p className="overview-created">
            项目创建于 {formatTime(detail.created_at)} · 当前模板 {detail.template_name} v
            {detail.template_version}
          </p>
        </div>
      )}
    </>
  );
}
