import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Feedback } from "../components/common";
import { api } from "../lib/api";

export function RepositorySearch({
  repoId,
  defaultBranch,
  onOpen,
}: {
  repoId: string;
  defaultBranch: string;
  onOpen: (path: string, ref: string, line?: number) => void;
}) {
  const [query, setQuery] = useState("");
  const [mode, setMode] = useState("content");
  const [ref, setRef] = useState(defaultBranch);
  const [path, setPath] = useState("");
  const [language, setLanguage] = useState("");
  const branches = useQuery({
    queryKey: ["repository-search-branches", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/branches", {
          params: { path: { id: repoId } },
        })
      ).data ?? [],
  });
  const result = useQuery({
    queryKey: ["repository-search", repoId, query, mode, ref, path, language],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/search", {
          params: {
            path: { id: repoId },
            query: {
              q: query.trim(),
              mode,
              ref: ref || undefined,
              path: path.trim() || undefined,
              language: language || undefined,
              limit: 100,
            },
          },
        })
      ).data,
    enabled: Boolean(query.trim()),
  });
  return (
    <div className="repo-panel">
      <div className="repo-issue">
        <div className="row gap-2 wrap">
          <label>
            搜索内容
            <input
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder="路径或代码内容"
            />
          </label>
          <label>
            模式
            <select value={mode} onChange={(event) => setMode(event.target.value)}>
              <option value="content">代码内容</option>
              <option value="path">文件路径</option>
              <option value="symbol">符号</option>
            </select>
          </label>
          <label>
            语言
            <select value={language} onChange={(event) => setLanguage(event.target.value)}>
              <option value="">全部语言</option>
              <option value="rust">Rust</option>
              <option value="python">Python</option>
              <option value="javascript">JavaScript</option>
              <option value="typescript">TypeScript</option>
              <option value="go">Go</option>
              <option value="java">Java / Kotlin</option>
              <option value="c">C / C++</option>
              <option value="csharp">C#</option>
              <option value="ruby">Ruby</option>
              <option value="php">PHP</option>
              <option value="shell">Shell</option>
              <option value="markdown">Markdown</option>
              <option value="json">JSON</option>
              <option value="yaml">YAML</option>
            </select>
          </label>
          <label>
            引用
            <select value={ref} onChange={(event) => setRef(event.target.value)}>
              {(branches.data ?? []).map((branch) => (
                <option key={branch.name} value={branch.name}>
                  {branch.name}
                </option>
              ))}
            </select>
          </label>
          <label>
            路径过滤
            <input
              value={path}
              onChange={(event) => setPath(event.target.value)}
              placeholder="例如 src"
            />
          </label>
        </div>
        <Feedback error={result.error} loading={result.isPending && Boolean(query.trim())} />
        {!query.trim() && <p className="muted text-sm">输入关键字开始搜索当前引用。</p>}
        {result.data && (
          <>
            <p className="muted text-sm">
              引用 {result.data.ref} · 提交 {result.data.commit.slice(0, 10)} · 共{" "}
              {result.data.total} 条结果
              {result.data.truncated ? "（仅显示前 100 条）" : ""}
            </p>
            <div className="record-table">
              <table>
                <thead>
                  <tr>
                    <th>文件</th>
                    <th>行</th>
                    <th>内容</th>
                  </tr>
                </thead>
                <tbody>
                  {result.data.items.map((item, index) => (
                    <tr key={`${item.path}-${item.line ?? 0}-${index}`}>
                      <td>
                        <button
                          type="button"
                          className="link-button mono"
                          onClick={() => onOpen(item.path, result.data?.ref ?? ref, item.line ?? undefined)}
                        >
                          {item.path}
                        </button>
                      </td>
                      <td>{item.line ?? "—"}</td>
                      <td className="mono">{item.text ?? "—"}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {result.data.items.length === 0 && (
                <p className="text-center p-10 muted">没有匹配结果</p>
              )}
            </div>
          </>
        )}
      </div>
    </div>
  );
}
