import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { labels } from "../app/nav";
import { Feedback, field, Modal, Table } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import type { operations } from "../lib/schema";
import type { Props } from "./members";

type Filter = NonNullable<operations["logs"]["parameters"]["query"]>;
function date(d: FormData, name: string) {
  const value = field(d, name);
  return value ? new Date(value).toISOString() : undefined;
}
export function useLogs(query: Filter) {
  return useQuery({
    queryKey: ["audit", query],
    queryFn: async () => (await api.GET("/api/v1/audit-logs", { params: { query } })).data,
  });
}
export function Audit({ me }: Props) {
  const [query, set] = useState<Filter>({});
  const [log, view] = useState<Models["Log"]>();
  const list = useLogs(query);
  const offset = query.offset ?? 0;
  return (
    <>
      <form
        className="filters"
        onSubmit={(e) => {
          e.preventDefault();
          const d = new FormData(e.currentTarget);
          set({
            actor: field(d, "actor").trim() || undefined,
            action: field(d, "action") || undefined,
            result: field(d, "result") || undefined,
            project: field(d, "project").trim() || undefined,
            from: date(d, "from"),
            until: date(d, "until"),
          });
        }}
      >
        <label>
          项目 ID
          <input name="project" placeholder="项目 UUID" />
        </label>
        <label>
          主体
          <input name="actor" placeholder="账号" />
        </label>
        <label>
          动作
          <select name="action">
            <option value="">全部动作</option>
            {Object.entries(labels).map(([k, v]) => (
              <option value={k} key={k}>
                {v}
              </option>
            ))}
          </select>
        </label>
        <label>
          结果
          <select name="result">
            <option value="">全部结果</option>
            <option value="success">成功</option>
            <option value="denied">拒绝</option>
          </select>
        </label>
        <label>
          开始时间
          <input type="datetime-local" name="from" />
        </label>
        <label>
          截止时间
          <input type="datetime-local" name="until" />
        </label>
        <div className="filter-actions">
          <Button type="submit">查询</Button>
          <Button variant="outline" type="reset" onClick={() => set({})}>
            重置
          </Button>
        </div>
      </form>
      <Feedback error={list.error} loading={list.isPending} />
      <Table
        kind="audit"
        heads={["时间", "主体", "动作", "结果", "请求编号"]}
        empty={list.data?.length === 0}
      >
        {list.data?.map((l) => (
          <tr key={l.id}>
            <td>
              {new Date(l.created_at).toLocaleString("zh-CN", {
                hour12: false,
              })}
            </td>
            <td>{l.actor}</td>
            <td>{labels[l.action] ?? l.action}</td>
            <td>
              {l.result === "denied" ? (
                <span className="status rejected">拒绝</span>
              ) : (
                <span className="status enabled">成功</span>
              )}
            </td>
            <td>
              <Button variant="link" onClick={() => view(l)}>
                {l.request_id.slice(0, 8)}…
              </Button>
            </td>
          </tr>
        ))}
      </Table>
      <div className="pagination flex justify-end items-center gap-3">
        <span className="muted text-sm mr-auto truncate" title={me.tenant}>
          {me.tenant}
        </span>
        <Button
          variant="outline"
          disabled={!offset}
          onClick={() => set({ ...query, offset: offset - 50 })}
        >
          上一页
        </Button>
        {offset / 50 + 1}
        <Button
          variant="outline"
          disabled={list.data?.length !== 50}
          onClick={() => set({ ...query, offset: offset + 50 })}
        >
          下一页
        </Button>
      </div>
      {log && (
        <Modal title="审计详情" close={() => view(undefined)}>
          <p>请求编号　{log.request_id}</p>
          <p>租户　{log.tenant_id}</p>
          <p>
            主体　{log.actor} · {log.membership_id}
          </p>
          <p>动作　{log.action}</p>
          <p>对象　{log.target || "—"}</p>
        </Modal>
      )}
    </>
  );
}
