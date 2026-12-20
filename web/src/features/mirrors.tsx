import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";

const statusText: Record<string, string> = {
  idle: "空闲",
  syncing: "同步中",
  error: "错误",
  paused: "已暂停",
};

export function MirrorPanel({ repoId }: { repoId: string }) {
  const [direction, setDirection] = useState("pull");
  const [url, setUrl] = useState("");
  const [token, setToken] = useState("");
  const [branches, setBranches] = useState("");
  const [includeTags, setIncludeTags] = useState(true);
  const [intervalSeconds, setIntervalSeconds] = useState("300");
  const save = useSave(undefined, ["repository-mirrors"]);
  const mirrors = useQuery({
    queryKey: ["repository-mirrors", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/mirrors", {
          params: { path: { id: repoId } },
        })
      ).data ?? [],
  });
  return (
    <div className="repo-settings">
      <h3>镜像</h3>
      <p className="muted text-sm">
        拉取镜像由上游写入，仓库本地只读；推送镜像把本仓库分支推送到下游。分支留空表示全部；间隔 0 表示仅手动同步。
      </p>
      <div className="row gap-2">
        <label>
          方向
          <select value={direction} onChange={(event) => setDirection(event.target.value)}>
            <option value="pull">拉取</option>
            <option value="push">推送</option>
          </select>
        </label>
        <label>
          地址
          <input value={url} onChange={(event) => setUrl(event.target.value)} />
        </label>
        <label>
          令牌
          <input
            value={token}
            onChange={(event) => setToken(event.target.value)}
            placeholder="可选"
          />
        </label>
        <label>
          分支
          <input
            value={branches}
            onChange={(event) => setBranches(event.target.value)}
            placeholder="main,release"
          />
        </label>
        <label>
          间隔（秒）
          <input
            type="number"
            min={0}
            max={604800}
            value={intervalSeconds}
            onChange={(event) => setIntervalSeconds(event.target.value)}
          />
        </label>
        <label className="row gap-1">
          <input
            type="checkbox"
            checked={includeTags}
            onChange={(event) => setIncludeTags(event.target.checked)}
          />
          同步标签
        </label>
        <Button
          disabled={save.isPending || !url.trim()}
          onClick={() =>
            save.mutate(async () => {
              await api.POST("/api/v1/repositories/{id}/mirrors", {
                params: { path: { id: repoId } },
                body: {
                  direction,
                  url,
                  token: token || undefined,
                  branches: branches
                    .split(",")
                    .map((item) => item.trim())
                    .filter(Boolean),
                  include_tags: includeTags,
                  interval_seconds: Number(intervalSeconds) || 0,
                },
              });
              setUrl("");
              setToken("");
              setBranches("");
            })
          }
        >
          创建镜像
        </Button>
      </div>
      <Feedback error={save.error ?? mirrors.error} loading={mirrors.isPending} />
      <div className="record-table">
        <table>
          <thead>
            <tr>
              <th>方向</th>
              <th>地址</th>
              <th>分支</th>
              <th>状态</th>
              <th>最近同步</th>
              <th>错误</th>
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            {mirrors.data?.map((mirror) => (
              <tr key={mirror.id}>
                <td>{mirror.direction === "pull" ? "拉取" : "推送"}</td>
                <td className="mono">{mirror.url}</td>
                <td>{mirror.branches.length > 0 ? mirror.branches.join("、") : "全部"}</td>
                <td>
                  {statusText[mirror.status] ?? mirror.status}
                  {!mirror.enabled ? "（停用）" : ""}
                </td>
                <td>{mirror.last_sync_at ? formatTime(mirror.last_sync_at) : "—"}</td>
                <td>{mirror.last_error}</td>
                <td>
                  <button
                    type="button"
                    className="link-button"
                    onClick={() =>
                      save.mutate(async () => {
                        await api.POST("/api/v1/repositories/{id}/mirrors/{mirror_id}/sync", {
                          params: { path: { id: repoId, mirror_id: mirror.id } },
                        });
                      })
                    }
                  >
                    同步
                  </button>
                  <button
                    type="button"
                    className="link-button"
                    onClick={() =>
                      save.mutate(async () => {
                        await api.PATCH("/api/v1/repositories/{id}/mirrors/{mirror_id}", {
                          params: { path: { id: repoId, mirror_id: mirror.id } },
                          body: { enabled: !mirror.enabled },
                        });
                      })
                    }
                  >
                    {mirror.enabled ? "停用" : "启用"}
                  </button>
                  <button
                    type="button"
                    className="link-button"
                    onClick={() =>
                      save.mutate(async () => {
                        await api.DELETE("/api/v1/repositories/{id}/mirrors/{mirror_id}", {
                          params: { path: { id: repoId, mirror_id: mirror.id } },
                        });
                      })
                    }
                  >
                    删除
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {mirrors.data?.length === 0 && <p className="muted text-sm">暂无镜像。</p>}
      </div>
    </div>
  );
}
