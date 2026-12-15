import { useQuery } from "@tanstack/react-query";
import { Plus } from "lucide-react";
import { useEffect, useState } from "react";
import { Feedback, field, Modal, Table } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models as Schema, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";
import { MonitoringPanel } from "./monitoring";
import type { Props } from "./members";

const kinds = [
  { value: "docker", label: "Docker" },
  { value: "kubernetes", label: "Kubernetes" },
  { value: "vm", label: "虚拟机" },
];

function statusText(status: string) {
  return (
    {
      online: "在线",
      offline: "离线",
      busy: "忙碌",
      queued: "排队中",
      leased: "已领取",
      running: "执行中",
      completed: "已完成",
      failed: "失败",
      cancelled: "已取消",
      uncertain: "待核对",
    }[status] ?? status
  );
}

export function Resources({ me }: Props) {
  const pools = useQuery({
    queryKey: ["resource-pools"],
    queryFn: async () => (await api.GET("/api/v1/resource-pools")).data,
  });
  const projects = useQuery({
    queryKey: ["projects", "", "all"],
    queryFn: async () => (await api.GET("/api/v1/projects")).data,
    enabled: me.permissions.includes("projects"),
  });
  const [selected, setSelected] = useState("");
  const [mode, setMode] = useState<"pools" | "integrations" | "monitoring">("pools");
  const [poolOpen, setPoolOpen] = useState(false);
  const [runnerOpen, setRunnerOpen] = useState(false);
  const [jobOpen, setJobOpen] = useState(false);
  const [logJob, setLogJob] = useState<Schema["JobSummary"] | null>(null);
  useEffect(() => {
    if (!selected && pools.data?.length) setSelected(pools.data[0].id);
  }, [pools.data, selected]);
  const runners = useQuery({
    queryKey: ["runners", selected],
    queryFn: async () =>
      (
        await api.GET("/api/v1/resource-pools/{id}/runners", {
          params: { path: { id: selected } },
        })
      ).data,
    enabled: Boolean(selected),
  });
  const jobs = useQuery({
    queryKey: ["jobs", selected],
    queryFn: async () =>
      (
        await api.GET("/api/v1/resource-pools/{id}/jobs", {
          params: { path: { id: selected } },
        })
      ).data,
    enabled: Boolean(selected),
  });
  const logs = useQuery({
    queryKey: ["job-logs", logJob?.id],
    queryFn: async () =>
      (
        await api.GET("/api/v1/jobs/{id}/logs", {
          params: { path: { id: logJob?.id as string } },
        })
      ).data,
    enabled: Boolean(logJob),
  });
  const save = useSave();
  const [jobError, setJobError] = useState("");
  const pool = pools.data?.find((item) => item.id === selected);
  return (
    <>
      <div className="page-head">
        <div>
          <h1>资源与节点</h1>
          <p className="muted">管理 Docker、Kubernetes 与虚拟机资源池、执行节点、配额队列和运行日志。</p>
        </div>
      </div>
      <div className="tabs">
        <button
          type="button"
          className={mode === "pools" ? "active" : ""}
          onClick={() => setMode("pools")}
        >
          资源池
        </button>
        {me.permissions.includes("admin") && (
          <button
            type="button"
            className={mode === "integrations" ? "active" : ""}
            onClick={() => setMode("integrations")}
          >
            外部事件
          </button>
        )}
        {me.permissions.includes("admin") && (
          <button
            type="button"
            className={mode === "monitoring" ? "active" : ""}
            onClick={() => setMode("monitoring")}
          >
            运行监控
          </button>
        )}
      </div>
      {mode === "pools" && (
        <>
      <Feedback error={pools.error} loading={pools.isPending} />
      <div className="project-layout">
        <aside className="project-nav">
          <div className="row gap-2 mb-2">
            <strong>资源池</strong>
            <Button
              variant="outline"
              onClick={() => {
                save.reset();
                setPoolOpen(true);
              }}
            >
              <Plus size={14} />
              新增
            </Button>
          </div>
          <ul>
            {pools.data?.map((item) => (
              <li key={item.id}>
                <button
                  type="button"
                  className={item.id === selected ? "active nav-button" : "nav-button"}
                  onClick={() => setSelected(item.id)}
                >
                  {item.name}
                  <span className="muted text-xs">
                    {" "}
                    {kinds.find((kind) => kind.value === item.kind)?.label ?? item.kind}
                  </span>
                </button>
              </li>
            ))}
          </ul>
          {pools.data?.length === 0 && <p className="muted text-sm">暂无资源池</p>}
        </aside>
        <section className="project-content">
          {!pool && <div className="empty"><h2>请选择资源池</h2></div>}
          {pool && (
            <>
              <div className="view-title">
                <div>
                  <h2>{pool.name}</h2>
                  <p className="muted text-sm">
                    {pool.description || "暂无说明"} · {pool.endpoint || "未配置服务地址"}
                  </p>
                </div>
                <div className="row gap-2">
                  <Button variant="outline" onClick={() => setSelected(pool.id)}>
                    {pool.active ? "已启用" : "已停用"}
                  </Button>
                </div>
              </div>
              <div className="stats-grid">
                <div><span>CPU 配额</span><strong>{pool.quota_cpu}</strong></div>
                <div><span>内存配额</span><strong>{pool.quota_memory_mb} MB</strong></div>
                <div><span>磁盘配额</span><strong>{pool.quota_disk_mb} MB</strong></div>
                <div><span>并发额度</span><strong>{pool.active_jobs} / {pool.max_concurrent}</strong></div>
                <div><span>节点</span><strong>{pool.runner_count}</strong></div>
                <div><span>排队任务</span><strong>{pool.queued_jobs}</strong></div>
              </div>
              <div className="record-tools">
                <h3>执行节点</h3>
                <Button
                  className="ml-auto"
                  onClick={() => {
                    save.reset();
                    setRunnerOpen(true);
                  }}
                >
                  <Plus size={15} />
                  新增节点
                </Button>
              </div>
              <Feedback error={runners.error} loading={runners.isPending} />
              <Table
                kind="runners"
                heads={["节点", "状态", "标签", "容量", "最近心跳", "活动任务", "操作"]}
                empty={runners.data?.length === 0}
              >
                {runners.data?.map((runner) => (
                  <tr key={runner.id}>
                    <td><strong>{runner.name}</strong></td>
                    <td>
                      <span className={runner.status === "online" ? "status enabled" : "status"}>
                        {statusText(runner.status)}
                      </span>
                    </td>
                    <td className="truncate max-w-48">{JSON.stringify(runner.labels ?? {})}</td>
                    <td>{runner.capacity_cpu} CPU / {runner.capacity_memory_mb} MB</td>
                    <td>{runner.last_heartbeat_at ? formatTime(runner.last_heartbeat_at) : "—"}</td>
                    <td>{runner.active_jobs}</td>
                    <td>
                      <Button
                        variant="link"
                        onClick={() =>
                          save.mutate(() =>
                            api.POST("/api/v1/runners/{id}/heartbeat", {
                              params: { path: { id: runner.id } },
                              body: { status: "online" },
                            }),
                          )
                        }
                      >
                        发送心跳
                      </Button>
                    </td>
                  </tr>
                ))}
              </Table>
              <div className="record-tools mt-4">
                <h3>执行队列</h3>
                <Button
                  className="ml-auto"
                  onClick={() => {
                    save.reset();
                    setJobError("");
                    setJobOpen(true);
                  }}
                >
                  <Plus size={15} />
                  新增任务
                </Button>
              </div>
              <Feedback error={jobs.error} loading={jobs.isPending} />
              <Table
                kind="jobs"
                heads={["任务", "类型", "状态", "节点", "尝试", "租约到期", "操作"]}
                empty={jobs.data?.length === 0}
              >
                {jobs.data?.map((job) => (
                  <tr key={job.id}>
                    <td>
                      <strong>{job.id.slice(0, 8)}</strong>
                      {job.error && <p className="negative text-xs">{job.error}</p>}
                    </td>
                    <td>{job.kind}</td>
                    <td>
                      <span className={job.status === "completed" ? "status enabled" : "status"}>
                        {statusText(job.status)}
                      </span>
                    </td>
                    <td>{job.runner_name ?? "—"}</td>
                    <td>{job.attempts} / {job.max_attempts}</td>
                    <td>{job.lease_expires_at ? formatTime(job.lease_expires_at) : "—"}</td>
                    <td>
                      <div className="row gap-2">
                        <Button variant="link" onClick={() => setLogJob(job)}>
                          日志
                        </Button>
                        {["queued", "leased", "running"].includes(job.status) && (
                          <Button
                            variant="link"
                            onClick={() =>
                              save.mutate(() =>
                                api.POST("/api/v1/jobs/{id}/cancel", {
                                  params: { path: { id: job.id } },
                                }),
                              )
                            }
                          >
                            取消
                          </Button>
                        )}
                        {["failed", "uncertain"].includes(job.status) && (
                          <Button
                            variant="link"
                            onClick={() => {
                              if (
                                job.status === "uncertain" &&
                                !window.confirm(
                                  "请确认已核对回执，且任务未执行或目标支持同一请求去重。继续重试？",
                                )
                              ) {
                                return;
                              }
                              save.mutate(() =>
                                api.POST("/api/v1/jobs/{id}/retry", {
                                  params: {
                                    path: { id: job.id },
                                    query: { confirmed_no_execution: job.status === "uncertain" },
                                  },
                                }),
                              );
                            }}
                          >
                            重试
                          </Button>
                        )}
                      </div>
                    </td>
                  </tr>
                ))}
              </Table>
              <Feedback error={save.error} />
            </>
          )}
        </section>
      </div>
        </>
      )}
      {mode === "integrations" && me.permissions.includes("admin") && (
        <IntegrationsPanel me={me} />
      )}
      {mode === "monitoring" && me.permissions.includes("admin") && <MonitoringPanel />}
      {poolOpen && (
        <Modal
          title="新增资源池"
          close={() => setPoolOpen(false)}
          busy={save.isPending}
          error={save.error}
          onSave={(data) =>
            save.mutate(
              () =>
                api.POST("/api/v1/resource-pools", {
                  body: {
                    name: field(data, "name"),
                    description: field(data, "description"),
                    kind: field(data, "kind"),
                    endpoint: field(data, "endpoint"),
                    credential_ref: field(data, "credential_ref"),
                    quota_cpu: Number(field(data, "quota_cpu") || 0),
                    quota_memory_mb: Number(field(data, "quota_memory_mb") || 0),
                    quota_disk_mb: Number(field(data, "quota_disk_mb") || 0),
                    max_concurrent: Number(field(data, "max_concurrent") || 1),
                  },
                }),
              { onSuccess: () => setPoolOpen(false) },
            )
          }
        >
          <label>
            资源池名称
            <input required name="name" maxLength={80} />
          </label>
          <label>
            说明
            <textarea name="description" rows={2} maxLength={300} />
          </label>
          <div className="form-grid two">
            <label>
              类型
              <select name="kind" defaultValue="docker">
                {kinds.map((kind) => (
                  <option key={kind.value} value={kind.value}>{kind.label}</option>
                ))}
              </select>
            </label>
            <label>
              服务地址
              <input name="endpoint" />
            </label>
            <label>
              凭据引用
              <input name="credential_ref" placeholder="凭据库引用，不直接保存密钥" />
            </label>
            <label>
              并发额度
              <input type="number" min={1} name="max_concurrent" defaultValue={1} />
            </label>
            <label>
              CPU 配额
              <input type="number" min={0} step="0.01" name="quota_cpu" defaultValue={0} />
            </label>
            <label>
              内存配额（MB）
              <input type="number" min={0} name="quota_memory_mb" defaultValue={0} />
            </label>
            <label>
              磁盘配额（MB）
              <input type="number" min={0} name="quota_disk_mb" defaultValue={0} />
            </label>
          </div>
        </Modal>
      )}
      {runnerOpen && (
        <Modal
          title="新增执行节点"
          close={() => setRunnerOpen(false)}
          busy={save.isPending}
          error={save.error}
          onSave={(data) =>
            save.mutate(
              () =>
                api.POST("/api/v1/resource-pools/{id}/runners", {
                  params: { path: { id: selected } },
                  body: {
                    name: field(data, "name"),
                    labels: JSON.parse(field(data, "labels") || "{}"),
                    capacity_cpu: Number(field(data, "capacity_cpu") || 0),
                    capacity_memory_mb: Number(field(data, "capacity_memory_mb") || 0),
                  },
                }),
              { onSuccess: () => setRunnerOpen(false) },
            )
          }
        >
          <label>
            节点名称
            <input required name="name" maxLength={80} />
          </label>
          <label>
            标签（JSON）
            <input name="labels" className="mono" defaultValue="{}" />
          </label>
          <div className="form-grid two">
            <label>
              CPU 容量
              <input type="number" min={0} step="0.01" name="capacity_cpu" defaultValue={0} />
            </label>
            <label>
              内存容量（MB）
              <input type="number" min={0} name="capacity_memory_mb" defaultValue={0} />
            </label>
          </div>
        </Modal>
      )}
      {jobOpen && (
        <Modal
          title="新增执行任务"
          close={() => setJobOpen(false)}
          busy={save.isPending}
          error={save.error ?? (jobError ? new Error(jobError) : null)}
          onSave={(data) => {
            let payload: unknown;
            try {
              payload = JSON.parse(field(data, "payload") || "{}");
              setJobError("");
            } catch {
              setJobError("任务参数必须是合法 JSON");
              return;
            }
            const project = field(data, "project_id");
            save.mutate(
              () =>
                api.POST("/api/v1/resource-pools/{id}/jobs", {
                  params: { path: { id: selected } },
                  body: {
                    project_id: project || null,
                    kind: field(data, "kind"),
                    payload,
                    max_attempts: Number(field(data, "max_attempts") || 3),
                  },
                }),
              { onSuccess: () => setJobOpen(false) },
            );
          }}
        >
          <div className="form-grid two">
            <label>
              任务类型
              <select name="kind" defaultValue="agent_tool">
                <option value="agent_tool">智能体工具</option>
                <option value="shell">Shell 命令</option>
                <option value="deploy">部署</option>
                <option value="test">测试</option>
              </select>
            </label>
            <label>
              最大尝试次数
              <input type="number" min={1} max={10} name="max_attempts" defaultValue={3} />
            </label>
          </div>
          <label>
            所属项目（可选）
            <select name="project_id" defaultValue="">
              <option value="">不关联项目</option>
              {projects.data?.map((project) => (
                <option key={project.id} value={project.id}>{project.name}</option>
              ))}
            </select>
          </label>
          <label>
            任务参数（JSON）
            <textarea name="payload" className="mono" rows={4} defaultValue="{}" />
          </label>
        </Modal>
      )}
      {logJob && (
        <Modal title={`执行证据 · ${logJob.id.slice(0, 8)}`} close={() => setLogJob(null)}>
          <div className="stats-grid">
            <div><span>状态</span><strong>{statusText(logJob.status)}</strong></div>
            <div><span>节点</span><strong>{logJob.runner_name ?? "—"}</strong></div>
            <div><span>尝试</span><strong>{logJob.attempts} / {logJob.max_attempts}</strong></div>
            <div><span>回执</span><strong>{logJob.receipt_key ?? "—"}</strong></div>
          </div>
          <div>
            <p className="muted text-sm">参数</p>
            <pre className="text-xs whitespace-pre-wrap">{JSON.stringify(logJob.payload, null, 2)}</pre>
          </div>
          {logJob.result !== null && logJob.result !== undefined && (
            <div>
              <p className="muted text-sm">结果</p>
              <pre className="text-xs whitespace-pre-wrap">
                {JSON.stringify(logJob.result, null, 2)}
              </pre>
            </div>
          )}
          {logJob.error && <p className="negative text-sm">{logJob.error}</p>}
          <h3>运行日志</h3>
          <Feedback error={logs.error} loading={logs.isPending} />
          <div className="task-list">
            {logs.data?.map((log) => (
              <article className="task-card" key={log.id}>
                <div className="row gap-2">
                  <strong>{statusText(log.level)}</strong>
                  <span className="muted text-xs">{formatTime(log.created_at)}</span>
                </div>
                <p className="text-sm">{log.message}</p>
              </article>
            ))}
          </div>
        </Modal>
      )}
    </>
  );
}

