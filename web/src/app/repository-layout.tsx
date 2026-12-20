import { useQuery } from "@tanstack/react-query";
import {
  Activity,
  ArrowLeft,
  BookOpen,
  ChartColumn,
  CircleDot,
  Code,
  GitBranch,
  GitCommitHorizontal,
  GitCompareArrows,
  GitPullRequest,
  type LucideIcon,
  MessageSquare,
  Package,
  Rocket,
  Search,
  Settings2,
  Shield,
  ShieldCheck,
  Tag,
  Users,
  Webhook,
  Workflow,
} from "lucide-react";
import { useMemo } from "react";
import { Link, useLocation, useSearchParams } from "react-router-dom";
import type { Props } from "../features/members";
import { RepositoryPage, type Repo } from "../features/repositories";
import { api } from "../lib/api";
import { ShellFrame } from "./frame";
import type { nav } from "./nav";

type RepositoryTab = { key: string; label: string; icon: LucideIcon };

const tabGroups: { name: string; keys: string[] }[] = [
  { name: "代码", keys: ["code", "search", "compare", "branches", "tags", "commits"] },
  { name: "协作", keys: ["issues", "pulls", "discussions", "wiki"] },
  { name: "构建与交付", keys: ["pipelines", "delivery", "packages"] },
  {
    name: "治理",
    keys: ["webhooks", "rules", "security", "stats", "members", "events", "settings"],
  },
];

function repositoryTabs(repo?: Repo): RepositoryTab[] {
  const maintain = repo?.capabilities.maintain ?? false;
  const manage = repo?.capabilities.manage ?? false;
  return [
    { key: "code", label: "代码", icon: Code },
    { key: "search", label: "搜索", icon: Search },
    { key: "compare", label: "比较", icon: GitCompareArrows },
    { key: "branches", label: "分支", icon: GitBranch },
    { key: "tags", label: "标签", icon: Tag },
    { key: "commits", label: "提交", icon: GitCommitHorizontal },
    { key: "issues", label: "议题", icon: CircleDot },
    { key: "pulls", label: "合并请求", icon: GitPullRequest },
    { key: "discussions", label: "讨论", icon: MessageSquare },
    { key: "wiki", label: "Wiki", icon: BookOpen },
    { key: "pipelines", label: "流水线", icon: Workflow },
    { key: "delivery", label: "发行与部署", icon: Rocket },
    { key: "packages", label: "包", icon: Package },
    { key: "webhooks", label: "Webhook", icon: Webhook },
    { key: "rules", label: "保护规则", icon: ShieldCheck },
    ...(maintain ? [{ key: "security", label: "安全", icon: Shield }] : []),
    { key: "stats", label: "统计", icon: ChartColumn },
    ...(manage ? [{ key: "members", label: "成员授权", icon: Users }] : []),
    { key: "events", label: "事件", icon: Activity },
    ...(manage ? [{ key: "settings", label: "设置", icon: Settings2 }] : []),
  ];
}

function RepositorySidebar({
  repositoryId,
  repo,
  tab,
  compact,
  close,
}: {
  repositoryId: string;
  repo?: Repo;
  tab: string;
  compact: boolean;
  close: () => void;
}) {
  const [params] = useSearchParams();
  const tabs = repositoryTabs(repo);
  function href(key: string) {
    const next = new URLSearchParams(params);
    next.set("tab", key);
    next.delete("path");
    next.delete("view");
    return { pathname: `/repositories/${repositoryId}`, search: `?${next.toString()}` };
  }
  return (
    <nav
      aria-label="仓库导航"
      className={compact ? "project-nav project-side-nav compact" : "project-nav project-side-nav"}
    >
      <div className="project-side-head">
        <div className="project-side-title">
          <span className="project-side-icon">
            <GitBranch size={17} />
          </span>
          <div className="min-w-0">
            <strong className="truncate">{repo?.full_name ?? "代码库"}</strong>
            {repo && (
              <p className="text-xs truncate muted">
                {repo.visibility === "private"
                  ? "私有"
                  : repo.visibility === "tenant"
                    ? "租户内可读"
                    : "公开"}
                {repo.archived ? " · 已归档" : ""}
              </p>
            )}
          </div>
        </div>
      </div>
      <div className="nav-group">
        <div className="nav-item">
          <Link to="/repositories" title="Git 代码库" onClick={close}>
            <ArrowLeft size={17} />
            <span>Git 代码库</span>
          </Link>
        </div>
      </div>
      {tabGroups.map((group) => {
        const entries = tabs.filter((item) => group.keys.includes(item.key));
        if (!entries.length) return null;
        return (
          <div className="nav-group" key={group.name}>
            <p className="group-label">{group.name}</p>
            {entries.map((item) => (
              <div className="nav-item" key={item.key}>
                <Link
                  to={href(item.key)}
                  title={item.label}
                  className={tab === item.key ? "active" : undefined}
                  aria-current={tab === item.key ? "page" : undefined}
                  onClick={close}
                >
                  <item.icon size={17} />
                  <span>{item.label}</span>
                </Link>
              </div>
            ))}
          </div>
        );
      })}
    </nav>
  );
}

export function RepositoryLayout({ me, repositoryId }: { me: Props["me"]; repositoryId: string }) {
  const repo = useQuery({
    queryKey: ["repository", repositoryId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}", { params: { path: { id: repositoryId } } })).data,
  });
  const path = useLocation().pathname;
  const [params] = useSearchParams();
  const tab = params.get("tab") ?? "code";
  const tabs = useMemo(() => repositoryTabs(repo.data), [repo.data]);
  const searchItems = useMemo<typeof nav>(
    () => [
      { key: "repositories", name: "Git 代码库", icon: GitBranch, path: "/repositories" },
      ...tabs.map((item) => ({
        key: `repository-${item.key}`,
        name: item.label,
        icon: item.icon,
        path: `/repositories/${repositoryId}?tab=${item.key}`,
      })),
    ],
    [tabs, repositoryId],
  );
  return (
    <ShellFrame
      me={me}
      path={path}
      title={repo.data?.full_name ?? "代码库"}
      crumbs={[{ name: "Git 代码库", to: "/repositories" }]}
      searchItems={searchItems}
      sidebar={({ compact, close }) => (
        <RepositorySidebar
          repositoryId={repositoryId}
          repo={repo.data}
          tab={tab}
          compact={compact}
          close={close}
        />
      )}
    >
      <RepositoryPage me={me} repositoryId={repositoryId} />
    </ShellFrame>
  );
}
