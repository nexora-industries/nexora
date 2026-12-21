import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowRight,
  BadgeCheck,
  ChartGantt,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  CircleCheckBig,
  CircleDashed,
  ClipboardCheck,
  Clock3,
  History,
  Info,
  LockKeyhole,
  RefreshCw,
  ShieldCheck,
  Stamp,
  Workflow,
} from "lucide-react";
import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import { formatTime } from "../lib/fields";
import checklistArt from "./deliveries/checklist.svg";

type DeliveryOverview = Models["DeliveryOverview"];
type DeliveryBatch = Models["Delivery"];
type Deliverable = Models["Deliverable"];
type StageTone = "signed" | "ready" | "pending" | "partial";

const toneLabels: Record<StageTone, string> = {
  signed: "已签收",
  ready: "可登记签收",
  pending: "待完成",
  partial: "部分可见",
};

function shortCode(value: string) {
  return value.slice(0, 8);
}

function percentOf(done: number, total: number) {
  return total > 0 ? Math.round((done / total) * 100) : 0;
}

function formatRefresh(value: number) {
  if (!value) return "—";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "—";
  return date.toLocaleString("zh-CN", {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
}

function DeliveryToolbar({
  projectId,
  data,
  updatedAt,
  refreshing,
  onRefresh,
}: {
  projectId: string;
  data?: DeliveryOverview;
  updatedAt: number;
  refreshing: boolean;
  onRefresh: () => void;
}) {
  const planRevision = data?.deliveries[0]?.plan_revision;
  return (
    <div className="delivery-toolbar">
      <div className="delivery-toolbar-info">
        {planRevision != null && (
          <span className="delivery-revision">
            <ClipboardCheck size={13} aria-hidden="true" />
            计划修订 {planRevision}
          </span>
        )}
        {data && updatedAt > 0 && (
          <span className="delivery-updated">
            <Clock3 size={13} aria-hidden="true" />
            <time dateTime={new Date(updatedAt).toISOString()}>
              {formatRefresh(updatedAt)} 更新
            </time>
          </span>
        )}
      </div>
      <div className="delivery-toolbar-actions">
        <Button asChild variant="outline">
          <Link to={`/projects/${projectId}/plan`}>
            <ChartGantt size={15} aria-hidden="true" />
            项目计划
          </Link>
        </Button>
        <Button type="button" variant="outline" onClick={onRefresh} disabled={refreshing}>
          <RefreshCw
            size={15}
            className={refreshing ? "is-spinning" : undefined}
            aria-hidden="true"
          />
          刷新
        </Button>
      </div>
    </div>
  );
}

function ProgressBand({
  completed,
  total,
  unbound,
  signed,
  stages,
}: {
  completed: number;
  total: number;
  unbound: number;
  signed: number;
  stages: number;
}) {
  const percent = percentOf(completed, total);
  const radius = 30;
  const circumference = 2 * Math.PI * radius;
  return (
    <section className="delivery-band" aria-label="整体交付进度">
      <div className="delivery-band-figure">
        <div
          className="delivery-band-ring"
          role="img"
          aria-label={`全部必需交付完成度 ${percent}%`}
        >
          <svg viewBox="0 0 76 76" aria-hidden="true">
            <circle className="delivery-band-ring-track" cx="38" cy="38" r={radius} />
            <circle
              className="delivery-band-ring-value"
              cx="38"
              cy="38"
              r={radius}
              strokeDasharray={circumference}
              strokeDashoffset={circumference * (1 - percent / 100)}
              transform="rotate(-90 38 38)"
            />
          </svg>
          <strong>{percent}%</strong>
        </div>
        <div className="delivery-band-figure-copy">
          <span className="delivery-band-label">整体交付进度</span>
          <span className="delivery-band-note">
            共 {stages} 个阶段 · {total} 项必需项
          </span>
        </div>
      </div>
      <div className="delivery-band-main">
        <div
          className="delivery-band-track"
          role="progressbar"
          aria-label="全部必需交付完成度"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent}
          aria-valuetext={`已完成 ${completed} / ${total} 项必需交付`}
        >
          <span style={{ width: `${percent}%` }} />
        </div>
        <div className="delivery-band-legend">
          <span data-tone="done">
            <i aria-hidden="true" />
            已完成 {completed}
          </span>
          <span data-tone="todo">
            <i aria-hidden="true" />
            待完成 {Math.max(total - completed, 0)}
          </span>
          {unbound > 0 && (
            <span data-tone="warn">
              <CircleAlert size={12} aria-hidden="true" />其中 {unbound} 项待绑定有效流程
            </span>
          )}
        </div>
      </div>
      <div className="delivery-band-side">
        <span className="delivery-band-label">阶段签收</span>
        <p>
          <strong>{signed}</strong>
          <small> / {stages}</small>
        </p>
        <span className="delivery-band-note">个阶段已签收</span>
      </div>
    </section>
  );
}

function SignOff({ projectId, batch }: { projectId: string; batch: DeliveryBatch }) {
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
    <div className="delivery-signoff">
      <div className="delivery-signoff-head">
        <span className="delivery-signoff-icon" aria-hidden="true">
          <Stamp size={18} />
        </span>
        <div className="delivery-signoff-copy">
          <strong>登记签收</strong>
          <p>必需项已全部完成。签收会保存本版清单与凭证，项目审批仍按原流程办理。</p>
        </div>
      </div>
      <form
        className="delivery-signoff-form"
        onSubmit={(event) => {
          event.preventDefault();
          const value = String(new FormData(event.currentTarget).get("voucher") ?? "").trim();
          if (value) save.mutate(value);
        }}
      >
        <input
          name="voucher"
          aria-label="签收凭证"
          required
          maxLength={500}
          placeholder="已有签收凭证的编号或存放位置"
        />
        <Button type="submit" disabled={save.isPending}>
          {save.isPending ? "登记中…" : "登记签收"}
        </Button>
      </form>
      <Feedback error={save.error} />
    </div>
  );
}