function IntegrationsPanel({ me }: Props) {
  const integrations = useQuery({
    queryKey: ["integrations"],
    queryFn: async () => (await api.GET("/api/v1/integrations")).data,
  });
  const projects = useQuery({
    queryKey: ["projects", "", "all"],
    queryFn: async () => (await api.GET("/api/v1/projects")).data,
    enabled: me.permissions.includes("projects"),
  });
  const [createOpen, setCreateOpen] = useState(false);
  const [eventsFor, setEventsFor] = useState<Schema["IntegrationSummary"] | null>(null);
  const events = useQuery({
    queryKey: ["integration-events", eventsFor?.id],
    queryFn: async () =>
      (
        await api.GET("/api/v1/integrations/{id}/events", {
          params: { path: { id: eventsFor?.id as string } },
        })
      ).data,
    enabled: Boolean(eventsFor),
  });
  const save = useSave();
  return (
    <>
      <div className="record-tools">
        <span className="muted text-sm">共 {integrations.data?.length ?? 0} 个外部事件集成</span>
        <Button
          className="ml-auto"
          onClick={() => {
            save.reset();
            setCreateOpen(true);
          }}
        >
          <Plus size={15} />
          新增集成
        </Button>
      </div>
      <Feedback error={integrations.error} loading={integrations.isPending} />
      <Table
        kind="integrations"
        heads={["集成", "说明", "关联项目", "接收事件", "状态", "更新时间", "操作"]}
        empty={integrations.data?.length === 0}
      >
        {integrations.data?.map((integration) => (
          <tr key={integration.id}>
            <td>
              <strong>{integration.name}</strong>
            </td>
            <td className="truncate max-w-64">{integration.description || "—"}</td>
            <td>{integration.project_name ?? "—"}</td>
            <td>{integration.event_count}</td>
            <td>
              <span className={integration.active ? "status enabled" : "status"}>
                {integration.active ? "已启用" : "已停用"}
              </span>
            </td>
            <td>{formatTime(integration.updated_at)}</td>
            <td>
              <div className="row gap-2">
                <Button variant="link" onClick={() => setEventsFor(integration)}>
                  事件
                </Button>
                <Button
                  variant="link"
                  onClick={() =>
                    save.mutate(() =>
                      api.PATCH("/api/v1/integrations/{id}", {
                        params: { path: { id: integration.id } },
                        body: { active: !integration.active },
                      }),
                    )
                  }
                >
                  {integration.active ? "停用" : "启用"}
                </Button>
              </div>
            </td>
          </tr>
        ))}
      </Table>
      <Feedback error={save.error} />
      {createOpen && (
        <Modal
          title="新增外部事件集成"
          close={() => setCreateOpen(false)}
          busy={save.isPending}
          error={save.error}
          onSave={(data) => {
            const projectId = field(data, "project_id");
            save.mutate(
              () =>
                api.POST("/api/v1/integrations", {
                  body: {
                    name: field(data, "name"),
                    description: field(data, "description"),
                    project_id: projectId || null,
                    secret: field(data, "secret"),
                  },
                }),
              { onSuccess: () => setCreateOpen(false) },
            );
          }}
        >
          <label>
            集成名称
            <input required name="name" maxLength={80} />
          </label>
          <label>
            说明
            <textarea name="description" rows={2} maxLength={300} />
          </label>
          <label>
            关联项目（可选）
            <select name="project_id" defaultValue="">
              <option value="">不关联项目</option>
              {projects.data?.map((project) => (
                <option key={project.id} value={project.id}>{project.name}</option>
              ))}
            </select>
          </label>
          <label>
            签名密钥
            <input required name="secret" type="password" minLength={16} maxLength={200} />
          </label>
          <p className="muted text-xs">
            外部请求需携带 X-Tenant、X-Event-Id 与 X-Signature（HMAC-SHA256，签名内容为事件编号、点号与原始请求体）。
          </p>
        </Modal>
      )}
      {eventsFor && (
        <Modal title={`接收事件 · ${eventsFor.name}`} close={() => setEventsFor(null)}>
          <Feedback error={events.error} loading={events.isPending} />
          {events.data?.length === 0 && <p className="muted text-sm">暂无接收记录</p>}
          <div className="task-list">
            {events.data?.map((event) => (
              <article className="task-card" key={event.id}>
                <div className="row gap-2">
                  <strong className="mono">{event.event_id}</strong>
                  <span className="muted text-xs">{formatTime(event.created_at)}</span>
                </div>
                <pre className="text-xs whitespace-pre-wrap">
                  {JSON.stringify(event.payload, null, 2)}
                </pre>
              </article>
            ))}
          </div>
        </Modal>
      )}
    </>
  );
}
