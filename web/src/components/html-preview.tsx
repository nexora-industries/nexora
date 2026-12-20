import { ExternalLink, Maximize2, PlayCircle, RotateCcw, X } from "lucide-react";
import { type ReactNode, useEffect, useId, useMemo, useRef, useState } from "react";
import type { Models } from "../lib/api";
import { htmlByteLength, htmlLimit, htmlPreviewLabel } from "../lib/fields";
import {
  buildInteractivePreview,
  buildStaticPreview,
  htmlFieldError,
} from "../lib/html";
import { Button } from "./ui/button";

type FieldDef = Models["FieldDef"];

function buildPreview(
  source: string,
  interactive: boolean,
): { html: string; externalLimited: boolean; error?: string } {
  try {
    return interactive ? buildInteractivePreview(source) : buildStaticPreview(source);
  } catch (error) {
    return {
      html: "",
      externalLimited: false,
      error: error instanceof Error ? error.message : "预览生成失败",
    };
  }
}

function PreviewFrame({
  source,
  interactive,
  runKey,
  label,
  frameClassName = "html-preview-frame",
}: {
  source: string;
  interactive: boolean;
  runKey: number;
  label: string;
  frameClassName?: string;
}) {
  const preview = useMemo(() => buildPreview(source, interactive), [source, interactive]);
  if (preview.error) {
    return (
      <p role="alert" className="negative text-sm">
        预览失败：{preview.error}。源码与编辑内容已保留。
      </p>
    );
  }
  return (
    <div className="html-preview-frame-wrap">
      {preview.externalLimited && (
        <p className="muted text-xs">检测到外部资源，预览已限制加载，源文件内容保留。</p>
      )}
      <iframe
        key={`${interactive ? "interactive" : "static"}-${runKey}`}
        title={label}
        className={frameClassName}
        sandbox={interactive ? "allow-scripts" : ""}
        srcDoc={preview.html}
        referrerPolicy="no-referrer"
      />
    </div>
  );
}

function PreviewInner({
  source,
  interactiveAllowed,
  fieldName,
  versionLabel,
  draft,
  expanded,
  onClose,
}: {
  source: string;
  interactiveAllowed: boolean;
  fieldName?: string;
  versionLabel: string;
  draft: boolean;
  expanded: boolean;
  onClose?: () => void;
}) {
  const [interactive, setInteractive] = useState(false);
  const [runKey, setRunKey] = useState(0);
  const [enlarged, setEnlarged] = useState(false);
  const dialog = useRef<HTMLDialogElement>(null);
  const sourceRef = useRef(source);

  useEffect(() => {
    if (sourceRef.current !== source) {
      sourceRef.current = source;
      setInteractive(false);
      setRunKey(0);
    }
  }, [source]);

  useEffect(() => {
    if (enlarged) dialog.current?.showModal();
  }, [enlarged]);

  const running = interactive && interactiveAllowed;
  return (
    <div className="html-preview-panel">
      <div className="html-preview-head">
        <div className="row gap-2 wrap">
          {fieldName && <strong>{fieldName}</strong>}
          <span className="tag">演示内容</span>
          <span className="tag">{draft ? "未保存草稿" : versionLabel}</span>
          <span className="tag">{running ? "交互预览" : "静态预览"}</span>
        </div>
        <div className="row gap-2 wrap">
          {interactiveAllowed && !running && (
            <Button type="button" variant="outline" onClick={() => setInteractive(true)}>
              <PlayCircle size={14} />
              运行交互预览
            </Button>
          )}
          {running && (
            <Button type="button" variant="outline" onClick={() => setRunKey((key) => key + 1)}>
              <RotateCcw size={14} />
              重置预览
            </Button>
          )}
          {!expanded && (
            <Button type="button" variant="ghost" onClick={() => setEnlarged(true)}>
              <Maximize2 size={14} />
              放大查看
            </Button>
          )}
          {onClose && (
            <Button type="button" variant="ghost" onClick={onClose} aria-label="关闭预览">
              <X size={15} />
            </Button>
          )}
        </div>
      </div>
      {source.trim() ? (
        <PreviewFrame
          source={source}
          interactive={running}
          runKey={runKey}
          label={draft ? "HTML 草稿预览" : "HTML 预览"}
        />
      ) : (
        <p className="muted text-sm">暂无 HTML 内容。</p>
      )}
      {running && (
        <p className="muted text-xs">
          预览内的按钮、表单和选项卡只改变演示状态；重置、关闭或切换内容后恢复初始画面，不会保存或推进流程。
        </p>
      )}
      {enlarged && (
        <dialog
          ref={dialog}
          className="html-preview-dialog"
          aria-label="放大查看 HTML 预览"
          onCancel={(event) => {
            event.preventDefault();
            setEnlarged(false);
          }}
          onClose={() => setEnlarged(false)}
        >
          <div className="row justify-between mb-3">
            <h3>放大查看</h3>
            <Button
              type="button"
              variant="ghost"
              aria-label="关闭放大预览"
              onClick={() => {
                dialog.current?.close();
                setEnlarged(false);
              }}
            >
              <X size={18} />
            </Button>
          </div>
          <PreviewInner
            source={source}
            interactiveAllowed={interactiveAllowed}
            fieldName={fieldName}
            versionLabel={versionLabel}
            draft={draft}
            expanded
            onClose={() => {
              dialog.current?.close();
              setEnlarged(false);
            }}
          />
        </dialog>
      )}
    </div>
  );
}