function StageNote({
  batch,
  completed,
  unbound,
}: {
  batch: DeliveryBatch;
  completed: number;
  unbound: number;
}) {
  let content: ReactNode;
  if (batch.partial) {
    content = (
      <>
        <ShieldCheck size={16} aria-hidden="true" />
        <p>当前仅显示你有权查看的必需项，清单不完整，暂不能登记签收。</p>
      </>
    );
  } else if (batch.ready) {
    content = (
      <>
        <LockKeyhole size={16} aria-hidden="true" />
        <p>仅项目所有者可在项目未归档时登记签收。</p>
      </>
    );
  } else {
    content = (
      <>
        <Info size={16} aria-hidden="true" />
        <p>
          还有 {Math.max(batch.items.length - completed, 0)} 项必需交付未完成
          {unbound > 0 ? `，其中 ${unbound} 项待绑定有效流程` : ""}
          。全部完成且流程有效后可登记签收。
        </p>
      </>
    );
  }
  return (
    <div className="delivery-lock" data-tone={batch.partial ? "warning" : "info"}>
      {content}
    </div>
  );
}

function StageCard({
  projectId,
  batch,
  signed,
  canAccept,
  viewNames,
}: {
  projectId: string;
  batch: DeliveryBatch;
  signed?: Models["Acceptance"];
  canAccept: boolean;
  viewNames: Map<string, string>;
}) {
  const total = batch.items.length;
  const completed = batch.items.filter((item) => item.completed).length;
  const unbound = batch.items.filter((item) => !item.instance_id).length;
  const percent = percentOf(completed, total);
  const tone: StageTone = signed
    ? "signed"
    : batch.ready
      ? "ready"
      : batch.partial
        ? "partial"
        : "pending";
  const titleId = `delivery-stage-title-${batch.stage_id}`;

  return (
    <article
      className="delivery-stage"
      id={`delivery-stage-${batch.stage_id}`}
      data-state={tone}
      aria-labelledby={titleId}
    >
      <div className="delivery-stage-head">
        <span className="delivery-stage-icon" aria-hidden="true">
          <ClipboardCheck size={19} />
        </span>
        <div className="delivery-stage-heading">
          <div className="delivery-stage-title">
            <h3 id={titleId}>{batch.title}</h3>
            <span className="delivery-state" data-state={tone}>
              {toneLabels[tone]}
            </span>
          </div>
          <p className="delivery-stage-meta">
            <span>计划修订 {batch.plan_revision}</span>
            <span title={`完整清单版本：${batch.version_key}`}>
              清单版本 <code>{shortCode(batch.version_key)}</code>
            </span>
            {batch.partial && (
              <span className="delivery-meta-partial">
                <ShieldCheck size={12} aria-hidden="true" /> 仅显示可见项
              </span>
            )}
          </p>
        </div>
        <div className="delivery-stage-percent">
          <strong>{percent}%</strong>
          <span>
            已完成 {completed} / {total}
          </span>
        </div>
      </div>

      <div className="delivery-stage-meter">
        <div
          className="delivery-progress-track"
          role="progressbar"
          aria-label={`${batch.title} 必需交付完成度`}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent}
          aria-valuetext={`已完成 ${completed} / ${total} 项必需交付`}
        >
          <span style={{ width: `${percent}%` }} />
        </div>
        <div className="delivery-stage-meter-copy">
          <span>必需交付项进度</span>
          {unbound > 0 && (
            <span className="delivery-meter-warn">
              <CircleAlert size={13} aria-hidden="true" />
              {unbound} 项待绑定有效流程
            </span>
          )}
        </div>
      </div>

      <div className="delivery-table">
        <div className="delivery-check-head" aria-hidden="true">
          <span />
          <span>交付项</span>
          <span>视图</span>
          <span>确认版本</span>
          <span>修订</span>
          <span>对应流程</span>
          <span />
        </div>
        <ul className="delivery-checklist">
          {batch.items.map((item: Deliverable) => {
            const viewName = viewNames.get(item.object_key);
            return (
              <li key={item.scope_id}>
                <Link
                  className="delivery-check"
                  data-done={item.completed}
                  aria-label={`${item.title}，${item.completed ? "已完成" : "待完成"}；所属视图 ${viewName ?? item.object_key}，确认版本 ${item.confirmed_version || "—"}，修订 ${item.record_revision}，${item.instance_id ? `流程 ${shortCode(item.instance_id)}` : "待绑定有效流程"}。打开记录`}
                  to={`/projects/${projectId}/views/${item.object_key}?record=${item.record_id}${item.instance_id ? `&instance=${item.instance_id}` : ""}`}
                >
                  <span className="delivery-check-icon" aria-hidden="true">
                    {item.completed ? <CircleCheckBig size={18} /> : <CircleDashed size={18} />}
                  </span>
                  <span className="delivery-check-main">
                    <strong className="delivery-check-title">{item.title}</strong>
                    <span className="delivery-check-meta">
                      {viewName && <span className="delivery-meta-view">{viewName}</span>}
                      <span>确认版本 {item.confirmed_version || "—"}</span>
                      <span>修订 {item.record_revision}</span>
                      {item.instance_id ? (
                        <span className="delivery-meta-flow">
                          <Workflow size={12} aria-hidden="true" /> 流程 {shortCode(item.instance_id)}
                        </span>
                      ) : (
                        <span className="delivery-meta-warn">
                          <CircleAlert size={12} aria-hidden="true" /> 待绑定有效流程
                        </span>
                      )}
                    </span>
                  </span>
                  <span className="delivery-check-view">{viewName ?? "—"}</span>
                  <span className="delivery-check-number">{item.confirmed_version || "—"}</span>
                  <span className="delivery-check-number">{item.record_revision}</span>
                  <span
                    className="delivery-check-flow"
                    data-bound={Boolean(item.instance_id)}
                    title={item.instance_id ? "对应流程实例" : "待绑定有效流程"}
                  >
                    {item.instance_id ? (
                      <>
                        <Workflow size={12} aria-hidden="true" /> {shortCode(item.instance_id)}
                      </>
                    ) : (
                      <>
                        <CircleAlert size={12} aria-hidden="true" /> 待绑定
                      </>
                    )}
                  </span>
                  <span className="delivery-check-go" aria-hidden="true">
                    <ChevronRight size={15} />
                  </span>
                </Link>
              </li>
            );
          })}
        </ul>
      </div>

      {signed ? (
        <div className="delivery-settled" aria-live="polite">
          <span className="delivery-settled-icon" aria-hidden="true">
            <BadgeCheck size={20} />
          </span>
          <div className="delivery-settled-copy">
            <strong>本版交付已签收</strong>
            <p>签收凭证：{signed.voucher}</p>
          </div>
          <div className="delivery-settled-meta">
            <time dateTime={signed.accepted_at}>{formatTime(signed.accepted_at)}</time>
            <small>
              计划修订 {signed.plan_revision} · {signed.snapshot.length} 项快照
            </small>
          </div>
        </div>
      ) : batch.ready && canAccept ? (
        <SignOff key={batch.version_key} projectId={projectId} batch={batch} />
      ) : (
        <StageNote batch={batch} completed={completed} unbound={unbound} />
      )}
    </article>
  );
}

