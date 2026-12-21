import { useQuery } from "@tanstack/react-query";
import {
  Archive,
  ArrowLeft,
  BarChart3,
  Bot,
  ChartGantt,
  ClipboardCheck,
  FolderOpen,
  LayoutDashboard,
  ListTree,
  Settings2,
} from "lucide-react";
import { useMemo } from "react";
import { Link, NavLink, useLocation } from "react-router-dom";
import type { Props } from "../features/members";
import { ProjectOverviewPage } from "../features/project-overview";
import { ProjectWorkspace } from "../features/project-page";
import { DeliveriesPage } from "../features/deliveries";
import { ProjectPlanPage } from "../features/project-plan";
import { ProjectCostPage } from "../features/cost";
import { ProjectAgentsPage } from "../features/project-agents";
import { ProjectSettingsPage } from "../features/project-settings";
import { WorkspacePage } from "../features/workspace";
import { api } from "../lib/api";
import { ShellFrame } from "./frame";
import type { nav } from "./nav";

type ProjectHead = {
  name: string;
  template_name: string;
  template_version: number;
  archived: boolean;
};

type ViewItem = { key: string; name: string };

function ProjectSidebar({
  projectId,
  project,
  views,
  loading,
  compact,
  close,
  canCost,
}: {
  projectId: string;
  project?: ProjectHead;
  views?: ViewItem[];
  loading: boolean;
  compact: boolean;
  close: () => void;
  canCost: boolean;
}) {
  return (
    <nav
      aria-label="项目导航"
      className={compact ? "project-nav project-side-nav compact" : "project-nav project-side-nav"}
    >
      <div className="project-side-head">
        <div className="project-side-title">
          <span className="project-side-icon">
            {project?.archived ? <Archive size={17} /> : <FolderOpen size={17} />}
          </span>
          <div className="min-w-0">
            <strong className="truncate">{project?.name ?? "项目"}</strong>
            {project && (
              <p className="text-xs truncate muted">
                {project.template_name} · v{project.template_version}
                {project.archived ? " · 已归档" : ""}
              </p>
            )}
          </div>
        </div>
      </div>
      <div className="nav-group">
        <div className="nav-item">
          <Link to="/projects" title="项目空间" onClick={close}>
            <ArrowLeft size={17} />
            <span>项目空间</span>
          </Link>
        </div>
      </div>
      <div className="nav-group">
        <p className="group-label">项目</p>
        <div className="nav-item">
          <NavLink to={`/projects/${projectId}/overview`} end title="概览" onClick={close}>
            <LayoutDashboard size={17} />
            <span>概览</span>
          </NavLink>
        </div>
        <div className="nav-item">
          <NavLink to={`/projects/${projectId}/plan`} title="项目计划" onClick={close}>
            <ChartGantt size={17} />
            <span>项目计划</span>
          </NavLink>
        </div>
        <div className="nav-item">
          <NavLink to={`/projects/${projectId}/deliveries`} title="交付清单" onClick={close}>
            <ClipboardCheck size={17} />
            <span>交付清单</span>
          </NavLink>
        </div>
        {canCost && (
          <div className="nav-item">
            <NavLink to={`/projects/${projectId}/costs`} title="降本增效" onClick={close}>
              <BarChart3 size={17} />
              <span>降本增效</span>
            </NavLink>
          </div>
        )}
        <div className="nav-item">
          <NavLink to={`/projects/${projectId}/agents`} title="智能体" onClick={close}>
            <Bot size={17} />
            <span>智能体</span>
          </NavLink>
        </div>
        <div className="nav-item">
          <NavLink to={`/projects/${projectId}/workspace`} title="工作空间" onClick={close}>
            <FolderOpen size={17} />
            <span>工作空间</span>
          </NavLink>
        </div>
        <div className="nav-item">
          <NavLink to={`/projects/${projectId}/settings`} title="设置" onClick={close}>
            <Settings2 size={17} />
            <span>设置</span>
          </NavLink>
        </div>
      </div>
      <div className="nav-group">
        <p className="group-label">视图</p>
        {loading ? (
          <p className="muted text-xs px-2">加载中…</p>
        ) : views?.length ? (
          views.map((view) => (
            <div className="nav-item" key={view.key}>
              <NavLink
                to={`/projects/${projectId}/views/${view.key}`}
                end
                title={view.name}
                onClick={close}
              >
                <ListTree size={17} />
                <span>{view.name}</span>
              </NavLink>
            </div>
          ))
        ) : (
          <p className="muted text-xs px-2">暂无可见视图</p>
        )}
      </div>
    </nav>
  );
}