function openPreviewInNewTab(source: string, interactive: boolean, title: string) {
  const preview = buildPreview(source, interactive);
  if (preview.error) return preview.error;
  const wrapper = document.implementation.createHTMLDocument(title);
  wrapper.title = title;
  const meta = wrapper.createElement("meta");
  meta.setAttribute("charset", "utf-8");
  wrapper.head.appendChild(meta);
  const style = wrapper.createElement("style");
  style.textContent =
    "html,body{margin:0;height:100%;background:#fff}iframe{display:block;width:100vw;height:100vh;border:0}";
  wrapper.head.appendChild(style);
  const frame = wrapper.createElement("iframe");
  frame.setAttribute("title", title);
  frame.setAttribute("sandbox", interactive ? "allow-scripts" : "");
  frame.setAttribute("srcdoc", preview.html);
  wrapper.body.appendChild(frame);
  const url = URL.createObjectURL(
    new Blob([`<!doctype html>${wrapper.documentElement.outerHTML}`], {
      type: "text/html;charset=utf-8",
    }),
  );
  const link = document.createElement("a");
  link.href = url;
  link.target = "_blank";
  link.rel = "noopener noreferrer";
  link.style.display = "none";
  document.body.appendChild(link);
  link.click();
  link.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 60_000);
  return null;
}

export function HtmlPreviewNewTabButton({
  source,
  title,
  interactive,
}: {
  source: string;
  title: string;
  interactive: boolean;
}) {
  const [error, setError] = useState<string | null>(null);
  return (
    <>
      <Button
        type="button"
        variant="outline"
        disabled={!source.trim()}
        title="在新标签页打开预览"
        onClick={() => setError(openPreviewInNewTab(source, interactive, title))}
      >
        <ExternalLink size={14} />
        在新标签页打开
      </Button>
      {error && (
        <span role="alert" className="negative text-xs">
          {error}
        </span>
      )}
    </>
  );
}

export function HtmlPreviewPanel({
  source,
  interactiveAllowed,
  fieldName,
  versionLabel,
  draft = false,
  onClose,
}: {
  source: string;
  interactiveAllowed: boolean;
  fieldName?: string;
  versionLabel: string;
  draft?: boolean;
  onClose?: () => void;
}) {
  return (
    <PreviewInner
      source={source}
      interactiveAllowed={interactiveAllowed}
      fieldName={fieldName}
      versionLabel={versionLabel}
      draft={draft}
      expanded={false}
      onClose={onClose}
    />
  );
}

