import { QueryClientProvider, useMutation, useQueryClient } from "@tanstack/react-query";
import { Building2, ChevronRight, LockKeyhole, LogOut, Menu, PanelLeft, X } from "lucide-react";
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter, Link, Navigate, useLocation, useNavigate } from "react-router-dom";
import { Login } from "./app/login";
import { nav } from "./app/nav";
import { Navigation, QuickSearch } from "./app/navigation";
import { Overview, Shortcuts } from "./app/overview";
import { ThemePicker } from "./app/theme";
import { Brand, Feedback } from "./components/common";
import { Button } from "./components/ui/button";
import { Audit } from "./features/audit";
import { Agents } from "./features/agents";
import { Inbox } from "./features/inbox";
import { Knowledge } from "./features/knowledge";
import { type Props, Tenants, Users } from "./features/members";
import { Models } from "./features/models";
import { Resources } from "./features/resources";
import { ProjectWorkspace } from "./features/project-page";
import { Projects } from "./features/projects";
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
  const navigate = useNavigate();
  const [open, show] = useState(false);
  const [compact, toggle] = useState(false);
  useEffect(() => {
    if (!open) return;
    function dismiss(e: KeyboardEvent) {
      if (e.key === "Escape") show(false);
    }
    document.addEventListener("keydown", dismiss);
    return () => document.removeEventListener("keydown", dismiss);
  }, [open]);
  const logout = useMutation({
    mutationFn: async () => {
      try {
        await api.DELETE("/api/v1/sessions");
      } catch (error) {
        if ((await api.GET("/api/v1/me")).data) throw error;
      }
      await cache.cancelQueries();
      cache.setQueryData(["me"], null);
      navigate("/", { replace: true });
    },
  });
  const allowed = nav.filter((item) => me.permissions.includes(item.key));
  const page =
    nav.find((item) => item.path === path) ??
    nav.find(
      (item) =>
        item.path &&
        path.startsWith(`${item.path}/`) &&
        (item.key === "templates" || item.key === "projects"),
    );
  const parent = nav.find((m) => m.key === page?.parent);
  const pages: Record<string, React.ComponentType<Props>> = {
    inbox: Inbox,
    models: Models,
    definitions: Agents,
    knowledge: Knowledge,
    resources: Resources,
    users: Users,
    tenants: Tenants,
    roles: Roles,
    menus: Menus,
    audit: Audit,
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
      const match = path.match(/^\/templates\/([^/]+)\/edit$/);
      if (match) return <TemplateEditor me={me} templateId={match[1]} />;
      if (path === "/templates") return <Templates me={me} />;
    }
    if (page.key === "projects") {
      if (path === "/projects") return <Projects me={me} />;
      const match = path.match(/^\/projects\/([^/]+)(?:\/views\/([^/]+))?$/);
      if (match)
        return (
          <ProjectWorkspace
            projectId={match[1]}
            viewKey={match[2] ? decodeURIComponent(match[2]) : undefined}
          />
        );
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
    <div className={compact ? "workspace compact" : "workspace"}>
      <EventBridge />
      {open && (
        <button
          type="button"
          aria-label="收起导航"
          className="fixed inset-0 z-10 bg-slate-900/30 md:hidden"
          onClick={() => show(false)}
        />
      )}
      <aside className={open ? "open" : ""}>
        <div className="sidebar-top">
          <Link to="/" aria-label="天枢首页" onClick={() => show(false)}>
            <Brand />
          </Link>
          <button type="button" aria-label="关闭导航" className="md:hidden" onClick={() => show(false)}>
            <X size={18} />
          </button>
        </div>
        <Navigation items={allowed} close={() => show(false)} compact={compact && !open} />
        <div className="profile">
          <span className="avatar">{me.name[0]}</span>
          <div className="truncate flex-1">
            <strong>{me.name}</strong>
            <p className="text-xs truncate muted">{me.roles.join("、") || me.username}</p>
          </div>
          <Button variant="ghost" aria-label="退出登录" title="退出登录" onClick={() => logout.mutate()}>
            <LogOut size={17} />
          </Button>
        </div>
        <Feedback error={logout.error} />
      </aside>
      <div className="workspace-body">
        <header>
          <button type="button" aria-label="展开导航" className="md:hidden" onClick={() => show(true)}>
            <Menu size={20} />
          </button>
          <button
            type="button"
            className="rail-trigger"
            title={compact ? "展开侧栏" : "折叠侧栏"}
            aria-label={compact ? "展开侧栏" : "折叠侧栏"}
            onClick={() => toggle(!compact)}
          >
            <PanelLeft size={18} />
          </button>
          <div className="crumbs">
            <Link to="/">
              <Building2 size={15} />
              <span>{me.tenant}</span>
            </Link>
            {parent && (
              <>
                <ChevronRight size={13} />
                <Link to={parent.path}>{parent.name}</Link>
              </>
            )}
            <ChevronRight size={13} />
            <strong id="current-page" aria-current="page">
              {page?.name ?? "工作空间"}
            </strong>
          </div>
          <QuickSearch items={allowed} />
          <ThemePicker />
        </header>
        <main key={path} aria-labelledby="current-page">
          {content()}
        </main>
      </div>
    </div>
  );
}

function EventBridge() {
  const client = useQueryClient();
  useEffect(() => {
    const source = new EventSource("/api/v1/events", { withCredentials: true });
    const refresh = () => {
      for (const key of [
        ["inbox"],
        ["record-detail"],
        ["records"],
        ["instances"],
        ["dashboard"],
        ["resource-pools"],
        ["runners"],
        ["jobs"],
        ["job-logs"],
        ["integrations"],
        ["metrics"],
        ["backup-runs"],
      ]) {
        void client.invalidateQueries({ queryKey: key });
      }
    };
    for (const kind of ["flow", "task", "job", "runner", "integration", "reminder"]) {
      source.addEventListener(kind, refresh);
    }
    return () => source.close();
  }, [client]);
  return null;
}
function App() {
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
        <App />
      </BrowserRouter>
    </QueryClientProvider>,
  );
