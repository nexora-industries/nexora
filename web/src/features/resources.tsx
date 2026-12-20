import { useQuery } from "@tanstack/react-query";
import {
  Activity,
  Box,
  CircleAlert,
  ListRestart,
  Plus,
  Radio,
  RotateCcw,
  ScrollText,
  Search,
  Server,
  SquareTerminal,
  XCircle,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Feedback, field, Modal, Table } from "../components/common";
import { useConfirm } from "../components/dialog-provider";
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

function statusClass(status: string) {
  if (status === "online" || status === "completed") return "status enabled";
  if (status === "failed") return "status rejected";
  if (["busy", "leased", "running"].includes(status)) return "status resource-status-active";
  if (status === "uncertain") return "status resource-status-warning";
  return "status";
}

function kindText(kind: string) {
  return kinds.find((item) => item.value === kind)?.label ?? kind;
}

function formatMegabytes(value: number) {
  if (value >= 1024) return `${Number((value / 1024).toFixed(1))} GB`;
  return `${value} MB`;
}

function labelList(labels: unknown) {
  if (!labels || typeof labels !== "object" || Array.isArray(labels)) return [];
  return Object.entries(labels as Record<string, unknown>).map(
    ([key, value]) => `${key}: ${typeof value === "string" ? value : JSON.stringify(value)}`,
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
  const [section, setSection] = useState<"runners" | "jobs">("runners");
  const [poolOpen, setPoolOpen] = useState(false);
  const [costOpen, setCostOpen] = useState(false);
  const [runnerOpen, setRunnerOpen] = useState(false);
  const [jobOpen, setJobOpen] = useState(false);
  const [logJob, setLogJob] = useState<Schema["JobSummary"] | null>(null);
  const [poolQuery, setPoolQuery] = useState("");
  const [kindFilter, setKindFilter] = useState("all");
  const [recordQuery, setRecordQuery] = useState("");
  const [statusFilter, setStatusFilter] = useState("all");
  const [jobError, setJobError] = useState("");
  const [runnerError, setRunnerError] = useState("");

  useEffect(() => {
    if (!pools.data?.length) {
      if (selected) setSelected("");
      return;
    }
    if (!pools.data.some((item) => item.id === selected)) setSelected(pools.data[0].id);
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
  const save = useSave(undefined, ["resource-pools"], ["runners"], ["jobs"], ["job-logs"], ["integrations"], ["integration-events"]);
  const confirm = useConfirm();

  const allPools = useMemo(() => pools.data ?? [], [pools.data]);
  const pool = allPools.find((item) => item.id === selected);
  const visiblePools = useMemo(() => {
    const keyword = poolQuery.trim().toLocaleLowerCase();
    return allPools.filter((item) => {
      const matchesKind = kindFilter === "all" || item.kind === kindFilter;
      const matchesKeyword =
        !keyword ||
        `${item.name} ${item.endpoint} ${kindText(item.kind)}`.toLocaleLowerCase().includes(keyword);
      return matchesKind && matchesKeyword;
    });
  }, [allPools, kindFilter, poolQuery]);
  const runnerItems = useMemo(() => runners.data ?? [], [runners.data]);
  const jobItems = useMemo(() => jobs.data ?? [], [jobs.data]);
  const visibleRunners = useMemo(() => {
    const keyword = recordQuery.trim().toLocaleLowerCase();
    return runnerItems.filter((runner) => {
      const matchesQuery =
        !keyword ||
        `${runner.name} ${JSON.stringify(runner.labels ?? {})}`.toLocaleLowerCase().includes(keyword);
      return matchesQuery && (statusFilter === "all" || runner.status === statusFilter);
    });
  }, [recordQuery, runnerItems, statusFilter]);
  const visibleJobs = useMemo(() => {
    const keyword = recordQuery.trim().toLocaleLowerCase();
    return jobItems.filter((job) => {
      const matchesQuery =
        !keyword ||
        `${job.id} ${job.kind} ${job.runner_name ?? ""} ${job.error ?? ""}`
          .toLocaleLowerCase()
          .includes(keyword);
      return matchesQuery && (statusFilter === "all" || job.status === statusFilter);
    });
  }, [jobItems, recordQuery, statusFilter]);
  const onlineRunners = runnerItems.filter((runner) => runner.status === "online").length;
  const usagePercent = pool?.max_concurrent
    ? Math.min(100, Math.round((pool.active_jobs / pool.max_concurrent) * 100))
    : 0;

  function selectPool(id: string) {
    setSelected(id);
    setRecordQuery("");
    setStatusFilter("all");
  }

  function changeSection(next: "runners" | "jobs") {
    setSection(next);
    setRecordQuery("");
    setStatusFilter("all");
  }

  function openPool() {
    save.reset();
    setPoolOpen(true);
  }

  return (
    <div className="resources-page">
      <div className="resources-mode-tabs">
        <button
          type="button"
          className={mode === "pools" ? "active" : ""}
          aria-pressed={mode === "pools"}
          onClick={() => setMode("pools")}
        >
          <Box size={15} />
          资源池
        </button>
        {me.permissions.includes("admin") && (
          <button
            type="button"
            className={mode === "integrations" ? "active" : ""}
            aria-pressed={mode === "integrations"}
            onClick={() => setMode("integrations")}
          >
            <Radio size={15} />
            外部事件
          </button>
        )}
        {me.permissions.includes("admin") && (
          <button
            type="button"
            className={mode === "monitoring" ? "active" : ""}
            aria-pressed={mode === "monitoring"}
            onClick={() => setMode("monitoring")}
          >
            <Activity size={15} />
            运行监控
          </button>
        )}
      </div>

      {mode === "pools" && (
        <>
          <Feedback error={pools.error} loading={pools.isPending} />
          <div className="resources-workspace">
            <aside className="resources-pools project-nav" aria-label="资源池导航">
              <div className="resources-pool-tools">
                <div className="resources-pool-search">
                  <Search size={16} aria-hidden="true" />
                  <input
                    type="search"
                    aria-label="搜索资源池"
                    placeholder="查找资源池"
                    value={poolQuery}
                    onChange={(event) => setPoolQuery(event.target.value)}
                  />
                </div>
                <Button
                  type="button"
                  className="resources-add-pool"
                  aria-label="新增"
                  title="新增资源池"
                  onClick={openPool}
                >
                  <Plus size={17} />
                </Button>
              </div>
              <select
                aria-label="筛选资源池类型"
                className="resources-kind-filter"
                value={kindFilter}
                onChange={(event) => setKindFilter(event.target.value)}
              >
                <option value="all">全部类型</option>
                {kinds.map((kind) => (
                  <option key={kind.value} value={kind.value}>
                    {kind.label}
                  </option>
                ))}
              </select>
              <div className="resources-pool-list">
                {visiblePools.map((item) => (
                  <button
                    type="button"
                    key={item.id}
                    className={item.id === selected ? "resources-pool-item active" : "resources-pool-item"}
                    aria-current={item.id === selected ? "true" : undefined}
                    onClick={() => selectPool(item.id)}
                  >
                    <span className="resources-pool-item-top">
                      <span className="resources-pool-icon">
                        <Box size={16} aria-hidden="true" />
                      </span>
                      <strong>{item.name}</strong>
                      <span className={item.active ? "resources-pool-dot active" : "resources-pool-dot"} />
                    </span>
                    <span className="resources-pool-meta">
                      <span>{kindText(item.kind)}</span>
                      <span>{item.runner_count} 节点</span>
                      <span>{item.active_jobs} 运行</span>
                    </span>
                  </button>
                ))}
                {!pools.isPending && visiblePools.length === 0 && (
                  <div className="resources-pool-empty">
                    <Search size={20} />
                    <p>{allPools.length ? "没有匹配的资源池" : "暂无资源池"}</p>
                    {allPools.length > 0 && (
                      <button
                        type="button"
                        onClick={() => {
                          setPoolQuery("");
                          setKindFilter("all");
                        }}
                      >
                        清除筛选
                      </button>
                    )}
                  </div>
                )}
              </div>
              <div className="resources-pool-summary">
                <span>{allPools.length} 个资源池</span>
                <span>{allPools.reduce((total, item) => total + item.runner_count, 0)} 个节点</span>
              </div>
            </aside>

            <section className="resources-pool-content" aria-label="资源池详情">
              {!pool && (
                <div className="resources-empty resources-empty-main">
                  <Box size={30} />
                  <strong>{allPools.length ? "选择一个资源池" : "创建第一个资源池"}</strong>
                  <p>{allPools.length ? "从左侧选择后查看容量、节点和任务。" : "配置执行环境，再添加节点与任务。"}</p>
                  {!allPools.length && (
                    <Button type="button" onClick={openPool}>
                      <Plus size={16} />
                      创建资源池
                    </Button>
                  )}
                </div>
              )}
              {pool && (
                <>
                  <div className="resources-context-bar">
                    <div className="resources-current-pool">
                      <Server size={17} aria-hidden="true" />
                      <select
                        aria-label="当前资源池"
                        value={selected}
                        title={pool.description || pool.name}
                        onChange={(event) => selectPool(event.target.value)}
                      >
                        {allPools.map((item) => (
                          <option key={item.id} value={item.id}>
                            {item.name}
                          </option>
                        ))}
                      </select>
                    </div>
                    <span className="resources-kind-badge">{kindText(pool.kind)}</span>
                    <span className={pool.active ? "status enabled" : "status"}>
                      {pool.active ? "已启用" : "已停用"}
                    </span>
                    <code className="resources-endpoint" title={pool.endpoint || "未配置服务地址"}>
                      {pool.endpoint || "未配置服务地址"}
                    </code>
                  </div>

                  <dl className="resources-stats" aria-label="资源池容量统计">
                    <div className="resources-usage-stat">
                      <dt>并发任务</dt>
                      <dd>
                        {pool.active_jobs} <small>/ {pool.max_concurrent}</small>
                      </dd>
                      <span className="resources-usage-track" aria-hidden="true">
                        <span style={{ width: `${usagePercent}%` }} />
                      </span>
                    </div>
                    <div>
                      <dt>在线节点</dt>
                      <dd>
                        {runners.data ? onlineRunners : "—"} <small>/ {pool.runner_count}</small>
                      </dd>
                    </div>
                    <div>
                      <dt>排队任务</dt>
                      <dd className={pool.queued_jobs ? "resources-needs-attention" : ""}>
                        {pool.queued_jobs}
                      </dd>
                    </div>
                    <div>
                      <dt>CPU 配额</dt>
                      <dd>
                        {pool.quota_cpu} <small>核</small>
                      </dd>
                    </div>
                    <div>
                      <dt>内存配额</dt>
                      <dd>{formatMegabytes(pool.quota_memory_mb)}</dd>
                    </div>
                    <div>
                      <dt>磁盘配额</dt>
                      <dd>{formatMegabytes(pool.quota_disk_mb)}</dd>
                    </div>
                  </dl>

                  <div className="resources-cost-bar">
                    <div>
                      <span>执行成本</span>
                      <strong>
                        {pool.cost_price === undefined || pool.cost_price === null
                          ? "未设置"
                          : `${pool.cost_price} ${pool.cost_currency} / ${pool.cost_unit}`}
                      </strong>
                      <small>每个资源池独立设置；按任务实际执行时间计价，排队不收费。{pool.cost_effective_from ? ` 当前版本 ${formatTime(pool.cost_effective_from)} 生效。` : ""}</small>
                    </div>
                    <Button
                      type="button"
                      variant="outline"
                      onClick={() => {
                        save.reset();
                        setCostOpen(true);
                      }}
                    >
                      设置资源成本
                    </Button>
                  </div>

                  <div className="resources-section-bar">
                    <div className="resources-section-tabs">
                      <button
                        type="button"
                        className={section === "runners" ? "active" : ""}
                        aria-pressed={section === "runners"}
                        onClick={() => changeSection("runners")}
                      >
                        <Server size={15} />
                        执行节点
                        <span>{runnerItems.length}</span>
                      </button>
                      <button
                        type="button"
                        className={section === "jobs" ? "active" : ""}
                        aria-pressed={section === "jobs"}
                        onClick={() => changeSection("jobs")}
                      >
                        <SquareTerminal size={15} />
                        执行队列
                        <span>{jobItems.length}</span>
                      </button>
                    </div>
                    {section === "runners" ? (
                      <Button
                        type="button"
                        onClick={() => {
                          save.reset();
                          setRunnerError("");
                          setRunnerOpen(true);
                        }}
                      >
                        <Plus size={15} />
                        新增节点
                      </Button>
                    ) : (
                      <Button
                        type="button"
                        onClick={() => {
                          save.reset();
                          setJobError("");
                          setJobOpen(true);
                        }}
                      >
                        <Plus size={15} />
                        新增任务
                      </Button>
                    )}
                  </div>

                  <div className="resources-record-tools">
                    <div className="resources-record-search">
                      <Search size={16} aria-hidden="true" />
                      <input
                        type="search"
                        aria-label={section === "runners" ? "筛选执行节点" : "筛选执行任务"}
                        placeholder={section === "runners" ? "搜索节点名称或标签" : "搜索任务编号、类型或节点"}
                        value={recordQuery}
                        onChange={(event) => setRecordQuery(event.target.value)}
                      />
                    </div>
                    <select
                      aria-label="筛选资源状态"
                      value={statusFilter}
                      onChange={(event) => setStatusFilter(event.target.value)}
                    >
                      <option value="all">全部状态</option>
                      {(section === "runners"
                        ? ["online", "busy", "offline"]
                        : ["queued", "leased", "running", "completed", "failed", "cancelled", "uncertain"]
                      ).map((status) => (
                        <option key={status} value={status}>
                          {statusText(status)}
                        </option>
                      ))}
                    </select>
                    <span className="resources-record-count">
                      {section === "runners"
                        ? `${visibleRunners.length} / ${runnerItems.length} 个节点`
                        : `${visibleJobs.length} / ${jobItems.length} 个任务`}
                    </span>
                  </div>

                  {section === "runners" && (
                    <>
                      <Feedback error={runners.error} loading={runners.isPending} />
                      <div className="resources-table-wrap">
                        <table className="resources-table" aria-label="执行节点列表">
                          <thead>
                            <tr>
                              <th>节点</th>
                              <th>状态</th>
                              <th>标签</th>
                              <th>容量</th>
                              <th>最近心跳</th>
                              <th>活动任务</th>
                              <th>操作</th>
                            </tr>
                          </thead>
                          <tbody>
                            {visibleRunners.map((runner) => (
                              <tr key={runner.id}>
                                <td data-label="节点">
                                  <div className="resources-record-name">
                                    <span className="resources-record-icon">
                                      <Server size={16} />
                                    </span>
                                    <strong>{runner.name}</strong>
                                  </div>
                                </td>
                                <td data-label="状态">
                                  <span className={statusClass(runner.status)}>
                                    {statusText(runner.status)}
                                  </span>
                                </td>
                                <td data-label="标签">
                                  <div className="resources-labels">
                                    {labelList(runner.labels).length ? (
                                      labelList(runner.labels).map((label) => (
                                        <span key={label}>{label}</span>
                                      ))
                                    ) : (
                                      <span className="resources-label-empty">无标签</span>
                                    )}
                                  </div>
                                </td>
                                <td data-label="容量">
                                  {runner.capacity_cpu} 核 · {formatMegabytes(runner.capacity_memory_mb)}
                                </td>
                                <td data-label="最近心跳">
                                  {runner.last_heartbeat_at ? formatTime(runner.last_heartbeat_at) : "—"}
                                </td>
                                <td data-label="活动任务">{runner.active_jobs}</td>
                                <td data-label="操作">
                                  <Button
                                    type="button"
                                    variant="ghost"
                                    className="resources-row-action"
                                    disabled={save.isPending}
                                    onClick={() =>
                                      save.mutate(() =>
                                        api.POST("/api/v1/runners/{id}/heartbeat", {
                                          params: { path: { id: runner.id } },
                                          body: { status: "online" },
                                        }),
                                      )
                                    }
                                  >
                                    <Radio size={14} />
                                    发送心跳
                                  </Button>
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                        {!runners.isPending && visibleRunners.length === 0 && (
                          <div className="resources-empty">
                            <Server size={25} />
                            <strong>{runnerItems.length ? "没有匹配的节点" : "还没有执行节点"}</strong>
                            <p>{runnerItems.length ? "调整关键词或状态后再试。" : "新增节点后，可通过心跳确认在线状态。"}</p>
                          </div>
                        )}
                      </div>
                    </>
                  )}

                  {section === "jobs" && (
                    <>
                      <Feedback error={jobs.error} loading={jobs.isPending} />
                      <div className="resources-table-wrap">
                        <table className="resources-table" aria-label="执行任务列表">
                          <thead>
                            <tr>
                              <th>任务</th>
                              <th>类型</th>
                              <th>状态</th>
                              <th>节点</th>
                              <th>尝试</th>
                              <th>租约到期</th>
                              <th>操作</th>
                            </tr>
                          </thead>
                          <tbody>
                            {visibleJobs.map((job) => (
                              <tr key={job.id}>
                                <td data-label="任务">
                                  <div className="resources-job-name">
                                    <strong className="mono" title={job.id}>
                                      {job.id.slice(0, 8)}
                                    </strong>
                                    {job.error && (
                                      <p className="negative">
                                        <CircleAlert size={12} />
                                        {job.error}
                                      </p>
                                    )}
                                  </div>
                                </td>
                                <td data-label="类型">
                                  <span className="resources-job-kind">{job.kind}</span>
                                </td>
                                <td data-label="状态">
                                  <span className={statusClass(job.status)}>{statusText(job.status)}</span>
                                </td>
                                <td data-label="节点">{job.runner_name ?? "—"}</td>
                                <td data-label="尝试">
                                  {job.attempts} / {job.max_attempts}
                                </td>
                                <td data-label="租约到期">
                                  {job.lease_expires_at ? formatTime(job.lease_expires_at) : "—"}
                                </td>
                                <td data-label="操作">
                                  <div className="resources-row-actions">
                                    <Button
                                      type="button"
                                      variant="ghost"
                                      className="resources-row-action"
                                      onClick={() => setLogJob(job)}
                                    >
                                      <ScrollText size={14} />
                                      日志
                                    </Button>
                                    {["queued", "leased", "running"].includes(job.status) && (
                                      <Button
                                        type="button"
                                        variant="ghost"
                                        className="resources-row-action"
                                        disabled={save.isPending}
                                        onClick={() =>
                                          save.mutate(() =>
                                            api.POST("/api/v1/jobs/{id}/cancel", {
                                              params: { path: { id: job.id } },
                                            }),
                                          )
                                        }
                                      >
                                        <XCircle size={14} />
                                        取消
                                      </Button>
                                    )}
                                    {["failed", "uncertain"].includes(job.status) && (
                                      <Button
                                        type="button"
                                        variant="ghost"
                                        className="resources-row-action"
                                        disabled={save.isPending}
                                        onClick={async () => {
                                          if (job.status === "uncertain") {
                                            const confirmed = await confirm({
                                              title: "重试待核对的作业？",
                                              description:
                                                "请确认已核对回执，且任务未执行或目标支持同一请求去重。",
                                              confirmText: "继续重试",
                                            });
                                            if (!confirmed) return;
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
                                        {job.status === "failed" ? <RotateCcw size={14} /> : <ListRestart size={14} />}
                                        重试
                                      </Button>
                                    )}
                                  </div>
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                        {!jobs.isPending && visibleJobs.length === 0 && (
                          <div className="resources-empty">
                            <SquareTerminal size={25} />
                            <strong>{jobItems.length ? "没有匹配的任务" : "执行队列为空"}</strong>
                            <p>{jobItems.length ? "调整关键词或状态后再试。" : "新增任务后，可在这里跟踪状态与日志。"}</p>
                          </div>
                        )}
                      </div>
                    </>
                  )}
                  <Feedback error={save.error} />
                </>
              )}
            </section>
          </div>
        </>
      )}
      {mode === "integrations" && me.permissions.includes("admin") && (
        <div className="resources-secondary-view">
          <IntegrationsPanel me={me} />
        </div>
      )}
      {mode === "monitoring" && me.permissions.includes("admin") && (
        <div className="resources-secondary-view">
          <MonitoringPanel />
        </div>
      )}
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
                    ...(field(data, "cost_price") !== ""
                      ? {
                          cost_price: Number(field(data, "cost_price")),
                          cost_currency: field(data, "cost_currency") || "CNY",
                          cost_unit: field(data, "cost_unit") || "小时",
                        }
                      : {}),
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
                  <option key={kind.value} value={kind.value}>
                    {kind.label}
                  </option>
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
            <label>
              资源成本（可选，留空待设置）
              <input type="number" min={0} step="0.000001" name="cost_price" placeholder="例如每小时的金额" />
            </label>
            <label>
              成本币种
              <input name="cost_currency" defaultValue="CNY" maxLength={3} />
            </label>
            <label>
              成本单位
              <input name="cost_unit" defaultValue="小时" />
            </label>
          </div>
        </Modal>
      )}
      {costOpen && pool && (
        <Modal
          title={`设置资源成本 · ${pool.name}`}
          close={() => setCostOpen(false)}
          busy={save.isPending}
          error={save.error}
          onSave={(data) => {
            const priceText = field(data, "cost_price");
            if (priceText === "") return;
            save.mutate(
              () =>
                api.PATCH("/api/v1/resource-pools/{id}", {
                  params: { path: { id: pool.id } },
                  body: {
                    cost_price: Number(priceText),
                    cost_currency: field(data, "cost_currency") || "CNY",
                    cost_unit: field(data, "cost_unit") || "小时",
                  },
                }),
              { onSuccess: () => setCostOpen(false) },
            );
          }}
        >
          <p className="muted text-sm">
            资源成本按每个资源池独立保存为带生效时间的版本；执行任务按发生时生效的价格快照计算，排队时间不收费。费用不会自动修改生产规格。
          </p>
          <div className="form-grid two">
            <label>
              每单位成本
              <input required type="number" min={0} step="0.000001" name="cost_price" defaultValue={pool.cost_price ?? ""} />
            </label>
            <label>
              币种
              <input name="cost_currency" defaultValue={pool.cost_currency ?? "CNY"} maxLength={3} />
            </label>
            <label>
              单位
              <input name="cost_unit" defaultValue={pool.cost_unit ?? "小时"} />
            </label>
          </div>
        </Modal>
      )}
      {runnerOpen && (
        <Modal
          title="新增执行节点"
          close={() => setRunnerOpen(false)}
          busy={save.isPending}
          error={save.error ?? (runnerError ? new Error(runnerError) : null)}
          onSave={(data) => {
            let labels: unknown;
            try {
              labels = JSON.parse(field(data, "labels") || "{}");
              if (!labels || typeof labels !== "object" || Array.isArray(labels)) {
                setRunnerError("节点标签必须是 JSON 对象");
                return;
              }
              setRunnerError("");
            } catch {
              setRunnerError("节点标签必须是合法 JSON 对象");
              return;
            }
            save.mutate(
              () =>
                api.POST("/api/v1/resource-pools/{id}/runners", {
                  params: { path: { id: selected } },
                  body: {
                    name: field(data, "name"),
                    labels,
                    capacity_cpu: Number(field(data, "capacity_cpu") || 0),
                    capacity_memory_mb: Number(field(data, "capacity_memory_mb") || 0),
                  },
                }),
              { onSuccess: () => setRunnerOpen(false) },
            );
          }}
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
                <option key={project.id} value={project.id}>
                  {project.name}
                </option>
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
            <div>
              <span>状态</span>
              <strong>{statusText(logJob.status)}</strong>
            </div>
            <div>
              <span>节点</span>
              <strong>{logJob.runner_name ?? "—"}</strong>
            </div>
            <div>
              <span>尝试</span>
              <strong>
                {logJob.attempts} / {logJob.max_attempts}
              </strong>
            </div>
            <div>
              <span>回执</span>
              <strong>{logJob.receipt_key ?? "—"}</strong>
            </div>
          </div>
          <div>
            <p className="muted text-sm">参数</p>
            <pre className="text-xs whitespace-pre-wrap">{JSON.stringify(logJob.payload, null, 2)}</pre>
          </div>
          {logJob.result !== null && logJob.result !== undefined && (
            <div>
              <p className="muted text-sm">结果</p>
              <pre className="text-xs whitespace-pre-wrap">{JSON.stringify(logJob.result, null, 2)}</pre>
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
    </div>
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
  const save = useSave(undefined, ["resource-pools"], ["runners"], ["jobs"], ["job-logs"], ["integrations"], ["integration-events"]);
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
                <option key={project.id} value={project.id}>
                  {project.name}
                </option>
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
                <pre className="text-xs whitespace-pre-wrap">{JSON.stringify(event.payload, null, 2)}</pre>
              </article>
            ))}
          </div>
        </Modal>
      )}
    </>
  );
}
