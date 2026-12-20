// biome-ignore-all lint/a11y/useSemanticElements: 所见即所得编辑区必须使用 contentEditable，不能替换为 input/textarea
import {
  Bold,
  Code,
  Eraser,
  FileCode,
  ImagePlus,
  Italic,
  Link2,
  List,
  ListOrdered,
  ListTodo,
  Minus,
  PenLine,
  Quote,
  Redo2,
  SquareCode,
  Strikethrough,
  Table,
  Undo2,
  Unlink,
} from "lucide-react";
import {
  type ClipboardEvent,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { usePrompt } from "./dialog-provider";
import { htmlToMarkdown, isSafeLinkUrl, markdownToHtml, sanitizeMarkdownHtml } from "../lib/markdown";

type FormatState = {
  bold: boolean;
  italic: boolean;
  strike: boolean;
  inlineCode: boolean;
  link: boolean;
  bulletList: boolean;
  orderedList: boolean;
  block: string;
};

const EMPTY_FORMAT: FormatState = {
  bold: false,
  italic: false,
  strike: false,
  inlineCode: false,
  link: false,
  bulletList: false,
  orderedList: false,
  block: "p",
};

function queryCommandState(command: string): boolean {
  try {
    return document.queryCommandState(command);
  } catch {
    return false;
  }
}

function closestWithin(node: Node | null, root: HTMLElement, selector: string) {
  let current: Node | null = node;
  while (current && current !== root) {
    if (current.nodeType === 1) {
      const element = current as HTMLElement;
      if (element.matches(selector)) return element;
    }
    current = current.parentNode;
  }
  return null;
}

function closestBlockTag(node: Node | null, root: HTMLElement): string {
  let current: Node | null = node;
  let fallback = "p";
  while (current && current !== root) {
    if (current.nodeType === 1) {
      const tag = (current as HTMLElement).tagName.toLowerCase();
      if (tag === "h1" || tag === "h2" || tag === "h3" || tag === "h4" || tag === "h5" || tag === "h6") {
        return tag;
      }
      if (tag === "blockquote" || tag === "pre") return tag;
      if (tag === "p" || tag === "li" || tag === "td" || tag === "th") fallback = "p";
    }
    current = current.parentNode;
  }
  return fallback;
}

function sameFormat(left: FormatState, right: FormatState) {
  return (
    left.bold === right.bold &&
    left.italic === right.italic &&
    left.strike === right.strike &&
    left.inlineCode === right.inlineCode &&
    left.link === right.link &&
    left.bulletList === right.bulletList &&
    left.orderedList === right.orderedList &&
    left.block === right.block
  );
}

function setCaretAfter(node: Node) {
  const range = document.createRange();
  range.setStartAfter(node);
  range.collapse(true);
  const selection = window.getSelection();
  selection?.removeAllRanges();
  selection?.addRange(range);
}

function setCaretAtEnd(root: HTMLElement) {
  const range = document.createRange();
  range.selectNodeContents(root);
  range.collapse(false);
  const selection = window.getSelection();
  selection?.removeAllRanges();
  selection?.addRange(range);
  return range;
}

function ToolbarButton({
  label,
  active,
  disabled,
  onClick,
  children,
}: {
  label: string;
  active?: boolean;
  disabled?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      className={active ? "markdown-toolbar-button active" : "markdown-toolbar-button"}
      aria-label={label}
      aria-pressed={active}
      title={label}
      disabled={disabled}
      onMouseDown={(event) => event.preventDefault()}
      onClick={onClick}
    >
      {children}
    </button>
  );
}

export function MarkdownEditor({
  value,
  onChange,
  disabled = false,
  ariaLabel = "正文",
  placeholder = "输入正文，支持标题、列表、图片等 Markdown 内容",
  onUploadImage,
}: {
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
  ariaLabel?: string;
  placeholder?: string;
  onUploadImage?: (file: File) => Promise<string>;
}) {
  const rootRef = useRef<HTMLDivElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const savedRangeRef = useRef<Range | null>(null);
  const lastValueRef = useRef<string | null>(null);
  const sourceRef = useRef<HTMLTextAreaElement>(null);
  const focusAfterSwitchRef = useRef(false);
  const [format, setFormat] = useState<FormatState>(EMPTY_FORMAT);
  const [uploading, setUploading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [mode, setMode] = useState<"rich" | "source">("rich");
  const prompt = usePrompt();

  const currentRange = useCallback(() => {
    const root = rootRef.current;
    const selection = window.getSelection();
    if (!root || !selection || selection.rangeCount === 0) return null;
    const range = selection.getRangeAt(0);
    if (!root.contains(range.commonAncestorContainer)) return null;
    return range;
  }, []);

  const rememberSelection = useCallback(() => {
    const range = currentRange();
    if (range) savedRangeRef.current = range.cloneRange();
  }, [currentRange]);

  const restoreSelection = useCallback(() => {
    const root = rootRef.current;
    if (!root) return null;
    const selection = window.getSelection();
    if (!selection) return null;
    // 工具栏按钮阻止了 mousedown 的默认行为，选区仍在编辑区内；
    // 此时保留浏览器当前的输入格式状态（例如连续切换加粗），不要重建选区。
    if (document.activeElement === root) {
      const live = currentRange();
      if (live) return live;
    }
    root.focus();
    const saved = savedRangeRef.current;
    let range: Range;
    if (saved && root.contains(saved.startContainer) && root.contains(saved.endContainer)) {
      range = saved;
    } else {
      range = setCaretAtEnd(root);
    }
    selection.removeAllRanges();
    selection.addRange(range);
    return range;
  }, [currentRange]);

  const emit = useCallback(() => {
    const root = rootRef.current;
    if (!root) return;
    const markdown = htmlToMarkdown(root.innerHTML);
    root.dataset.empty = String(markdown === "");
    if (markdown === lastValueRef.current) return;
    lastValueRef.current = markdown;
    onChange(markdown);
  }, [onChange]);

  const syncFormat = useCallback(() => {
    const root = rootRef.current;
    const selection = window.getSelection();
    if (
      !root ||
      !selection ||
      selection.rangeCount === 0 ||
      !selection.anchorNode ||
      !root.contains(selection.anchorNode)
    ) {
      return;
    }
    const anchor = selection.anchorNode;
    const next: FormatState = {
      bold: queryCommandState("bold"),
      italic: queryCommandState("italic"),
      strike: queryCommandState("strikeThrough"),
      inlineCode: Boolean(closestWithin(anchor, root, "code")),
      link: Boolean(closestWithin(anchor, root, "a")),
      bulletList: queryCommandState("insertUnorderedList"),
      orderedList: queryCommandState("insertOrderedList"),
      block: closestBlockTag(anchor, root),
    };
    setFormat((previous) => (sameFormat(previous, next) ? previous : next));
  }, []);

  useEffect(() => {
    try {
      document.execCommand("defaultParagraphSeparator", false, "p");
    } catch {
      // 浏览器不支持时使用默认段落行为，序列化仍按段落处理。
    }
  }, []);

  // 外部值变化（切换记录、保存后刷新）时才重渲染正文，用户输入不回写 innerHTML，避免光标跳动。
  // 纯文本模式下不渲染富文本区；切回富文本时会强制按当前 Markdown 重新渲染。
  useEffect(() => {
    if (mode !== "rich") return;
    const root = rootRef.current;
    if (!root || lastValueRef.current === value) return;
    root.innerHTML = markdownToHtml(value);
    root.dataset.empty = String(value.trim() === "");
    lastValueRef.current = value;
  }, [mode, value]);

  useEffect(() => {
    const handleSelectionChange = () => {
      const root = rootRef.current;
      const selection = window.getSelection();
      if (!root || !selection || selection.rangeCount === 0) return;
      const range = selection.getRangeAt(0);
      if (!root.contains(range.commonAncestorContainer)) return;
      savedRangeRef.current = range.cloneRange();
      syncFormat();
    };
    handleSelectionChange();
    document.addEventListener("selectionchange", handleSelectionChange);
    return () => document.removeEventListener("selectionchange", handleSelectionChange);
  }, [syncFormat]);

  const toggleMode = useCallback(() => {
    if (mode === "rich") {
      emit();
      setMode("source");
    } else {
      setMode("rich");
    }
    // 富文本区在纯文本模式下会卸载，切回时强制按当前 Markdown 重新渲染。
    lastValueRef.current = null;
    focusAfterSwitchRef.current = true;
  }, [emit, mode]);

  useEffect(() => {
    if (!focusAfterSwitchRef.current) return;
    focusAfterSwitchRef.current = false;
    if (mode === "source") {
      const input = sourceRef.current;
      if (input && !input.disabled) {
        input.focus();
        input.setSelectionRange(input.value.length, input.value.length);
      }
    } else {
      const root = rootRef.current;
      if (root && !disabled) {
        root.focus();
        const range = setCaretAtEnd(root);
        savedRangeRef.current = range.cloneRange();
      }
    }
  }, [disabled, mode]);

  const runCommand = useCallback(
    (command: string, commandValue?: string) => {
      if (disabled) return;
      restoreSelection();
      document.execCommand(command, false, commandValue);
      syncFormat();
      emit();
    },
    [disabled, emit, restoreSelection, syncFormat],
  );

  const applyBlock = useCallback(
    (tag: string) => {
      if (disabled) return;
      restoreSelection();
      if (tag === "p") {
        document.execCommand("formatBlock", false, "<p>");
      } else if (tag === "ul" || tag === "ol") {
        document.execCommand(tag === "ul" ? "insertUnorderedList" : "insertOrderedList");
      } else {
        document.execCommand("formatBlock", false, `<${tag}>`);
      }
      syncFormat();
      emit();
    },
    [disabled, emit, restoreSelection, syncFormat],
  );

  const toggleInlineCode = useCallback(() => {
    if (disabled) return;
    const root = rootRef.current;
    if (!root) return;
    restoreSelection();
    const selection = window.getSelection();
    if (!selection || selection.rangeCount === 0) return;
    const range = selection.getRangeAt(0);
    const existing = closestWithin(selection.anchorNode, root, "code");
    if (existing?.parentNode) {
      const parent = existing.parentNode;
      const marker = document.createRange();
      marker.setStartAfter(existing);
      marker.collapse(true);
      while (existing.firstChild) parent.insertBefore(existing.firstChild, existing);
      existing.remove();
      selection.removeAllRanges();
      selection.addRange(marker);
    } else if (!range.collapsed) {
      const code = document.createElement("code");
      code.appendChild(range.extractContents());
      range.insertNode(code);
      const next = document.createRange();
      next.selectNodeContents(code);
      selection.removeAllRanges();
      selection.addRange(next);
    } else {
      return;
    }
    rememberSelection();
    syncFormat();
    emit();
  }, [disabled, emit, rememberSelection, restoreSelection, syncFormat]);

  const editLink = useCallback(async () => {
    if (disabled) return;
    const root = rootRef.current;
    if (!root) return;
    restoreSelection();
    const selection = window.getSelection();
    if (!selection || selection.rangeCount === 0) return;
    const range = selection.getRangeAt(0);
    const existing = closestWithin(selection.anchorNode, root, "a");
    const href = await prompt({
      title: existing ? "编辑链接" : "插入链接",
      description: "支持 http/https、mailto、站内路径或 #锚点。",
      label: "链接地址",
      defaultValue: existing?.getAttribute("href") ?? "https://",
      placeholder: "https://",
      confirmText: existing ? "更新链接" : "下一步",
      validate: (value) => {
        const next = value.trim();
        return next && !isSafeLinkUrl(next)
          ? "链接地址仅支持 http/https、mailto、站内路径或 #锚点"
          : null;
      },
    });
    if (href === null) return;
    restoreSelection();
    const nextHref = href.trim();
    if (!nextHref) {
      if (existing) document.execCommand("unlink");
      syncFormat();
      emit();
      return;
    }
    if (!isSafeLinkUrl(nextHref)) {
      setError("链接地址仅支持 http/https、mailto、站内路径或 #锚点");
      return;
    }
    setError(null);
    if (existing) {
      existing.setAttribute("href", nextHref);
    } else if (!range.collapsed) {
      document.execCommand("createLink", false, nextHref);
    } else {
      const text = await prompt({
        title: "链接文字",
        label: "显示文字",
        defaultValue: nextHref,
        placeholder: "显示在正文中的文字",
        confirmText: "插入链接",
      });
      if (text === null) return;
      restoreSelection();
      const anchor = document.createElement("a");
      anchor.setAttribute("href", nextHref);
      anchor.textContent = text || nextHref;
      range.insertNode(anchor);
      setCaretAfter(anchor);
    }
    rememberSelection();
    syncFormat();
    emit();
  }, [disabled, emit, prompt, rememberSelection, restoreSelection, syncFormat]);

  const insertTable = useCallback(() => {
    if (disabled) return;
    restoreSelection();
    document.execCommand(
      "insertHTML",
      false,
      `<table><thead><tr><th>列 1</th><th>列 2</th><th>列 3</th></tr></thead><tbody><tr><td><br></td><td><br></td><td><br></td></tr><tr><td><br></td><td><br></td><td><br></td></tr></tbody></table><p><br></p>`,
    );
    const root = rootRef.current;
    const table = root?.querySelector("table:last-of-type");
    const cell = table?.querySelector("th, td");
    if (cell) {
      const range = document.createRange();
      range.selectNodeContents(cell);
      range.collapse(true);
      const selection = window.getSelection();
      selection?.removeAllRanges();
      selection?.addRange(range);
      savedRangeRef.current = range.cloneRange();
    }
    syncFormat();
    emit();
  }, [disabled, emit, restoreSelection, syncFormat]);

  const insertTaskList = useCallback(() => {
    if (disabled) return;
    restoreSelection();
    document.execCommand(
      "insertHTML",
      false,
      '<ul><li><input type="checkbox"> 待办事项</li></ul><p><br></p>',
    );
    syncFormat();
    emit();
  }, [disabled, emit, restoreSelection, syncFormat]);

  const clearFormatting = useCallback(() => {
    if (disabled) return;
    restoreSelection();
    document.execCommand("removeFormat");
    document.execCommand("unlink");
    if (queryCommandState("insertUnorderedList")) document.execCommand("insertUnorderedList");
    if (queryCommandState("insertOrderedList")) document.execCommand("insertOrderedList");
    document.execCommand("formatBlock", false, "<p>");
    syncFormat();
    emit();
  }, [disabled, emit, restoreSelection, syncFormat]);

  const insertImage = useCallback(
    (url: string, alt: string) => {
      const root = rootRef.current;
      if (!root) return;
      restoreSelection();
      const selection = window.getSelection();
      if (!selection || selection.rangeCount === 0) return;
      const range = selection.getRangeAt(0);
      const image = document.createElement("img");
      image.setAttribute("src", url);
      image.setAttribute("alt", alt);
      range.deleteContents();
      range.insertNode(image);
      if (image.parentNode === root) {
        const paragraph = document.createElement("p");
        paragraph.appendChild(document.createElement("br"));
        root.insertBefore(paragraph, image.nextSibling);
        const next = document.createRange();
        next.setStart(paragraph, 0);
        next.collapse(true);
        selection.removeAllRanges();
        selection.addRange(next);
        savedRangeRef.current = next.cloneRange();
      } else {
        setCaretAfter(image);
        const after = currentRange();
        if (after) savedRangeRef.current = after.cloneRange();
      }
      emit();
    },
    [currentRange, emit, restoreSelection],
  );

  const handleFiles = useCallback(
    async (files: File[]) => {
      const images = files.filter((file) => file.type.startsWith("image/"));
      if (images.length === 0) return;
      if (!onUploadImage) {
        setError("请先保存记录后再插入图片");
        return;
      }
      if (disabled) return;
      setError(null);
      setUploading(true);
      try {
        for (const file of images) {
          const url = await onUploadImage(file);
          insertImage(url, file.name.replace(/\.[^.]+$/, "") || "图片");
        }
      } catch (caught) {
        setError(caught instanceof Error ? caught.message : "图片上传失败");
      } finally {
        setUploading(false);
      }
    },
    [disabled, insertImage, onUploadImage],
  );

  const handlePaste = useCallback(
    (event: ClipboardEvent<HTMLDivElement>) => {
      if (disabled) return;
      const files = Array.from(event.clipboardData.files ?? []);
      if (files.some((file) => file.type.startsWith("image/"))) {
        event.preventDefault();
        rememberSelection();
        void handleFiles(files);
        return;
      }
      const html = event.clipboardData.getData("text/html");
      if (!html) return;
      event.preventDefault();
      const clean = sanitizeMarkdownHtml(html);
      if (!clean.trim()) return;
      restoreSelection();
      document.execCommand("insertHTML", false, clean);
      syncFormat();
      emit();
    },
    [disabled, emit, handleFiles, rememberSelection, restoreSelection, syncFormat],
  );

  const handleKeyDown = useCallback(
    (event: KeyboardEvent<HTMLDivElement>) => {
      if (disabled) return;
      const modifier = event.metaKey || event.ctrlKey;
      if (!modifier) return;
      if (event.key.toLowerCase() === "b") {
        event.preventDefault();
        runCommand("bold");
      } else if (event.key.toLowerCase() === "i") {
        event.preventDefault();
        runCommand("italic");
      } else if (event.key.toLowerCase() === "k") {
        event.preventDefault();
        editLink();
      }
    },
    [disabled, editLink, runCommand],
  );

  const handleContentClick = useCallback(
    (event: MouseEvent<HTMLDivElement>) => {
      const target = event.target;
      if (target instanceof HTMLAnchorElement) {
        if (disabled) return;
        event.preventDefault();
        if (event.metaKey || event.ctrlKey) window.open(target.href, "_blank", "noreferrer");
        return;
      }
      if (target instanceof HTMLInputElement && target.type === "checkbox") {
        if (disabled) {
          event.preventDefault();
          return;
        }
        window.setTimeout(() => {
          emit();
          syncFormat();
        }, 0);
      }
    },
    [disabled, emit, syncFormat],
  );

  const isEmpty = value.trim() === "";
  const formattingDisabled = disabled || mode === "source";
  return (
    <div
      className={disabled ? "markdown-editor disabled" : "markdown-editor"}
      data-mode={mode}
      aria-disabled={disabled || undefined}
    >
      <div className="markdown-toolbar" role="toolbar" aria-label="Markdown 工具栏">
        <div className="markdown-toolbar-group">
          <ToolbarButton label="撤销" disabled={formattingDisabled} onClick={() => runCommand("undo")}>
            <Undo2 size={15} />
          </ToolbarButton>
          <ToolbarButton label="重做" disabled={formattingDisabled} onClick={() => runCommand("redo")}>
            <Redo2 size={15} />
          </ToolbarButton>
        </div>
        <div className="markdown-toolbar-group">
          <select
            className="markdown-block-select"
            aria-label="段落样式"
            value={format.block}
            disabled={formattingDisabled}
            onChange={(event) => applyBlock(event.target.value)}
          >
            <option value="p">正文</option>
            <option value="h1">标题 1</option>
            <option value="h2">标题 2</option>
            <option value="h3">标题 3</option>
            <option value="h4">标题 4</option>
            <option value="h5">标题 5</option>
            <option value="h6">标题 6</option>
            <option value="blockquote">引用</option>
            <option value="pre">代码块</option>
          </select>
        </div>
        <div className="markdown-toolbar-group">
          <ToolbarButton
            label="加粗"
            active={format.bold}
            disabled={formattingDisabled}
            onClick={() => runCommand("bold")}
          >
            <Bold size={15} />
          </ToolbarButton>
          <ToolbarButton
            label="斜体"
            active={format.italic}
            disabled={formattingDisabled}
            onClick={() => runCommand("italic")}
          >
            <Italic size={15} />
          </ToolbarButton>
          <ToolbarButton
            label="删除线"
            active={format.strike}
            disabled={formattingDisabled}
            onClick={() => runCommand("strikeThrough")}
          >
            <Strikethrough size={15} />
          </ToolbarButton>
          <ToolbarButton
            label="行内代码"
            active={format.inlineCode}
            disabled={formattingDisabled}
            onClick={toggleInlineCode}
          >
            <Code size={15} />
          </ToolbarButton>
        </div>
        <div className="markdown-toolbar-group">
          <ToolbarButton
            label="无序列表"
            active={format.bulletList}
            disabled={formattingDisabled}
            onClick={() => runCommand("insertUnorderedList")}
          >
            <List size={15} />
          </ToolbarButton>
          <ToolbarButton
            label="有序列表"
            active={format.orderedList}
            disabled={formattingDisabled}
            onClick={() => runCommand("insertOrderedList")}
          >
            <ListOrdered size={15} />
          </ToolbarButton>
          <ToolbarButton label="任务列表" disabled={formattingDisabled} onClick={insertTaskList}>
            <ListTodo size={15} />
          </ToolbarButton>
        </div>
        <div className="markdown-toolbar-group">
          <ToolbarButton
            label="引用"
            active={format.block === "blockquote"}
            disabled={formattingDisabled}
            onClick={() => applyBlock(format.block === "blockquote" ? "p" : "blockquote")}
          >
            <Quote size={15} />
          </ToolbarButton>
          <ToolbarButton
            label="代码块"
            active={format.block === "pre"}
            disabled={formattingDisabled}
            onClick={() => applyBlock(format.block === "pre" ? "p" : "pre")}
          >
            <SquareCode size={15} />
          </ToolbarButton>
        </div>
        <div className="markdown-toolbar-group">
          <ToolbarButton
            label="插入链接"
            active={format.link}
            disabled={formattingDisabled}
            onClick={editLink}
          >
            <Link2 size={15} />
          </ToolbarButton>
          <ToolbarButton
            label="移除链接"
            disabled={formattingDisabled || !format.link}
            onClick={() => runCommand("unlink")}
          >
            <Unlink size={15} />
          </ToolbarButton>
        </div>
        <div className="markdown-toolbar-group">
          <ToolbarButton
            label="插入图片"
            disabled={formattingDisabled || uploading || !onUploadImage}
            onClick={() => fileInputRef.current?.click()}
          >
            <ImagePlus size={15} />
          </ToolbarButton>
          <ToolbarButton label="插入表格" disabled={formattingDisabled} onClick={insertTable}>
            <Table size={15} />
          </ToolbarButton>
          <ToolbarButton
            label="分割线"
            disabled={formattingDisabled}
            onClick={() => runCommand("insertHorizontalRule")}
          >
            <Minus size={15} />
          </ToolbarButton>
          <ToolbarButton label="清除格式" disabled={formattingDisabled} onClick={clearFormatting}>
            <Eraser size={15} />
          </ToolbarButton>
        </div>
        {!onUploadImage && !disabled && mode === "rich" && (
          <span className="markdown-toolbar-hint">保存记录后可插入本地图片</span>
        )}
        <button
          type="button"
          className="markdown-mode-toggle"
          aria-label={mode === "rich" ? "切换到纯文本编辑" : "切换到富文本编辑"}
          title={mode === "rich" ? "切换到纯文本编辑" : "切换到富文本编辑"}
          onClick={toggleMode}
        >
          {mode === "rich" ? <FileCode size={14} /> : <PenLine size={14} />}
          <span>{mode === "rich" ? "纯文本" : "富文本"}</span>
        </button>
      </div>
      <input
        ref={fileInputRef}
        type="file"
        accept="image/*"
        multiple
        hidden
        onChange={(event) => {
          const files = Array.from(event.target.files ?? []);
          event.target.value = "";
          void handleFiles(files);
        }}
      />
      {mode === "source" ? (
        <textarea
          ref={sourceRef}
          className="markdown-source-input"
          aria-label={ariaLabel}
          value={value}
          disabled={disabled}
          spellCheck={false}
          placeholder={placeholder}
          onChange={(event) => onChange(event.target.value)}
        />
      ) : (
        <div
          ref={rootRef}
          className="markdown-editor-content"
          role="textbox"
          tabIndex={disabled ? -1 : 0}
          aria-label={ariaLabel}
          aria-multiline="true"
          aria-readonly={disabled || undefined}
          contentEditable={!disabled}
          suppressContentEditableWarning
          spellCheck
          data-placeholder={placeholder}
          data-empty={isEmpty ? "true" : "false"}
          onInput={emit}
          onKeyUp={syncFormat}
          onMouseUp={syncFormat}
          onKeyDown={handleKeyDown}
          onPaste={handlePaste}
          onClick={handleContentClick}
          onBlur={rememberSelection}
          onFocus={rememberSelection}
          onChange={emit}
        />
      )}
      {(uploading || error) && (
        <div className="markdown-editor-status">
          {uploading && <span className="muted text-xs">图片上传中…</span>}
          {error && (
            <span role="alert" className="negative text-xs">
              {error}
            </span>
          )}
        </div>
      )}
      <div className="markdown-editor-meta">
        <span className="muted text-xs">
          {mode === "rich"
            ? "所见即所得编辑，内容以 Markdown 保存"
            : "Markdown 纯文本编辑，切回富文本后按渲染结果编辑"}
        </span>
        {mode === "rich" && (
          <span className="muted text-xs">Ctrl/⌘ + B 加粗、I 斜体、K 链接</span>
        )}
      </div>
    </div>
  );
}
