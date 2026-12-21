import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowDownWideNarrow,
  ArrowUpRight,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  PanelsTopLeft,
  CodeXml,
  FileText,
  Folder,
  FolderSearch,
  LayoutGrid,
  List,
  Megaphone,
  Plus,
  Search,
  Star,
  UsersRound,
  X,
} from "lucide-react";
import { useRef, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { Feedback, field, Modal } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import { formatTime, roleLabels } from "../lib/fields";
import type { Props } from "./members";
import { useProjectArchive } from "./project-archive";
import "./projects.css";

type Project = Models["ProjectSummary"];
const pageSize = 12;
const nameOrder = new Intl.Collator("zh-CN", { numeric: true });
const filters = [
  ["all", "全部项目"],
  ["starred", "星标项目"],
  ["active", "进行中"],
  ["archived", "已归档"],
] as const;
type Filter = (typeof filters)[number][0];

function overviewPath(project: Project) {
  return `/projects/${project.id}/overview`;
}

function loadStars(key: string): string[] {
  try {
    const ids = JSON.parse(localStorage.getItem(key) ?? "[]");
    if (Array.isArray(ids)) return ids.filter((id) => typeof id === "string");
  } catch {
    // Storage can be unavailable in private browsing.
  }
  return [];
}

function ProjectName({ project, quick = false }: { project: Project; quick?: boolean }) {
  // Keep long numeric suffixes visible so similarly named projects remain distinguishable.
  const suffix = project.name.match(/^(.+?\D)(\s*\d{10,})$/);
  return (
    <span
      className="project-name-copy"
      title={[project.name, project.description].filter(Boolean).join("\n")}
    >
      <strong>{suffix?.[1] ?? project.name}</strong>
      {suffix && <span>{suffix[2]}</span>}
      {!quick && project.description && <small>{project.description}</small>}
    </span>
  );
}

function QuickProjects({
  projects,
  stars,
  expanded,
}: {
  projects: Project[];
  stars: string[];
  expanded: boolean;
}) {
  const byId = new Map(projects.map((project) => [project.id, project]));
  const favorites = stars.map((id) => byId.get(id)).filter((p): p is Project => !!p);
  const recent = projects.filter((p) => !p.archived && !stars.includes(p.id));
  const shortcuts = [...favorites, ...recent].slice(0, 3);
  if (!shortcuts.length) return null;
  return (
    <div className="projects-quick" id="projects-quick" hidden={!expanded}>
      {shortcuts.map((project) => (
        <Link key={project.id} to={overviewPath(project)} className="projects-cover">
          <ProjectName project={project} quick />
          <div className="projects-cover-meta">
            {stars.includes(project.id) ? (
              <Star size={14} fill="currentColor" aria-label="已星标" />
            ) : (
              <PanelsTopLeft size={14} aria-hidden="true" />
            )}
            <span>{project.archived ? "已归档" : project.template_name}</span>
            <ArrowUpRight size={15} />
          </div>
        </Link>
      ))}
    </div>
  );
}

function ProjectRow({
  project,
  starred,
  toggle,
  archive,
}: {
  project: Project;
  starred: boolean;
  toggle: () => void;
  archive: ReturnType<typeof useProjectArchive>;
}) {
  const navigate = useNavigate();
  const Icon = /研发|开发/.test(project.template_name)
    ? CodeXml
    : /活动/.test(project.template_name)
      ? Megaphone
      : Folder;
  const path = overviewPath(project);
  return (
    <tr onClick={() => navigate(path)}>
      <td className="projects-name">
        <Link to={path} onClick={(event) => event.stopPropagation()}>
          <span className="projects-icon">
            <Icon size={19} aria-hidden="true" />
          </span>
          <ProjectName project={project} />
        </Link>
      </td>
      <td className="projects-template">
        <span title={project.template_name}>{project.template_name}</span>
        <small>v{project.template_version}</small>
      </td>
      <td className="projects-state">
        <span className={project.archived ? "is-archived" : undefined}>
          {project.archived ? "已归档" : "进行中"}
        </span>
      </td>
      <td className="projects-role">{roleLabels[project.role] ?? project.role}</td>
      <td className="projects-members">
        <UsersRound size={15} /> {project.member_count}
        <span> 位成员</span>
      </td>
      <td className="projects-records">
        <FileText size={15} /> {project.record_count}
        <span> 条记录</span>
      </td>
      <td className="projects-updated">
        <time dateTime={project.updated_at} title={formatTime(project.updated_at)}>
          {formatTime(project.updated_at)}
        </time>
      </td>
      <td className="projects-actions">
        <div>
          <Link to={path} onClick={(event) => event.stopPropagation()}>
            打开
          </Link>
          {project.role === "owner" && (
            <button
              type="button"
              disabled={archive.isPending}
              onClick={(event) => {
                event.stopPropagation();
                void archive.request(project);
              }}
            >
              {archive.isPending && archive.variables.id === project.id
                ? "处理中…"
                : project.archived
                  ? "取消归档"
                  : "归档"}
            </button>
          )}
        </div>
      </td>
      <td className="projects-star">
        <button
          type="button"
          aria-pressed={starred}
          aria-label={`星标 ${project.name}`}
          title={starred ? "取消星标" : "添加星标，优先显示在快捷访问（仅此浏览器）"}
          onClick={(event) => {
            event.stopPropagation();
            toggle();
          }}
        >
          <Star size={17} fill={starred ? "currentColor" : "none"} />
        </button>
      </td>
    </tr>
  );
}

function ProjectPager({ page, count, go }: { page: number; count: number; go: (n: number) => void }) {
  const last = Math.ceil(count / pageSize);
  const middle = Math.max(2, Math.min(page, last - 1));
  const pages = [...new Set([1, middle - 1, middle, middle + 1, last])].filter((n) => n <= last);
  return (
    <nav className="projects-pager" aria-label="项目分页">
      <span>共 {count} 个项目</span>
      <button type="button" aria-label="上一页" disabled={page === 1} onClick={() => go(page - 1)}>
        <ChevronLeft size={16} />
      </button>
      {pages.map((n, index) => (
        <span key={n} className="projects-page-number">
          {n - pages[index - 1] > 1 && <span>…</span>}
          <button type="button" aria-current={page === n ? "page" : undefined} onClick={() => go(n)}>
            {n}
          </button>
        </span>
      ))}
      <span className="projects-page-compact">
        {page} / {last}
      </span>
      <button type="button" aria-label="下一页" disabled={page === last} onClick={() => go(page + 1)}>
        <ChevronRight size={16} />
      </button>
    </nav>
  );
}

export function Projects({ me }: Props) {
  const navigate = useNavigate();
  const client = useQueryClient();
  const archive = useProjectArchive();
  const [search, setSearch] = useState("");
  const [state, setState] = useState<Filter>("all");
  const [template, setTemplate] = useState("");
  const [sort, setSort] = useState("updated");
  const [view, setView] = useState<"list" | "grid">("list");
  const [expanded, setExpanded] = useState(true);
  const [page, setPage] = useState(1);
  const scroller = useRef<HTMLDivElement>(null);
  const starKey = `nexora.project-stars.${me.tenant_id}.${me.membership_id}`;
  const [stars, setStars] = useState(() => loadStars(starKey));
  const list = useQuery({
    queryKey: ["projects", "", "all"],
    queryFn: async () => (await api.GET("/api/v1/projects")).data,
  });
  const templates = useQuery({
    queryKey: ["templates"],
    queryFn: async () => (await api.GET("/api/v1/templates")).data,
    enabled: me.permissions.includes("templates"),
  });
  const create = useMutation({
    mutationFn: async (body: { name: string; description: string; template_id: string }) =>
      (await api.POST("/api/v1/projects", { body })).data,
    onSuccess: async (data) => {
      await client.invalidateQueries();
      setOpen(false);
      if (data?.project_id) navigate(`/projects/${data.project_id}`);
    },
  });
  const [open, setOpen] = useState(false);
  const projects = list.data ?? [];
  const templateNames = [...new Set(projects.map((project) => project.template_name))];
  const term = search.trim().toLowerCase();
  const rows = projects.filter((project) => {
    if (state === "starred" && !stars.includes(project.id)) return false;
    if (state === "active" && project.archived) return false;
    if (state === "archived" && !project.archived) return false;
    if (template && project.template_name !== template) return false;
    return (
      !term ||
      project.name.toLowerCase().includes(term) ||
      project.description.toLowerCase().includes(term)
    );
  });
  // The API returns all accessible projects in descending update order.
  if (sort === "name") rows.sort((a, b) => nameOrder.compare(a.name, b.name));
  if (sort === "records") rows.sort((a, b) => b.record_count - a.record_count);
  if (sort === "members") rows.sort((a, b) => b.member_count - a.member_count);
  const currentPage = Math.max(1, Math.min(page, Math.ceil(rows.length / pageSize)));
  const pageRows = rows.slice((currentPage - 1) * pageSize, currentPage * pageSize);
  const hasQuick = projects.some((project) => !project.archived || stars.includes(project.id));

  function go(next: number) {
    setPage(next);
    scroller.current?.scrollTo(0, 0);
  }
  function toggleStar(id: string) {
    const next = stars.includes(id) ? stars.filter((key) => key !== id) : [id, ...stars];
    setStars(next);
    try {
      localStorage.setItem(starKey, JSON.stringify(next));
    } catch {
      // Keep stars usable for this visit when storage is blocked.
    }
  }

  return (
    <div className="project-hub">
      <div className="projects-heading">
        {hasQuick ? (
          <h1>
            <button
              type="button"
              aria-controls="projects-quick"
              aria-expanded={expanded}
              onClick={() => setExpanded(!expanded)}
              title="优先展示星标项目，其余按最近更新补齐"
            >
              快捷访问 <ChevronDown size={17} />
            </button>
          </h1>
        ) : (
          <h1>项目空间</h1>
        )}
        <Button
          onClick={() => {
            create.reset();
            setOpen(true);
          }}
        >
          <Plus size={17} />
          新建项目
        </Button>
      </div>
      {hasQuick && <QuickProjects projects={projects} stars={stars} expanded={expanded} />}
      <section className="projects-directory" aria-label="项目列表">
        <div className="projects-tools">
          <fieldset className="projects-filters" aria-label="筛选项目状态">
            {filters.map(([key, label]) => (
              <button
                type="button"
                key={key}
                aria-pressed={state === key}
                onClick={() => {
                  setState(key);
                  go(1);
                }}
              >
                {label}
                {key === "all" && list.data && <span>{projects.length}</span>}
              </button>
            ))}
          </fieldset>
          <div className="projects-controls">
            <div className="inputIcon">
              <Search />
              <input
                type="search"
                aria-label="搜索项目"
                placeholder="搜索项目名称或说明"
                value={search}
                onChange={(event) => {
                  setSearch(event.target.value);
                  go(1);
                }}
              />
            </div>
            <div className="projects-select">
              <select
                aria-label="筛选项目模板"
                value={template}
                onChange={(event) => {
                  setTemplate(event.target.value);
                  go(1);
                }}
              >
                <option value="">全部模板</option>
                {templateNames.map((name) => (
                  <option key={name}>{name}</option>
                ))}
              </select>
              <ChevronDown size={14} />
            </div>
            <div className="projects-select projects-sort">
              <ArrowDownWideNarrow size={16} />
              <select
                value={sort}
                aria-label="项目排序"
                onChange={(event) => {
                  setSort(event.target.value);
                  go(1);
                }}
              >
                <option value="updated">最近更新</option>
                <option value="name">项目名称</option>
                <option value="records">记录最多</option>
                <option value="members">成员最多</option>
              </select>
              <ChevronDown size={14} />
            </div>
            <fieldset className="projects-views" aria-label="切换视图">
              <button
                type="button"
                title="列表视图"
                aria-pressed={view === "list"}
                onClick={() => {
                  setView("list");
                  go(currentPage);
                }}
              >
                <List size={17} />
              </button>
              <button
                type="button"
                title="卡片视图"
                aria-pressed={view === "grid"}
                onClick={() => {
                  setView("grid");
                  go(currentPage);
                }}
              >
                <LayoutGrid size={16} />
              </button>
            </fieldset>
          </div>
        </div>
        {archive.isError && (
          <div className="projects-archive-error" role="alert">
            <span>
              「{archive.variables.name}」{archive.error.message}
            </span>
            <button type="button" aria-label="关闭提示" onClick={archive.reset}>
              <X size={16} />
            </button>
          </div>
        )}
        <div className="projects-results" data-view={view} ref={scroller}>
          <Feedback error={list.error} loading={list.isPending} />
          {pageRows.length > 0 ? (
            <table aria-label="项目">
              <thead>
                <tr>
                  <th>项目名称</th>
                  <th>项目模板</th>
                  <th>状态</th>
                  <th>我的角色</th>
                  <th>成员</th>
                  <th>记录</th>
                  <th>更新时间</th>
                  <th>操作</th>
                  <th aria-label="星标" />
                </tr>
              </thead>
              <tbody>
                {pageRows.map((project) => (
                  <ProjectRow
                    key={project.id}
                    project={project}
                    starred={stars.includes(project.id)}
                    toggle={() => toggleStar(project.id)}
                    archive={archive}
                  />
                ))}
              </tbody>
            </table>
          ) : (
            list.data && (
              <div className="projects-empty">
                <FolderSearch size={34} />
                <strong>
                  {!projects.length
                    ? "暂无项目"
                    : state === "starred" && !term && !template
                      ? "暂无星标项目"
                      : "没有符合条件的项目"}
                </strong>
                {term || template || state !== "all" ? (
                  <Button
                    variant="link"
                    onClick={() => {
                      setSearch("");
                      setTemplate("");
                      setState("all");
                      go(1);
                    }}
                  >
                    查看全部项目
                  </Button>
                ) : (
                  <p>点击「新建项目」，选择模板后即可开始。</p>
                )}
              </div>
            )
          )}
        </div>
        {rows.length > pageSize && <ProjectPager page={currentPage} count={rows.length} go={go} />}
      </section>
      {open && (
        <Modal
          title="新建项目"
          close={() => setOpen(false)}
          busy={create.isPending}
          error={create.error}
          submit="创建"
          onSave={(d) => {
            const template_id = field(d, "template_id");
            create.mutate({
              name: field(d, "name"),
              description: field(d, "description"),
              template_id,
            });
          }}
        >
          <label>
            项目名称
            <input required name="name" maxLength={80} />
          </label>
          <label>
            说明
            <textarea name="description" rows={2} maxLength={300} />
          </label>
          <label>
            绑定模板
            <select required name="template_id" defaultValue="">
              <option value="" disabled>
                请选择模板
              </option>
              {templates.data?.map((t) => (
                <option key={t.id} value={t.id}>
                  {t.name}（v{t.version}）
                </option>
              ))}
            </select>
          </label>
          {templates.data?.length === 0 && (
            <p className="muted text-sm">当前没有可用模板，请先在「模板配置」中创建或恢复模板。</p>
          )}
        </Modal>
      )}
    </div>
  );
}
