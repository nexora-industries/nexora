import type { Models } from "./api";
import { htmlByteLength, htmlLimit } from "./fields";

const ALLOWED_TAGS = new Set([
  "a",
  "abbr",
  "address",
  "article",
  "aside",
  "b",
  "bdi",
  "bdo",
  "blockquote",
  "br",
  "button",
  "caption",
  "cite",
  "code",
  "col",
  "colgroup",
  "data",
  "dd",
  "del",
  "details",
  "dfn",
  "div",
  "dl",
  "dt",
  "em",
  "fieldset",
  "figcaption",
  "figure",
  "footer",
  "form",
  "h1",
  "h2",
  "h3",
  "h4",
  "h5",
  "h6",
  "header",
  "head",
  "body",
  "html",
  "hr",
  "i",
  "img",
  "input",
  "ins",
  "kbd",
  "label",
  "legend",
  "li",
  "main",
  "mark",
  "meter",
  "nav",
  "ol",
  "optgroup",
  "option",
  "output",
  "p",
  "pre",
  "progress",
  "q",
  "s",
  "samp",
  "section",
  "select",
  "small",
  "span",
  "strong",
  "sub",
  "summary",
  "sup",
  "table",
  "tbody",
  "td",
  "textarea",
  "tfoot",
  "th",
  "thead",
  "time",
  "tr",
  "u",
  "ul",
  "var",
  "wbr",
  "svg",
  "g",
  "path",
  "rect",
  "circle",
  "ellipse",
  "line",
  "polyline",
  "polygon",
  "text",
  "tspan",
  "defs",
  "lineargradient",
  "radialgradient",
  "stop",
  "clippath",
  "symbol",
  "use",
  "title",
  "desc",
]);

const DANGEROUS_TAGS = new Set([
  "script",
  "iframe",
  "frame",
  "frameset",
  "object",
  "embed",
  "applet",
  "base",
  "link",
  "meta",
  "noscript",
  "template",
]);

const GLOBAL_ATTRS = new Set([
  "class",
  "id",
  "title",
  "lang",
  "dir",
  "hidden",
  "role",
  "style",
  "tabindex",
]);

const TAG_ATTRS = new Set([
  "alt",
  "width",
  "height",
  "src",
  "href",
  "name",
  "value",
  "type",
  "checked",
  "disabled",
  "readonly",
  "placeholder",
  "min",
  "max",
  "step",
  "minlength",
  "maxlength",
  "multiple",
  "selected",
  "rows",
  "cols",
  "wrap",
  "for",
  "colspan",
  "rowspan",
  "headers",
  "scope",
  "open",
  "start",
  "reversed",
  "controls",
  "loop",
  "muted",
  "poster",
  "span",
  "label",
  "viewbox",
  "xmlns",
  "d",
  "fill",
  "fill-opacity",
  "stroke",
  "stroke-width",
  "stroke-opacity",
  "stroke-linecap",
  "stroke-linejoin",
  "cx",
  "cy",
  "r",
  "rx",
  "ry",
  "x",
  "y",
  "x1",
  "y1",
  "x2",
  "y2",
  "points",
  "transform",
  "preserveaspectratio",
  "offset",
  "stop-color",
  "stop-opacity",
  "clip-path",
  "version",
  "text-anchor",
  "font-size",
  "font-family",
  "font-weight",
  "xlink:href",
]);

const STATIC_CSP = [
  "default-src 'none'",
  "img-src data:",
  "style-src 'unsafe-inline'",
  "font-src data:",
  "media-src data:",
  "connect-src 'none'",
  "script-src 'none'",
  "form-action 'none'",
  "base-uri 'none'",
  "frame-src 'none'",
  "object-src 'none'",
  "worker-src 'none'",
].join("; ");

const INTERACTIVE_CSP = [
  "default-src 'none'",
  "img-src data:",
  "style-src 'unsafe-inline'",
  "script-src 'unsafe-inline'",
  "font-src data:",
  "media-src data:",
  "connect-src 'none'",
  "form-action 'none'",
  "base-uri 'none'",
  "frame-src 'none'",
  "object-src 'none'",
  "worker-src 'none'",
].join("; ");

