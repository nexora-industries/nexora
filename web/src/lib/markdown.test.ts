// @vitest-environment happy-dom
import { describe, expect, it } from "vitest";
import {
  htmlToMarkdown,
  isSafeLinkUrl,
  markdownToHtml,
  markdownToPlainText,
  sanitizeMarkdownHtml,
} from "./markdown";

describe("Markdown conversion", () => {
  it("renders Markdown into readable HTML", () => {
    const html = markdownToHtml(
      "# 标题\n\n加粗 **文字** 与 *斜体*，以及 `代码`。\n\n- 第一项\n- 第二项\n\n> 引用\n\n| 列 A | 列 B |\n| --- | --- |\n| 1 | 2 |",
    );
    expect(html).toContain("<h1>标题</h1>");
    expect(html).toContain("<strong>文字</strong>");
    expect(html).toContain("<em>斜体</em>");
    expect(html).toContain("<code>代码</code>");
    expect(html).toContain("<li>第一项</li>");
    expect(html).toContain("<blockquote>");
    expect(html).toContain("<table>");
    expect(html).toContain("<th>列 A</th>");
  });

  it("keeps images, links and task lists while removing unsafe content", () => {
    const html = markdownToHtml(
      "![示意图](/api/v1/projects/p/attachments/a)\n\n[链接](https://example.test)\n\n- [x] 已完成\n- [ ] 待办",
    );
    expect(html).toContain('src="/api/v1/projects/p/attachments/a"');
    expect(html).toContain('alt="示意图"');
    expect(html).toContain('href="https://example.test"');
    expect(html).toContain('type="checkbox"');
    expect(html).toContain("checked");
    expect(html).not.toContain("disabled");

    const cleaned = sanitizeMarkdownHtml(
      '<p onclick="alert(1)">说明</p><script>alert(2)</script><input type="submit" value="提交"><a href="javascript:alert(3)">危险</a>',
    );
    expect(cleaned).not.toContain("onclick");
    expect(cleaned).not.toContain("<script");
    expect(cleaned).not.toContain('type="submit"');
    expect(cleaned).not.toContain("javascript:");
    expect(cleaned).toContain("说明");
  });

  it("converts editor HTML back to Markdown", () => {
    const markdown = htmlToMarkdown(
      '<h2>小节</h2><p><strong>加粗</strong>与<em>斜体</em>，<s>删除</s>，<code>code</code></p><ul><li><input type="checkbox" checked> 完成</li><li><input type="checkbox"> 待办</li></ul><table><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td>1</td><td>2</td></tr></tbody></table><p><img src="/api/x" alt="图"></p><pre><code class="language-ts">const a = 1;</code></pre>',
    );
    expect(markdown).toContain("## 小节");
    expect(markdown).toContain("**加粗**");
    expect(markdown).toContain("*斜体*");
    expect(markdown).toContain("~~删除~~");
    expect(markdown).toContain("`code`");
    expect(markdown).toContain("[x]");
    expect(markdown).toContain("[ ]");
    expect(markdown).toContain("| A | B |");
    expect(markdown).toContain("![图](/api/x)");
    expect(markdown).toContain("```ts");
  });

  it("converts browser-created pre and strike elements", () => {
    expect(htmlToMarkdown("<pre>const a = 1;</pre>")).toBe("```\nconst a = 1;\n```");
    expect(htmlToMarkdown("<pre>const a = 1;\nconst b = 2;</pre>")).toBe(
      "```\nconst a = 1;\nconst b = 2;\n```",
    );
    expect(htmlToMarkdown("<p><strike>删除</strike></p>")).toBe("~~删除~~");
  });

  it("normalizes non-breaking spacing around inline formatting", () => {
    expect(htmlToMarkdown("<p><strong>加粗</strong>&nbsp;普通</p>")).toBe("**加粗** 普通");
  });

  it("round-trips rendered editor output", () => {
    const source = "# 标题\n\n正文 **加粗**\n\n- 列表\n\n![图](/api/x)";
    const markdown = htmlToMarkdown(markdownToHtml(source));
    expect(markdown).toContain("# 标题");
    expect(markdown).toContain("**加粗**");
    expect(markdown).toContain("-");
    expect(markdown).toContain("![图](/api/x)");
  });

  it("extracts plain text and validates link protocols", () => {
    expect(markdownToPlainText("**标题**\n\n正文 ![图](/x)")).toBe("标题 正文");
    expect(isSafeLinkUrl("https://example.test/a")).toBe(true);
    expect(isSafeLinkUrl("/projects/1")).toBe(true);
    expect(isSafeLinkUrl("#part")).toBe(true);
    expect(isSafeLinkUrl("mailto:a@example.test")).toBe(true);
    expect(isSafeLinkUrl("javascript:alert(1)")).toBe(false);
    expect(isSafeLinkUrl("data:text/html,<script>")).toBe(false);
    expect(isSafeLinkUrl("")).toBe(false);
  });

  it("treats empty content as empty Markdown", () => {
    expect(markdownToHtml("")).toBe("");
    expect(htmlToMarkdown("<p><br></p>")).toBe("");
  });
});
