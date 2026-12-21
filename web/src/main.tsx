import { QueryClientProvider } from "@tanstack/react-query";
import { LockKeyhole } from "lucide-react";
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter, Link, Navigate, useLocation } from "react-router-dom";
import { ShellFrame } from "./app/frame";
import { Login } from "./app/login";
import { nav } from "./app/nav";
import { Navigation } from "./app/navigation";
import { Overview, Shortcuts } from "./app/overview";
import { ProjectLayout } from "./app/project-layout";
import { RepositoryLayout } from "./app/repository-layout";
import { Feedback } from "./components/common";
import { DialogProvider } from "./components/dialog-provider";
import { Button } from "./components/ui/button";
import { TooltipProvider } from "./components/ui/tooltip";
import { Agents } from "./features/agents";
import { AgentRuns } from "./features/agent-runs";
import { Assistants } from "./features/assistants";
import { AgentWorkspaces } from "./features/agent-workspaces";
import { Audit } from "./features/audit";
import { CalendarPage } from "./features/calendar";
import { CostSettingsPage, CostsPage } from "./features/cost";
import { Inbox } from "./features/inbox";
import { Knowledge } from "./features/knowledge";
import { Mcp } from "./features/mcp";
import { type Props, Tenants, Users } from "./features/members";
import { Models } from "./features/models";
import { Projects } from "./features/projects";
import { PortraitSettingsPage, PortraitsEntry } from "./features/portraits";
import { PublicRepositoryPage } from "./features/public-repository";
import { Repositories } from "./features/repositories";
import { Resources } from "./features/resources";
import { Menus, Roles } from "./features/roles";
import { TemplateEditor, Templates } from "./features/templates";
import { api, cache, createCache, useSession } from "./lib/api";
import "./styles.css";

function Denied({ permission }: { permission: string }) {
  useEffect(() => {
    void api.GET("/api/v1/access/{key}", { params: { path: { key: permission } } }).catch(() => {});
  }, [permission]);
  return (
    <div className="empty">
      <LockKeyhole />
      <h2>无权访问此页面</h2>
      <p>如需访问，请联系租户管理员。</p>
      <Link to="/">返回工作空间</Link>
    </div>
  );
}