const BASE_CSS = [
  "html,body{margin:0;padding:12px;color:#1f2937;background:#fff;font-family:system-ui,-apple-system,'PingFang SC','Microsoft YaHei',sans-serif;}",
  "body{font-size:14px;line-height:1.6;}",
  "img{max-width:100%;height:auto;}",
  "*,*::before,*::after{box-sizing:border-box;}",
].join("");

const INTERACTIVE_RUNTIME = `(() => {
  const blocked = () => Promise.reject(new Error("预览已隔离外部网络访问"));
  try { Object.defineProperty(window, "fetch", { value: blocked, configurable: false }); } catch {}
  try {
    XMLHttpRequest.prototype.open = function () { throw new Error("预览已隔离外部网络访问"); };
    XMLHttpRequest.prototype.send = function () { throw new Error("预览已隔离外部网络访问"); };
  } catch {}
  for (const name of ["WebSocket", "EventSource", "WebTransport"]) {
    try { window[name] = function () { throw new Error("预览已隔离外部网络访问"); }; } catch {}
  }
  try {
    window.RTCPeerConnection = undefined;
    window.webkitRTCPeerConnection = undefined;
  } catch {}
  try { navigator.sendBeacon = () => false; } catch {}
  try {
    if (navigator.serviceWorker && navigator.serviceWorker.register) {
      navigator.serviceWorker.register = () => Promise.reject(new Error("预览已隔离外部网络访问"));
    }
  } catch {}
  try { window.open = () => null; } catch {}
  try { window.alert = () => {}; window.confirm = () => false; window.prompt = () => null; } catch {}
  document.addEventListener("click", (event) => {
    const target = event.target instanceof Element ? event.target.closest("a[href]") : null;
    if (!target) return;
    const href = target.getAttribute("href") || "";
    if (href && !href.startsWith("#")) event.preventDefault();
  }, true);
  try {
    if (window.navigation && window.navigation.addEventListener) {
      window.navigation.addEventListener("navigate", (event) => {
        if (!event.destination.sameDocument) event.preventDefault();
      });
    }
  } catch {}
})();`;

