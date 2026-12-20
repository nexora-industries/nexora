import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api } from "../lib/api";
import { formatTime } from "../lib/fields";

function fileStatusText(status: string) {
  if (status.startsWith("A")) return "新增";
  if (status.startsWith("D")) return "删除";
  if (status.startsWith("R")) return "重命名";
  if (status.startsWith("C")) return "复制";
  if (status.startsWith("M")) return "修改";
  return status;
}

export function RepositoryCompare({
  repoId,
  defaultBranch,
}: {
  repoId: string;
  defaultBranch: string;
}) {
  const [base, setBase] = useState(defaultBranch);
  const [head, setHead] = useState("");
  const [selectedFile, setSelectedFile] = useState<{
    basePath?: string;
    headPath?: string;
    status: string;
  } | null>(null);
  const branches = useQuery({
    queryKey: ["repository-compare-branches", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/branches", {
          params: { path: { id: repoId } },
        })
      ).data ?? [],
  });
  const tags = useQuery({
    queryKey: ["repository-compare-tags", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/tags", {
          params: { path: { id: repoId } },
        })
      ).data ?? [],
  });
  const compare = useQuery({
    queryKey: ["repository-compare", repoId, base, head],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/compare", {
          params: {
            path: { id: repoId },
            query: { base: base.trim(), head: head.trim() },
          },
        })
      ).data,
    enabled: Boolean(base.trim() && head.trim()),
  });
  const baseFile = useQuery({
    queryKey: [
      "repository-compare-file",
      repoId,
      compare.data?.base_oid,
      selectedFile?.basePath,
    ],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/file", {
          params: {
            path: { id: repoId },
            query: {
              ref: compare.data?.base_oid,
              path: selectedFile?.basePath ?? "",
            },
          },
        })
      ).data,
    enabled: Boolean(
      compare.data?.base_oid && selectedFile?.basePath,
    ),
  });
  const headFile = useQuery({
    queryKey: [
      "repository-compare-file",
      repoId,
      compare.data?.head_oid,
      selectedFile?.headPath,
    ],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/file", {
          params: {
            path: { id: repoId },
            query: {
              ref: compare.data?.head_oid,
              path: selectedFile?.headPath ?? "",
            },
          },
        })
      ).data,
    enabled: Boolean(
      compare.data?.head_oid && selectedFile?.headPath,
    ),
  });
  const compareRefs = [
    ...(branches.data ?? []).map((branch) => branch.name),
    ...(tags.data ?? []).map((tag) => tag.name),
  ];
  return (
    <div className="repo-panel">
      <div className="repo-issue">
        <div className="row gap-2 wrap">
          <label>
            基准
            <input
              list="compare-refs"
              value={base}
              onChange={(event) => setBase(event.target.value)}
              placeholder="分支、标签或提交"
            />
          </label>
          <label>
            对比
            <input
              list="compare-refs"
              value={head}
              onChange={(event) => setHead(event.target.value)}
              placeholder="分支、标签或提交"
            />
          </label>
          <Button
            variant="outline"
            onClick={() => {
              setBase(head);
              setHead(base);
            }}
          >
            交换
          </Button>
          <datalist id="compare-refs">
            {compareRefs.map((reference) => (
              <option key={reference} value={reference} />
            ))}
          </datalist>
        </div>
        {(!base.trim() || !head.trim()) && (
          <p className="muted text-sm">选择两个分支、标签或提交进行比较。</p>
        )}
        <Feedback error={compare.error} loading={compare.isPending && Boolean(base.trim() && head.trim())} />
        {compare.data && (
          <>
            <p className="muted text-sm">
              基准 {compare.data.base_oid.slice(0, 10)} · 对比 {compare.data.head_oid.slice(0, 10)}
              {compare.data.merge_base
                ? ` · 共同祖先 ${compare.data.merge_base.slice(0, 10)}`
                : " · 无共同祖先"}
              {" · "}落后 {compare.data.behind} · 领先 {compare.data.ahead}
            </p>
            <h3>直接差异（{compare.data.direct.length}）</h3>
            <FileChangeTable
              items={compare.data.direct}
              onSelect={(item) =>
                setSelectedFile({
                  basePath: item.previous_path ?? item.path,
                  headPath: item.status.startsWith("A") ? undefined : item.path,
                  status: item.status,
                })
              }
            />
            <h3>从共同祖先开始（{compare.data.from_merge_base.length}）</h3>
            <FileChangeTable
              items={compare.data.from_merge_base}
              onSelect={(item) =>
                setSelectedFile({
                  basePath: item.previous_path ?? item.path,
                  headPath: item.status.startsWith("A") ? undefined : item.path,
                  status: item.status,
                })
              }
            />
            {selectedFile && (
              <div>
                <h3>
                  文件内容：{selectedFile.basePath ?? "（新增）"} →{" "}
                  {selectedFile.headPath ?? "（删除）"}
                </h3>
                <Feedback
                  error={baseFile.error ?? headFile.error}
                  loading={baseFile.isLoading || headFile.isLoading}
                />
                <div className="row gap-2 wrap">
                  <div className="record-table" style={{ flex: 1 }}>
                    <h4>基准</h4>
                    {!selectedFile.basePath ? (
                      <p className="muted text-sm">该侧不存在。</p>
                    ) : baseFile.data ? (
                      <pre className="repo-file">
                        {baseFile.data.binary
                          ? `（二进制，base64）
${baseFile.data.content ?? ""}`
                          : baseFile.data.content ?? ""}
                      </pre>
                    ) : null}
                  </div>
                  <div className="record-table" style={{ flex: 1 }}>
                    <h4>对比</h4>
                    {!selectedFile.headPath ? (
                      <p className="muted text-sm">该侧不存在。</p>
                    ) : headFile.data ? (
                      <pre className="repo-file">
                        {headFile.data.binary
                          ? `（二进制，base64）
${headFile.data.content ?? ""}`
                          : headFile.data.content ?? ""}
                      </pre>
                    ) : null}
                  </div>
                </div>
              </div>
            )}
            <h3>对比范围提交（{compare.data.commits.length}）</h3>
            <div className="record-table">
              <table>
                <thead>
                  <tr>
                    <th>提交</th>
                    <th>说明</th>
                    <th>作者</th>
                    <th>时间</th>
                  </tr>
                </thead>
                <tbody>
                  {compare.data.commits.map((commit) => (
                    <tr key={commit.oid}>
                      <td className="mono">{commit.oid.slice(0, 10)}</td>
                      <td>{commit.subject}</td>
                      <td>{commit.author}</td>
                      <td>{formatTime(commit.authored_at)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {compare.data.commits.length === 0 && (
                <p className="text-center p-8 muted">没有新增提交</p>
              )}
            </div>
          </>
        )}
      </div>
    </div>
  );
}

function FileChangeTable({
  items,
  onSelect,
}: {
  items: { status: string; path: string; previous_path?: string | null }[];
  onSelect: (item: {
    status: string;
    path: string;
    previous_path?: string | null;
  }) => void;
}) {
  return (
    <div className="record-table">
      <table>
        <thead>
          <tr>
            <th>变更</th>
            <th>路径</th>
          </tr>
        </thead>
        <tbody>
          {items.map((item) => (
            <tr key={`${item.status}-${item.path}-${item.previous_path ?? ""}`}>
              <td>{fileStatusText(item.status)}</td>
              <td className="mono">
                <button
                  type="button"
                  className="link-button mono"
                  onClick={() => onSelect(item)}
                >
                  {item.previous_path ? `${item.previous_path} → ` : ""}
                  {item.path}
                </button>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      {items.length === 0 && <p className="text-center p-8 muted">没有文件差异</p>}
    </div>
  );
}
