import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CalendarClock,
  CalendarRange,
  ExternalLink,
  Info,
  Lock,
  RefreshCw,
  TriangleAlert,
} from "lucide-react";
import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "../components/ui/dialog";
import { type ApiFailure, api, type Models } from "../lib/api";
import { formatTime } from "../lib/fields";
import "./record-plan.css";

type PlanOverview = Models["PlanOverview"];
type PlanItemView = Models["PlanItemView"];
type PlanFlowInfo = Models["PlanFlowInfo"];
type PlanMemberOption = Models["PlanMemberOption"];
type PlanRisk = Models["PlanRisk"];
type FlowOption = Models["FlowOption"];
type PreviewResult = Models["PreviewResult"];
type PreviewItem = Models["PreviewItem"];
type PreviewOverride = Models["PreviewOverride"];

const STATE_LABELS: Record<string, string> = {
  planned: "已排期",
  in_progress: "进行中",
  done: "已完成",
  condition_met: "条件达成",
  overdue: "已逾期",
  at_risk: "有风险",
  tentative: "待定",
  unscheduled: "待排期",
};

const RISK_LABELS: Record<string, string> = {
  overdue: "已逾期",
  beyond_stage: "超出阶段",
  stale_run: "运行输入已过期",
  tentative: "待定",
  run_ambiguity: "运行关联不明确",
  at_risk: "有风险",
  unscheduled: "待排期",
  dependency_pending: "前置未完成",
  missing_date: "缺少日期",
  missing_owner: "缺少负责人",
  dependency_cycle: "依赖循环",
  dependency_conflict: "依赖冲突",
  dependency_missing: "缺少前置项",
  needs_relink: "需要重新关联",
  missing_record: "缺少记录",
};

const SOURCE_LABELS: Record<string, string> = {
  auto: "自动排期",
  override: "手动调整",
  locked: "已锁定",
  actual: "已开始",
  tentative: "待定",
  pending: "待排期",
  cycle: "循环依赖",
};

const RUN_STATUS_LABELS: Record<string, string> = {
  pending: "待开始",
  running: "进行中",
  blocked: "受阻",
  completed: "已完成",
  cancelled: "已取消",
  failed: "失败",
};

function todayInBeijing() {
  return new Intl.DateTimeFormat("en-CA", { timeZone: "Asia/Shanghai" }).format(new Date());
}

function beijingDate(value: string | null | undefined) {
  if (!value) return "—";
  const parsed = new Date(value);
  if (Number.isNaN(parsed.getTime())) return value.slice(0, 10) || "—";
  return new Intl.DateTimeFormat("en-CA", { timeZone: "Asia/Shanghai" }).format(parsed);
}

function stateClass(state: string) {
  switch (state) {
    case "done":
    case "condition_met":
      return "plan-state-done";
    case "in_progress":
      return "plan-state-progress";
    case "overdue":
    case "at_risk":
      return "plan-state-danger";
    case "tentative":
      return "plan-state-warn";
    case "unscheduled":
      return "plan-state-muted";
    default:
      return "plan-state-planned";
  }
}

function stateLabel(state: string) {
  return STATE_LABELS[state] ?? state;
}

function runStateClass(status: string) {
  switch (status) {
    case "completed":
      return "plan-state-done";
    case "running":
      return "plan-state-progress";
    case "blocked":
      return "plan-state-warn";
    case "failed":
      return "plan-state-danger";
    case "cancelled":
      return "plan-state-muted";
    default:
      return "plan-state-planned";
  }
}

function actualRange(item: PlanItemView) {
  if (!item.actual_start && !item.actual_end) return "—";
  const start = item.actual_start ? beijingDate(item.actual_start) : "—";
  const end = item.actual_end ? beijingDate(item.actual_end) : "进行中";
  return `${start} ~ ${end}`;
}

function riskMessages(risks: PlanRisk[] | undefined) {
  if (!risks?.length) return [];
  return [...new Set(risks.map((risk) => risk.message).filter(Boolean))];
}

function asFailure(value: unknown, fallback: string): ApiFailure {
  if (value instanceof Error) return value as ApiFailure;
  return new Error(typeof value === "string" && value ? value : fallback) as ApiFailure;
}

function conflictMessages(error: unknown) {
  if (!error || typeof error !== "object") return [];
  const detail = (error as ApiFailure).detail;
  const raw = detail && Array.isArray(detail.conflicts) ? detail.conflicts : [];
  return raw
    .map((item) => (item && typeof item === "object" ? (item as { message?: string }).message : ""))
    .filter((message): message is string => Boolean(message));
}

