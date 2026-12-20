import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Feedback } from "../components/common";
import { api } from "../lib/api";
import { formatTime } from "../lib/fields";

const kindText: Record<string, string> = {
  bug: "缺陷",
  suggestion: "建议",
  task: "任务",
  other: "其他",
};

const stateText: Record<string, string> = {
  open: "开放",
  closed: "已关闭",
  merged: "已合并",
};

export function PublicRepositoryPage({
  tenant,
  namespace,
  repoPath,
}: {
  tenant: string;
  namespace: string;
  repoPath: string;
}) {
  const encodedRepoPath = encodeURIComponent(repoPath);
  const [tab, setTab] = useState("code");
  const [ref, setRef] = useState("");
  const [dirPath, setDirPath] = useState("");
  const [filePath, setFilePath] = useState("");
  const [issueNumber, setIssueNumber] = useState<number | null>(null);
  const [pullNumber, setPullNumber] = useState<number | null>(null);
  const [discussionNumber, setDiscussionNumber] = useState<number | null>(null);
  const [wikiSlug, setWikiSlug] = useState("");
  const [releaseId, setReleaseId] = useState("");
  const [searchText, setSearchText] = useState("");
  const [searchMode, setSearchMode] = useState("content");
  const meta = useQuery({
    queryKey: ["public-repo-meta", tenant, namespace, repoPath],
    queryFn: async () =>
      (
        await api.GET("/api/v1/public/repositories/{tenant}/{namespace}/{path}", {
          params: { path: { tenant, namespace, path: encodedRepoPath } },
        })
      ).data,
  });
  const search = useQuery({
    queryKey: [
      "public-repo-search",
      tenant,
      namespace,
      repoPath,
      ref,
      searchText,
      searchMode,
    ],
    queryFn: async () =>
      (
        await api.GET("/api/v1/public/repositories/{tenant}/{namespace}/{path}/search", {
          params: {
            path: { tenant, namespace, path: encodedRepoPath },
            query: {
              q: searchText.trim(),
              mode: searchMode,
              ref: ref || undefined,
            },
          },
        })
      ).data,
    enabled: tab === "search" && Boolean(meta.data) && searchText.trim().length > 0,
  });
  const activeRef = ref || meta.data?.default_branch || "";
  const branches = useQuery({
    queryKey: ["public-repo-branches", tenant, namespace, repoPath],
    queryFn: async () =>
      (
        await api.GET("/api/v1/public/repositories/{tenant}/{namespace}/{path}/branches", {
          params: { path: { tenant, namespace, path: encodedRepoPath } },
        })
      ).data ?? [],
    enabled: tab === "code" && Boolean(meta.data),
  });
  const tree = useQuery({
    queryKey: ["public-repo-tree", tenant, namespace, repoPath, activeRef, dirPath],
    queryFn: async () =>
      (
        await api.GET("/api/v1/public/repositories/{tenant}/{namespace}/{path}/tree", {
          params: {
            path: { tenant, namespace, path: encodedRepoPath },
            query: { ref: activeRef || undefined, path: dirPath || undefined },
          },
        })
      ).data,
    enabled: tab === "code" && Boolean(meta.data) && !filePath,
  });
  const file = useQuery({
    queryKey: ["public-repo-file", tenant, namespace, repoPath, activeRef, filePath],
    queryFn: async () =>
      (
        await api.GET("/api/v1/public/repositories/{tenant}/{namespace}/{path}/file", {
          params: {
            path: { tenant, namespace, path: encodedRepoPath },
            query: { ref: activeRef || undefined, path: filePath },
          },
        })
      ).data,
    enabled: tab === "code" && Boolean(meta.data) && Boolean(filePath),
  });
  const commits = useQuery({
    queryKey: ["public-repo-commits", tenant, namespace, repoPath, activeRef],
    queryFn: async () =>
      (
        await api.GET("/api/v1/public/repositories/{tenant}/{namespace}/{path}/commits", {
          params: {
            path: { tenant, namespace, path: encodedRepoPath },
            query: { ref: activeRef || undefined, limit: 20 },
          },
        })
      ).data ?? [],
    enabled: tab === "code" && Boolean(meta.data),
  });
  const issues = useQuery({
    queryKey: ["public-repo-issues", tenant, namespace, repoPath],
    queryFn: async () =>
      (
        await api.GET("/api/v1/public/repositories/{tenant}/{namespace}/{path}/issues", {
          params: { path: { tenant, namespace, path: encodedRepoPath } },
        })
      ).data ?? [],
    enabled: tab === "issues" && Boolean(meta.data),
  });
  const issue = useQuery({
    queryKey: ["public-repo-issue", tenant, namespace, repoPath, issueNumber],
    queryFn: async () =>
      (
        await api.GET(
          "/api/v1/public/repositories/{tenant}/{namespace}/{path}/issues/{number}",
          {
            params: {
              path: {
                tenant,
                namespace,
                path: encodedRepoPath,
                number: issueNumber ?? 0,
              },
            },
          },
        )
      ).data,
    enabled: tab === "issues" && issueNumber !== null,
  });
  const pulls = useQuery({
    queryKey: ["public-repo-pulls", tenant, namespace, repoPath],
    queryFn: async () =>
      (
        await api.GET("/api/v1/public/repositories/{tenant}/{namespace}/{path}/pulls", {
          params: { path: { tenant, namespace, path: encodedRepoPath } },
        })
      ).data ?? [],
    enabled: tab === "pulls" && Boolean(meta.data),
  });
  const discussions = useQuery({
    queryKey: ["public-repo-discussions", tenant, namespace, repoPath],
    queryFn: async () =>
      (
        await api.GET("/api/v1/public/repositories/{tenant}/{namespace}/{path}/discussions", {
          params: { path: { tenant, namespace, path: encodedRepoPath } },
        })
      ).data ?? [],
    enabled: tab === "discussions" && Boolean(meta.data),
  });
  const discussion = useQuery({
    queryKey: ["public-repo-discussion", tenant, namespace, repoPath, discussionNumber],
    queryFn: async () =>
      (
        await api.GET(
          "/api/v1/public/repositories/{tenant}/{namespace}/{path}/discussions/{number}",
          {
            params: {
              path: {
                tenant,
                namespace,
                path: encodedRepoPath,
                number: discussionNumber ?? 0,
              },
            },
          },
        )
      ).data,
    enabled: tab === "discussions" && discussionNumber !== null,
  });
  const pullDetail = useQuery({
    queryKey: ["public-repo-pull", tenant, namespace, repoPath, pullNumber],
    queryFn: async () =>
      (
        await api.GET(
          "/api/v1/public/repositories/{tenant}/{namespace}/{path}/pulls/{number}",
          {
            params: {
              path: {
                tenant,
                namespace,
                path: encodedRepoPath,
                number: pullNumber ?? 0,
              },
            },
          },
        )
      ).data,
    enabled: tab === "pulls" && pullNumber !== null,
  });
  const wiki = useQuery({
    queryKey: ["public-repo-wiki", tenant, namespace, repoPath],
    queryFn: async () =>
      (
        await api.GET("/api/v1/public/repositories/{tenant}/{namespace}/{path}/wiki", {
          params: { path: { tenant, namespace, path: encodedRepoPath } },
        })
      ).data ?? [],
    enabled: tab === "wiki" && Boolean(meta.data),
  });
  const wikiPage = useQuery({
    queryKey: ["public-repo-wiki-page", tenant, namespace, repoPath, wikiSlug],
    queryFn: async () =>
      (
        await api.GET("/api/v1/public/repositories/{tenant}/{namespace}/{path}/wiki/{slug}", {
          params: {
            path: { tenant, namespace, path: encodedRepoPath, slug: wikiSlug },
          },
        })
      ).data,
    enabled: tab === "wiki" && Boolean(wikiSlug),
  });
  const releases = useQuery({
    queryKey: ["public-repo-releases", tenant, namespace, repoPath],
    queryFn: async () =>
      (
        await api.GET("/api/v1/public/repositories/{tenant}/{namespace}/{path}/releases", {
          params: { path: { tenant, namespace, path: encodedRepoPath } },
        })
      ).data ?? [],
    enabled: tab === "releases" && Boolean(meta.data),
  });
  const release = useQuery({
    queryKey: ["public-repo-release", tenant, namespace, repoPath, releaseId],
    queryFn: async () =>
      (
        await api.GET(
          "/api/v1/public/repositories/{tenant}/{namespace}/{path}/releases/{release_id}",
          {
            params: {
              path: {
                tenant,
                namespace,
                path: encodedRepoPath,
                release_id: releaseId,
              },
            },
          },
        )
      ).data,
    enabled: tab === "releases" && Boolean(releaseId),
  });
  if (meta.isError) {
    return (
      <div className="empty">
        <h2>公开仓库不存在</h2>
        <p>仓库不存在、未公开或已被删除。</p>
      </div>
    );
  }
  if (!meta.data) return <div className="empty">正在加载公开仓库…</div>;
  return (
    <div className="repo-page">
      <div className="repo-head">
        <div>
          <h1>
            {meta.data.tenant_code} / {meta.data.namespace} / {meta.data.path}
          </h1>
          <p className="muted">
            {meta.data.name}
            {meta.data.description ? ` · ${meta.data.description}` : ""}
          </p>
        </div>
      </div>
      <div className="tabs">
        {[
          ["code", "代码"],
          ["search", "搜索"],
          ["issues", "议题"],
          ["pulls", "合并请求"],
          ["discussions", "讨论"],
          ["wiki", "Wiki"],
          ["releases", "发行版"],
        ].map(([key, label]) => (
          <button
            key={key}
            type="button"
            className={tab === key ? "active" : ""}
            onClick={() => setTab(key)}
          >
            {label}
          </button>
        ))}
      </div>
      <Feedback
        error={
          tree.error ??
          file.error ??
          commits.error ??
          issues.error ??
          pulls.error ??
          pullDetail.error ??
          discussions.error ??
          discussion.error ??
          wiki.error ??
          releases.error ??
          issue.error ??
          wikiPage.error ??
          release.error
          ?? search.error
        }
        loading={tree.isPending || file.isPending || commits.isPending}
      />
      {tab === "code" && (
        <div className="repo-code">
          <div className="toolbar">
            <select
              aria-label="公开分支"
              value={activeRef}
              onChange={(event) => {
                setRef(event.target.value);
                setDirPath("");
                setFilePath("");
              }}
            >
              {(branches.data ?? []).map((branch) => (
                <option key={branch.name} value={branch.name}>
                  {branch.name}
                </option>
              ))}
            </select>
            <span className="muted text-sm">当前：{activeRef}</span>
          </div>
          {filePath ? (
            <>
              <button
                type="button"
                className="link-button"
                onClick={() => setFilePath("")}
              >
                返回目录
              </button>
              {file.data && (
                <>
                  <p className="muted text-sm mono">{file.data.path}</p>
                  {(file.data.binary || file.data.content != null) && (
                    <pre className="repo-file">
                      {file.data.binary ? "（二进制内容，请在站内查看或下载）" : file.data.content}
                    </pre>
                  )}
                </>
              )}
            </>
          ) : (
            <>
              {dirPath && (
                <button
                  type="button"
                  className="link-button"
                  onClick={() => {
                    const parent = dirPath.split("/").slice(0, -1).join("/");
                    setDirPath(parent);
                  }}
                >
                  返回上级
                </button>
              )}
              {tree.data && (
                <div className="record-table">
                  <table>
                    <thead>
                      <tr>
                        <th>名称</th>
                        <th>类型</th>
                        <th>大小</th>
                      </tr>
                    </thead>
                    <tbody>
                      {tree.data.entries.map((entry) => (
                        <tr key={entry.path}>
                          <td>
                            <button
                              type="button"
                              className="link-button"
                              onClick={() => {
                                if (entry.kind === "directory") {
                                  setDirPath(entry.path);
                                  setFilePath("");
                                } else if (entry.kind === "file") {
                                  setFilePath(entry.path);
                                }
                              }}
                            >
                              {entry.name}
                            </button>
                          </td>
                          <td>{entry.kind === "directory" ? "目录" : entry.kind}</td>
                          <td>{entry.size ?? "—"}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                  {tree.data.entries.length === 0 && (
                    <p className="text-center p-10 muted">目录为空</p>
                  )}
                </div>
              )}
            </>
          )}
          <h3>最近提交</h3>
          <div className="record-table">
            <table>
              <thead>
                <tr>
                  <th>提交</th>
                  <th>作者</th>
                  <th>时间</th>
                </tr>
              </thead>
              <tbody>
                {commits.data?.map((commit) => (
                  <tr key={commit.oid}>
                    <td>
                      <span className="mono">{commit.oid.slice(0, 10)}</span> {commit.subject}
                    </td>
                    <td>{commit.author}</td>
                    <td>{formatTime(commit.authored_at)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}
      {tab === "search" && (
        <div className="repo-issues">
          <h3>代码搜索</h3>
          <div className="row gap-2">
            <input
              value={searchText}
              onChange={(event) => setSearchText(event.target.value)}
              placeholder="在公开代码中搜索"
              aria-label="公开仓库搜索"
            />
            <select
              value={searchMode}
              onChange={(event) => setSearchMode(event.target.value)}
              aria-label="搜索模式"
            >
              <option value="content">内容</option>
              <option value="path">路径</option>
              <option value="symbol">符号</option>
            </select>
          </div>
          {search.data && (
            <p className="muted text-sm">
              引用 {search.data.ref} · 提交 {search.data.commit.slice(0, 10)} · 共{" "}
              {search.data.total} 条结果
            </p>
          )}
          {search.data?.items.map((item, index) => (
            <div key={`${item.path}-${item.line ?? "p"}-${index}`} className="repo-issue">
              <strong>{item.path}</strong>
              {item.line !== null && item.line !== undefined ? `:${item.line}` : ""}
              {item.text ? <pre>{item.text}</pre> : null}
            </div>
          ))}
        </div>
      )}
      {tab === "issues" && (
        <div className="repo-panel">
          {issueNumber === null ? (
            <div className="record-table">
              <table>
                <thead>
                  <tr>
                    <th>编号</th>
                    <th>标题</th>
                    <th>状态</th>
                    <th>作者</th>
                  </tr>
                </thead>
                <tbody>
                  {issues.data?.map((item) => (
                    <tr key={item.number}>
                      <td>#{item.number}</td>
                      <td>
                        <button
                          type="button"
                          className="link-button"
                          onClick={() => setIssueNumber(item.number)}
                        >
                          {item.title}
                        </button>
                      </td>
                      <td>{stateText[item.state] ?? item.state}</td>
                      <td>{item.author_name}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {issues.data?.length === 0 && <p className="text-center p-10 muted">暂无议题</p>}
            </div>
          ) : (
            <>
              <button type="button" className="link-button" onClick={() => setIssueNumber(null)}>
                返回议题列表
              </button>
              {issue.data && (
                <div className="repo-issue">
                  <h3>
                    #{issue.data.issue.number} {issue.data.issue.title}
                  </h3>
                  <p className="muted text-sm">
                    {issue.data.issue.author_name} · {kindText[issue.data.issue.kind] ?? issue.data.issue.kind}
                  </p>
                  <pre className="repo-file">{issue.data.body || "（无正文）"}</pre>
                  <h4>评论</h4>
                  {issue.data.comments.length === 0 && (
                    <p className="muted text-sm">暂无评论</p>
                  )}
                  {issue.data.comments.map((comment, index) => (
                    <div key={`${comment.created_at}-${index}`}>
                      <strong>{comment.author_name}</strong>
                      <pre className="repo-file">{comment.body}</pre>
                    </div>
                  ))}
                </div>
              )}
            </>
          )}
        </div>
      )}
      {tab === "pulls" && (
        <div className="repo-panel">
          {pullNumber === null ? (
            <div className="record-table">
              <table>
                <thead>
                  <tr>
                    <th>编号</th>
                    <th>标题</th>
                    <th>状态</th>
                    <th>来源 / 目标</th>
                    <th>作者</th>
                  </tr>
                </thead>
                <tbody>
                  {pulls.data?.map((item) => (
                    <tr key={item.number}>
                      <td>#{item.number}</td>
                      <td>
                        <button
                          type="button"
                          className="link-button"
                          onClick={() => setPullNumber(item.number)}
                        >
                          {item.title}
                        </button>
                      </td>
                      <td>{stateText[item.state] ?? item.state}</td>
                      <td className="mono">
                        {item.source_branch} → {item.target_branch}
                      </td>
                      <td>{item.author_name}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {pulls.data?.length === 0 && (
                <p className="text-center p-10 muted">暂无合并请求</p>
              )}
            </div>
          ) : (
            <>
              <button
                type="button"
                className="link-button"
                onClick={() => setPullNumber(null)}
              >
                返回合并请求列表
              </button>
              {pullDetail.data && (
                <div className="repo-issue">
                  <h3>
                    #{pullDetail.data.pull.number} {pullDetail.data.pull.title}
                  </h3>
                  <p className="muted text-sm">
                    {pullDetail.data.pull.author_name} ·{" "}
                    {pullDetail.data.pull.source_branch} →{" "}
                    {pullDetail.data.pull.target_branch} · 状态{" "}
                    {stateText[pullDetail.data.pull.state] ?? pullDetail.data.pull.state}
                    {pullDetail.data.pull.draft ? " · 草稿" : ""}
                  </p>
                  <p className="muted text-sm">
                    文件 {pullDetail.data.files_changed} · +{pullDetail.data.additions} -{pullDetail.data.deletions}
                    {pullDetail.data.merge_method
                      ? ` · 合并方式 ${pullDetail.data.merge_method}`
                      : ""}
                  </p>
                  <pre className="repo-file">
                    {pullDetail.data.body || "（无正文）"}
                  </pre>
                  <p className="muted text-sm mono">
                    基准 {pullDetail.data.base_oid.slice(0, 10)} · 提交{" "}
                    {pullDetail.data.head_oid.slice(0, 10)}
                  </p>
                </div>
              )}
            </>
          )}
        </div>
      )}
      {tab === "discussions" && (
        <div className="repo-panel">
          {discussionNumber === null ? (
            <div className="record-table">
              <table>
                <thead>
                  <tr>
                    <th>编号</th>
                    <th>标题</th>
                    <th>分类</th>
                    <th>作者</th>
                    <th>回复</th>
                  </tr>
                </thead>
                <tbody>
                  {discussions.data?.map((item) => (
                    <tr key={item.number}>
                      <td>#{item.number}</td>
                      <td>
                        <button
                          type="button"
                          className="link-button"
                          onClick={() => setDiscussionNumber(item.number)}
                        >
                          {item.pinned ? "置顶 · " : ""}
                          {item.title}
                        </button>
                      </td>
                      <td>{item.category}</td>
                      <td>{item.author_name}</td>
                      <td>{item.post_count}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {discussions.data?.length === 0 && (
                <p className="text-center p-10 muted">暂无讨论</p>
              )}
            </div>
          ) : (
            <>
              <button
                type="button"
                className="link-button"
                onClick={() => setDiscussionNumber(null)}
              >
                返回讨论列表
              </button>
              {discussion.data && (
                <div className="repo-issue">
                  <h3>
                    #{discussion.data.topic.number} {discussion.data.topic.title}
                  </h3>
                  <p className="muted text-sm">
                    {discussion.data.topic.author_name} · {discussion.data.topic.category}
                  </p>
                  <pre className="repo-file">{discussion.data.topic.body || "（无正文）"}</pre>
                  <h4>回复</h4>
                  {discussion.data.posts.length === 0 && (
                    <p className="muted text-sm">暂无回复</p>
                  )}
                  {discussion.data.posts.map((post, index) => (
                    <div key={`${post.created_at}-${index}`}>
                      <strong>
                        {post.author_name}
                        {post.accepted ? " · 已采纳" : ""}
                      </strong>
                      <pre className="repo-file">{post.body}</pre>
                    </div>
                  ))}
                </div>
              )}
            </>
          )}
        </div>
      )}
      {tab === "wiki" && (
        <div className="repo-panel">
          {!wikiSlug ? (
            <div className="record-table">
              <table>
                <thead>
                  <tr>
                    <th>页面</th>
                    <th>版本</th>
                    <th>更新</th>
                  </tr>
                </thead>
                <tbody>
                  {wiki.data?.map((page) => (
                    <tr key={page.slug}>
                      <td>
                        <button
                          type="button"
                          className="link-button"
                          onClick={() => setWikiSlug(page.slug)}
                        >
                          {page.title}
                        </button>
                      </td>
                      <td>v{page.version}</td>
                      <td>{formatTime(page.updated_at)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {wiki.data?.length === 0 && <p className="text-center p-10 muted">暂无 Wiki 页面</p>}
            </div>
          ) : (
            <>
              <button type="button" className="link-button" onClick={() => setWikiSlug("")}>
                返回 Wiki 列表
              </button>
              {wikiPage.data && (
                <div>
                  <h2>{wikiPage.data.title}</h2>
                  <pre className="repo-file">{wikiPage.data.body}</pre>
                </div>
              )}
            </>
          )}
        </div>
      )}
      {tab === "releases" && (
        <div className="repo-panel">
          {!releaseId ? (
            <div className="record-table">
              <table>
                <thead>
                  <tr>
                    <th>发行版</th>
                    <th>标签</th>
                    <th>发布时间</th>
                  </tr>
                </thead>
                <tbody>
                  {releases.data?.map((item) => (
                    <tr key={item.id}>
                      <td>
                        <button
                          type="button"
                          className="link-button"
                          onClick={() => setReleaseId(item.id)}
                        >
                          {item.name}
                        </button>
                      </td>
                      <td className="mono">{item.tag_name}</td>
                      <td>{item.published_at ? formatTime(item.published_at) : "—"}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {releases.data?.length === 0 && (
                <p className="text-center p-10 muted">暂无已发布版本</p>
              )}
            </div>
          ) : (
            <>
              <button type="button" className="link-button" onClick={() => setReleaseId("")}>
                返回发行版列表
              </button>
              {release.data && (
                <div>
                  <h2>
                    {release.data.release.name} <span className="mono">{release.data.release.tag_name}</span>
                  </h2>
                  <pre className="repo-file">{release.data.body || "（无说明）"}</pre>
                  <h4>附件</h4>
                  <ul className="link-list">
                    {release.data.assets.map((asset) => (
                      <li key={asset.id}>
                        <a href={asset.download_url}>{asset.name}</a>
                        <span className="muted text-xs">{asset.size} 字节</span>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
}
