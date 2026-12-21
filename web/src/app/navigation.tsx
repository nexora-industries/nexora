import { useQuery } from "@tanstack/react-query";
import { ChevronDown, Search, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Link, NavLink, useLocation, useNavigate } from "react-router-dom";
import { api } from "../lib/api";
import type { nav } from "./nav";

export function Navigation({
  items,
  close,
  compact,
}: {
  items: typeof nav;
  close: () => void;
  compact: boolean;
}) {
  const path = useLocation().pathname;
  const agentPath = path.startsWith("/agents/") || path.startsWith("/agent-workspaces");
  const adminPath =
    path.startsWith("/admin") || path.startsWith("/costs/settings") || path.startsWith("/portraits/settings");
  const [agents, show] = useState(agentPath);
  const [adminOpen, setAdminOpen] = useState(adminPath);
  const dashboard = useQuery({
    queryKey: ["dashboard"],
    queryFn: async () => (await api.GET("/api/v1/dashboard")).data,
  });
  useEffect(() => {
    if (agentPath) show(true);
    if (adminPath) setAdminOpen(true);
  }, [agentPath, adminPath]);
  const groups = [
    { name: "工作空间", keys: ["home", "inbox", "projects", "cost", "portraits", "repositories"] },
    {
      name: "平台配置",
      keys: [
        "agents",
        "models",
        "definitions",
        "agent-workspaces",
        "knowledge",
        "templates",
        "resources",
      ],
    },
    {
      name: "系统管理",
      keys: [
        "admin",
        "tenants",
        "users",
        "roles",
        "menus",
        "audit",
        "calendar",
        "mcp",
        "cost.manage",
        "portraits.admin",
      ],
    },
  ];
  return (
    <nav aria-label="主导航">
      {groups.map((group) => {
        const entries = items.filter((m) => group.keys.includes(m.key));
        if (!entries.length) return null;
        const hasAdmin = entries.some((m) => m.key === "admin");
        const hasAgents = entries.some((m) => m.parent === "agents");
        return (
          <div className="nav-group" key={group.name}>
            {hasAdmin ? (
              <div className="nav-group-heading">
                <Link to="/admin" onClick={close} className="group-label">
                  {group.name}
                </Link>
                <button
                  type="button"
                  className="nav-group-toggle"
                  aria-label={adminOpen ? "折叠系统管理" : "展开系统管理"}
                  aria-expanded={adminOpen}
                  onClick={() => setAdminOpen((value) => !value)}
                >
                  <ChevronDown size={14} />
                </button>
              </div>
            ) : (
              <p className="group-label">{group.name}</p>
            )}
            {entries.map((m) => {
              if (m.key === "admin" && entries.length > 1 && !compact) return null;
              if (hasAdmin && !adminOpen && !compact) return null;
              if (m.parent === "agents" && !agents && !compact) return null;
              return (
                <div className="nav-item" key={m.key}>
                  <NavLink
                    end={m.key !== "agent-workspaces"}
                    to={m.path}
                    title={m.name}
                    aria-label={m.name}
                    onClick={close}
                    className={m.parent === "agents" ? "sub" : ""}
                  >
                    <m.icon size={18} />
                    <span>{m.name}</span>
                    {m.key === "inbox" && (dashboard.data?.pending_count ?? 0) > 0 && (
                      <span className="nav-count" title={`${dashboard.data?.pending_count} 项待办`}>
                        {(dashboard.data?.pending_count ?? 0) > 99 ? "99+" : dashboard.data?.pending_count}
                      </span>
                    )}
                  </NavLink>
                  {m.key === "agents" && hasAgents && (
                    <button
                      type="button"
                      aria-label="智能体子菜单"
                      aria-expanded={agents}
                      onClick={() => show(!agents)}
                    >
                      <ChevronDown size={14} />
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        );
      })}
    </nav>
  );
}
export function QuickSearch({ items }: { items: typeof nav }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const [text, set] = useState("");
  const matches = items.filter(
    (m) => m.name.includes(text.trim()) || m.path.includes(text.trim().toLowerCase()),
  );
  const go = useNavigate();
  const open = useCallback(() => {
    set("");
    dialog.current?.showModal();
    input.current?.focus();
  }, []);
  useEffect(() => {
    function shortcut(e: KeyboardEvent) {
      if (
        (e.metaKey || e.ctrlKey) &&
        e.key.toLowerCase() === "k" &&
        !document.querySelector("dialog[open]")
      ) {
        e.preventDefault();
        open();
      }
    }
    window.addEventListener("keydown", shortcut);
    return () => window.removeEventListener("keydown", shortcut);
  }, [open]);
  return (
    <>
      <button className="quick-search" type="button" aria-label="搜索菜单" onClick={open}>
        <Search size={16} />
        <span>搜索菜单</span>
        <kbd>{/Mac/.test(navigator.platform) ? "⌘" : "Ctrl"} K</kbd>
      </button>
      <dialog className="search-dialog" ref={dialog} aria-label="搜索菜单">
        <form
          className="row"
          onSubmit={(e) => {
            e.preventDefault();
            if (matches[0]) {
              dialog.current?.close();
              go(matches[0].path);
            }
          }}
        >
          <Search size={18} />
          <input
            ref={input}
            placeholder="搜索菜单名称或路径"
            aria-label="搜索菜单名称或路径"
            value={text}
            onChange={(e) => set(e.target.value)}
          />
          <button type="button" aria-label="关闭搜索" onClick={() => dialog.current?.close()}>
            <X size={18} />
          </button>
        </form>
        <div className="search-list">
          {matches.map((item) => (
            <Link key={item.key} to={item.path} onClick={() => dialog.current?.close()}>
              <item.icon size={17} />
              {item.name}
              <small>{item.path}</small>
            </Link>
          ))}
          {!matches.length && <p className="muted text-center p-5">未找到匹配的菜单</p>}
        </div>
      </dialog>
    </>
  );
}