function SignoffDesk({
  projectId,
  deliveries,
  signedByVersion,
  canAccept,
  completed,
  total,
  unbound,
}: {
  projectId: string;
  deliveries: DeliveryBatch[];
  signedByVersion: Map<string, Models["Acceptance"]>;
  canAccept: boolean;
  completed: number;
  total: number;
  unbound: number;
}) {
  const ready = deliveries.filter(
    (batch) => batch.ready && !signedByVersion.has(batch.version_key),
  );
  const signedCount = deliveries.filter((batch) =>
    signedByVersion.has(batch.version_key),
  ).length;
  const allSigned = deliveries.length > 0 && signedCount === deliveries.length;
  const state = ready.length > 0 ? "ready" : allSigned ? "signed" : "waiting";
  const pending = Math.max(total - completed, 0);
  const partial = deliveries.some((batch) => batch.partial);

  return (
    <section
      className="delivery-card delivery-desk"
      data-state={state}
      aria-labelledby="delivery-desk-title"
    >
      <div className="delivery-desk-head">
        <h2 id="delivery-desk-title">签收状态</h2>
        <span className="delivery-desk-icon" aria-hidden="true">
          <Stamp size={18} />
        </span>
      </div>

      {state === "ready" ? (
        <>
          <p className="delivery-desk-title">{ready.length} 个阶段具备签收条件</p>
          <ul className="delivery-desk-list">
            {ready.map((batch) => (
              <li key={batch.stage_id}>
                <a href={`#delivery-stage-${batch.stage_id}`}>
                  <span>{batch.title}</span>
                  <small>{batch.items.length} 项</small>
                  <ChevronRight size={14} aria-hidden="true" />
                </a>
              </li>
            ))}
          </ul>
          <p className="delivery-desk-text">
            {canAccept
              ? "核对本版清单后，在阶段卡片底部填写签收凭证。"
              : "仅项目所有者可在项目未归档时登记签收。"}
          </p>
        </>
      ) : state === "signed" ? (
        <>
          <p className="delivery-desk-title">全部阶段已签收</p>
          <p className="delivery-desk-text">
            所有阶段的当前清单版本均已登记签收凭证。
          </p>
          <a className="delivery-desk-link" href="#delivery-history">
            查看签收记录 <ArrowRight size={14} aria-hidden="true" />
          </a>
        </>
      ) : (
        <>
          <p className="delivery-desk-title">尚未具备签收条件</p>
          <p className="delivery-desk-text">
            {partial
              ? "部分阶段仅显示可见项，需由可查看完整清单的成员核对后再登记签收。"
              : pending > 0
                ? `还有 ${pending} 项必需交付未完成${unbound > 0 ? `，其中 ${unbound} 项待绑定有效流程` : ""}。完成全部必需项并绑定有效流程后可登记签收。`
                : "当前没有可登记签收的阶段。"}
          </p>
          <Link className="delivery-desk-link" to={`/projects/${projectId}/plan`}>
            查看项目计划 <ArrowRight size={14} aria-hidden="true" />
          </Link>
        </>
      )}
    </section>
  );
}