// A different membership or set of grants gets fresh queries and closes old edit forms.
function Workspace({ me }: Props) {
  const [client] = useState(createCache);
  return (
    <QueryClientProvider client={client}>
      <Shell me={me} />
    </QueryClientProvider>
  );
}
function Shell({ me }: Props) {
  const path = useLocation().pathname;
  const allowed = nav.filter((item) => me.permissions.includes(item.key));
  // Agent 工作空间详情自带 ShellFrame 与会话导航：切换会话只更新 sessionId，不重建 main。
  const agentWorkspaceMatch = path.match(
    /^\/agent-workspaces(?:\/([^/]+)(?:\/(?:sessions\/)?([^/]+))?)?\/?$/,
  );
  if (agentWorkspaceMatch) {
    const workspaceId = agentWorkspaceMatch[1]
      ? decodeURIComponent(agentWorkspaceMatch[1])
      : undefined;
    const sessionId = agentWorkspaceMatch[2] ? decodeURIComponent(agentWorkspaceMatch[2]) : undefined;
    const agentPage = nav.find((item) => item.key === "agent-workspaces");
    const permitted =
      allowed.some((item) => item.key === "agent-workspaces") ||
      me.permissions.includes("projects");
    if (workspaceId && permitted) {
      return <AgentWorkspaces me={me} workspaceId={workspaceId} sessionId={sessionId} />;
    }
    return (
      <ShellFrame
        me={me}
        path={workspaceId ? `/agent-workspaces/${workspaceId}` : "/agent-workspaces"}
        title={agentPage?.name ?? "Agent 工作空间"}
        crumbs={[{ name: "智能体中心", to: "/agents" }]}
        searchItems={allowed}
        sidebar={({ compact, close }) => (
          <Navigation items={allowed} close={close} compact={compact} />
        )}
      >
        {permitted ? (
          <AgentWorkspaces me={me} workspaceId={workspaceId} sessionId={sessionId} />
        ) : (
          <Denied permission="agent-workspaces" />
        )}
      </ShellFrame>
    );
  }
  const projectMatch = path.match(
    /^\/projects\/([^/]+)(?:\/(?:views\/([^/]+)|(overview)|(settings)(?:\/(?:general|members|upgrade|code|workspace|agents))?|(workspace)|(plan)|(costs)|(deliveries)|(agents)))?$/,
  );
  if (projectMatch && allowed.some((item) => item.key === "projects")) {
    return (
      <ProjectLayout
        me={me}
        projectId={decodeURIComponent(projectMatch[1])}
        viewKey={projectMatch[2] ? decodeURIComponent(projectMatch[2]) : undefined}
        section={
          projectMatch[3] === "overview"
            ? "overview"
            : projectMatch[4] === "settings"
              ? "settings"
              : projectMatch[5] === "workspace"
                ? "workspace"
                : projectMatch[6] === "plan"
                  ? "plan"
                  : projectMatch[7] === "costs"
                    ? "cost"
                    : projectMatch[8] === "deliveries"
                      ? "deliveries"
                      : projectMatch[9] === "agents" ? "agents" : undefined
        }
      />
    );
  }
  const repositoryMatch = path.match(/^\/repositories\/([^/]+)$/);
  if (repositoryMatch && allowed.some((item) => item.key === "repositories")) {
    return <RepositoryLayout me={me} repositoryId={decodeURIComponent(repositoryMatch[1])} />;
  }
  const templateMatch = path.match(/^\/templates\/([^/]+)\/edit(?:\/(views|flow))?$/);
  if (templateMatch && allowed.some((item) => item.key === "templates")) {
    const rawId = templateMatch[1];
    if (!templateMatch[2]) {
      return <Navigate to={`/templates/${rawId}/edit/views`} replace />;
    }
    return (
      <TemplateEditor
        me={me}
        templateId={decodeURIComponent(rawId)}
        section={templateMatch[2] === "flow" ? "flow" : "views"}
      />
    );
  }
  const page =
    nav.find((item) => item.path === path) ??
    nav.find(
      (item) =>
        item.path &&
        path.startsWith(`${item.path}/`) &&
        (item.key === "templates" || item.key === "projects" || item.key === "repositories" || item.key === "portraits"),
    );
  const parent = nav.find((m) => m.key === page?.parent);
  const pages: Record<string, React.ComponentType<Props>> = {
    inbox: Inbox,
    portraits: PortraitsEntry,
    "portraits.admin": PortraitSettingsPage,
    cost: CostsPage,
    "cost.manage": CostSettingsPage,
    models: Models,
    definitions: Agents,
    knowledge: Knowledge,
    resources: Resources,
    users: Users,
    tenants: Tenants,
    roles: Roles,
    menus: Menus,
    audit: Audit,
    calendar: CalendarPage,
    mcp: Mcp,
    "agent-runs": AgentRuns,
    assistants: Assistants,
  };
  const Page = page && pages[page.key];
  const links = allowed.filter((m) => m.parent === (page?.key === "agents" ? "agents" : "admin"));
  if (path === "/" && allowed.length) return <Navigate to={allowed[0].path} replace />;
  function content() {
    if (!allowed.length && path === "/")
      return (
        <div className="empty">
          <h2>暂无可用菜单</h2>请联系租户管理员分配角色。
        </div>
      );
    if (!page)
      return (
        <div className="empty">
          <h2>页面不存在</h2>
          <Link to="/">返回工作空间</Link>
        </div>
      );
    if (!allowed.includes(page)) return <Denied permission={page.key} />;
    if (page.key === "templates") {
      if (path === "/templates") return <Templates me={me} />;
    }
    if (page.key === "projects") {
      if (path === "/projects") return <Projects me={me} />;
    }
    if (page.key === "repositories") {
      if (path === "/repositories") return <Repositories me={me} />;
    }
    if (Page) return <Page me={me} />;
    if (page.key === "home") return <Overview me={me} items={links} />;
    if (page.key === "admin" || page.key === "agents")
      return links.length ? (
        <Shortcuts items={links} />
      ) : (
        <div className="empty">暂无已授权的子菜单</div>
      );
    return (
      <div className="empty">
        <page.icon />
        <p>此模块暂未开放</p>
      </div>
    );
  }
  return (
    <ShellFrame
      me={me}
      path={path}
      title={page?.name ?? "工作空间"}
      crumbs={parent?.path ? [{ name: parent.name, to: parent.path }] : []}
      searchItems={allowed}
      sidebar={({ compact, close }) => <Navigation items={allowed} close={close} compact={compact} />}
    >
      {content()}
    </ShellFrame>
  );
}

function App() {
  const location = useLocation();
  const match = location.pathname.match(/^\/public\/repositories\/([^/]+)\/([^/]+)\/(.+)$/);
  if (match) {
    return (
      <PublicRepositoryPage
        tenant={decodeURIComponent(match[1])}
        namespace={decodeURIComponent(match[2])}
        repoPath={decodeURIComponent(match[3])}
      />
    );
  }
  return <PrivateApp />;
}

function PrivateApp() {
  const session = useSession();
  if (session.isError)
    return (
      <div className="empty">
        <Feedback error={session.error} />
        <Button onClick={() => session.refetch()}>重新连接</Button>
      </div>
    );
  if (session.isPending) return <div className="empty">正在连接工作空间…</div>;
  return session.data ? (
    <Workspace key={session.data.membership_id + session.data.permissions.join(",")} me={session.data} />
  ) : (
    <Login />
  );
}
const root = document.getElementById("root");
if (root)
  createRoot(root).render(
    <QueryClientProvider client={cache}>
      <BrowserRouter>
        <TooltipProvider>
          <DialogProvider>
            <App />
          </DialogProvider>
        </TooltipProvider>
      </BrowserRouter>
    </QueryClientProvider>,
  );
