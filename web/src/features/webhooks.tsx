import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";

const deliveryStatusText: Record<string, string> = {
  pending: "等待投递",
  processing: "投递中",
  success: "成功",
  failure: "失败",
};

export function WebhooksPanel({
  repoId,
  canMaintain,
}: {
  repoId: string;
  canMaintain: boolean;
}) {
  const [url, setUrl] = useState("");
  const [events, setEvents] = useState("");
  const [secret, setSecret] = useState("");
  const [description, setDescription] = useState("");
  const [createdSecret, setCreatedSecret] = useState<string | null>(null);
  const [selectedWebhook, setSelectedWebhook] = useState<string | null>(null);
  const [selectedDelivery, setSelectedDelivery] = useState<string | null>(null);
  const save = useSave(undefined, ["webhooks"], ["webhook-deliveries"], ["webhook-delivery"]);
  const webhooks = useQuery({
    queryKey: ["webhooks", repoId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}/webhooks", { params: { path: { id: repoId } } }))
        .data ?? [],
  });
  const deliveries = useQuery({
    queryKey: ["webhook-deliveries", repoId, selectedWebhook],
    queryFn: async () => {
      if (!selectedWebhook) return [];
      return (
        (
          await api.GET("/api/v1/repositories/{id}/webhooks/{webhook_id}/deliveries", {
            params: { path: { id: repoId, webhook_id: selectedWebhook } },
          })
        ).data ?? []
      );
    },
    enabled: Boolean(selectedWebhook),
  });
  const delivery = useQuery({
    queryKey: ["webhook-delivery", repoId, selectedWebhook, selectedDelivery],
    queryFn: async () => {
      if (!selectedWebhook || !selectedDelivery) return null;
      return (
        await api.GET(
          "/api/v1/repositories/{id}/webhooks/{webhook_id}/deliveries/{delivery_id}",
          {
            params: {
              path: { id: repoId, webhook_id: selectedWebhook, delivery_id: selectedDelivery },
            },
          },
        )
      ).data;
    },
    enabled: Boolean(selectedWebhook && selectedDelivery),
  });
  return (
    <div className="repo-panel">
      <Feedback error={save.error} />
      {canMaintain && (
        <div className="repo-issue">
          <h3>新建 Webhook</h3>
          <p className="muted text-sm">
            事件名称可用 issue.created、pull_request.created、release.published、push 等，留空或填写
            * 表示订阅全部；投递带 X-Nexora-Event、X-Nexora-Delivery 与 HMAC-SHA256 签名。
          </p>
          <div className="row gap-2">
            <label>
              地址
              <input value={url} onChange={(event) => setUrl(event.target.value)} />
            </label>
            <label>
              事件
              <input
                value={events}
                onChange={(event) => setEvents(event.target.value)}
                placeholder="issue.created,pull_request.created"
              />
            </label>
            <label>
              密钥
              <input
                value={secret}
                onChange={(event) => setSecret(event.target.value)}
                placeholder="留空自动生成"
              />
            </label>
          </div>
          <label>
            说明
            <input
              value={description}
              onChange={(event) => setDescription(event.target.value)}
            />
          </label>
          <Button
            disabled={save.isPending || !url.trim()}
            onClick={() =>
              save.mutate(async () => {
                const response = await api.POST("/api/v1/repositories/{id}/webhooks", {
                  params: { path: { id: repoId } },
                  body: {
                    url,
                    events: events
                      .split(",")
                      .map((item) => item.trim())
                      .filter(Boolean),
                    secret: secret || undefined,
                    description,
                  },
                });
                if (response.data?.secret) setCreatedSecret(response.data.secret);
                setUrl("");
                setEvents("");
                setSecret("");
                setDescription("");
              })
            }
          >
            创建订阅
          </Button>
          {createdSecret && (
            <div className="notice">
              请立即保存 Webhook 密钥：<code className="mono">{createdSecret}</code>
            </div>
          )}
        </div>
      )}
      <div className="repo-issue">
        <h3>Webhook 订阅</h3>
        <Feedback error={webhooks.error} loading={webhooks.isPending} />
        <div className="record-table">
          <table>
            <thead>
              <tr>
                <th>地址</th>
                <th>事件</th>
                <th>状态</th>
                <th>待投递</th>
                <th>成功</th>
                <th>失败</th>
                <th>说明</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              {webhooks.data?.map((webhook) => (
                <tr key={webhook.id}>
                  <td className="mono">{webhook.url}</td>
                  <td>{webhook.events.length > 0 ? webhook.events.join("、") : "全部"}</td>
                  <td>{webhook.active ? "启用" : "停用"}</td>
                  <td>{webhook.pending_count}</td>
                  <td>{webhook.delivered_count}</td>
                  <td>{webhook.failed_count}</td>
                  <td>{webhook.description}</td>
                  <td>
                    <button
                      type="button"
                      className="link-button"
                      onClick={() => {
                        setSelectedWebhook(webhook.id);
                        setSelectedDelivery(null);
                      }}
                    >
                      投递记录
                    </button>
                    {canMaintain && (
                      <button
                        type="button"
                        className="link-button"
                        onClick={() =>
                          save.mutate(async () => {
                            await api.PATCH(
                              "/api/v1/repositories/{id}/webhooks/{webhook_id}",
                              {
                                params: { path: { id: repoId, webhook_id: webhook.id } },
                                body: { active: !webhook.active },
                              },
                            );
                          })
                        }
                      >
                        {webhook.active ? "停用" : "启用"}
                      </button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {webhooks.data?.length === 0 && <p className="text-center p-8 muted">暂无订阅</p>}
        </div>
      </div>
      {selectedWebhook && (
        <div className="repo-issue">
          <button
            type="button"
            className="link-button"
            onClick={() => {
              setSelectedWebhook(null);
              setSelectedDelivery(null);
            }}
          >
            返回订阅列表
          </button>
          <h3>投递记录</h3>
          <Feedback error={deliveries.error} loading={deliveries.isPending} />
          <div className="record-table">
            <table>
              <thead>
                <tr>
                  <th>事件</th>
                  <th>状态</th>
                  <th>尝试</th>
                  <th>最近响应</th>
                  <th>创建</th>
                  <th>操作</th>
                </tr>
              </thead>
              <tbody>
                {deliveries.data?.map((item) => (
                  <tr key={item.id}>
                    <td>{item.event_kind}</td>
                    <td>{deliveryStatusText[item.status] ?? item.status}</td>
                    <td>
                      {item.attempts}/{item.max_attempts}
                    </td>
                    <td>{item.last_status_code ?? item.last_error?.slice(0, 30) ?? "—"}</td>
                    <td>{formatTime(item.created_at)}</td>
                    <td>
                      <button
                        type="button"
                        className="link-button"
                        onClick={() => setSelectedDelivery(item.id)}
                      >
                        详情
                      </button>
                      {canMaintain && item.status === "failure" && (
                        <button
                          type="button"
                          className="link-button"
                          onClick={() =>
                            save.mutate(async () => {
                              await api.POST(
                                "/api/v1/repositories/{id}/webhooks/{webhook_id}/deliveries/{delivery_id}/retry",
                                {
                                  params: {
                                    path: {
                                      id: repoId,
                                      webhook_id: selectedWebhook,
                                      delivery_id: item.id,
                                    },
                                  },
                                },
                              );
                            })
                          }
                        >
                          重试
                        </button>
                      )}
                      {canMaintain && (
                        <button
                          type="button"
                          className="link-button"
                          onClick={() =>
                            save.mutate(async () => {
                              await api.POST(
                                "/api/v1/repositories/{id}/webhooks/{webhook_id}/deliveries/{delivery_id}/replay",
                                {
                                  params: {
                                    path: {
                                      id: repoId,
                                      webhook_id: selectedWebhook,
                                      delivery_id: item.id,
                                    },
                                  },
                                },
                              );
                            })
                          }
                        >
                          重放
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {selectedDelivery && (
            <>
              <Feedback error={delivery.error} loading={delivery.isPending} />
              {delivery.data && (
                <div className="notice">
                  <div className="row gap-2">
                    <strong>{delivery.data.event_kind}</strong>
                    <span className="status">
                      {deliveryStatusText[delivery.data.status] ?? delivery.data.status}
                    </span>
                    <span className="muted text-sm">
                      尝试 {delivery.data.attempt_count}/{delivery.data.max_attempts}
                    </span>
                  </div>
                  <p className="mono text-sm">
                    delivery {delivery.data.id}
                    {delivery.data.replay_of
                      ? ` · replay_of ${delivery.data.replay_of}`
                      : ""}
                  </p>
                  <h3>尝试</h3>
                  {delivery.data.attempts.map((attempt) => (
                    <p key={attempt.attempt} className="mono text-sm">
                      第 {attempt.attempt} 次：{attempt.status} · 响应{" "}
                      {attempt.response_status ?? "—"} · {attempt.duration_ms ?? 0}ms ·{" "}
                      {attempt.error ?? "成功"}
                    </p>
                  ))}
                  <h3>载荷</h3>
                  <pre className="repo-file">
                    {JSON.stringify(delivery.data.payload, null, 2)}
                  </pre>
                </div>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
}