function HistoryCard({
  history,
  stageNames,
}: {
  history: Models["Acceptance"][];
  stageNames: Map<string, string>;
}) {
  return (
    <section className="delivery-card delivery-history" id="delivery-history" aria-label="签收历史">
      <div className="delivery-card-head">
        <h2>签收历史</h2>
        {history.length > 0 && <span className="delivery-count">{history.length} 次</span>}
      </div>
      {history.length === 0 ? (
        <div className="delivery-history-empty">
          <History size={22} aria-hidden="true" />
          <p>尚无签收记录</p>
          <small>完成阶段必需项并登记签收后，凭证与清单快照会保存在这里。</small>
        </div>
      ) : (
        <div className="delivery-log-list">
          {history.map((row) => (
            <details
              className="delivery-log"
              key={`${row.stage_id}-${row.version_key}-${row.accepted_at}`}
            >
              <summary>
                <span className="delivery-log-mark" aria-hidden="true">
                  <BadgeCheck size={15} />
                </span>
                <span className="delivery-log-main">
                  <strong>
                    {stageNames.get(row.stage_id) ?? `阶段 ${shortCode(row.stage_id)}`}
                  </strong>
                  <small>
                    {formatTime(row.accepted_at)} · 计划修订 {row.plan_revision}
                  </small>
                </span>
                <ChevronDown className="delivery-log-chevron" size={15} aria-hidden="true" />
              </summary>
              <div className="delivery-log-body">
                <div className="delivery-log-voucher">
                  <span>签收凭证</span>
                  <p>{row.voucher}</p>
                </div>
                <div className="delivery-log-facts">
                  <span>
                    清单版本 <code title={row.version_key}>{shortCode(row.version_key)}</code>
                  </span>
                  <span>{row.snapshot.length} 项快照</span>
                </div>
                <ul className="delivery-log-items">
                  {row.snapshot.map((item) => (
                    <li key={item.scope_id}>
                      <span>{item.title}</span>
                      <small>
                        修订 {item.record_revision}
                        {item.instance_id ? ` · 流程 ${shortCode(item.instance_id)}` : ""}
                      </small>
                    </li>
                  ))}
                </ul>
              </div>
            </details>
          ))}
        </div>
      )}
    </section>
  );
}

