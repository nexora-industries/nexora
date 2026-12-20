import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Building2, ChevronRight, LogOut, Menu, PanelLeft, X } from "lucide-react";
import { Fragment, type ReactNode, useEffect, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { Brand, Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import type { Props } from "../features/members";
import { api, cache } from "../lib/api";
import type { nav } from "./nav";
import { QuickSearch } from "./navigation";
import { ThemePicker } from "./theme";

export type Crumb = { name: string; to?: string };

/** Shared frame for workspace layouts: sidebar slot, header, theme and events. */
export function ShellFrame({
  me,
  path,
  title,
  crumbs = [],
  searchItems,
  sidebar,
  children,
}: {
  me: Props["me"];
  path: string;
  title: string;
  crumbs?: Crumb[];
  searchItems: typeof nav;
  sidebar: (state: { compact: boolean; close: () => void }) => ReactNode;
  children: ReactNode;
}) {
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
        {sidebar({ compact: compact && !open, close: () => show(false) })}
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
            {crumbs.map((crumb) => (
              <Fragment key={crumb.name}>
                <ChevronRight size={13} />
                {crumb.to ? <Link to={crumb.to}>{crumb.name}</Link> : <span>{crumb.name}</span>}
              </Fragment>
            ))}
            <ChevronRight size={13} />
            <strong id="current-page" aria-current="page">
              {title}
            </strong>
          </div>
          <div id="page-header-actions" className="page-header-actions" />
          <QuickSearch items={searchItems} />
          <ThemePicker />
        </header>
        <main key={path} aria-labelledby="current-page">
          {children}
        </main>
      </div>
    </div>
  );
}

export function EventBridge() {
  const client = useQueryClient();
  useEffect(() => {
    const source = new EventSource("/api/v1/events", { withCredentials: true });
    const refreshSession = () => void cache.invalidateQueries({ queryKey: ["me"] });
    source.addEventListener("grants", refreshSession);
    source.addEventListener("session_revoked", () => {
      source.close();
      refreshSession();
    });
    // A session may expire before the initial connection or a reconnect.
    source.onerror = () => {
      if (source.readyState === EventSource.CLOSED) refreshSession();
    };
    const pending = new Set<string>();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refresh = (kind: string) => {
      const keys: Record<string, string[]> = {
        flow: ["inbox", "instances", "dashboard", "record-detail", "records", "project-plan", "deliveries"],
        task: ["inbox", "instances", "dashboard", "record-detail", "records", "project-plan", "deliveries"],
        job: ["resource-pools", "runners", "jobs", "job-logs", "metrics", "pipelines", "pipeline-runs"],
        runner: ["resource-pools", "runners", "metrics"],
        integration: ["integrations", "integration-events"],
        reminder: ["inbox", "cost-inbox-notifications", "metrics"],
      };
      for (const key of keys[kind] ?? []) pending.add(key);
      if (timer) return;
      timer = setTimeout(() => {
        for (const key of pending) void client.invalidateQueries({ queryKey: [key] });
        pending.clear();
        timer = undefined;
      }, 150);
    };
    for (const kind of ["flow", "task", "job", "runner", "integration", "reminder"]) {
      source.addEventListener(kind, () => refresh(kind));
    }
    return () => {
      if (timer) clearTimeout(timer);
      source.close();
    };
  }, [client]);
  return null;
}