export function HtmlFieldEditor({
  field,
  value,
  savedValue,
  versionLabel,
  disabled,
  onChange,
  actions,
}: {
  field: FieldDef;
  value: string;
  savedValue: string;
  versionLabel: string;
  disabled: boolean;
  onChange: (value: string) => void;
  actions?: ReactNode;
}) {
  const id = useId();
  const [previewOpen, setPreviewOpen] = useState(false);
  const bytes = htmlByteLength(value);
  const limit = htmlLimit(field);
  const error = htmlFieldError(field, value);
  const dirty = value !== savedValue;
  return (
    <div className="span-2 html-field">
      <div className="html-field-head">
        <label className="form-label" htmlFor={id}>
          {field.name}
          {field.required && <span className="negative"> *</span>}
        </label>
        {actions && <div className="html-field-actions">{actions}</div>}
      </div>
      <textarea
        id={id}
        className="html-source-input"
        rows={10}
        disabled={disabled}
        spellCheck={false}
        placeholder="粘贴 HTML 片段或完整单文件页面，可包含内联样式和脚本"
        value={value}
        onChange={(event) => onChange(event.target.value)}
      />
      <div className="html-field-meta">
        <span className={bytes > limit ? "negative text-xs" : "muted text-xs"}>
          {bytes} / {limit} 字节
        </span>
        <span className="muted text-xs">预览方式：{htmlPreviewLabel(field.html_preview)}</span>
        {dirty && <span className="tag">未保存</span>}
        {dirty && <span className="muted text-xs">预览草稿只读取当前编辑内容，不保存、不发起流程</span>}
        {error && <span className="negative text-xs">{error}</span>}
      </div>
      <div className="row gap-2">
        <Button type="button" variant="outline" onClick={() => setPreviewOpen((open) => !open)}>
          {previewOpen ? "收起预览" : "预览草稿"}
        </Button>
      </div>
      {previewOpen && (
        <HtmlPreviewPanel
          source={value}
          interactiveAllowed={field.html_preview === "interactive"}
          fieldName={field.name}
          versionLabel={dirty ? "未保存草稿" : versionLabel}
          draft={dirty}
          onClose={() => setPreviewOpen(false)}
        />
      )}
    </div>
  );
}

export function HtmlFieldViewer({
  field,
  value,
  versionLabel,
}: {
  field: FieldDef;
  value: unknown;
  versionLabel: string;
}) {
  const [showSource, setShowSource] = useState(false);
  const [previewOpen, setPreviewOpen] = useState(false);
  const source =
    typeof value === "string" ? value : value === null || value === undefined ? "" : String(value);
  if (!source.trim()) return <span className="muted">—</span>;
  return (
    <div className="html-field-viewer">
      <div className="row gap-2 wrap">
        <Button type="button" variant="outline" onClick={() => setShowSource((open) => !open)}>
          {showSource ? "隐藏源码" : "查看源码"}
        </Button>
        <Button type="button" variant="outline" onClick={() => setPreviewOpen((open) => !open)}>
          {previewOpen ? "收起预览" : "预览"}
        </Button>
        <span className="muted text-xs">{htmlPreviewLabel(field.html_preview)}</span>
      </div>
      {showSource && <pre className="html-source">{source}</pre>}
      {previewOpen && (
        <HtmlPreviewPanel
          source={source}
          interactiveAllowed={field.html_preview === "interactive"}
          fieldName={field.name}
          versionLabel={versionLabel}
          onClose={() => setPreviewOpen(false)}
        />
      )}
    </div>
  );
}

export function InlineHtmlField({
  field,
  source,
  versionLabel,
  draft,
  actions,
}: {
  field: FieldDef;
  source: string;
  versionLabel: string;
  draft: boolean;
  actions?: ReactNode;
}) {
  return (
    <section className="inline-html-field" aria-label={`${field.name} 内联预览`}>
      <div className="row gap-2 wrap">
        <strong>
          {field.name}
          {field.required && <span className="negative"> *</span>}
        </strong>
        <span className="tag">演示内容</span>
        <span className="tag">{draft ? "未保存草稿" : versionLabel}</span>
        {actions && <div className="inline-html-field-actions">{actions}</div>}
      </div>
      {source.trim() ? (
        <PreviewFrame
          source={source}
          interactive={false}
          runKey={0}
          label={`${field.name} 内联预览`}
          frameClassName="inline-html-frame"
        />
      ) : (
        <p className="muted text-sm">暂无 HTML 内容，切换到 HTML 后可编辑源码。</p>
      )}
    </section>
  );
}
