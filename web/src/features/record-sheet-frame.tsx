import * as Dialog from "@radix-ui/react-dialog";
import {
  CalendarDays,
  Check,
  FileText,
  GitBranch,
  Hash,
  History,
  Link2,
  ListChecks,
  ListTree,
  Maximize2,
  MessageSquare,
  Minimize2,
  Paperclip,
  SlidersHorizontal,
  SquareCheck,
  Text,
  Trash2,
  UserRound,
  X,
} from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { Button } from "../components/ui/button";
import type { Models } from "../lib/api";
import { statusLabels } from "../lib/fields";
import "./record-sheet.css";

const fieldIcons = {
  member: UserRound,
  record: Link2,
  date: CalendarDays,
  number: Hash,
  boolean: SquareCheck,
  multiselect: ListChecks,
  select: ListTree,
};
export function PropertyIcon({ type }: { type: string }) {
  const Icon = fieldIcons[type as keyof typeof fieldIcons] ?? Text;
  return <Icon size={14} aria-hidden />;
}

export function RecordSheetFrame({
  viewName,
  data,
  codeCount,
  onClose,
  onDelete,
  actionsRef,
  children,
}: {
  viewName: string;
  data?: Models["RecordDetail"];
  codeCount: number;
  onClose: () => void;
  onDelete?: () => void;
  actionsRef: (node: HTMLDivElement | null) => void;
  children: ReactNode;
}) {
  const body = useRef<HTMLDivElement>(null);
  const [scrolled, setScrolled] = useState(false);
  const [wide, setWide] = useState(false);
  const [active, setActive] = useState("content");
  const [copyNotice, setCopyNotice] = useState("");
  const record = data?.record;
  const flowCount = (data?.tasks.length ?? 0) + (data?.waits.length ?? 0);
  const sections = [
    { key: "content", label: "内容", icon: FileText },
    { key: "fields", label: "属性", icon: SlidersHorizontal },
    ...(flowCount ? [{ key: "flow", label: "流程", icon: GitBranch, count: flowCount }] : []),
    { key: "comments", label: "评论", icon: MessageSquare, count: data?.comments.length },
    { key: "links", label: "关联", icon: Link2, count: (data?.links.length ?? 0) + codeCount },
    { key: "files", label: "附件", icon: Paperclip, count: data?.attachments.length },
    { key: "plan", label: "计划", icon: CalendarDays },
    { key: "history", label: "历史", icon: History, count: data?.history.length },
  ];
  useEffect(() => {
    if (!copyNotice) return;
    const timer = window.setTimeout(() => setCopyNotice(""), 2000);
    return () => window.clearTimeout(timer);
  }, [copyNotice]);
  async function copyLink() {
    try {
      await navigator.clipboard.writeText(window.location.href);
      setCopyNotice("链接已复制");
    } catch {
      setCopyNotice("复制失败，请复制地址栏链接");
    }
  }
  function jump(key: string) {
    const pane = body.current;
    const target = pane?.querySelector<HTMLElement>(`[data-sheet-section="${key}"]`);
    if (!pane || !target) return;
    const offset = target.getBoundingClientRect().top - pane.getBoundingClientRect().top;
    pane.scrollTop = key === "content" ? 0 : pane.scrollTop + offset - 16;
    setActive(key);
  }
  function trackSection() {
    const pane = body.current;
    if (!pane) return;
    setScrolled(pane.scrollTop > 68);
    const top = pane.getBoundingClientRect().top;
    const atEnd = pane.scrollTop + pane.clientHeight >= pane.scrollHeight - 1;
    const targets = [...pane.querySelectorAll<HTMLElement>("[data-sheet-section]")];
    // The properties panel stays beside the editor on wide screens.
    // The single-column layout moves properties above workflow and comments.
    let closest = -Infinity;
    let current = "content";
    for (const target of targets) {
      if (getComputedStyle(target).position === "sticky") continue;
      const y = target.getBoundingClientRect().top;
      if (y <= top + 36 && y > closest) {
        closest = y;
        current = target.dataset.sheetSection ?? "content";
      }
    }
    if (atEnd) {
      const selected = targets.find((target) => target.dataset.sheetSection === active);
      if (selected && selected.getBoundingClientRect().top >= top) return;
      setActive("history");
    } else {
      setActive(current);
    }
  }
  return (
    <Dialog.Root
      open
      onOpenChange={(open) => {
        if (!open && !body.current?.closest('[aria-hidden="true"]')) onClose();
      }}
    >
      <Dialog.Portal>
        <Dialog.Overlay className="sheet-overlay record-sheet-overlay" />
        <Dialog.Content
          className="sheet record-sheet"
          data-wide={wide}
          aria-describedby={undefined}
          onEscapeKeyDown={(event) => {
            // Native task dialogs run above Radix and should consume the first Escape.
            const nested = body.current?.querySelector<HTMLDialogElement>("dialog[open]");
            if (!nested) return;
            event.preventDefault();
            if (nested.requestClose) nested.requestClose();
            else nested.dispatchEvent(new Event("cancel", { cancelable: true }));
          }}
          onKeyDown={(event) => {
            if (event.target instanceof Element && event.target.closest("dialog")) return;
            if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
              event.preventDefault();
              event.currentTarget.querySelector<HTMLButtonElement>(".sheet-save-button")?.click();
            }
          }}
        >
          <header className="sheet-head">
            <div className="sheet-meta">
              <Dialog.Close asChild>
                <Button variant="ghost" title="关闭" aria-label="关闭">
                  <X size={18} />
                </Button>
              </Dialog.Close>
              <Dialog.Title asChild>
                <strong title={viewName}>{viewName}</strong>
              </Dialog.Title>
              {record && (
                <>
                  <span className="rv-state" data-state={record.status}>
                    {statusLabels[record.status] ?? record.status}
                  </span>
                  <span className="sheet-version">版本 v{record.revision}</span>
                  {scrolled && record.title && (
                    <span className="sheet-current-title" title={record.title}>
                      {record.title}
                    </span>
                  )}
                </>
              )}
            </div>
            <div className="sheet-head-actions">
              {copyNotice && <output>{copyNotice}</output>}
              <Button variant="ghost" title="复制记录链接" aria-label="复制记录链接" onClick={copyLink}>
                {copyNotice === "链接已复制" ? <Check size={16} /> : <Link2 size={16} />}
              </Button>
              <Button
                variant="ghost"
                className="sheet-resize"
                title={wide ? "还原宽度" : "展开全屏"}
                aria-label={wide ? "还原宽度" : "展开全屏"}
                onClick={() => setWide(!wide)}
              >
                {wide ? <Minimize2 size={16} /> : <Maximize2 size={16} />}
              </Button>
              {onDelete && (
                <Button
                  variant="ghost"
                  className="record-delete"
                  title="删除记录"
                  aria-label="删除记录"
                  onClick={onDelete}
                >
                  <Trash2 size={16} />
                </Button>
              )}
              <div ref={actionsRef} className="sheet-save-host" />
            </div>
          </header>
          {record && (
            <nav className="sheet-jumps" aria-label="记录分区">
              {sections.map(({ key, label, icon: Icon, count }) => (
                <button
                  type="button"
                  key={key}
                  data-jump={key}
                  aria-current={active === key ? "location" : undefined}
                  onClick={(event) => {
                    jump(key);
                    event.currentTarget.scrollIntoView({ block: "nearest", inline: "nearest" });
                  }}
                >
                  <Icon size={15} />
                  {label}
                  {Boolean(count) && <span>{count}</span>}
                </button>
              ))}
            </nav>
          )}
          <div className="sheet-body" ref={body} onScroll={trackSection}>
            {children}
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