export function sanitizeHtmlCss(css: string) {
  return css
    .replace(/@import[^;]*(?:;|$)/gi, "")
    .replace(/@charset[^;]*(?:;|$)/gi, "")
    .replace(/@namespace[^;]*(?:;|$)/gi, "")
    .replace(/@font-face\s*\{[^}]*\}/gi, "")
    .replace(/expression\s*\([^)]*\)/gi, "none")
    .replace(/(?:behavior|-moz-binding)\s*:[^;}]*;?/gi, "")
    .replace(/javascript\s*:/gi, "")
    .replace(/url\(\s*(['"]?)(.*?)\1\s*\)/gi, (match, _quote, url: string) =>
      /^data:image\/(?:png|jpe?g|gif|webp);/i.test(url.trim()) ? match : "url('')",
    );
}

export function htmlHasExternalResources(source: string) {
  if (/<\s*link\b/i.test(source) || /@import\b/i.test(source)) return true;
  if (
    /<\s*(?:script|img|iframe|video|audio|source|embed|object)\b[^>]*\b(?:src|poster)\s*=\s*["']\s*(?!data:)[^"']/i.test(
      source,
    )
  ) {
    return true;
  }
  if (/\bhref\s*=\s*["']\s*(?!#|data:)[^"']+/i.test(source)) return true;
  for (const match of source.matchAll(/url\(\s*(['"]?)(.*?)\1\s*\)/gi)) {
    const url = match[2].trim();
    if (!url || url.startsWith("#") || /^data:image\/(?:png|jpe?g|gif|webp);/i.test(url)) continue;
    return true;
  }
  return false;
}

function safeResourceUrl(value: string) {
  const trimmed = value.trim();
  if (/^data:image\/(?:png|jpe?g|gif|webp);/i.test(trimmed)) {
    return trimmed;
  }
  if (trimmed.startsWith("#")) {
    return trimmed;
  }
  return null;
}

function allowedAttribute(tag: string, name: string, interactive: boolean) {
  if (name.startsWith("on")) return interactive;
  if (
    name === "srcdoc" ||
    name === "srcset" ||
    name === "imagesrcset" ||
    name === "formaction" ||
    name === "ping" ||
    name === "download" ||
    name === "http-equiv" ||
    name === "action" ||
    name === "method" ||
    name === "target"
  ) {
    return false;
  }
  if (GLOBAL_ATTRS.has(name) || TAG_ATTRS.has(name)) return true;
  if (name.startsWith("aria-") || name.startsWith("data-")) return true;
  return tag === "svg" && name.includes("gradient");
}

function sanitizeElementAttributes(element: Element, interactive: boolean) {
  const tag = element.tagName.toLowerCase();
  for (const attribute of Array.from(element.attributes)) {
    const name = attribute.name.toLowerCase();
    if (
      !allowedAttribute(tag, name, interactive) ||
      ((name === "src" || name === "href" || name === "xlink:href" || name === "poster") &&
        !safeResourceUrl(attribute.value))
    ) {
      element.removeAttribute(attribute.name);
      continue;
    }
    if (name === "style") {
      const css = sanitizeHtmlCss(attribute.value);
      if (css.trim()) element.setAttribute("style", css);
      else element.removeAttribute("style");
    }
  }
}

function sanitizeTree(doc: Document, styles: string[], interactive: boolean) {
  const root = doc.documentElement;
  if (!root) return;
  const walker = doc.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
  const elements: Element[] = [];
  while (walker.nextNode()) {
    if (walker.currentNode instanceof Element) elements.push(walker.currentNode);
  }
  for (const element of elements) {
    if (!element.isConnected) continue;
    const tag = element.tagName.toLowerCase();
    if (tag === "style") {
      styles.push(sanitizeHtmlCss(element.textContent ?? ""));
      element.remove();
      continue;
    }
    if (tag === "script") {
      if (interactive) {
        element.removeAttribute("src");
        element.removeAttribute("integrity");
        element.removeAttribute("crossorigin");
        continue;
      }
      element.remove();
      continue;
    }
    if (DANGEROUS_TAGS.has(tag)) {
      element.remove();
      continue;
    }
    if (!ALLOWED_TAGS.has(tag)) {
      element.replaceWith(...Array.from(element.childNodes));
      continue;
    }
    sanitizeElementAttributes(element, interactive);
  }
}

function previewDocument(doc: Document, styles: string[], csp: string, runtime?: string) {
  const head = doc.head ?? doc.createElement("head");
  if (!doc.head) doc.documentElement.prepend(head);
  const meta = doc.createElement("meta");
  meta.setAttribute("http-equiv", "Content-Security-Policy");
  meta.setAttribute("content", csp);
  head.prepend(meta);
  if (runtime) {
    const script = doc.createElement("script");
    script.textContent = runtime;
    head.insertBefore(script, meta.nextSibling);
  }
  const style = doc.createElement("style");
  style.textContent = BASE_CSS + styles.join("\n");
  head.appendChild(style);
  return `<!doctype html>${doc.documentElement.outerHTML}`;
}

export function buildStaticPreview(source: string) {
  const doc = new DOMParser().parseFromString(source, "text/html");
  const styles: string[] = [];
  sanitizeTree(doc, styles, false);
  const body = doc.body?.outerHTML ?? "<body></body>";
  const head = doc.head ?? doc.createElement("head");
  if (!doc.head) doc.documentElement.prepend(head);
  const meta = doc.createElement("meta");
  meta.setAttribute("http-equiv", "Content-Security-Policy");
  meta.setAttribute("content", STATIC_CSP);
  head.prepend(meta);
  const style = doc.createElement("style");
  style.textContent = BASE_CSS + styles.join("\n");
  head.appendChild(style);
  return {
    html: `<!doctype html><html><head>${head.innerHTML}</head>${body}</html>`,
    externalLimited: htmlHasExternalResources(source),
  };
}

export function buildInteractivePreview(source: string) {
  const doc = new DOMParser().parseFromString(source, "text/html");
  const styles: string[] = [];
  sanitizeTree(doc, styles, true);
  return {
    html: previewDocument(doc, styles, INTERACTIVE_CSP, INTERACTIVE_RUNTIME),
    externalLimited: htmlHasExternalResources(source),
  };
}

export function htmlFieldError(field: Models["FieldDef"], value: string) {
  if (!value.trim()) {
    return field.required ? `${field.name}为必填字段` : null;
  }
  const bytes = htmlByteLength(value);
  const limit = htmlLimit(field);
  if (bytes > limit) {
    return `${field.name}的 HTML 内容超过 ${limit} 字节上限`;
  }
  return null;
}
