// @vitest-environment happy-dom
import { describe, expect, it } from "vitest";
import type { Models } from "./api";
import { displayValue, htmlByteLength, htmlLimit, htmlPreviewLabel } from "./fields";
import {
  buildInteractivePreview,
  buildStaticPreview,
  htmlFieldError,
  htmlHasExternalResources,
  sanitizeHtmlCss,
} from "./html";

function htmlField(overrides: Partial<Models["FieldDef"]> = {}): Models["FieldDef"] {
  return {
    key: "prototype_html",
    name: "交互原型",
    type: "html",
    system: false,
    required: false,
    ...overrides,
  };
}

describe("HTML field helpers", () => {
  it("counts UTF-8 bytes and applies configured limits", () => {
    expect(htmlByteLength("中文")).toBe(6);
    const field = htmlField({ validation: { max_bytes: 12 } });
    expect(htmlLimit(field)).toBe(12);
    expect(htmlLimit(htmlField({ validation: { max_bytes: 0 } }))).toBe(1024 * 1024);
    expect(htmlPreviewLabel(null)).toBe("静态预览");
    expect(htmlPreviewLabel("interactive")).toBe("交互预览");
    expect(displayValue(htmlField(), "", new Map())).toBe("—");
    expect(displayValue(htmlField(), "<p>原型</p>", new Map())).toBe("预览");
  });

  it("validates required and byte limits", () => {
    expect(htmlFieldError(htmlField({ required: true }), "  \n")).toBe("交互原型为必填字段");
    expect(htmlFieldError(htmlField(), "  \n")).toBeNull();
    const field = htmlField({ validation: { max_bytes: 12 } });
    expect(htmlFieldError(field, "中文")).toBeNull();
    expect(htmlFieldError(field, "中文中文中")).toContain("超过 12 字节上限");
  });
});

describe("HTML sanitization", () => {
  it("removes scripts, handlers, nested pages and remote resources for static preview", () => {
    const source = `<div class="banner" onclick="alert(1)" style="color: red; background: url(https://evil.test/x.png)">
  <p>中文 &amp; 说明</p>
  <script>window.evil = true</script>
  <iframe src="https://evil.test/nested"></iframe>
  <img src="https://evil.test/image.png" alt="远程图">
  <img src="data:image/png;base64,AAAA" alt="内嵌图">
  <a href="https://evil.test/link">外链</a>
  <a href="#part">页内</a>
</div>`;
    const preview = buildStaticPreview(source);
    expect(preview.externalLimited).toBe(true);
    expect(preview.html).not.toContain("<script");
    expect(preview.html).not.toContain("onclick");
    expect(preview.html).not.toContain("<iframe");
    expect(preview.html).not.toContain("https://evil.test");
    expect(preview.html).toContain("data:image/png;base64,AAAA");
    expect(preview.html).toContain("中文 &amp; 说明");
    expect(preview.html).toContain("color: red");
    expect(preview.html).toContain('href="#part"');
    expect(preview.html).toContain("script-src 'none'");
    expect(preview.html).toContain("default-src 'none'");
  });

  it("keeps inline scripts and local handlers for an active interactive preview", () => {
    const source = `<div id="guide">
  <button onclick="document.getElementById('guide').dataset.active='1'">展位</button>
  <script>document.getElementById('guide').dataset.ready = '1';</script>
  <script src="https://evil.test/remote.js"></script>
  <iframe src="https://evil.test/nested"></iframe>
  <meta http-equiv="refresh" content="0; url=https://evil.test">
</div>`;
    const preview = buildInteractivePreview(source);
    expect(preview.externalLimited).toBe(true);
    expect(preview.html).toContain("dataset.ready = '1'");
    expect(preview.html).toContain("onclick=");
    expect(preview.html).not.toContain("evil.test");
    expect(preview.html).not.toContain("<iframe");
    expect(preview.html).not.toContain('http-equiv="refresh"');
    expect(preview.html).toContain("script-src 'unsafe-inline'");
    expect(preview.html).toContain("default-src 'none'");
    expect(preview.html).toContain("window.navigation");
  });

  it("sanitizes CSS resources and detects external references", () => {
    expect(
      sanitizeHtmlCss(
        "@import url('https://evil.test/a.css'); p { background: url(https://evil.test/x.png); }",
      ),
    ).not.toContain("evil.test");
    expect(sanitizeHtmlCss("p { background: url(data:image/png;base64,AAAA); }")).toContain(
      "data:image/png;base64,AAAA",
    );
    expect(sanitizeHtmlCss("p { width: expression(alert(1)); }")).not.toContain("expression");
    expect(htmlHasExternalResources("<p>说明文字 https://example.com</p>")).toBe(false);
    expect(htmlHasExternalResources('<img src="https://example.com/a.png">')).toBe(true);
    expect(htmlHasExternalResources("<style>@import url(a.css);</style>")).toBe(true);
  });

});
