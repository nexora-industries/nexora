import {
  ArrowLeft,
  Copy,
  GripVertical,
  LayoutGrid,
  List,
  ListTree,
  PanelsTopLeft,
  Plus,
  Route,
  Trash2,
  Workflow,
} from "lucide-react";
import { type ReactElement, type ReactNode, useMemo } from "react";
import { Link, NavLink, useLocation } from "react-router-dom";
import { Button } from "../components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "../components/ui/tooltip";
import type { Props } from "../features/members";
import { ShellFrame } from "./frame";
import type { nav } from "./nav";

type TemplateHead = {
  name: string;
  version?: number;
  publish_enabled?: boolean;
};

type TemplateViewItem = { key: string; name: string; display?: string | null };

type TemplateRangeItem = { key: string; name: string };

function Tip({ label, children }: { label: string; children: ReactElement }) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>{children}</TooltipTrigger>
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}

function TemplateSidebar({
  templateId,
  template,
  views,
  activeView,
  ranges,
  selectedRange,
  tab,
  canRemoveView,
  compact,
  close,
  onView,
  onAddView,
  onCopyView,
  onRemoveView,
  onMoveView,
  onSelectRange,
  onAddRange,
}: {
  templateId: string;
  template?: TemplateHead;
  views: TemplateViewItem[];
  activeView?: string;
  ranges: TemplateRangeItem[];
  selectedRange: string | null;
  tab: "views" | "flow";
  canRemoveView: boolean;
  compact: boolean;
  close: () => void;
  onView: (key: string) => void;
  onAddView: () => void;
  onCopyView: () => void;
  onRemoveView: () => void;
  onMoveView: (from: number, to: number) => void;
  onSelectRange: (key: string | null) => void;
  onAddRange: () => void;
}) {
  return (
    <nav
      aria-label="模板导航"
      className={
        compact
          ? "project-nav project-side-nav template-side-nav compact"
          : "project-nav project-side-nav template-side-nav"
      }
    >
      <div className="project-side-head">
        <div className="project-side-title">
          <span className="project-side-icon">
            <PanelsTopLeft size={17} />
          </span>
          <div className="min-w-0">
            <strong className="truncate">{template?.name ?? "模板"}</strong>
            {template && (
              <p className="text-xs truncate muted">
                v{template.version ?? "—"}
                {template.publish_enabled ? " · 已启用发布管理" : ""}
              </p>
            )}
          </div>
        </div>
      </div>
      <div className="nav-group">
        <div className="nav-item">
          <Tip label="模板配置">
            <Link to="/templates" onClick={close}>
              <ArrowLeft size={17} />
              <span>模板配置</span>
            </Link>
          </Tip>
        </div>
      </div>
      <div className="nav-group">
        <p className="group-label">设计</p>
        <div className="nav-item">
          <Tip label="视图设计">
            <NavLink to={`/templates/${templateId}/edit/views`} end onClick={close}>
              <ListTree size={17} />
              <span>视图设计</span>
            </NavLink>
          </Tip>
        </div>
        <div className="nav-item">
          <Tip label="流程设计">
            <NavLink to={`/templates/${templateId}/edit/flow`} end onClick={close}>
              <Workflow size={17} />
              <span>流程设计</span>
            </NavLink>
          </Tip>
        </div>
      </div>
      {tab === "views" ? (
        <>
          <div className="template-side-actions">
            <strong>
              视图 <span>{views.length}</span>
            </strong>
            <Tip label="新增视图">
              <span className="template-side-action">
                <Button
                  variant="ghost"
                  aria-label="新增视图"
                  onClick={() => {
                    onAddView();
                    close();
                  }}
                >
                  <Plus size={15} />
                </Button>
              </span>
            </Tip>
            <Tip label="复制当前视图">
              <span className="template-side-action">
                <Button
                  variant="ghost"
                  aria-label="复制视图"
                  onClick={() => {
                    onCopyView();
                    close();
                  }}
                >
                  <Copy size={15} />
                </Button>
              </span>
            </Tip>
            <Tip label={canRemoveView ? "删除当前视图" : "至少保留一个视图"}>
              <span className="template-side-action">
                <Button
                  variant="ghost"
                  className="remove-view"
                  aria-label="删除视图"
                  disabled={!canRemoveView}
                  onClick={() => {
                    onRemoveView();
                    close();
                  }}
                >
                  <Trash2 size={15} />
                </Button>
              </span>
            </Tip>
          </div>
          <div className="nav-group">
            {views.length === 0 ? (
              <p className="muted text-xs px-2">暂无视图</p>
            ) : (
              views.map((view, index) => (
                <div className="nav-item" key={view.key}>
                  <Tip label={`${view.name}，拖动可调整导航顺序`}>
                    <button
                      type="button"
                      draggable
                      aria-pressed={activeView === view.key}
                      className={activeView === view.key ? "active" : ""}
                      onClick={() => {
                        onView(view.key);
                        close();
                      }}
                      onDragStart={(event) =>
                        event.dataTransfer.setData("text/view-index", String(index))
                      }
                      onDragOver={(event) => event.preventDefault()}
                      onDrop={(event) => {
                        event.preventDefault();
                        const from = event.dataTransfer.getData("text/view-index");
                        if (from && views[Number(from)]) onMoveView(Number(from), index);
                      }}
                    >
                      {view.display === "grid" ? (
                        <LayoutGrid size={16} />
                      ) : view.display === "tree" ? (
                        <ListTree size={16} />
                      ) : (
                        <List size={16} />
                      )}
                      <span>{view.name || view.key}</span>
                      <GripVertical className="template-grip" size={14} />
                    </button>
                  </Tip>
                </div>
              ))
            )}
          </div>
        </>
      ) : (
        <>
          <div className="template-side-actions">
            <strong>运行范围</strong>
            <Tip label="设置运行范围">
              <span className="template-side-action">
                <Button
                  variant="ghost"
                  aria-label="设置运行范围"
                  onClick={() => {
                    onAddRange();
                    close();
                  }}
                >
                  <Plus size={15} />
                </Button>
              </span>
            </Tip>
          </div>
          <div className="nav-group">
            <div className="nav-item">
              <Tip label="全程，显示全部节点与连线">
                <button
                  type="button"
                  className={selectedRange === null ? "active" : ""}
                  onClick={() => {
                    onSelectRange(null);
                    close();
                  }}
                >
                  <Route size={17} />
                  <span>全程</span>
                </button>
              </Tip>
            </div>
            {ranges.map((range) => (
              <div className="nav-item" key={range.key}>
                <Tip label={`${range.name}，高亮此范围内的节点`}>
                  <button
                    type="button"
                    className={selectedRange === range.key ? "active" : ""}
                    onClick={() => {
                      onSelectRange(range.key);
                      close();
                    }}
                  >
                    <Route size={17} />
                    <span>{range.name || range.key}</span>
                  </button>
                </Tip>
              </div>
            ))}
          </div>
        </>
      )}
    </nav>
  );
}