function RiskMessages({ risks }: { risks: PlanRisk[] | undefined }) {
  const entries = new Map<string, string>();
  for (const risk of risks ?? []) {
    if (risk.message && !entries.has(risk.message)) entries.set(risk.message, risk.severity);
  }
  if (entries.size === 0) return null;
  return (
    <ul className="record-plan-risks">
      {[...entries.entries()].map(([message, severity]) => (
        <li key={message} className={severity === "warning" ? "record-plan-risk-warn" : undefined}>
          <TriangleAlert size={12} aria-hidden />
          <span>{message}</span>
        </li>
      ))}
    </ul>
  );
}

function RunSummary({ item }: { item: PlanItemView }) {
  const active = item.active_run ?? null;
  const history = item.links ?? [];
  if (!active && history.length === 0) return null;
  return (
    <div className="record-plan-runs">
      <div className="row gap-2 wrap">
        <span className="record-plan-label">运行关联</span>
        {active ? (
          <>
            <span className={`tag ${runStateClass(active.instance_status)}`}>
              {RUN_STATUS_LABELS[active.instance_status] ?? active.instance_status}
            </span>
            <span className="muted text-xs">
              范围 {active.instance_range_key === "full" ? "全程" : active.instance_range_key}
            </span>
            <span className="muted text-xs">
              输入版本 {active.input_revision != null ? `v${active.input_revision}` : "—"}
            </span>
            {active.stale && <span className="tag plan-state-danger">输入已过期</span>}
            {!active.stale && active.instance_status === "completed" && !active.exit_reached && (
              <span className="tag plan-state-warn">未达配置出口</span>
            )}
          </>
        ) : (
          <span className="muted text-xs">暂无有效运行</span>
        )}
        {history.length > 1 && <span className="muted text-xs">共 {history.length} 次运行关联</span>}
      </div>
      {active?.stale && (
        <p className="record-plan-warn">
          记录版本或范围在关联后已变化，当前运行可能不代表该记录的最新计划，请核对后再以此进度判断。
        </p>
      )}
      {history.length > 1 && (
        <details className="record-plan-run-history">
          <summary>查看全部运行关联</summary>
          <ul className="record-plan-run-list">
            {history.map((link) => (
              <li key={link.id}>
                <span className={`tag ${runStateClass(link.instance_status)}`}>
                  {RUN_STATUS_LABELS[link.instance_status] ?? link.instance_status}
                </span>
                <span>输入版本 {link.input_revision != null ? `v${link.input_revision}` : "—"}</span>
                <span className="muted text-xs">
                  {link.active ? "当前有效" : "已失效"}
                  {link.stale ? " · 输入已过期" : ""} · {formatTime(link.linked_at)}
                </span>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}

function RecordPlanNodes({ nodes, members }: { nodes: PlanItemView[]; members: PlanMemberOption[] }) {
  if (nodes.length === 0) {
    return (
      <p className="muted text-sm">尚未排期节点；可通过「调整排期」选择范围与起始日后生成节点计划。</p>
    );
  }
  return (
    <div className="record-table record-plan-nodes">
      <table>
        <thead>
          <tr>
            <th>节点</th>
            <th>计划开始</th>
            <th>计划结束</th>
            <th>负责人</th>
            <th>实际起止</th>
            <th>状态</th>
            <th>标记</th>
            <th>风险</th>
          </tr>
        </thead>
        <tbody>
          {nodes.map((node) => {
            const ownerName =
              node.owner_name ??
              (node.owner_membership_id
                ? members.find((member) => member.id === node.owner_membership_id)?.name
                : undefined);
            const risks = riskMessages(node.risks);
            return (
              <tr key={node.id}>
                <td>
                  <span className="record-plan-node-name">{node.node_name ?? node.title}</span>
                  <span className="record-plan-sub">
                    {node.plan_days != null ? `工期 ${node.plan_days} 个工作日` : "未设默认工期"}
                  </span>
                </td>
                <td className="record-plan-nowrap">{node.planned_start ?? "—"}</td>
                <td className="record-plan-nowrap">{node.planned_end ?? "—"}</td>
                <td>{ownerName ?? "未指定"}</td>
                <td className="record-plan-nowrap">{actualRange(node)}</td>
                <td>
                  <span className={`tag ${stateClass(node.state)}`}>{stateLabel(node.state)}</span>
                </td>
                <td>
                  {node.locked ||
                  node.tentative ||
                  node.has_blocker ||
                  (node.owner_membership_id && !node.owner_valid) ? (
                    <div className="record-plan-tags">
                      {node.locked && (
                        <span className="tag">
                          <Lock size={11} aria-hidden />
                          已锁定
                        </span>
                      )}
                      {node.tentative && <span className="tag plan-state-warn">待定</span>}
                      {node.has_blocker && <span className="tag plan-state-danger">阻塞</span>}
                      {node.owner_membership_id && !node.owner_valid && (
                        <span className="tag plan-state-warn">负责人失效</span>
                      )}
                    </div>
                  ) : (
                    <span className="muted">—</span>
                  )}
                </td>
                <td>
                  {risks.length > 0 ? (
                    <RiskMessages risks={node.risks} />
                  ) : node.risk ? (
                    <span className="tag plan-state-warn">{RISK_LABELS[node.risk] ?? node.risk}</span>
                  ) : (
                    <span className="muted">—</span>
                  )}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function RecordPlanBlock({
  item,
  nodes,
  members,
  projectId,
  editable,
  canSchedule,
  onEdit,
}: {
  item: PlanItemView;
  nodes: PlanItemView[];
  members: PlanMemberOption[];
  projectId: string;
  editable: boolean;
  canSchedule: boolean;
  onEdit: (item: PlanItemView) => void;
}) {
  const ownerName =
    item.owner_name ??
    (item.owner_membership_id
      ? members.find((member) => member.id === item.owner_membership_id)?.name
      : undefined);
  const progressText =
    item.progress?.text || (item.done ? "已完成" : item.state === "planned" ? "已排期" : "—");
  return (
    <div className="record-plan-block">
      <div className="record-plan-head">
        <div className="record-plan-title">
          <strong>{item.range_name ?? item.range_key ?? "全程"}</strong>
          <span className={`tag ${stateClass(item.state)}`}>{stateLabel(item.state)}</span>
          {item.flow_name && <span className="muted text-xs">{item.flow_name}</span>}
          {!editable && <span className="tag">只读</span>}
        </div>
        <div className="record-plan-actions">
          <Link className="record-plan-link" to={`/projects/${projectId}/plan`}>
            在项目计划中查看
            <ExternalLink size={12} aria-hidden />
          </Link>
          {editable && canSchedule && (
            <Button variant="outline" onClick={() => onEdit(item)}>
              <CalendarClock size={14} aria-hidden />
              调整排期
            </Button>
          )}
        </div>
      </div>
      <dl className="record-plan-meta">
        <div>
          <dt>计划开始</dt>
          <dd>{item.planned_start ?? "—"}</dd>
        </div>
        <div>
          <dt>计划结束</dt>
          <dd>{item.planned_end ?? "—"}</dd>
        </div>
        <div>
          <dt>预计完成</dt>
          <dd>{item.forecast_end ?? "—"}</dd>
        </div>
        <div>
          <dt>负责人</dt>
          <dd>
            {ownerName ?? "未指定"}
            {item.owner_membership_id && !item.owner_valid ? "（已失效）" : ""}
          </dd>
        </div>
        <div>
          <dt>进度</dt>
          <dd>{progressText}</dd>
        </div>
      </dl>
      <RiskMessages risks={item.risks} />
      <RunSummary item={item} />
      <div className="record-plan-nodes-wrap">
        <div className="row gap-2 wrap record-plan-subhead">
          <span className="record-plan-label">节点排期</span>
          <span className="muted text-xs">共 {nodes.length} 个节点</span>
        </div>
        <RecordPlanNodes nodes={nodes} members={members} />
      </div>
    </div>
  );
}

type RowDraft = {
  planned_start: string;
  planned_end: string;
  owner_membership_id: string;
  plan_days: string;
  locked: boolean;
};

function draftFromItem(item: PreviewItem): RowDraft {
  return {
    planned_start: item.planned_start ?? "",
    planned_end: item.planned_end ?? "",
    owner_membership_id: item.owner_membership_id ?? "",
    plan_days: item.plan_days == null ? "" : String(item.plan_days),
    locked: item.locked,
  };
}

function draftsFromPreview(result: PreviewResult): Record<string, RowDraft> {
  const next: Record<string, RowDraft> = {};
  for (const item of result.items) next[item.node_key] = draftFromItem(item);
  return next;
}

type Selection = { flowKey: string; rangeKey: string };

function defaultSelection(
  planFlows: PlanFlowInfo[],
  flows: FlowOption[] | undefined,
  viewKey: string,
  existing: PlanItemView | null,
): Selection {
  if (existing?.flow_key) {
    const flow = planFlows.find((item) => item.key === existing.flow_key);
    if (flow) {
      const range =
        flow.ranges.find((item) => item.key === existing.range_key) ??
        flow.ranges.find((item) => item.is_full) ??
        flow.ranges[0];
      if (range) return { flowKey: flow.key, rangeKey: range.key };
    }
  }
  for (const option of flows ?? []) {
    if (!option.input_view || option.input_view !== viewKey) continue;
    const flow = planFlows.find((item) => item.key === option.main_flow_key);
    const range = flow?.ranges.find((item) => item.key === option.range_key);
    if (flow && range) return { flowKey: flow.key, rangeKey: range.key };
  }
  const flow = planFlows[0];
  if (!flow) return { flowKey: "", rangeKey: "" };
  const full = flow.ranges.find((item) => item.is_full) ?? flow.ranges[0];
  return { flowKey: flow.key, rangeKey: full?.key ?? "full" };
}

function ScheduleDialog({
  projectId,
  recordId,
  recordTitle,
  recordRevision,
  viewKey,
  overview,
  recordItem,
  flows,
  onClose,
  onSaved,
}: {
  projectId: string;
  recordId: string;
  recordTitle: string;
  recordRevision: number | null;
  viewKey: string;
  overview: PlanOverview;
  recordItem: PlanItemView | null;
  flows: FlowOption[];
  onClose: () => void;
  onSaved: () => void;
}) {
  const client = useQueryClient();
  const planFlows = overview.template.flows;
  const activeMembers = overview.members.filter((member) => member.active);
  const initial = defaultSelection(planFlows, flows, viewKey, recordItem);
  const [flowKey, setFlowKey] = useState(initial.flowKey);
  const [rangeKey, setRangeKey] = useState(initial.rangeKey);
  const [startDate, setStartDate] = useState(
    () => recordItem?.planned_start ?? overview.today ?? todayInBeijing(),
  );
  const [preview, setPreview] = useState<PreviewResult | null>(null);
  const [drafts, setDrafts] = useState<Record<string, RowDraft>>({});
  const [overrides, setOverrides] = useState<Record<string, PreviewOverride>>({});
  const [previewing, setPreviewing] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<Error | null>(null);
  const [conflictList, setConflictList] = useState<string[]>([]);
  const [previewStale, setPreviewStale] = useState(false);
  const [reason, setReason] = useState("");
  const [selectionTouched, setSelectionTouched] = useState(false);

  const flow = planFlows.find((item) => item.key === flowKey) ?? planFlows[0];
  const needsReason = overview.baseline_revision != null;
  const activeRunLocked = Boolean(recordItem?.active_run);
  const hasConflicts = conflictList.length > 0;

  // Project flows carry each range's input view, which the plan template options
  // do not expose; when they arrive late, apply the view-matched default once.
  useEffect(() => {
    if (selectionTouched || recordItem || preview || flows.length === 0) return;
    const next = defaultSelection(planFlows, flows, viewKey, recordItem);
    if (!next.flowKey) return;
    setFlowKey((current) => (current === next.flowKey ? current : next.flowKey));
    setRangeKey((current) => (current === next.rangeKey ? current : next.rangeKey));
  }, [flows, selectionTouched, recordItem, preview, planFlows, viewKey]);

  function resetPreview() {
    setPreview(null);
    setDrafts({});
    setOverrides({});
    setConflictList([]);
    setPreviewStale(false);
    setError(null);
  }

  function changeFlow(nextKey: string) {
    setSelectionTouched(true);
    setFlowKey(nextKey);
    const nextFlow = planFlows.find((item) => item.key === nextKey);
    const nextRange = nextFlow?.ranges.find((item) => item.is_full) ?? nextFlow?.ranges[0];
    setRangeKey(nextRange?.key ?? "");
    resetPreview();
  }

  function changeRange(nextKey: string) {
    setSelectionTouched(true);
    setRangeKey(nextKey);
    resetPreview();
  }

  function changeStartDate(next: string) {
    setStartDate(next);
    if (preview) setPreviewStale(true);
  }

  function patchDraft(item: PreviewItem, patch: Partial<RowDraft>) {
    setDrafts((previous) => ({
      ...previous,
      [item.node_key]: { ...(previous[item.node_key] ?? draftFromItem(item)), ...patch },
    }));
    setOverrides((previous) => {
      const base: PreviewOverride = previous[item.node_key] ?? {
        node_key: item.node_key,
        ...(item.item_id ? { item_id: item.item_id } : {}),
      };
      const next: PreviewOverride = { ...base };
      if ("planned_start" in patch) next.planned_start = patch.planned_start || null;
      if ("planned_end" in patch) next.planned_end = patch.planned_end || null;
      if ("owner_membership_id" in patch) {
        next.owner_membership_id = patch.owner_membership_id || null;
      }
      if ("plan_days" in patch) {
        const raw = patch.plan_days ?? "";
        const value = raw === "" ? Number.NaN : Number(raw);
        next.plan_days = Number.isFinite(value) ? value : null;
      }
      if ("locked" in patch) next.locked = Boolean(patch.locked);
      return { ...previous, [item.node_key]: next };
    });
    setPreviewStale(true);
  }

  function changeLock(item: PreviewItem, checked: boolean) {
    const draft = drafts[item.node_key] ?? draftFromItem(item);
    // A brand-new node only keeps its locked flag when dates are supplied with
    // it, so locking an unsaved row pins the dates currently shown.
    if (checked && draft.planned_start && draft.planned_end) {
      patchDraft(item, {
        locked: true,
        planned_start: draft.planned_start,
        planned_end: draft.planned_end,
      });
      return;
    }
    patchDraft(item, { locked: checked });
  }

  async function runPreview(): Promise<PreviewResult | null> {
    setPreviewing(true);
    setError(null);
    try {
      const res = await api.POST("/api/v1/projects/{id}/plan/preview", {
        params: { path: { id: projectId } },
        body: {
          flow_key: flowKey,
          range_key: rangeKey,
          start_date: startDate,
          overrides: Object.values(overrides),
          ...(recordItem ? { record_item_id: recordItem.id } : { record_id: recordId }),
        },
      });
      if (!res.data) throw new Error("预览排期失败");
      const result = res.data;
      setPreview(result);
      setDrafts(() => {
        const next = draftsFromPreview(result);
        // Keep an out-of-range duration visible so it can be corrected; the
        // preview falls back to the template default when it is invalid.
        for (const item of result.items) {
          const days = overrides[item.node_key]?.plan_days;
          if (days != null && (days < 1 || days > 365) && next[item.node_key]) {
            next[item.node_key].plan_days = String(days);
          }
        }
        return next;
      });
      setConflictList(result.conflicts.map((conflict) => conflict.message));
      setPreviewStale(false);
      return result;
    } catch (caught) {
      const failure = asFailure(caught, "预览排期失败");
      setError(failure);
      setConflictList(conflictMessages(failure));
      return null;
    } finally {
      setPreviewing(false);
    }
  }

  async function save() {
    if (saving || previewing) return;
    const trimmedReason = reason.trim();
    if (needsReason && !trimmedReason) {
      setError(new Error("调整已确认计划须填写原因"));
      return;
    }
    setSaving(true);
    setError(null);
    try {
      let current = preview;
      if (!current || previewStale) {
        current = await runPreview();
        if (!current) return;
      }
      if (current.conflicts.length > 0) {
        setError(new Error("排期存在冲突，请先调整后再保存"));
        return;
      }
      const overrideList = Object.values(overrides);
      const targetId = recordItem?.id ?? current.record_item_id ?? null;
      let changes: Models["PlanChange"][];
      if (targetId) {
        changes = [
          {
            op: "apply_schedule",
            item_id: targetId,
            schedule: {
              record_item_id: targetId,
              flow_key: current.flow_key,
              range_key: current.range_key,
              start_date: current.start_date,
              overrides: overrideList,
            },
          },
        ];
      } else {
        if (recordRevision == null) throw new Error("记录版本尚未加载，请稍后重试");
        const id = crypto.randomUUID();
        const title = (recordTitle.trim() || "未命名记录").slice(0, 120);
        changes = [
          {
            op: "upsert_item",
            item: {
              id,
              item_type: "record",
              title,
              record_id: recordId,
              record_revision: recordRevision,
              flow_key: current.flow_key,
              range_key: current.range_key,
              parent_id: null,
            },
          },
          {
            op: "apply_schedule",
            item_id: id,
            schedule: {
              record_item_id: id,
              flow_key: current.flow_key,
              range_key: current.range_key,
              start_date: current.start_date,
              overrides: overrideList,
            },
          },
        ];
      }
      const res = await api.POST("/api/v1/projects/{id}/plan/changes", {
        params: { path: { id: projectId } },
        headers: { "Idempotency-Key": crypto.randomUUID() },
        body: {
          revision: overview.revision,
          reason: trimmedReason,
          changes,
        },
      });
      if (!res.data) throw new Error("保存排期失败");
      onSaved();
    } catch (caught) {
      const failure = asFailure(caught, "保存排期失败");
      setError(failure);
      setConflictList(conflictMessages(failure));
      if (failure.code === "revision_conflict") {
        void Promise.all([
          client.invalidateQueries({ queryKey: ["record-plan", projectId, recordId] }),
          client.invalidateQueries({ queryKey: ["project-plan", projectId] }),
        ]);
      }
    } finally {
      setSaving(false);
    }
  }

  const busy = previewing || saving;
  const saveDisabled =
    busy || !flowKey || !rangeKey || !startDate || hasConflicts || (needsReason && !reason.trim());
  const namesByKey = new Map((preview?.items ?? []).map((item) => [item.node_key, item.node_name]));

  return (
    <Dialog
      open
      onOpenChange={(next) => {
        if (!next) onClose();
      }}
    >
      <DialogContent className="record-plan-dialog">
        <DialogHeader>
          <DialogTitle>{recordItem ? "调整排期" : "制定计划"}</DialogTitle>
          <DialogDescription>
            选择流程、运行范围和起始日，预览节点日期后逐项调整日期、负责人与工期；保存排期不会发起流程。
          </DialogDescription>
        </DialogHeader>

        {activeRunLocked && (
          <p className="notice">
            <Info size={14} aria-hidden />{" "}
            该记录计划已有有效运行，不能更换流程范围；仍可调整负责人，已开始或已锁定的节点保留原计划日期。
          </p>
        )}
        {overview.template_upgraded && (
          <p className="notice">
            项目模板已升级，排期仍按计划绑定的模板版本计算；如需使用新流程范围，请先在项目计划中处理模板升级。
          </p>
        )}

        <div className="record-plan-form">
          <label>
            流程
            <select
              value={flowKey}
              disabled={busy || activeRunLocked}
              onChange={(event) => changeFlow(event.target.value)}
            >
              {planFlows.map((item) => (
                <option key={item.key} value={item.key}>
                  {item.name || item.key}
                </option>
              ))}
            </select>
          </label>
          <label>
            运行范围
            <select
              value={rangeKey}
              disabled={busy || activeRunLocked}
              onChange={(event) => changeRange(event.target.value)}
            >
              {(flow?.ranges ?? []).map((item) => (
                <option key={item.key} value={item.key}>
                  {item.name || item.key}
                  {item.is_full ? "" : `（${item.node_keys?.length ?? 0} 个节点）`}
                </option>
              ))}
            </select>
          </label>
          <label>
            起始日期
            <input
              type="date"
              value={startDate}
              disabled={busy}
              onChange={(event) => changeStartDate(event.target.value)}
            />
          </label>
          <div className="record-plan-form-actions">
            <Button variant="outline" disabled={busy || !flowKey} onClick={() => void runPreview()}>
              {previewing ? (
                <RefreshCw size={14} className="spin" aria-hidden />
              ) : (
                <RefreshCw size={14} aria-hidden />
              )}
              {preview ? "重新预览" : "预览排期"}
            </Button>
          </div>
        </div>
        <p className="muted text-xs">
          节点默认工期与责任角色来自模板；调整后的日期、负责人和工期将按节点累计，并在保存时一并提交。
        </p>

        <Feedback error={error} />

        {preview && (
          <div className="record-plan-preview">
            <div className="row gap-2 wrap record-plan-preview-head">
              <strong>排期预览</strong>
              <span className="muted text-xs">
                {preview.flow_name} · {preview.range_name} · 起始 {preview.start_date}
              </span>
              {previewStale && <span className="tag plan-state-warn">参数或行已修改，请重新预览</span>}
              {Object.keys(overrides).length > 0 && (
                <span className="muted text-xs">已累计 {Object.keys(overrides).length} 项手工调整</span>
              )}
            </div>
            {conflictList.length > 0 && (
              <div className="notice error" role="alert">
                <strong>
                  <TriangleAlert size={14} aria-hidden /> 排期存在冲突，请调整后再保存
                </strong>
                <ul>
                  {conflictList.map((message) => (
                    <li key={message}>{message}</li>
                  ))}
                </ul>
              </div>
            )}
            <div className="record-table record-plan-preview-table">
              <table>
                <thead>
                  <tr>
                    <th>节点</th>
                    <th>计划开始</th>
                    <th>计划结束</th>
                    <th>负责人</th>
                    <th>工期（工作日）</th>
                    <th>锁定</th>
                    <th>说明</th>
                  </tr>
                </thead>
                <tbody>
                  {preview.items.map((item) => {
                    const draft = drafts[item.node_key] ?? draftFromItem(item);
                    const dateDisabled = item.actual || draft.locked;
                    const dateTitle = item.actual
                      ? "已开始或已绑定运行的节点保留原计划日期"
                      : draft.locked
                        ? "已锁定；取消锁定后可调整日期"
                        : undefined;
                    const predecessors = item.predecessors
                      .map((key) => namesByKey.get(key) ?? key)
                      .join("、");
                    const warnings = riskMessages(
                      item.warnings.map((message) => ({
                        item_id: item.item_id ?? "",
                        item_title: item.node_name,
                        item_type: "node",
                        kind: "warning",
                        message,
                        severity: "warning",
                      })),
                    );
                    const currentOwner = draft.owner_membership_id;
                    const activeOwner = activeMembers.some((member) => member.id === currentOwner);
                    const ownerLabel =
                      item.owner_name ??
                      overview.members.find((member) => member.id === currentOwner)?.name ??
                      "当前负责人";
                    return (
                      <tr key={item.node_key}>
                        <td>
                          <div className="record-plan-node-title">
                            <span className="record-plan-node-name">{item.node_name}</span>
                            <span className="record-plan-tags">
                              <span className="tag">{SOURCE_LABELS[item.source] ?? item.source}</span>
                              {item.is_new && <span className="tag">新增</span>}
                              {item.changed && !item.is_new && <span className="tag">已变更</span>}
                              {item.tentative && <span className="tag plan-state-warn">待定</span>}
                              {item.actual && <span className="tag plan-state-progress">已开始</span>}
                              {item.locked && (
                                <span className="tag">
                                  <Lock size={11} aria-hidden />
                                  已锁定
                                </span>
                              )}
                            </span>
                          </div>
                          {predecessors && <span className="record-plan-sub">前置：{predecessors}</span>}
                        </td>
                        <td>
                          <input
                            type="date"
                            aria-label={`${item.node_name} 计划开始`}
                            value={draft.planned_start}
                            disabled={busy || dateDisabled}
                            title={dateTitle}
                            onChange={(event) => patchDraft(item, { planned_start: event.target.value })}
                          />
                        </td>
                        <td>
                          <input
                            type="date"
                            aria-label={`${item.node_name} 计划结束`}
                            value={draft.planned_end}
                            disabled={busy || dateDisabled}
                            title={dateTitle}
                            onChange={(event) => patchDraft(item, { planned_end: event.target.value })}
                          />
                        </td>
                        <td>
                          <select
                            aria-label={`${item.node_name} 负责人`}
                            value={currentOwner}
                            disabled={busy}
                            onChange={(event) =>
                              patchDraft(item, { owner_membership_id: event.target.value })
                            }
                          >
                            {!currentOwner && <option value="">未指定（按模板角色）</option>}
                            {activeMembers.map((member) => (
                              <option key={member.id} value={member.id}>
                                {member.name} · {member.username}
                              </option>
                            ))}
                            {currentOwner && !activeOwner && (
                              <option value={currentOwner}>{ownerLabel}（不可用）</option>
                            )}
                          </select>
                        </td>
                        <td>
                          <input
                            type="number"
                            min={1}
                            max={365}
                            placeholder="不设置"
                            aria-label={`${item.node_name} 工期（工作日）`}
                            value={draft.plan_days}
                            disabled={busy}
                            onChange={(event) => patchDraft(item, { plan_days: event.target.value })}
                          />
                        </td>
                        <td className="record-plan-lock-cell">
                          <input
                            type="checkbox"
                            aria-label={`${item.node_name} 锁定`}
                            checked={draft.locked}
                            disabled={
                              busy || item.actual || (!draft.planned_start && !draft.planned_end)
                            }
                            title={
                              item.actual
                                ? "已开始或已绑定运行的节点不能锁定或解锁"
                                : !draft.planned_start && !draft.planned_end
                                  ? "请先填写计划日期"
                                  : "锁定后保留当前计划日期"
                            }
                            onChange={(event) => changeLock(item, event.target.checked)}
                          />
                        </td>
                        <td className="record-plan-notes-cell">
                          {item.actual && (
                            <span className="record-plan-note">
                              已开始，保留原计划日期；负责人可调整。
                            </span>
                          )}
                          {!item.actual && item.locked && (
                            <span className="record-plan-note">已锁定，取消锁定后可调整日期。</span>
                          )}
                          {item.changed &&
                            (item.existing_planned_start || item.existing_planned_end) && (
                              <span className="record-plan-note">
                                原：{item.existing_planned_start ?? "—"} ~{" "}
                                {item.existing_planned_end ?? "—"}
                              </span>
                            )}
                          {warnings.length > 0 && (
                            <ul className="record-plan-risks">
                              {warnings.map((message) => (
                                <li key={message}>
                                  <TriangleAlert size={12} aria-hidden />
                                  <span>{message}</span>
                                </li>
                              ))}
                            </ul>
                          )}
                          {!item.actual && !item.locked && !item.changed && warnings.length === 0 && (
                            <span className="muted">—</span>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
            {preview.affected.length > 0 && (
              <p className="muted text-xs">
                将调整 {preview.affected.length} 个已排期节点：
                {preview.affected
                  .map((entry) => namesByKey.get(entry.node_key) ?? entry.node_key)
                  .join("、")}
              </p>
            )}
          </div>
        )}

        {needsReason && (
          <label className="record-plan-reason">
            调整原因（项目已确认基线，必填）
            <textarea
              rows={2}
              value={reason}
              placeholder="说明本次调整的原因，将记入计划修订"
              onChange={(event) => setReason(event.target.value)}
            />
          </label>
        )}

        <p className="muted text-xs record-plan-hint">
          保存排期只会更新计划日期、负责人与工期，保存排期不会发起流程；实际办理仍按流程发起与办理规则执行。
        </p>

        <DialogFooter className="record-plan-dialog-footer">
          <Button variant="outline" disabled={saving} onClick={onClose}>
            取消
          </Button>
          <Button disabled={saveDisabled} onClick={() => void save()}>
            {saving ? "保存中…" : "保存排期"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export function RecordPlanSection({
  projectId,
  recordId,
  canEdit,
  viewKey,
  recordTitle,
  recordRevision,
}: {
  projectId: string;
  recordId: string;
  canEdit: boolean;
  viewKey?: string;
  recordTitle?: string;
  recordRevision?: number;
}) {
  const client = useQueryClient();
  const [editing, setEditing] = useState<{ item: PlanItemView | null } | null>(null);
  const [notice, setNotice] = useState("");

  // RecordSheet passes these in; when the section is used on its own, fall back
  // to the shared record-detail query so it stays self-contained.
  const needsDetail = !viewKey || recordTitle === undefined || recordRevision === undefined;
  const detail = useQuery({
    queryKey: ["record-detail", projectId, recordId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/records/{record}/detail", {
          params: { path: { id: projectId, record: recordId } },
        })
      ).data,
    enabled: needsDetail,
  });

  const planQuery = useQuery({
    queryKey: ["record-plan", projectId, recordId],
    queryFn: async () => {
      const res = await api.GET("/api/v1/projects/{id}/plan", {
        params: { path: { id: projectId }, query: { flat: true, record: recordId } },
      });
      if (!res.data) throw new Error("加载记录计划失败");
      return res.data;
    },
  });

  // Flow options expose each range's input view; the plan template options do
  // not, so this is only used to choose a sensible default range for the dialog.
  const flowsQuery = useQuery({
    queryKey: ["project-flows", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/flows", { params: { path: { id: projectId } } })).data ?? [],
  });

  const overview = planQuery.data;
  const resolvedViewKey = viewKey ?? detail.data?.record.view_key ?? "";
  const resolvedTitle = recordTitle ?? detail.data?.record.title ?? "";
  const resolvedRevision = recordRevision ?? detail.data?.record.revision ?? null;
  const archived = overview?.archived ?? false;
  const editable = canEdit && !archived;
  const canSchedule = (overview?.template.flows.length ?? 0) > 0;
  const recordItems = (overview?.items ?? []).filter(
    (item) => item.item_type === "record" && item.record_id === recordId,
  );

  async function handleSaved() {
    setEditing(null);
    setNotice("排期已保存；保存排期不会发起流程。");
    await Promise.all([
      client.invalidateQueries({ queryKey: ["record-plan", projectId, recordId] }),
      client.invalidateQueries({ queryKey: ["project-plan", projectId] }),
    ]);
    await planQuery.refetch();
  }

  return (
    <section className="detail-section record-plan-section">
      <h3>
        <CalendarRange size={15} aria-hidden /> 计划
      </h3>
      <div className="record-plan">
        {planQuery.isPending && <p className="muted text-sm">加载计划…</p>}
        <Feedback error={planQuery.error} />
        {overview && (
          <>
            {notice && <output className="notice ok record-plan-notice">{notice}</output>}
            {archived && <p className="notice">项目已归档，计划仅可查看。</p>}
            {overview.visibility.partial && overview.visibility.note && (
              <p className="muted text-xs">{overview.visibility.note}</p>
            )}
            {recordItems.length === 0 && (
              <div className="record-plan-empty">
                {editable ? (
                  canSchedule ? (
                    resolvedRevision != null ? (
                      <div className="row gap-2 wrap">
                        <Button onClick={() => setEditing({ item: null })}>
                          <CalendarClock size={15} aria-hidden />
                          制定计划
                        </Button>
                        <span className="muted text-xs">
                          选择流程范围和起始日，预览并调整节点日期；保存排期不会发起流程。
                        </span>
                      </div>
                    ) : (
                      <p className="muted text-sm">正在加载记录版本…</p>
                    )
                  ) : (
                    <p className="muted text-sm">当前模板未配置流程，暂时无法为记录制定计划。</p>
                  )
                ) : (
                  <p className="muted text-sm">尚未制定计划。</p>
                )}
              </div>
            )}
            {recordItems.map((item) => {
              const nodes = (overview.items ?? [])
                .filter((node) => node.item_type === "node" && node.parent_id === item.id)
                .sort((left, right) => left.sort_order - right.sort_order);
              return (
                <RecordPlanBlock
                  key={item.id}
                  item={item}
                  nodes={nodes}
                  members={overview.members}
                  projectId={projectId}
                  editable={editable}
                  canSchedule={canSchedule}
                  onEdit={(target) => setEditing({ item: target })}
                />
              );
            })}
          </>
        )}
      </div>
      {editing && overview && (editing.item || resolvedRevision != null) && (
        <ScheduleDialog
          key={editing.item?.id ?? "new"}
          projectId={projectId}
          recordId={recordId}
          recordTitle={resolvedTitle}
          recordRevision={resolvedRevision}
          viewKey={resolvedViewKey}
          overview={overview}
          recordItem={editing.item}
          flows={flowsQuery.data ?? []}
          onClose={() => setEditing(null)}
          onSaved={() => void handleSaved()}
        />
      )}
    </section>
  );
}
