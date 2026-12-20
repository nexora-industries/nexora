import DOMPurify from "dompurify";
import { marked } from "marked";
import TurndownService from "turndown";
import { gfm } from "turndown-plugin-gfm";

const ALLOWED_TAGS = [
  "h1",
  "h2",
  "h3",
  "h4",
  "h5",
  "h6",
  "p",
  "br",
  "hr",
  "strong",
  "b",
  "em",
  "i",
  "s",
  "del",
  "strike",
  "code",
  "pre",
  "blockquote",
  "ul",
  "ol",
  "li",
  "a",
  "img",
  "table",
  "thead",
  "tbody",
  "tr",
  "th",
  "td",
  "input",
  "span",
  "div",
];

const ALLOWED_ATTR = [
  "href",
  "title",
  "src",
  "alt",
  "colspan",
  "rowspan",
  "type",
  "checked",
  "class",
];

const ALLOWED_TAG_SET = new Set(ALLOWED_TAGS);
const ALLOWED_ATTR_SET = new Set(ALLOWED_ATTR);

// 内容始终包一层容器再清洗：某些无头 DOM 实现会丢掉最外层元素，
// 用容器隔离后正文本身不会被误删；浏览器里再把容器剥掉。
const WRAPPER_TAG = "div";
const WRAPPER_ATTR = "data-nexora-markdown-root";

const PURIFY_CONFIG = {
  ALLOWED_TAGS,
  ALLOWED_ATTR: [...ALLOWED_ATTR, WRAPPER_ATTR],
  ALLOW_DATA_ATTR: false,
};

function isSafeImageSrc(value: string): boolean {
  const src = value.trim();
  if (!src) return false;
  if (src.startsWith("data:image/") || src.startsWith("blob:")) return true;
  return isSafeLinkUrl(src);
}

function sanitizeElement(element: Element): boolean {
  const tag = element.tagName.toLowerCase();
  if (!ALLOWED_TAG_SET.has(tag)) {
    if (
      ["script", "style", "iframe", "object", "embed", "template", "svg", "math"].includes(tag)
    ) {
      element.remove();
      return false;
    }
    element.replaceWith(...element.childNodes);
    return true;
  }
  if (tag === "input") {
    const input = element as HTMLInputElement;
    if (input.getAttribute("type") !== "checkbox") {
      element.remove();
      return false;
    }
    element.removeAttribute("disabled");
  }
  for (const attribute of Array.from(element.attributes)) {
    if (!ALLOWED_ATTR_SET.has(attribute.name.toLowerCase())) {
      element.removeAttribute(attribute.name);
    }
  }
  if (tag === "a") {
    const href = element.getAttribute("href");
    if (href !== null && !isSafeLinkUrl(href)) element.removeAttribute("href");
  }
  if (tag === "img") {
    const src = element.getAttribute("src");
    if (src !== null && !isSafeImageSrc(src)) element.removeAttribute("src");
  }
  return true;
}

function sanitizeFragment(root: ParentNode) {
  for (const element of Array.from(root.querySelectorAll("*"))) {
    sanitizeElement(element);
  }
}

export function sanitizeMarkdownHtml(html: string): string {
  const clean = DOMPurify.sanitize(`<${WRAPPER_TAG} ${WRAPPER_ATTR}>${html}</${WRAPPER_TAG}>`, {
    ...PURIFY_CONFIG,
  });
  const template = document.createElement("template");
  template.innerHTML = clean;
  const first = template.content.firstElementChild;
  const scope =
    first instanceof HTMLElement &&
    first.tagName.toLowerCase() === WRAPPER_TAG &&
    first.hasAttribute(WRAPPER_ATTR)
      ? first
      : null;
  if (scope) {
    sanitizeFragment(scope);
    return scope.innerHTML;
  }
  sanitizeFragment(template.content);
  return template.innerHTML;
}

export function markdownToHtml(markdown: string): string {
  if (!markdown.trim()) return "";
  const html = marked.parse(markdown, { async: false, breaks: true, gfm: true });
  return sanitizeMarkdownHtml(typeof html === "string" ? html : "");
}

function createTurndown() {
  const service = new TurndownService({
    headingStyle: "atx",
    hr: "---",
    bulletListMarker: "-",
    codeBlockStyle: "fenced",
    fence: "```",
    emDelimiter: "*",
    strongDelimiter: "**",
    linkStyle: "inlined",
    br: "  ",
  });
  service.use(gfm);
  service.addRule("strikethrough", {
    filter: (node) => ["DEL", "S", "STRIKE"].includes(node.nodeName),
    replacement: (content) => `~~${content}~~`,
  });
  // 浏览器 formatBlock 生成的 <pre> 没有内层 <code>，同样按围栏代码块保存。
  service.addRule("preformatted", {
    filter: (node) =>
      node.nodeName === "PRE" && !(node.firstChild && node.firstChild.nodeName === "CODE"),
    replacement: (_content, node) => {
      const code = node.textContent ?? "";
      const longestFence = Math.max(
        0,
        ...(code.match(/^`{3,}/gm) ?? []).map((fence) => fence.length),
      );
      const fence = "`".repeat(Math.max(3, longestFence + 1));
      return `\n\n${fence}\n${code.replace(/\n$/, "")}\n${fence}\n\n`;
    },
  });
  return service;
}

const turndown = createTurndown();

export function htmlToMarkdown(html: string): string {
  if (!html.trim()) return "";
  return turndown
    .turndown(html)
    .replace(/\u00a0/g, " ")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}

export function markdownToPlainText(markdown: string): string {
  const template = document.createElement("template");
  template.innerHTML = markdownToHtml(markdown);
  return (template.content.textContent ?? "").replace(/\s+/g, " ").trim();
}

export function isSafeLinkUrl(value: string): boolean {
  const href = value.trim();
  if (!href) return false;
  if (href.startsWith("#") || href.startsWith("/")) return true;
  if (/^(https?:|mailto:|tel:)/i.test(href)) return true;
  // 相对地址；明确拒绝 javascript:/data: 等未列出的协议。
  return !/^[a-z][a-z0-9+.-]*:/i.test(href);
}