export function ProjectLayout({
  me,
  projectId,
  viewKey,
  section,
}: {
  me: Props["me"];
  projectId: string;
  viewKey?: string;
  section?: "overview" | "settings" | "workspace" | "plan" | "cost" | "deliveries" | "agents";
}) {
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
  const searchItems = useMemo<typeof nav>(() => {
    const canCost = me.permissions.includes("cost");
    return [
      { key: "projects", name: "项目空间", icon: FolderOpen, path: "/projects" },
      {
        key: "project-overview",
        name: "概览",
        icon: LayoutDashboard,
        path: `/projects/${projectId}/overview`,
      },
      {
        key: "project-plan",
        name: "项目计划",
        icon: ChartGantt,
        path: `/projects/${projectId}/plan`,
      },
      {
        key: "project-deliveries",
        name: "交付清单",
        icon: ClipboardCheck,
        path: `/projects/${projectId}/deliveries`,
      },
      ...(canCost
        ? [
            {
              key: "project-cost",
              name: "降本增效",
              icon: BarChart3,
              path: `/projects/${projectId}/costs`,
            },
          ]
        : []),
      {
        key: "project-agents",
        name: "智能体",
        icon: Bot,
        path: `/projects/${projectId}/agents`,
      },
      {
        key: "project-settings",
        name: "设置",
        icon: Settings2,
        path: `/projects/${projectId}/settings`,
      },
      {
        key: "project-workspace",
        name: "工作空间",
        icon: FolderOpen,
        path: `/projects/${projectId}/workspace`,
      },
      ...(views.data ?? []).map((view) => ({
        key: `project-view-${view.key}`,
        name: view.name,
        icon: ListTree,
        path: `/projects/${projectId}/views/${view.key}`,
      })),
    ];
  }, [views.data, projectId, me.permissions]);
  const path = useLocation().pathname;
  return (
    <ShellFrame
      me={me}
      path={path}
      title={project.data?.name ?? "项目"}
      crumbs={[{ name: "项目空间", to: "/projects" }]}
      searchItems={searchItems}
      sidebar={({ compact, close }) => (
        <ProjectSidebar
          projectId={projectId}
          project={project.data}
          views={views.data}
          loading={views.isPending}
          compact={compact}
          close={close}
          canCost={me.permissions.includes("cost")}
        />
      )}
    >
      <h1 className="sr-only">{project.data?.name ?? "项目"}</h1>
      {section === "overview" ? (
        <ProjectOverviewPage projectId={projectId} />
      ) : section === "plan" ? (
        <ProjectPlanPage key={projectId} projectId={projectId} />
      ) : section === "deliveries" ? (
          <DeliveriesPage key={projectId} projectId={projectId} />
      ) : section === "cost" ? (
        <ProjectCostPage
          key={projectId}
          projectId={projectId}
          canExport={me.permissions.includes("cost.export")}
        />
      ) : section === "agents" ? (
        <ProjectAgentsPage key={projectId} projectId={projectId} me={me} project={project.data} />
      ) : section === "settings" ? (
        <ProjectSettingsPage projectId={projectId} me={me} />
      ) : section === "workspace" ? (
        <WorkspacePage key={projectId} projectId={projectId} />
      ) : (
        <ProjectWorkspace
          key={`${projectId}/${viewKey}`}
          projectId={projectId}
          viewKey={viewKey}
          tenant={me.tenant}
        />
      )}
    </ShellFrame>
  );
}
