import { useQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";

function SignOff({ projectId, batch }: { projectId: string; batch: Models["Delivery"] }) {
  const client = useQueryClient();
  const save = useMutation({
    mutationFn: (voucher: string) =>
      api.POST("/api/v1/projects/{id}/deliveries/{stage_id}/acceptances", {
        params: { path: { id: projectId, stage_id: batch.stage_id } },
        body: { version_key: batch.version_key, voucher },
      }),
    onSuccess: () => client.invalidateQueries({ queryKey: ["deliveries", projectId] }),
  });
  return (
    <form
      className="mt-4"
      onSubmit={(event) => {
        event.preventDefault();
        const value = String(new FormData(event.currentTarget).get("voucher") ?? "").trim();
        if (value) save.mutate(value);
      }}
    >
      <div className="flex flex-wrap gap-2">
        <input
          className="flex-1"
          name="voucher"
          aria-label="签收凭证"
          required
          maxLength={500}
          placeholder="已有签收凭证的编号或存放位置"
        />
        <Button type="submit" disabled={save.isPending}>
          登记签收
        </Button>
      </div>
      <Feedback error={save.error} />
    </form>
  );
}

export function DeliveriesPage({ projectId }: { projectId: string }) {
  const overview = useQuery({
    queryKey: ["deliveries", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/deliveries", { params: { path: { id: projectId } } })).data,
  });
  const data = overview.data;
  return (
    <div className="overview-page">
      <section className="overview-command">
        <div className="overview-command-main">
          <div>
            <h2>交付清单</h2>
            <p className="muted text-sm">
              按计划阶段核对必需项和对应流程。登记签收只保存本版清单与凭证，项目审批仍按原流程办理。
            </p>
          </div>
          <Button variant="outline" onClick={() => overview.refetch()}>
            刷新
          </Button>
        </div>
      </section>
      <Feedback error={overview.error} loading={overview.isPending} />
      {data?.deliveries.length === 0 && (
        <section className="empty">
          <h3>暂无可见的交付项</h3>
          <Link to={`/projects/${projectId}/plan`}>前往项目计划，将必需记录纳入阶段</Link>
        </section>
      )}
      {data?.deliveries.map((batch) => {
        const signed = data.history.find((row) => row.version_key === batch.version_key);
        return (
          <section key={batch.stage_id} className="rounded-lg border p-4">
            <div className="flex flex-wrap items-center justify-between gap-2 mb-3">
              <h3>{batch.title}</h3>
              <span className="tag">
                {batch.partial ? "仅显示可见项 · " : ""}
                {batch.items.filter((i) => i.completed).length}/{batch.items.length} 已完成
              </span>
            </div>
            {batch.items.map((item) => (
              <div key={item.scope_id} className="border-t flex items-center justify-between gap-3 py-3">
                <Link
                  to={`/projects/${projectId}/views/${item.object_key}?record=${item.record_id}${item.instance_id ? "&instance=" + item.instance_id : ""}`}
                >
                  <strong>{item.title}</strong>
                  <p className="muted text-xs">
                    确认版本 {item.confirmed_version || "—"} · 修订 {item.record_revision} ·{" "}
                    {item.instance_id ? "流程 " + item.instance_id.slice(0, 8) : "待绑定有效流程"}
                  </p>
                </Link>
                <span className="text-sm">{item.completed ? "已完成" : "待完成"}</span>
              </div>
            ))}
            {signed ? (
              <p>已登记签收 · {signed.voucher}</p>
            ) : (
              batch.ready &&
              data.can_accept && <SignOff key={batch.version_key} projectId={projectId} batch={batch} />
            )}
          </section>
        );
      })}
      {data && data.history.length > 0 && (
        <section className="grid gap-3">
          <h3>签收历史</h3>
          {data.history.map((row) => (
            <details key={row.version_key} className="rounded border p-3">
              <summary>
                {new Date(row.accepted_at).toLocaleString()} · 计划修订 {row.plan_revision} ·{" "}
                {row.voucher}
              </summary>
              {row.snapshot.map((item) => (
                <p key={item.scope_id}>
                  {item.title} · 修订 {item.record_revision} · 流程 {item.instance_id}
                </p>
              ))}
            </details>
          ))}
        </section>
      )}
    </div>
  );
}
