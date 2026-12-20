import {
  ArrowLeft,
  Copy,
  FileText,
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

type TemplateViewItem = { key: string; name: string };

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
            <Tip label="新增视图">
              <span className="template-side-action">
                <Button
                  variant="outline"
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
                  variant="outline"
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
                  variant="outline"
                  className="negative"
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
            <p className="group-label">视图</p>
            {views.length === 0 ? (
              <p className="muted text-xs px-2">暂无视图</p>
            ) : (
              views.map((view, index) => (
                <div className="nav-item" key={view.key}>
                  <Tip
                    label={`${view.name}：点击切换视图，拖动可调整项目内导航顺序`}
                  >
                    <button
                      type="button"
                      draggable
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
                        const from = Number(event.dataTransfer.getData("text/view-index"));
                        if (!Number.isNaN(from)) onMoveView(from, index);
                      }}
                    >
                      <FileText size={17} />
                      <span>{view.name || view.key}</span>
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
            <Tip
              label="新增运行范围；选择范围只改变画布高亮，不创建第二份节点、连线或权限"
            >
              <span className="template-side-action">
                <Button
                  variant="outline"
                  onClick={() => {
                    onAddRange();
                    close();
                  }}
                >
                  <Plus size={15} />
                  <span>设置运行范围</span>
                </Button>
              </span>
            </Tip>
          </div>
          <div className="nav-group">
            <p className="group-label">运行范围</p>
            <div className="nav-item">
              <Tip label="全程；选择范围只改变画布高亮，不创建第二份节点、连线或权限">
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
                <Tip
                  label={`${range.name}；选择范围只改变画布高亮，不创建第二份节点、连线或权限`}
                >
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