function DeliveryGuide() {
  const rules = [
    {
      title: "按阶段汇总必需项",
      text: "只统计计划阶段中标记为必需的记录范围与确认版本，并核对对应流程。",
    },
    {
      title: "全部完成且流程有效",
      text: "必需项全部完成、有效流程已完成且清单完整时，阶段才可登记签收。",
    },
    {
      title: "签收绑定清单版本",
      text: "阶段范围、确认版本或流程变化后会生成新版本，需要重新核对。签收不替代项目审批。",
    },
  ];
  return (
    <section className="delivery-guide" aria-labelledby="delivery-guide-title">
      <div className="delivery-guide-intro">
        <h2 id="delivery-guide-title">签收说明</h2>
      </div>
      <ol className="delivery-guide-list">
        {rules.map((rule, index) => (
          <li key={rule.title}>
            <span className="delivery-guide-num" aria-hidden="true">
              {String(index + 1).padStart(2, "0")}
            </span>
            <strong>{rule.title}</strong>
            <p>{rule.text}</p>
          </li>
        ))}
      </ol>
    </section>
  );
}

function EmptyDeliveries({ projectId }: { projectId: string }) {
  return (
    <section className="delivery-card delivery-empty" aria-label="交付清单为空">
      <div className="delivery-empty-copy">
        <h2>暂无可见的交付项</h2>
        <p>在项目计划中为阶段添加必需记录并绑定有效流程后，交付清单会按阶段汇总到这里。</p>
        <Button asChild>
          <Link to={`/projects/${projectId}/plan`}>
            前往项目计划
            <ArrowRight size={15} aria-hidden="true" />
          </Link>
        </Button>
      </div>
      <img src={checklistArt} alt="" aria-hidden="true" />
    </section>
  );
}

export function DeliveriesPage({ projectId }: { projectId: string }) {
  const overview = useQuery({
    queryKey: ["deliveries", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/deliveries", { params: { path: { id: projectId } } }))
        .data,
  });
  const views = useQuery({
    queryKey: ["views", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/views", { params: { path: { id: projectId } } })).data,
  });
  const data = overview.data;
  const viewNames = new Map((views.data ?? []).map((view) => [view.key, view.name]));
  const deliveries = data?.deliveries ?? [];
  const items = deliveries.flatMap((batch) => batch.items);
  const completed = items.filter((item) => item.completed).length;
  const unbound = items.filter((item) => !item.instance_id).length;
  const history = data?.history ?? [];
  const signedByVersion = new Map(history.map((row) => [row.version_key, row]));
  const signedStages = deliveries.filter((batch) =>
    signedByVersion.has(batch.version_key),
  ).length;
  const stageNames = new Map(deliveries.map((batch) => [batch.stage_id, batch.title]));

  return (
    <div className="delivery-page">
      <DeliveryToolbar
        projectId={projectId}
        data={data}
        updatedAt={overview.dataUpdatedAt}
        refreshing={overview.isFetching}
        onRefresh={() => void overview.refetch()}
      />
      <Feedback error={overview.error} loading={overview.isPending} />
      {data && deliveries.length === 0 && <EmptyDeliveries projectId={projectId} />}
      {data && deliveries.length > 0 && (
        <>
          <ProgressBand
            completed={completed}
            total={items.length}
            unbound={unbound}
            signed={signedStages}
            stages={deliveries.length}
          />
          <div className="delivery-workspace">
            <div className="delivery-primary">
              <div className="delivery-list-head">
                <div className="delivery-list-heading">
                  <span className="delivery-list-index" aria-hidden="true">
                    01
                  </span>
                  <h2>交付阶段</h2>
                  <span className="delivery-list-count">{deliveries.length}</span>
                </div>
              </div>
              {deliveries.map((batch) => (
                <StageCard
                  key={batch.stage_id}
                  projectId={projectId}
                  batch={batch}
                  signed={signedByVersion.get(batch.version_key)}
                  canAccept={data.can_accept}
                  viewNames={viewNames}
                />
              ))}
            </div>
            <div className="delivery-side">
              <SignoffDesk
                projectId={projectId}
                deliveries={deliveries}
                signedByVersion={signedByVersion}
                canAccept={data.can_accept}
                completed={completed}
                total={items.length}
                unbound={unbound}
              />
              {(history.length > 0 || data.can_accept) && (
                <HistoryCard history={history} stageNames={stageNames} />
              )}
            </div>
          </div>
          <DeliveryGuide />
        </>
      )}
    </div>
  );
}