export function TemplateLayout({
  me,
  templateId,
  template,
  views,
  activeView,
  ranges,
  selectedRange,
  tab,
  canRemoveView,
  onView,
  onAddView,
  onCopyView,
  onRemoveView,
  onMoveView,
  onSelectRange,
  onAddRange,
  children,
}: {
  me: Props["me"];
  templateId: string;
  template?: TemplateHead;
  views: TemplateViewItem[];
  activeView?: string;
  ranges: TemplateRangeItem[];
  selectedRange: string | null;
  tab: "views" | "flow";
  canRemoveView: boolean;
  onView: (key: string) => void;
  onAddView: () => void;
  onCopyView: () => void;
  onRemoveView: () => void;
  onMoveView: (from: number, to: number) => void;
  onSelectRange: (key: string | null) => void;
  onAddRange: () => void;
  children: ReactNode;
}) {
  const path = useLocation().pathname;
  const searchItems = useMemo<typeof nav>(
    () => [
      { key: "templates", name: "模板配置", icon: PanelsTopLeft, path: "/templates" },
      {
        key: "template-views",
        name: "视图设计",
        icon: ListTree,
        path: `/templates/${templateId}/edit/views`,
      },
      {
        key: "template-flow",
        name: "流程设计",
        icon: Workflow,
        path: `/templates/${templateId}/edit/flow`,
      },
    ],
    [templateId],
  );
  return (
    <ShellFrame
      me={me}
      path={path}
      title={template?.name ?? "模板"}
      crumbs={[{ name: "模板配置", to: "/templates" }]}
      searchItems={searchItems}
      sidebar={({ compact, close }) => (
        <TemplateSidebar
          templateId={templateId}
          template={template}
          views={views}
          activeView={activeView}
          ranges={ranges}
          selectedRange={selectedRange}
          tab={tab}
          canRemoveView={canRemoveView}
          compact={compact}
          close={close}
          onView={onView}
          onAddView={onAddView}
          onCopyView={onCopyView}
          onRemoveView={onRemoveView}
          onMoveView={onMoveView}
          onSelectRange={onSelectRange}
          onAddRange={onAddRange}
        />
      )}
    >
      {children}
    </ShellFrame>
  );
}
