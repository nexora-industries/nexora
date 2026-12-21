import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CalendarClock,
  CalendarCog,
  CalendarDays,
  ChartGantt,
  ChevronRight,
  CircleCheck,
  CopyPlus,
  ExternalLink,
  GitBranchPlus,
  History,
  Info,
  ListChecks,
  ListPlus,
  Milestone,
  Pencil,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
  Trash2,
  TriangleAlert,
  X,
} from "lucide-react";
import {
  type CSSProperties,
  cloneElement,
  type FormEvent,
  isValidElement,
  type ReactElement,
  type ReactNode,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import { Link } from "react-router-dom";
import { Feedback } from "../components/common";
import { useConfirm, usePrompt } from "../components/dialog-provider";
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
import { formatTime, roleLabels } from "../lib/fields";
import planIllustration from "./plan-start.svg";

type PlanOverview = Models["PlanOverview"];
type PlanItem = Models["PlanItemView"];
type PlanRisk = Models["PlanRisk"];
type PlanFlow = Models["PlanFlowInfo"];
type PlanRange = Models["PlanRangeInfo"];
type PlanMember = Models["PlanMemberOption"];
type PlanRecordOption = Models["PlanRecordOption"];
type PlanChange = Models["PlanChange"];
type PlanItemInput = Models["PlanItemInput"];
type PlanAutoRule = Models["PlanAutoRule"];
type PlanScope = Models["PlanScopeView"];
type PreviewItem = Models["PreviewItem"];
type PreviewOverride = Models["PreviewOverride"];
type PreviewResult = Models["PreviewResult"];
type PlanChecks = Models["PlanChecks"];

type Grain = "week" | "month";
type PlanFilters = { batch: string; owner: string; risk: string; keyword: string };
type PlanRowModel = { item: PlanItem; depth: number; hasChildren: boolean; expanded: boolean };
type SaveResult = { expand?: string[]; highlight?: string; message?: string; clearFilters?: boolean };
type ChangeSender = (changes: PlanChange[], reason?: string) => Promise<Models["PlanChangeResponse"]>;
type DialogBaseProps = {
  plan: PlanOverview;
  onClose: () => void;
  onSaved: (result: SaveResult) => void;
};
type PlanDialog =
  | { kind: "create"; itemType: "stage" | "milestone" }
  | { kind: "edit"; item: PlanItem }
  | { kind: "include"; stage: PlanItem }
  | { kind: "nodes"; stage: PlanItem }
  | { kind: "schedule"; item: PlanItem }
  | { kind: "copy"; stage: PlanItem }
  | { kind: "scope-remove"; stage: PlanItem; scope: PlanScope }
  | { kind: "scope-carry"; stage: PlanItem; scope: PlanScope }
  | { kind: "autoplan" }
  | { kind: "baseline" }
  | { kind: "history" };

const ROOT_KEY = "__root__";
const DAY_MS = 86_400_000;

const TYPE_LABELS: Record<string, string> = {
  stage: "阶段",
  milestone: "里程碑",
  record: "记录",
  node: "节点",
};

const STATE_LABELS: Record<string, string> = {
  planned: "已排期",
  scheduled: "已排期",
  unscheduled: "待排期",
  tentative: "待定",
  in_progress: "进行中",
  at_risk: "有风险",
  overdue: "逾期",
  done: "已完成",
  condition_met: "条件达成",
};

const RISK_LABELS: Record<string, string> = {
  missing_date: "缺日期",
  missing_owner: "缺负责人",
  dependency_cycle: "依赖循环",
  dependency_conflict: "依赖冲突",
  dependency_missing: "前置缺失",
  needs_relink: "需重新关联",
  missing_record: "记录缺失",
  overdue: "逾期",
  beyond_stage: "超出阶段",
  stale_run: "运行过期",
  tentative: "待定",
  run_ambiguity: "运行歧义",
  at_risk: "有风险",
  unscheduled: "待排期",
};

const BLOCKER_KINDS = new Set([
  "missing_date",
  "missing_owner",
  "dependency_cycle",
  "dependency_conflict",
  "dependency_missing",
  "needs_relink",
  "missing_record",
]);

const RISK_FILTERS: { value: string; label: string }[] = [
  { value: "all", label: "全部风险" },
  { value: "blocker", label: "阻塞项" },
  { value: "overdue", label: "逾期" },
  { value: "beyond_stage", label: "超出阶段" },
  { value: "unscheduled", label: "待排期" },
  { value: "missing_owner", label: "缺负责人" },
  { value: "stale_run", label: "运行过期" },
  { value: "tentative", label: "待定" },
];

/** 这些风险筛选值对应具体风险类型；`unscheduled` 是计划状态筛选，不按风险 kind 过滤。 */
const RISK_KIND_FILTERS = new Set([
  "blocker",
  "overdue",
  "beyond_stage",
  "missing_owner",
  "stale_run",
  "tentative",
]);

const AUTO_START_RULES: { value: string; label: string }[] = [
  { value: "next_working_day", label: "创建后的首个工作日" },
  { value: "creation_day", label: "创建当天（顺延至工作日）" },
];

function autoStartRuleLabel(value?: string | null): string {
  return AUTO_START_RULES.find((rule) => rule.value === value)?.label ?? "创建后的首个工作日";
}

const SNAPSHOT_FIELDS: { key: string; label: string }[] = [
  { key: "title", label: "标题" },
  { key: "planned_start", label: "计划开始" },
  { key: "planned_end", label: "计划结束" },
  { key: "expected_end", label: "预计结束" },
  { key: "owner_membership_id", label: "负责人" },
  { key: "record_revision", label: "记录版本" },
  { key: "locked", label: "锁定" },
  { key: "plan_days", label: "工期" },
  { key: "voucher_ref", label: "凭证引用" },
  { key: "completion_basis", label: "完成依据" },
  { key: "flow_key", label: "流程" },
  { key: "range_key", label: "运行范围" },
  { key: "tentative", label: "待定" },
];

function newUuid(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function")
    return crypto.randomUUID();
  return "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, (char) => {
    const random = Math.floor(Math.random() * 16);
    return (char === "x" ? random : (random & 0x3) | 0x8).toString(16);
  });
}

function toggleSet(current: Set<string>, id: string): Set<string> {
  const next = new Set(current);
  if (next.has(id)) next.delete(id);
  else next.add(id);
  return next;
}

function parseDay(value?: string | null): number | null {
  if (!value) return null;
  const match = /^(\d{4})-(\d{2})-(\d{2})/.exec(value);
  if (!match) return null;
  return Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3]));
}

function formatDay(ts: number): string {
  const date = new Date(ts);
  return `${date.getUTCFullYear()}-${String(date.getUTCMonth() + 1).padStart(2, "0")}-${String(
    date.getUTCDate(),
  ).padStart(2, "0")}`;
}

function startOfWeek(ts: number): number {
  const dow = (new Date(ts).getUTCDay() + 6) % 7;
  return ts - dow * DAY_MS;
}

function startOfMonth(ts: number): number {
  const date = new Date(ts);
  return Date.UTC(date.getUTCFullYear(), date.getUTCMonth(), 1);
}

function endOfMonth(ts: number): number {
  const date = new Date(ts);
  return Date.UTC(date.getUTCFullYear(), date.getUTCMonth() + 1, 0);
}

function isWeekend(ts: number): boolean {
  const dow = new Date(ts).getUTCDay();
  return dow === 0 || dow === 6;
}

function monthDay(ts: number): string {
  const date = new Date(ts);
  return `${date.getUTCMonth() + 1}月${date.getUTCDate()}日`;
}

function stateLabel(value: string): string {
  return STATE_LABELS[value] ?? value;
}

function typeLabel(value: string): string {
  return TYPE_LABELS[value] ?? value;
}

function riskKindLabel(value: string): string {
  return RISK_LABELS[value] ?? value;
}

function isBlockerKind(kind: string): boolean {
  return BLOCKER_KINDS.has(kind);
}

function riskKindsOf(item: PlanItem): string[] {
  return [...new Set([...item.risk_kinds, ...item.risks.map((risk) => risk.kind)])];
}

function itemMatchesRisk(item: PlanItem, filter: string): boolean {
  if (filter === "all") return true;
  const kinds = riskKindsOf(item);
  if (filter === "blocker") {
    return kinds.some(isBlockerKind) || item.risks.some((risk) => risk.severity === "blocker");
  }
  if (kinds.includes(filter)) return true;
  if (filter === "unscheduled") return item.state === "unscheduled";
  if (filter === "tentative") return item.state === "tentative" || item.tentative;
  return item.state === filter;
}

function riskMatchesFilter(risk: PlanRisk, filter: string): boolean {
  if (filter === "all") return true;
  if (filter === "blocker") return risk.severity === "blocker" || isBlockerKind(risk.kind);
  return risk.kind === filter;
}

type PlanTree = {
  itemsById: Map<string, PlanItem>;
  childrenMap: Map<string, PlanItem[]>;
  roots: PlanItem[];
};

function buildTree(items: PlanItem[]): PlanTree {
  const itemsById = new Map(items.map((item) => [item.id, item]));
  const childrenMap = new Map<string, PlanItem[]>();
  for (const item of items) {
    const parentKey = item.parent_id && itemsById.has(item.parent_id) ? item.parent_id : ROOT_KEY;
    const list = childrenMap.get(parentKey);
    if (list) list.push(item);
    else childrenMap.set(parentKey, [item]);
  }
  for (const list of childrenMap.values()) {
    list.sort(
      (left, right) =>
        siblingRank(left) - siblingRank(right) ||
        left.sort_order - right.sort_order ||
        left.title.localeCompare(right.title, "zh-CN"),
    );
  }
  return { itemsById, childrenMap, roots: childrenMap.get(ROOT_KEY) ?? [] };

  function siblingRank(item: PlanItem): number {
    const parent = item.parent_id ? itemsById.get(item.parent_id) : undefined;
    if (!parent) {
      return item.item_type === "stage" ? 0 : item.item_type === "milestone" ? 1 : 2;
    }
    if (parent.item_type === "stage") return item.item_type === "record" ? 0 : 1;
    return 0;
  }
}

function descendantIdsOf(tree: PlanTree, id: string): Set<string> {
  const result = new Set<string>();
  const walk = (key: string) => {
    for (const child of tree.childrenMap.get(key) ?? []) {
      result.add(child.id);
      walk(child.id);
    }
  };
  walk(id);
  return result;
}

function itemSelfMatches(item: PlanItem, filters: PlanFilters, keyword: string): boolean {
  if (filters.batch !== "all" && item.batch_ref !== filters.batch) return false;
  if (filters.owner !== "all" && item.owner_membership_id !== filters.owner) return false;
  if (filters.risk !== "all" && !itemMatchesRisk(item, filters.risk)) return false;
  if (keyword) {
    const haystack = [
      item.title,
      item.description,
      item.record_title,
      item.node_name,
      item.owner_name,
      item.batch_title,
      item.flow_name,
      item.range_name,
      ...item.risks.map((risk) => risk.message),
    ]
      .filter(Boolean)
      .join(" ")
      .toLowerCase();
    if (!haystack.includes(keyword)) return false;
  }
  return true;
}

function computeMatches(
  tree: PlanTree,
  filters: PlanFilters,
): { active: boolean; matches: Set<string> } {
  const keyword = filters.keyword.trim().toLowerCase();
  const active =
    filters.batch !== "all" || filters.owner !== "all" || filters.risk !== "all" || keyword !== "";
  const matches = new Set<string>();
  if (!active) return { active, matches };
  const visit = (item: PlanItem): boolean => {
    let hit = itemSelfMatches(item, filters, keyword);
    for (const child of tree.childrenMap.get(item.id) ?? []) {
      if (visit(child)) hit = true;
    }
    if (hit) matches.add(item.id);
    return hit;
  };
  for (const root of tree.roots) visit(root);
  return { active, matches };
}

function buildRows(
  tree: PlanTree,
  filterActive: boolean,
  matches: Set<string>,
  expanded: Set<string>,
  collapsedInFilter: Set<string>,
): PlanRowModel[] {
  const rows: PlanRowModel[] = [];
  const walk = (parentKey: string, depth: number) => {
    for (const item of tree.childrenMap.get(parentKey) ?? []) {
      if (filterActive && !matches.has(item.id)) continue;
      const children = (tree.childrenMap.get(item.id) ?? []).filter(
        (child) => !filterActive || matches.has(child.id),
      );
      const hasChildren = children.length > 0;
      const isExpanded =
        hasChildren && (filterActive ? !collapsedInFilter.has(item.id) : expanded.has(item.id));
      rows.push({ item, depth, hasChildren, expanded: isExpanded });
      if (isExpanded) walk(item.id, depth + 1);
    }
  };
  walk(ROOT_KEY, 0);
  return rows;
}

function defaultRangeForView(
  flow: PlanFlow | undefined,
  viewKey?: string | null,
  viewName?: string | null,
): string {
  if (!flow) return "";
  const full = flow.ranges.find((range) => range.is_full) ?? flow.ranges[0];
  // The range's declared input view is authoritative when the template sets it.
  if (viewKey) {
    // Prefer a named local range over the full-flow range, which inherits the
    // flow-level input view (often the kickoff form rather than the record).
    const byInput =
      flow.ranges.find((range) => !range.is_full && range.input_view === viewKey) ??
      flow.ranges.find((range) => range.input_view === viewKey);
    if (byInput) return byInput.key;
  }
  const names = [viewName, viewKey].filter((value): value is string => Boolean(value?.trim()));
  if (names.length) {
    const named = flow.ranges.filter((range) => !range.is_full);
    const hit = named.find((range) =>
      names.some(
        (name) =>
          range.name.includes(name) ||
          name.includes(range.name) ||
          commonPrefixLength(range.name, name) >= 2,
      ),
    );
    if (hit) return hit.key;
    for (const range of named) {
      const startName = flow.nodes.find((node) => node.key === range.start)?.name ?? "";
      if (startName && names.some((name) => startName.includes(name) || name.includes(startName)))
        return range.key;
    }
  }
  return full?.key ?? flow.ranges[0]?.key ?? "";
}

function commonPrefixLength(left: string, right: string): number {
  const limit = Math.min(left.length, right.length);
  let index = 0;
  while (index < limit && left[index] === right[index]) index += 1;
  return index;
}

function rangeInputView(range: PlanRange): string | null {
  return range.input_view ?? null;
}

/** Pick a sensible default flow/range for an auto-plan rule of one record view. */
function pickAutoRule(
  plan: PlanOverview,
  viewKey: string,
  preferredFlowKey?: string,
): { flow_key: string; range_key: string; start_rule: string } {
  const viewName = plan.template.record_views.find((view) => view.key === viewKey)?.name ?? "";
  const flows = plan.template.flows;
  const ordered = preferredFlowKey
    ? [
        ...flows.filter((flow) => flow.key === preferredFlowKey),
        ...flows.filter((flow) => flow.key !== preferredFlowKey),
      ]
    : flows;
  for (const flow of ordered) {
    const matched =
      flow.ranges.find((range) => !range.is_full && rangeInputView(range) === viewKey) ??
      flow.ranges.find((range) => rangeInputView(range) === viewKey);
    if (matched) return { flow_key: flow.key, range_key: matched.key, start_rule: "next_working_day" };
  }
  for (const flow of ordered) {
    const key = defaultRangeForView(flow, viewKey, viewName);
    const range = flow.ranges.find((item) => item.key === key);
    if (range && !range.is_full)
      return { flow_key: flow.key, range_key: range.key, start_rule: "next_working_day" };
  }
  const fallbackFlow = ordered[0] ?? flows[0];
  return {
    flow_key: fallbackFlow?.key ?? "",
    range_key: defaultRangeForView(fallbackFlow, viewKey, viewName),
    start_rule: "next_working_day",
  };
}

/** Order copied nodes so predecessor references always point to already-created items. */
function orderCopiedNodes(nodes: PlanItem[]): PlanItem[] {
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const remaining = new Set(nodes.map((node) => node.id));
  const visiting = new Set<string>();
  const ordered: PlanItem[] = [];
  const visit = (node: PlanItem) => {
    if (!remaining.has(node.id) || visiting.has(node.id)) return;
    visiting.add(node.id);
    for (const predecessorId of node.predecessor_ids) {
      const predecessor = byId.get(predecessorId);
      if (predecessor) visit(predecessor);
    }
    visiting.delete(node.id);
    remaining.delete(node.id);
    ordered.push(node);
  };
  for (const node of nodes) visit(node);
  return ordered;
}

function resolveFlow(plan: PlanOverview, key?: string | null): PlanFlow | undefined {
  return plan.template.flows.find((flow) => flow.key === key) ?? plan.template.flows[0];
}

function resolveRange(flow: PlanFlow | undefined, key?: string | null): PlanRange | undefined {
  return flow?.ranges.find((range) => range.key === key) ?? flow?.ranges[0];
}

function deriveChecks(plan: PlanOverview): PlanChecks {
  const blockers = plan.risks.filter((risk) => risk.severity === "blocker");
  const warnings = plan.risks.filter((risk) => risk.severity !== "blocker");
  return {
    ready: blockers.length === 0 && !plan.visibility.partial,
    partial: plan.visibility.partial,
    blockers,
    warnings,
  };
}

function snapshotValue(
  key: string,
  value: unknown,
  plan: PlanOverview,
  members: Map<string, PlanMember>,
): string {
  if (value === null || value === undefined || value === "") return "—";
  if (key === "owner_membership_id") {
    const name = members.get(String(value))?.name;
    return name ?? `成员 ${String(value).slice(0, 8)}`;
  }
  if (key === "locked" || key === "tentative") return value ? "是" : "否";
  if (key === "record_revision") return `v${String(value)}`;
  if (key === "required") return value ? "必需" : "可选";
  if (key === "flow_key") {
    return plan.template.flows.find((flow) => flow.key === value)?.name ?? String(value);
  }
  if (key === "range_key") {
    for (const flow of plan.template.flows) {
      const range = flow.ranges.find((item) => item.key === value);
      if (range) return range.name;
    }
    return String(value);
  }
  return String(value);
}

function ownerNameFor(item: PlanItem, members: Map<string, PlanMember>): string | null {
  return (
    item.owner_name ??
    (item.owner_membership_id ? members.get(item.owner_membership_id)?.name : null) ??
    null
  );
}

function errorMessage(error: unknown): Error {
  return error instanceof Error ? error : new Error(String(error));
}

const planTools = [
  { kind: "autoplan", label: "自动排期", icon: CalendarCog, hint: "为新增记录设置排期规则" },
  { kind: "baseline", label: "确认基线", icon: ShieldCheck, hint: "核对风险，保存计划基线" },
  { kind: "history", label: "历史版本", icon: History, hint: "查看修订记录，对比版本差异" },
] as const;

function PlanTools({
  canManage,
  open,
  cards = false,
}: {
  canManage: boolean;
  open: (dialog: PlanDialog) => void;
  cards?: boolean;
}) {
  return (
    <div className={cards ? "plan-tool-cards" : "plan-tools"}>
      {planTools.map(({ kind, label, icon: Icon, hint }) =>
        canManage || kind === "history" ? (
          <button
            type="button"
            key={kind}
            data-tool={kind}
            aria-label={label}
            title={label}
            onClick={() => open({ kind })}
          >
            <span className="plan-tool-icon">
              <Icon size={cards ? 22 : 16} />
            </span>
            <span className="plan-tool-copy">
              <span>{label}</span>
              {cards && <small>{hint}</small>}
            </span>
            {cards && <ChevronRight size={17} />}
          </button>
        ) : null,
      )}
    </div>
  );
}

function PlanCreateActions({ open }: { open: (dialog: PlanDialog) => void }) {
  return (
    <div className="plan-create-actions">
      <Button type="button" onClick={() => open({ kind: "create", itemType: "stage" })}>
        <Plus size={17} /> 新建阶段
      </Button>
      <Button
        type="button"
        variant="outline"
        onClick={() => open({ kind: "create", itemType: "milestone" })}
      >
        <Milestone size={17} /> 新建里程碑
      </Button>
    </div>
  );
}

function PlanSummary({ summary }: { summary: PlanOverview["summary"] }) {
  const stats = [
    {
      label: "计划项",
      value: summary.total_items,
      icon: ListChecks,
      detail: `共 ${summary.stage_count} 个阶段`,
    },
    {
      label: "已排期",
      value: summary.scheduled_items,
      icon: CalendarDays,
      detail: `待排期 ${summary.unscheduled_items}`,
    },
    {
      label: "已完成",
      value: summary.done_items,
      icon: CircleCheck,
      detail: `阶段达成 ${summary.condition_met_stages}`,
    },
    {
      label: "风险提示",
      value: summary.risk_count,
      icon: TriangleAlert,
      detail: `阻塞 ${summary.blocker_count} · 预警 ${summary.warning_count}`,
    },
  ];
  return (
    <section className="plan-summary" aria-label="计划摘要">
      {stats.map(({ label, value, icon: Icon, detail }) => (
        <div key={label} className="plan-stat">
          <span className="plan-stat-icon">
            <Icon size={19} />
          </span>
          <div>
            <div className="plan-stat-label">{label}</div>
            <div className="plan-stat-value">
              <strong>{value}</strong>
              <span>{detail}</span>
            </div>
          </div>
        </div>
      ))}
    </section>
  );
}

type PlanTableRowProps = {
  row: PlanRowModel;
  owner: string | null;
  canManage: boolean;
  highlighted: boolean;
  onToggle: (row: PlanRowModel) => void;
  onEdit: (item: PlanItem) => void;
  onDelete: (item: PlanItem) => void;
  onInclude: (item: PlanItem) => void;
  onNodes: (item: PlanItem) => void;
  onCopyStage: (item: PlanItem) => void;
  onSchedule: (item: PlanItem) => void;
  setRowRef: (id: string, element: HTMLTableRowElement | null) => void;
};

function PlanTableRow({
  row,
  owner,
  canManage,
  highlighted,
  onToggle,
  onEdit,
  onDelete,
  onInclude,
  onNodes,
  onCopyStage,
  onSchedule,
  setRowRef,
}: PlanTableRowProps) {
  const { item, depth, hasChildren, expanded } = row;
  const riskKinds = riskKindsOf(item);
  const riskMessages = item.risks.map((risk) => risk.message).join("；");
  const activeScopes = item.scopes.filter((scope) => scope.active).length;
  const removedScopes = item.scopes.length - activeScopes;
  const forecast = item.forecast_end ?? item.expected_end ?? null;
  const progress = item.progress;
  const hasProgress = progress.total > 0;
  const progressPct = hasProgress
    ? Math.max(0, Math.min(100, Math.round((progress.completed / progress.total) * 100)))
    : 0;
  const showMeta =
    riskKinds.length > 0 ||
    (item.item_type === "stage" && item.scopes.length > 0) ||
    (item.item_type === "record" && Boolean(item.flow_name ?? item.range_name)) ||
    (item.item_type === "node" && item.plan_days != null);
  const showSchedule = item.item_type === "record" && item.can_edit;
  const showEdit = item.can_edit;
  const showDelete = item.can_edit;
  const showActions =
    (item.item_type === "stage" && canManage) || showSchedule || showEdit || showDelete;

  return (
    <tr
      ref={(element) => setRowRef(item.id, element)}
      data-plan-row={item.id}
      data-item-type={item.item_type}
      data-state={item.state}
      className={highlighted ? "is-highlight" : undefined}
    >
      <td>
        <div className="plan-title-cell" style={{ paddingLeft: depth * 14 }}>
          <div className="plan-title-line">
            {hasChildren ? (
              <button
                type="button"
                className="plan-expander"
                aria-expanded={expanded}
                aria-label={`${expanded ? "收起" : "展开"} ${item.title}`}
                onClick={() => onToggle(row)}
              >
                <ChevronRight size={14} />
              </button>
            ) : (
              <span className="plan-expander is-leaf" aria-hidden="true">
                <ChevronRight size={14} />
              </span>
            )}
            <span className={`plan-type type-${item.item_type}`}>{typeLabel(item.item_type)}</span>
            <span className="plan-title-text" title={item.title}>
              {item.title}
            </span>
          </div>
          {showMeta && (
            <div className="plan-row-meta">
              {riskKinds.slice(0, 2).map((kind) => (
                <span
                  key={kind}
                  className={`plan-risk-chip ${isBlockerKind(kind) ? "is-blocker" : "is-warning"}`}
                  title={riskMessages || riskKindLabel(kind)}
                  data-risk-kind={kind}
                >
                  {riskKindLabel(kind)}
                </span>
              ))}
              {riskKinds.length > 2 && (
                <span className="plan-risk-chip is-more" title={riskKinds.map(riskKindLabel).join("、")}>
                  +{riskKinds.length - 2}
                </span>
              )}
              {item.item_type === "stage" && item.scopes.length > 0 && (
                <span className="plan-meta-text">
                  纳入 {activeScopes} 项{removedScopes > 0 ? ` · 移出 ${removedScopes}` : ""}
                </span>
              )}
              {item.item_type === "record" && (item.flow_name ?? item.range_name) && (
                <span className="plan-meta-text">
                  {[item.flow_name, item.range_name].filter(Boolean).join(" / ")}
                </span>
              )}
              {item.item_type === "node" && item.plan_days != null && (
                <span className="plan-meta-text">工期 {item.plan_days} 天</span>
              )}
            </div>
          )}
        </div>
      </td>
      <td>
        {item.planned_start || item.planned_end ? (
          <div className="plan-dates">
            <span>{item.planned_start ?? "未定"}</span>
            <span className="is-end">→ {item.planned_end ?? "未定"}</span>
            {forecast && forecast !== item.planned_end && (
              <span className="is-forecast">预计 {forecast}</span>
            )}
          </div>
        ) : forecast ? (
          <div className="plan-dates">
            <span className="is-forecast">预计 {forecast}</span>
          </div>
        ) : item.actual_start ? (
          <div className="plan-dates">
            <span>实际 {item.actual_start.slice(0, 10)}</span>
            {item.actual_end && <span className="is-end">→ {item.actual_end.slice(0, 10)}</span>}
          </div>
        ) : (
          <span className="plan-dates-empty">未排期</span>
        )}
      </td>
      <td>
        {owner ? (
          <span
            className={`plan-owner${item.owner_valid ? "" : " is-invalid"}`}
            title={item.owner_valid ? owner : `${owner}（成员已失效）`}
          >
            <span className="plan-owner-avatar" aria-hidden="true">
              {owner.slice(0, 1)}
            </span>
            <span className="plan-owner-name">{owner}</span>
          </span>
        ) : (
          <span className="plan-owner is-missing">
            <span className="plan-owner-avatar" aria-hidden="true">
              ?
            </span>
            <span className="plan-owner-name">未指定</span>
          </span>
        )}
      </td>
      <td>
        {progress.text || hasProgress ? (
          <div
            className="plan-progress"
            title={`${progress.text}${progress.partial ? "（仅统计可见范围）" : ""}`}
          >
            <span className="plan-progress-text">
              {progress.text || `${progress.completed}/${progress.total}`}
            </span>
            {hasProgress && progress.mode !== "milestone" && (
              <span className="plan-progress-track" aria-hidden="true">
                <span
                  className={`plan-progress-fill${progress.completed >= progress.total ? " is-done" : ""}`}
                  style={{ width: `${progressPct}%` }}
                />
              </span>
            )}
          </div>
        ) : (
          <span className="plan-dates-empty">—</span>
        )}
      </td>
      <td>
        <span className={`plan-state state-${item.state}`}>{stateLabel(item.state)}</span>
      </td>
      <td className="plan-actions-cell">
        <div className="plan-row-actions">
          {item.item_type === "stage" && canManage && (
            <>
              <button
                type="button"
                className="plan-icon-btn"
                aria-label="纳入记录"
                title="纳入记录"
                onClick={() => onInclude(item)}
              >
                <ListPlus size={15} />
              </button>
              <button
                type="button"
                className="plan-icon-btn"
                aria-label="添加关键节点"
                title="添加关键节点"
                onClick={() => onNodes(item)}
              >
                <GitBranchPlus size={15} />
              </button>
              <button
                type="button"
                className="plan-icon-btn"
                aria-label="复制阶段"
                title="复制阶段"
                onClick={() => onCopyStage(item)}
              >
                <CopyPlus size={15} />
              </button>
            </>
          )}
          {showSchedule && (
            <button
              type="button"
              className="plan-icon-btn"
              aria-label="排期"
              title="排期"
              onClick={() => onSchedule(item)}
            >
              <CalendarClock size={15} />
            </button>
          )}
          {showEdit && (
            <button
              type="button"
              className="plan-icon-btn"
              aria-label="编辑"
              title="编辑"
              onClick={() => onEdit(item)}
            >
              <Pencil size={15} />
            </button>
          )}
          {showDelete && (
            <button
              type="button"
              className="plan-icon-btn is-danger"
              aria-label="删除"
              title="删除"
              onClick={() => onDelete(item)}
            >
              <Trash2 size={15} />
            </button>
          )}
          {!showActions && <span className="plan-dates-empty">—</span>}
        </div>
      </td>
    </tr>
  );
}

type Timeline = {
  grain: Grain;
  start: number;
  end: number;
  totalDays: number;
  days: number[];
  weeks: { key: number; days: number[] }[];
  months: { key: number; days: number[] }[];
  todayPct: number | null;
};

function buildTimeline(allItems: PlanItem[], today: string, preference: Grain | null): Timeline {
  let min: number | null = null;
  let max: number | null = null;
  const consider = (value?: string | null) => {
    const ts = parseDay(value);
    if (ts == null) return;
    if (min == null || ts < min) min = ts;
    if (max == null || ts > max) max = ts;
  };
  for (const item of allItems) {
    consider(item.planned_start);
    consider(item.planned_end);
    consider(item.expected_end);
    consider(item.forecast_end);
    consider(item.actual_start);
    consider(item.actual_end);
  }
  if (min == null || max == null) {
    const fallback =
      parseDay(today) ??
      Date.UTC(new Date().getUTCFullYear(), new Date().getUTCMonth(), new Date().getUTCDate());
    min = fallback;
    max = fallback;
  }
  // Keep long plans in view until the user selects a specific timescale.
  const grain = preference ?? (max - min > 21 * DAY_MS ? "month" : "week");
  let start: number;
  let end: number;
  if (grain === "week") {
    start = startOfWeek(min - 3 * DAY_MS);
    end = startOfWeek(max + 7 * DAY_MS) + 6 * DAY_MS;
    if ((end - start) / DAY_MS + 1 < 14) end = start + 13 * DAY_MS;
  } else {
    start = startOfMonth(min);
    end = endOfMonth(max);
  }
  const totalDays = Math.round((end - start) / DAY_MS) + 1;
  const days: number[] = [];
  for (let index = 0; index < totalDays; index += 1) days.push(start + index * DAY_MS);
  const weeks: { key: number; days: number[] }[] = [];
  if (grain === "week") {
    for (let index = 0; index < days.length; index += 7) {
      weeks.push({ key: days[index], days: days.slice(index, index + 7) });
    }
  }
  const months: { key: number; days: number[] }[] = [];
  if (grain === "month") {
    for (const ts of days) {
      const date = new Date(ts);
      const key = Date.UTC(date.getUTCFullYear(), date.getUTCMonth(), 1);
      const last = months[months.length - 1];
      if (last && last.key === key) last.days.push(ts);
      else months.push({ key, days: [ts] });
    }
  }
  const todayTs = parseDay(today);
  const todayIndex = todayTs == null ? -1 : Math.round((todayTs - start) / DAY_MS);
  const todayPct =
    todayIndex >= 0 && todayIndex < totalDays ? ((todayIndex + 0.5) / totalDays) * 100 : null;
  return { grain, start, end, totalDays, days, weeks, months, todayPct };
}

function weekLabel(days: number[], first: boolean): string {
  const start = new Date(days[0]);
  const end = new Date(days[days.length - 1]);
  const withYear = first || start.getUTCFullYear() !== end.getUTCFullYear();
  const startText = withYear ? `${start.getUTCFullYear()}年${monthDay(days[0])}` : monthDay(days[0]);
  return `${startText} – ${monthDay(days[days.length - 1])}`;
}

type BarSpec = {
  kind: "bar" | "milestone";
  startIdx: number;
  endIdx: number;
  actualStartIdx?: number;
  actualEndIdx?: number;
  forecastIdx?: number;
  forecastOnly?: boolean;
  risk: boolean;
};

function clampIndex(value: number, timeline: Timeline): number {
  return Math.max(0, Math.min(timeline.totalDays - 1, value));
}

function barSpecFor(item: PlanItem, timeline: Timeline): BarSpec | null {
  const at = (value?: string | null): number | null => {
    const ts = parseDay(value);
    return ts == null ? null : clampIndex(Math.round((ts - timeline.start) / DAY_MS), timeline);
  };
  const plannedStart = at(item.planned_start);
  const plannedEnd = at(item.planned_end);
  const actualStart = at(item.actual_start);
  const actualEnd = at(item.actual_end);
  const forecast = at(item.forecast_end) ?? at(item.expected_end);
  const risk = item.risk_kinds.length > 0 || item.has_blocker || item.risks.length > 0;
  if (item.item_type === "milestone") {
    const marker = plannedStart ?? plannedEnd ?? forecast ?? actualStart;
    if (marker == null) return null;
    return {
      kind: "milestone",
      startIdx: marker,
      endIdx: marker,
      forecastIdx: forecast ?? undefined,
      risk,
    };
  }
  if (plannedStart != null || plannedEnd != null) {
    const first = plannedStart ?? plannedEnd ?? 0;
    const last = plannedEnd ?? plannedStart ?? 0;
    return {
      kind: "bar",
      startIdx: Math.min(first, last),
      endIdx: Math.max(first, last),
      actualStartIdx: actualStart ?? undefined,
      actualEndIdx: actualEnd ?? actualStart ?? undefined,
      forecastIdx: forecast ?? undefined,
      risk,
    };
  }
  if (actualStart != null || actualEnd != null) {
    const first = actualStart ?? actualEnd ?? 0;
    const last = actualEnd ?? actualStart ?? 0;
    return {
      kind: "bar",
      startIdx: Math.min(first, last),
      endIdx: Math.max(first, last),
      actualStartIdx: Math.min(first, last),
      actualEndIdx: Math.max(first, last),
      forecastIdx: forecast ?? undefined,
      risk,
    };
  }
  if (forecast != null) {
    return {
      kind: "bar",
      startIdx: forecast,
      endIdx: forecast,
      forecastIdx: forecast,
      forecastOnly: true,
      risk,
    };
  }
  return null;
}

function ganttAriaLabel(item: PlanItem, owner: string | null): string {
  const parts = [item.title, typeLabel(item.item_type), stateLabel(item.state)];
  if (item.planned_start || item.planned_end) {
    parts.push(`计划 ${item.planned_start ?? "未定"} 至 ${item.planned_end ?? "未定"}`);
  }
  if (item.forecast_end) parts.push(`预计 ${item.forecast_end}`);
  if (item.expected_end && item.expected_end !== item.forecast_end)
    parts.push(`预计 ${item.expected_end}`);
  if (item.actual_start) {
    parts.push(
      `实际 ${item.actual_start.slice(0, 10)} 至 ${item.actual_end ? item.actual_end.slice(0, 10) : "进行中"}`,
    );
  }
  if (
    !item.planned_start &&
    !item.planned_end &&
    !item.forecast_end &&
    !item.expected_end &&
    !item.actual_start
  ) {
    parts.push("未排期");
  }
  if (owner) parts.push(`负责人 ${owner}`);
  if (item.risk_kinds.length > 0) parts.push(`风险 ${item.risk_kinds.map(riskKindLabel).join("、")}`);
  return parts.join("，");
}

type PlanGanttCardProps = {
  rows: PlanRowModel[];
  allItems: PlanItem[];
  today: string;
  ownerName: (item: PlanItem) => string | null;
  highlightId: string | null;
  onHighlight: (id: string) => void;
};

function PlanGanttCard({
  rows,
  allItems,
  today,
  ownerName,
  highlightId,
  onHighlight,
}: PlanGanttCardProps) {
  const [preference, setPreference] = useState<Grain | null>(null);
  const timeline = useMemo(
    () => buildTimeline(allItems, today, preference),
    [allItems, today, preference],
  );
  const { grain } = timeline;
  const innerMinWidth = timeline.totalDays * (grain === "week" ? 26 : 2.3);
  const gridStyle: CSSProperties = {
    gridTemplateColumns: `repeat(${timeline.totalDays}, minmax(0, 1fr))`,
  };
  return (
    <section className="plan-card plan-gantt-card" aria-label="甘特图">
      <div className="plan-card-head">
        <div className="plan-card-title">
          <h3>
            <ChartGantt size={17} />
            甘特图
          </h3>
          <p className="muted text-xs">
            {grain === "week" ? "按周查看 · 每日网格" : "按月查看 · 月历网格"} · 点击色条定位计划项
          </p>
        </div>
        <fieldset className="plan-gantt-toggle" aria-label="甘特图时间粒度">
          <button
            type="button"
            aria-pressed={grain === "week"}
            className={grain === "week" ? "is-active" : undefined}
            onClick={() => setPreference("week")}
          >
            周
          </button>
          <button
            type="button"
            aria-pressed={grain === "month"}
            className={grain === "month" ? "is-active" : undefined}
            onClick={() => setPreference("month")}
          >
            月
          </button>
        </fieldset>
      </div>
      {rows.length === 0 ? (
        <div className="plan-gantt-empty">没有可显示的计划项</div>
      ) : (
        <div className="plan-timeline">
          <div className="plan-timeline-names">
            <span>计划项</span>
            {rows.map(({ item }) => (
              <button
                type="button"
                key={item.id}
                title={item.title}
                onClick={() => onHighlight(item.id)}
                className={item.id === highlightId ? "is-highlight" : undefined}
              >
                {item.title}
              </button>
            ))}
          </div>
          <div className="plan-gantt-scroll" key={grain} data-grain={grain}>
            <div className="gantt-inner" style={{ minWidth: innerMinWidth }}>
              <div className="gantt-header">
                {grain === "week" ? (
                  <div className="gantt-weeks">
                    {timeline.weeks.map((week, index) => (
                      <div
                        className="gantt-week"
                        key={week.key}
                        style={{ flex: `${week.days.length} 1 0` }}
                      >
                        <span className="gantt-week-label">{weekLabel(week.days, index === 0)}</span>
                        <div className="gantt-week-days">
                          {week.days.map((ts) => (
                            <span
                              key={ts}
                              className={`gantt-week-day${isWeekend(ts) ? " is-weekend" : ""}`}
                              title={formatDay(ts)}
                            >
                              {new Date(ts).getUTCDate()}
                            </span>
                          ))}
                        </div>
                      </div>
                    ))}
                  </div>
                ) : (
                  <div className="gantt-months">
                    {timeline.months.map((month) => (
                      <div
                        className="gantt-month"
                        key={month.key}
                        style={{ flex: `${month.days.length} 1 0` }}
                      >
                        {new Date(month.key).getUTCFullYear()}年{new Date(month.key).getUTCMonth() + 1}月
                      </div>
                    ))}
                  </div>
                )}
                {timeline.todayPct != null && (
                  <span
                    className="gantt-today-flag"
                    style={{ left: `${timeline.todayPct}%` }}
                    aria-hidden="true"
                  >
                    今天
                  </span>
                )}
              </div>
              <div className="gantt-body">
                <div className="gantt-days" style={gridStyle} aria-hidden="true">
                  {timeline.days.map((ts) => (
                    <span
                      key={ts}
                      className={`gantt-day${isWeekend(ts) ? " is-weekend" : ""}${
                        new Date(ts).getUTCDate() === 1 ? " is-month-start" : ""
                      }`}
                    />
                  ))}
                </div>
                {timeline.todayPct != null && (
                  <span
                    className="gantt-today-line"
                    style={{ left: `${timeline.todayPct}%` }}
                    title={`今天 ${today}`}
                    aria-hidden="true"
                  />
                )}
                {rows.map((row) => {
                  const { item } = row;
                  const spec = barSpecFor(item, timeline);
                  const owner = ownerName(item);
                  const aria = ganttAriaLabel(item, owner);
                  const highlighted = highlightId === item.id;
                  const forecastTs =
                    spec?.forecastIdx != null ? timeline.days[spec.forecastIdx] : undefined;
                  let actualLeft: number | null = null;
                  let actualWidth: number | null = null;
                  if (spec && spec.kind === "bar" && spec.actualStartIdx != null) {
                    const span = spec.endIdx - spec.startIdx + 1;
                    const actualLast = spec.actualEndIdx ?? spec.actualStartIdx;
                    const from = Math.max(spec.startIdx, Math.min(spec.endIdx, spec.actualStartIdx));
                    const to = Math.max(spec.startIdx, Math.min(spec.endIdx, actualLast));
                    if (to >= from) {
                      actualLeft = ((from - spec.startIdx) / span) * 100;
                      actualWidth = ((to - from + 1) / span) * 100;
                    }
                  }
                  return (
                    <div
                      key={item.id}
                      className={`gantt-row${highlighted ? " is-highlight" : ""}`}
                      data-gantt-row={item.id}
                    >
                      {spec == null ? (
                        <span className="gantt-empty" role="img" aria-label={aria}>
                          待排期
                        </span>
                      ) : spec.kind === "milestone" ? (
                        <button
                          type="button"
                          className={`gantt-milestone state-${item.state}${
                            highlighted ? " is-highlight" : ""
                          }`}
                          style={{
                            left: `${((spec.startIdx + 0.5) / timeline.totalDays) * 100}%`,
                          }}
                          aria-label={aria}
                          title={aria}
                          onClick={() => onHighlight(item.id)}
                        />
                      ) : (
                        <button
                          type="button"
                          className={`gantt-bar type-${item.item_type} state-${item.state}${
                            spec.forecastOnly ? " is-estimate" : ""
                          }`}
                          style={{
                            left: `${(spec.startIdx / timeline.totalDays) * 100}%`,
                            width: `${((spec.endIdx - spec.startIdx + 1) / timeline.totalDays) * 100}%`,
                          }}
                          aria-label={aria}
                          title={aria}
                          onClick={() => onHighlight(item.id)}
                        >
                          {actualLeft != null && actualWidth != null && (
                            <span
                              className="gantt-actual"
                              style={{ left: `${actualLeft}%`, width: `${actualWidth}%` }}
                              aria-hidden="true"
                            />
                          )}
                          {spec.risk && <span className="gantt-risk-dot" aria-hidden="true" />}
                        </button>
                      )}
                      {spec &&
                        spec.forecastIdx != null &&
                        spec.forecastIdx !== spec.endIdx &&
                        forecastTs != null && (
                          <span
                            className="gantt-forecast"
                            role="img"
                            aria-label={`${item.title} 预计结束 ${formatDay(forecastTs)}`}
                            title={`预计结束 ${formatDay(forecastTs)}`}
                            style={{
                              left: `${((spec.forecastIdx + 1) / timeline.totalDays) * 100}%`,
                            }}
                          />
                        )}
                    </div>
                  );
                })}
              </div>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}

export function ProjectPlanPage({ projectId }: { projectId: string }) {
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const prompt = usePrompt();
  const planQuery = useQuery({
    queryKey: ["project-plan", projectId],
    queryFn: async () => {
      const response = await api.GET("/api/v1/projects/{id}/plan", {
        params: { path: { id: projectId }, query: { flat: true } },
      });
      return response.data ?? null;
    },
  });
  const plan = planQuery.data ?? null;
  const planRef = useRef<PlanOverview | null>(null);
  planRef.current = plan;
  const rowRefs = useRef<Map<string, HTMLTableRowElement>>(new Map());
  const seenIdsRef = useRef<Set<string>>(new Set());
  const [filters, setFilters] = useState<PlanFilters>({
    batch: "all",
    owner: "all",
    risk: "all",
    keyword: "",
  });
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const [collapsedInFilter, setCollapsedInFilter] = useState<Set<string>>(() => new Set());
  const [highlightId, setHighlightId] = useState<string | null>(null);
  const [dialog, setDialog] = useState<PlanDialog | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [actionError, setActionError] = useState<Error | null>(null);

  const items = useMemo(() => plan?.items ?? [], [plan?.items]);
  const tree = useMemo(() => buildTree(items), [items]);
  const members = useMemo(
    () => new Map((plan?.members ?? []).map((member) => [member.id, member])),
    [plan?.members],
  );
  const matchResult = useMemo(() => computeMatches(tree, filters), [tree, filters]);
  const filterActive = matchResult.active;
  const rows = useMemo(
    () => buildRows(tree, filterActive, matchResult.matches, expanded, collapsedInFilter),
    [tree, filterActive, matchResult.matches, expanded, collapsedInFilter],
  );
  const batchOptions = useMemo(() => {
    const options = new Map<string, string>();
    for (const batch of plan?.batches ?? []) options.set(batch.id, batch.title);
    for (const item of items) {
      if (item.batch_ref && !options.has(item.batch_ref)) {
        options.set(item.batch_ref, item.batch_title ?? "未命名批次");
      }
    }
    return [...options.entries()].map(([id, title]) => ({ id, title }));
  }, [plan?.batches, items]);
  const ownerOptions = useMemo(() => {
    const options = new Map<string, string>();
    for (const member of plan?.members ?? []) options.set(member.id, member.name);
    for (const item of items) {
      if (item.owner_membership_id && !options.has(item.owner_membership_id)) {
        options.set(item.owner_membership_id, item.owner_name ?? "未知成员");
      }
    }
    return [...options.entries()].map(([id, name]) => ({ id, name }));
  }, [plan?.members, items]);
  const risks = useMemo(() => {
    if (!plan) return [];
    return plan.risks.filter((risk) => {
      if (filterActive && !matchResult.matches.has(risk.item_id)) return false;
      if (
        filters.risk !== "all" &&
        RISK_KIND_FILTERS.has(filters.risk) &&
        !riskMatchesFilter(risk, filters.risk)
      ) {
        return false;
      }
      return true;
    });
  }, [plan, filterActive, matchResult.matches, filters.risk]);

  useEffect(() => {
    const current = plan?.items;
    if (!current) return;
    const ids = new Set(current.map((item) => item.id));
    const added = current.filter((item) => !seenIdsRef.current.has(item.id));
    seenIdsRef.current = ids;
    setExpanded((previous) => {
      const next = new Set<string>();
      for (const id of previous) if (ids.has(id)) next.add(id);
      for (const item of added) if (item.item_type === "stage") next.add(item.id);
      if (next.size === previous.size && [...next].every((id) => previous.has(id))) return previous;
      return next;
    });
  }, [plan?.items]);

  useEffect(() => {
    if (!filterActive) {
      setCollapsedInFilter((previous) => (previous.size === 0 ? previous : new Set()));
    }
  }, [filterActive]);

  useEffect(() => {
    if (!highlightId) return;
    const timer = window.setTimeout(() => {
      setHighlightId((current) => (current === highlightId ? null : current));
    }, 6000);
    return () => window.clearTimeout(timer);
  }, [highlightId]);

  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(null), 4500);
    return () => window.clearTimeout(timer);
  }, [notice]);

  const refetchPlan = useCallback(async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["project-plan", projectId] }),
      queryClient.invalidateQueries({ queryKey: ["project-plan-revisions", projectId] }),
    ]);
  }, [projectId, queryClient]);

  const sendChanges = useCallback(
    async (changes: PlanChange[], reason = ""): Promise<Models["PlanChangeResponse"]> => {
      const current = planRef.current;
      if (!current) throw new Error("计划尚未加载");
      try {
        const response = await api.POST("/api/v1/projects/{id}/plan/changes", {
          params: { path: { id: projectId } },
          headers: { "Idempotency-Key": newUuid() },
          body: { revision: current.revision, reason, changes },
        });
        if (!response.data) throw new Error("保存计划变更失败");
        await refetchPlan();
        return response.data;
      } catch (error) {
        const failure = error as ApiFailure;
        if (failure.code === "revision_conflict") {
          await refetchPlan();
          const conflict = new Error(
            `${failure.message}（已刷新到最新修订，请核对后重试）`,
          ) as ApiFailure;
          conflict.code = "revision_conflict";
          throw conflict;
        }
        throw error;
      }
    },
    [projectId, refetchPlan],
  );

  const postBaseline = useCallback(
    async (force: boolean, reason: string): Promise<Models["BaselineResponse"]> => {
      const current = planRef.current;
      if (!current) throw new Error("计划尚未加载");
      try {
        const response = await api.POST("/api/v1/projects/{id}/plan/baselines", {
          params: { path: { id: projectId } },
          headers: { "Idempotency-Key": newUuid() },
          body: { revision: current.revision, reason, force },
        });
        if (!response.data) throw new Error("确认基线失败");
        await refetchPlan();
        return response.data;
      } catch (error) {
        const failure = error as ApiFailure;
        if (failure.code === "revision_conflict") {
          await refetchPlan();
          const conflict = new Error(
            `${failure.message}（已刷新到最新修订，请核对后重试）`,
          ) as ApiFailure;
          conflict.code = "revision_conflict";
          throw conflict;
        }
        throw error;
      }
    },
    [projectId, refetchPlan],
  );

  const setRowRef = useCallback((id: string, element: HTMLTableRowElement | null) => {
    if (element) rowRefs.current.set(id, element);
    else rowRefs.current.delete(id);
  }, []);

  const scrollToRow = useCallback((id: string) => {
    window.setTimeout(() => {
      rowRefs.current.get(id)?.scrollIntoView?.({ block: "center", behavior: "smooth" });
    }, 90);
  }, []);

  const revealItem = useCallback(
    (item: PlanItem, highlight = true) => {
      setFilters({ batch: "all", owner: "all", risk: "all", keyword: "" });
      setCollapsedInFilter(new Set());
      setExpanded((previous) => {
        const next = new Set(previous);
        const guard = new Set<string>();
        let cursor: string | null = item.parent_id ?? null;
        while (cursor && !guard.has(cursor)) {
          guard.add(cursor);
          next.add(cursor);
          cursor = tree.itemsById.get(cursor)?.parent_id ?? null;
        }
        if ((tree.childrenMap.get(item.id)?.length ?? 0) > 0) next.add(item.id);
        return next;
      });
      if (highlight) setHighlightId(item.id);
      scrollToRow(item.id);
    },
    [tree, scrollToRow],
  );

  const focusRisk = useCallback(
    (risk: PlanRisk) => {
      const target =
        tree.itemsById.get(risk.item_id) ??
        (risk.stage_id ? tree.itemsById.get(risk.stage_id) : undefined) ??
        items.find(
          (item) => risk.record_id && item.record_id === risk.record_id && item.item_type === "record",
        ) ??
        items.find((item) => risk.record_id && item.record_id === risk.record_id);
      if (target) revealItem(target);
    },
    [tree, items, revealItem],
  );

  const handleSaved = useCallback(
    (result: SaveResult) => {
      setDialog(null);
      setActionError(null);
      if (result.clearFilters) {
        setFilters({ batch: "all", owner: "all", risk: "all", keyword: "" });
        setCollapsedInFilter(new Set());
      }
      if (result.expand?.length) {
        setExpanded((previous) => {
          const next = new Set(previous);
          for (const id of result.expand ?? []) next.add(id);
          return next;
        });
      }
      if (result.highlight) {
        setHighlightId(result.highlight);
        scrollToRow(result.highlight);
      }
      if (result.message) setNotice(result.message);
    },
    [scrollToRow],
  );

  const closeDialog = useCallback(() => setDialog(null), []);

  // Opening a scope action replaces the include dialog (single modal at a time).
  const openScopeAdjust = useCallback((kind: "remove" | "carry", scope: PlanScope) => {
    setDialog((current) => {
      if (current?.kind !== "include") return current;
      return kind === "remove"
        ? { kind: "scope-remove", stage: current.stage, scope }
        : { kind: "scope-carry", stage: current.stage, scope };
    });
  }, []);

  // Cancelling a scope action returns to the include dialog with the stage's
  // latest snapshot (nothing was written on cancel).
  const closeScopeDialog = useCallback(() => {
    setDialog((current) => {
      if (current?.kind === "scope-remove" || current?.kind === "scope-carry") {
        return { kind: "include", stage: current.stage };
      }
      return null;
    });
  }, []);

  const handleDelete = async (item: PlanItem) => {
    setActionError(null);
    const current = planRef.current;
    if (!current) return;
    const accepted = await confirm({
      title: "删除计划项",
      description: `确定删除「${item.title}」吗？其子计划项与已纳入的交付范围会一并移出；已有流程运行与记录本身不会被删除。`,
      confirmText: "删除",
      destructive: true,
    });
    if (!accepted) return;
    let reason = "";
    if (current.baseline_revision != null) {
      const input = await prompt({
        title: "调整原因",
        description: `计划已确认基线 v${current.baseline_revision}，删除「${item.title}」须填写调整原因，并会记入变更历史。`,
        label: "调整原因",
        placeholder: "例如：客户确认缩减范围，移出该计划项",
        required: true,
        confirmText: "删除",
      });
      if (input == null) return;
      reason = input.trim();
    }
    try {
      await sendChanges(
        [{ op: "remove_item", item_id: item.id, removal_reason: reason || "移出计划项" }],
        reason || "删除计划项",
      );
      setHighlightId(null);
      setNotice(`已删除「${item.title}」`);
    } catch (error) {
      setActionError(errorMessage(error));
    }
  };

  const updateFilter = (key: keyof PlanFilters, value: string) => {
    // A new filter should re-expand matching ancestors rather than keep
    // manual collapses from the previous filter view.
    setCollapsedInFilter((previous) => (previous.size === 0 ? previous : new Set()));
    setFilters((previous) => ({ ...previous, [key]: value }));
  };
  const clearFilters = () => {
    setCollapsedInFilter((previous) => (previous.size === 0 ? previous : new Set()));
    setFilters({ batch: "all", owner: "all", risk: "all", keyword: "" });
  };
  const toggleRow = (row: PlanRowModel) => {
    if (!row.hasChildren) return;
    if (filterActive) setCollapsedInFilter((previous) => toggleSet(previous, row.item.id));
    else setExpanded((previous) => toggleSet(previous, row.item.id));
  };

  if (planQuery.isPending && !plan) return <Feedback error={null} loading />;
  if (planQuery.error && !plan) {
    return (
      <div className="plan-page">
        <Feedback error={planQuery.error} />
        <div className="plan-retry">
          <Button type="button" onClick={() => void planQuery.refetch()}>
            重新加载
          </Button>
        </div>
      </div>
    );
  }
  if (!plan) return <Feedback error={null} loading />;

  const canManage = plan.can_manage && !plan.archived;
  const empty = items.length === 0 && plan.risks.length === 0;
  const allExpanded = rows.every((row) => !row.hasChildren || row.expanded);
  const toggleAll = () => {
    const parentIds = new Set(tree.childrenMap.keys());
    parentIds.delete(ROOT_KEY);
    if (filterActive) setCollapsedInFilter(allExpanded ? parentIds : new Set());
    else setExpanded(allExpanded ? new Set() : parentIds);
  };

  return (
    <div className="plan-page">
      <header className="plan-hero">
        <div className="plan-title-row">
          <h1>项目计划</h1>
          <span
            className="plan-rev-badge"
            title={`${plan.project_name} · ${roleLabels[plan.role] ?? plan.role}`}
            data-testid="plan-revision"
          >
            修订 v{plan.revision}
          </span>
          <span
            className={plan.baseline_revision == null ? "plan-base-badge is-empty" : "plan-base-badge"}
            data-testid="plan-baseline"
          >
            {plan.baseline_revision == null ? "基线未确认" : `基线 v${plan.baseline_revision}`}
          </span>
          {plan.baseline_revision != null && (
            <span className="plan-change-count">基线后变更 {plan.summary.changes_since_baseline}</span>
          )}
          {plan.archived && <span className="tag">已归档</span>}
        </div>
        <div className="plan-hero-actions">
          {empty ? (
            <span className="plan-today" title={plan.timezone}>
              <CalendarDays size={16} />
              <time dateTime={plan.today}>{plan.today}</time>
            </span>
          ) : (
            canManage && <PlanCreateActions open={setDialog} />
          )}
          {(!empty || !canManage) && <PlanTools canManage={canManage} open={setDialog} />}
          <Button
            type="button"
            variant="outline"
            className="plan-refresh"
            onClick={() => void planQuery.refetch()}
            disabled={planQuery.isFetching}
            aria-label="刷新计划"
            title="刷新计划"
          >
            <RefreshCw size={15} className={planQuery.isFetching ? "plan-spin" : undefined} />
          </Button>
        </div>
      </header>

      {plan.archived && (
        <output className="plan-notice is-archived">
          <Info size={15} />
          <span>项目已归档，项目计划只读：不能修改计划项、交付范围或确认基线，仍可查看历史版本。</span>
        </output>
      )}
      {plan.template_upgraded && (
        <output className="plan-notice is-warn">
          <TriangleAlert size={15} />
          <span>
            模板已升级：当前计划基于模板 v{plan.template_version} 的快照，项目模板现为 v
            {plan.current_template_version}。请核对流程节点与运行范围的映射，必要时重新排期或重新关联。
          </span>
        </output>
      )}
      {plan.visibility.partial && (
        <output className="plan-notice is-warn">
          <Info size={15} />
          <span>
            {plan.visibility.note || "部分交付记录不可见，统计与风险仅按当前可见范围展示。"}
            （隐藏计划项 {plan.visibility.hidden_items} 个，隐藏必需范围{" "}
            {plan.visibility.hidden_required_scopes} 个）
          </span>
        </output>
      )}
      {actionError && (
        <div className="plan-action-error" role="alert">
          <Feedback error={actionError} />
          <Button type="button" variant="outline" onClick={() => setActionError(null)}>
            关闭提示
          </Button>
        </div>
      )}
      {notice && (
        <output className="plan-notice is-success">
          <CircleCheck size={15} />
          <span>{notice}</span>
        </output>
      )}

      {empty ? (
        <>
          <section className="plan-start" aria-label="计划引导">
            <div className="plan-start-copy">
              <h2>{canManage ? "从第一个阶段开始" : "暂无可见的计划项"}</h2>
              <p>
                {canManage ? (
                  <>
                    按阶段拆分工作，用里程碑标记关键日期。
                    <br />
                    在甘特图中查看排期，跟踪进度和风险。
                  </>
                ) : (
                  "项目阶段、里程碑和排期将在这里展示。"
                )}
              </p>
              {canManage && <PlanCreateActions open={setDialog} />}
            </div>
            <img src={planIllustration} alt="" width="520" height="320" />
          </section>
          {canManage && (
            <section className="plan-tool-section" aria-label="计划工具">
              <h2>计划工具</h2>
              <PlanTools canManage={canManage} open={setDialog} cards />
            </section>
          )}
        </>
      ) : (
        <>
          <PlanSummary summary={plan.summary} />
          <section className="plan-toolbar" aria-label="计划筛选">
            <div className="plan-search">
              <Search size={15} aria-hidden="true" />
              <input
                type="search"
                aria-label="关键词筛选"
                placeholder="搜索计划项、记录或负责人"
                value={filters.keyword}
                onChange={(event) => updateFilter("keyword", event.target.value)}
              />
            </div>
            <select
              aria-label="批次筛选"
              value={filters.batch}
              onChange={(event) => updateFilter("batch", event.target.value)}
            >
              <option value="all">全部批次</option>
              {batchOptions.map((batch) => (
                <option key={batch.id} value={batch.id}>
                  {batch.title}
                </option>
              ))}
            </select>
            <select
              aria-label="负责人筛选"
              value={filters.owner}
              onChange={(event) => updateFilter("owner", event.target.value)}
            >
              <option value="all">全部负责人</option>
              {ownerOptions.map((owner) => (
                <option key={owner.id} value={owner.id}>
                  {owner.name}
                </option>
              ))}
            </select>
            <select
              aria-label="风险筛选"
              value={filters.risk}
              onChange={(event) => updateFilter("risk", event.target.value)}
            >
              {RISK_FILTERS.map((risk) => (
                <option key={risk.value} value={risk.value}>
                  {risk.label}
                </option>
              ))}
            </select>
            {filterActive && (
              <Button
                type="button"
                variant="ghost"
                className="plan-clear-filters"
                onClick={clearFilters}
              >
                <X size={14} /> 清除筛选
              </Button>
            )}
            {filterActive && (
              <span className="plan-filter-count muted">
                显示 {rows.length} / {items.length} 项
              </span>
            )}
          </section>

          <div className="plan-board">
            <section className="plan-card plan-table-card" aria-label="计划明细">
              <div className="plan-card-head">
                <div className="plan-card-title">
                  <h3>
                    <ListChecks size={17} />
                    计划明细 <span className="plan-count">{rows.length}</span>
                  </h3>
                </div>
                {rows.some((row) => row.hasChildren) && (
                  <button type="button" className="plan-toggle-tree" onClick={toggleAll}>
                    {allExpanded ? "收起全部" : "展开全部"}
                  </button>
                )}
              </div>
              {rows.length === 0 ? (
                <p className="plan-gantt-empty">没有符合当前筛选条件的计划项。</p>
              ) : (
                <div className="plan-table-scroll">
                  <table className="plan-table">
                    <thead>
                      <tr>
                        <th scope="col">计划项</th>
                        <th scope="col">日期</th>
                        <th scope="col">负责人</th>
                        <th scope="col">进度</th>
                        <th scope="col">状态</th>
                        <th scope="col" className="plan-actions-head">
                          操作
                        </th>
                      </tr>
                    </thead>
                    <tbody>
                      {rows.map((row) => (
                        <PlanTableRow
                          key={row.item.id}
                          row={row}
                          owner={ownerNameFor(row.item, members)}
                          canManage={canManage}
                          highlighted={highlightId === row.item.id}
                          onToggle={toggleRow}
                          onEdit={(item) => setDialog({ kind: "edit", item })}
                          onDelete={(item) => void handleDelete(item)}
                          onInclude={(item) => setDialog({ kind: "include", stage: item })}
                          onNodes={(item) => setDialog({ kind: "nodes", stage: item })}
                          onCopyStage={(item) => setDialog({ kind: "copy", stage: item })}
                          onSchedule={(item) => setDialog({ kind: "schedule", item })}
                          setRowRef={setRowRef}
                        />
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </section>

            <PlanGanttCard
              key={projectId}
              rows={rows}
              allItems={items}
              today={plan.today}
              ownerName={(item) => ownerNameFor(item, members)}
              highlightId={highlightId}
              onHighlight={(id) => {
                setHighlightId(id);
                scrollToRow(id);
              }}
            />
          </div>

          <section className="plan-card plan-risks" aria-label="风险与提示">
            <div className="plan-risks-head">
              <div className="plan-card-title">
                <h3>
                  <TriangleAlert size={17} />
                  风险与提示 <span className="plan-count">{risks.length}</span>
                </h3>
                {risks.length > 0 && <p className="muted text-xs">点击风险定位到对应的计划项</p>}
              </div>
              {filterActive && (
                <span className="muted text-xs">
                  已按当前筛选显示 {risks.length} / {plan.risks.length} 条
                </span>
              )}
            </div>
            {risks.length === 0 ? (
              <p className="plan-risks-empty">
                {plan.risks.length === 0 ? "当前未发现风险或待完善项。" : "当前筛选条件下没有风险提示。"}
              </p>
            ) : (
              <div className="plan-risk-list">
                {risks.map((risk, index) => {
                  const recordId = risk.record_id ?? tree.itemsById.get(risk.item_id)?.record_id ?? null;
                  const option = recordId
                    ? plan.record_options.find((item) => item.id === recordId)
                    : undefined;
                  const recordItem = recordId
                    ? items.find((item) => item.record_id === recordId && item.record_view_key)
                    : undefined;
                  const viewKey = option?.view_key ?? recordItem?.record_view_key ?? null;
                  const link =
                    viewKey && recordId
                      ? `/projects/${projectId}/views/${viewKey}?record=${recordId}`
                      : null;
                  return (
                    <div
                      key={`${risk.item_id}-${risk.kind}-${risk.record_id ?? ""}-${index}`}
                      className={`plan-risk${risk.severity === "blocker" ? " is-blocker" : ""}`}
                      data-risk-kind={risk.kind}
                    >
                      <button
                        type="button"
                        className="plan-risk-main"
                        title="定位到计划项"
                        onClick={() => focusRisk(risk)}
                      >
                        <span className="plan-risk-top">
                          <span
                            className={`plan-risk-sev${risk.severity === "blocker" ? " is-blocker" : " is-warning"}`}
                          >
                            {risk.severity === "blocker" ? "阻塞" : "预警"}
                          </span>
                          <span className="plan-risk-kind">{riskKindLabel(risk.kind)}</span>
                          <span className="plan-risk-kind">· {risk.item_title}</span>
                        </span>
                        <span className="plan-risk-msg">{risk.message}</span>
                        {(risk.date ||
                          (risk.overflow_days != null && risk.overflow_days > 0) ||
                          risk.downstream_date) && (
                          <span className="plan-risk-meta">
                            {risk.date && <span>日期 {risk.date}</span>}
                            {risk.overflow_days != null && risk.overflow_days > 0 && (
                              <span>超出 {risk.overflow_days} 天</span>
                            )}
                            {risk.downstream_date && <span>影响 {risk.downstream_date}</span>}
                          </span>
                        )}
                      </button>
                      {link && (
                        <Link
                          to={link}
                          className="plan-risk-open"
                          title={`打开记录：${option?.title ?? risk.item_title}`}
                        >
                          <ExternalLink size={12} /> 打开记录
                        </Link>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        </>
      )}

      {dialog?.kind === "create" && (
        <CreateItemDialog
          plan={plan}
          itemType={dialog.itemType}
          sendChanges={sendChanges}
          onClose={closeDialog}
          onSaved={handleSaved}
        />
      )}
      {dialog?.kind === "edit" && (
        <EditItemDialog
          plan={plan}
          item={dialog.item}
          tree={tree}
          sendChanges={sendChanges}
          onClose={closeDialog}
          onSaved={handleSaved}
        />
      )}
      {dialog?.kind === "include" && (
        <IncludeRecordsDialog
          plan={plan}
          stage={dialog.stage}
          projectId={projectId}
          sendChanges={sendChanges}
          onClose={closeDialog}
          onSaved={handleSaved}
          onAdjustScope={openScopeAdjust}
        />
      )}
      {dialog?.kind === "nodes" && (
        <KeyNodesDialog
          plan={plan}
          stage={dialog.stage}
          sendChanges={sendChanges}
          onClose={closeDialog}
          onSaved={handleSaved}
        />
      )}
      {dialog?.kind === "schedule" && (
        <ScheduleDialog
          plan={plan}
          item={dialog.item}
          sendChanges={sendChanges}
          onClose={closeDialog}
          onSaved={handleSaved}
        />
      )}
      {dialog?.kind === "baseline" && (
        <BaselineDialog
          plan={plan}
          postBaseline={postBaseline}
          onClose={closeDialog}
          onSaved={handleSaved}
        />
      )}
      {dialog?.kind === "history" && (
        <HistoryDialog plan={plan} projectId={projectId} onClose={closeDialog} />
      )}
      {dialog?.kind === "autoplan" && (
        <AutoPlanDialog
          plan={plan}
          sendChanges={sendChanges}
          onClose={closeDialog}
          onSaved={handleSaved}
        />
      )}
      {dialog?.kind === "copy" && (
        <CopyStageDialog
          plan={plan}
          stage={dialog.stage}
          sendChanges={sendChanges}
          onClose={closeDialog}
          onSaved={handleSaved}
        />
      )}
      {dialog?.kind === "scope-remove" && (
        <RemoveScopeDialog
          plan={plan}
          stage={dialog.stage}
          scope={dialog.scope}
          sendChanges={sendChanges}
          onClose={closeScopeDialog}
          onSaved={handleSaved}
        />
      )}
      {dialog?.kind === "scope-carry" && (
        <CarryScopeDialog
          plan={plan}
          stage={dialog.stage}
          scope={dialog.scope}
          sendChanges={sendChanges}
          onClose={closeScopeDialog}
          onSaved={handleSaved}
        />
      )}
    </div>
  );
}

/* -------------------------------------------------------------------------- */
/* Shared dialog building blocks                                              */
/* -------------------------------------------------------------------------- */

function PlanDialogFrame({
  title,
  description,
  wide,
  onClose,
  children,
}: {
  title: string;
  description?: ReactNode;
  wide?: "wide" | "xl";
  onClose: () => void;
  children: ReactNode;
}) {
  const className = `plan-dialog${wide === "xl" ? " plan-dialog-xl" : wide === "wide" ? " plan-dialog-wide" : ""}`;
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <DialogContent className={className}>
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          {description && <DialogDescription>{description}</DialogDescription>}
        </DialogHeader>
        {children}
      </DialogContent>
    </Dialog>
  );
}

function Field({
  label,
  required,
  hint,
  children,
  className,
}: {
  label: ReactNode;
  required?: boolean;
  hint?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  const controlId = useId();
  const control = isValidElement(children)
    ? cloneElement(children as ReactElement<{ id?: string }>, { id: controlId })
    : children;
  return (
    <div className={`plan-field${className ? ` ${className}` : ""}`}>
      <label className="plan-field-label" htmlFor={controlId}>
        <span className="plan-field-text">
          {label}
          {required && (
            <span className="plan-field-req" aria-hidden="true">
              {" "}
              *
            </span>
          )}
        </span>
        {control}
      </label>
      {hint && <span className="plan-field-hint">{hint}</span>}
    </div>
  );
}

function ReasonField({
  baseline,
  value,
  onChange,
}: {
  baseline: number | null | undefined;
  value: string;
  onChange: (value: string) => void;
}) {
  if (baseline == null) return null;
  return (
    <Field
      label="调整原因"
      required
      className="span-2"
      hint={`计划已确认基线 v${baseline}，调整已确认计划须填写原因，并会记入变更历史。`}
    >
      <input
        value={value}
        onChange={(event) => onChange(event.target.value)}
        placeholder="说明本次调整的原因"
        autoComplete="off"
      />
    </Field>
  );
}

function OwnerSelect({
  value,
  onChange,
  members,
  placeholder = "未指定",
  ariaLabel,
  id,
}: {
  value: string;
  onChange: (value: string) => void;
  members: PlanMember[];
  placeholder?: string;
  ariaLabel?: string;
  id?: string;
}) {
  return (
    <select
      id={id}
      value={value}
      aria-label={ariaLabel}
      onChange={(event) => onChange(event.target.value)}
    >
      <option value="">{placeholder}</option>
      {members.map((member) => (
        <option key={member.id} value={member.id} disabled={!member.active}>
          {member.name}
          {member.role ? ` · ${roleLabels[member.role] ?? member.role}` : ""}
          {member.active ? "" : "（已停用）"}
        </option>
      ))}
    </select>
  );
}

function PredecessorPicker({
  items,
  excludedIds,
  selected,
  onChange,
}: {
  items: PlanItem[];
  excludedIds: Set<string>;
  selected: string[];
  onChange: (ids: string[]) => void;
}) {
  const [query, setQuery] = useState("");
  const keyword = query.trim().toLowerCase();
  const available = items.filter((item) => !excludedIds.has(item.id));
  const filtered = keyword
    ? available.filter(
        (item) =>
          item.title.toLowerCase().includes(keyword) ||
          typeLabel(item.item_type).includes(keyword) ||
          item.item_type === keyword,
      )
    : available;
  return (
    <div className="plan-field span-2">
      <span className="plan-field-text">前置项</span>
      <input
        type="search"
        aria-label="搜索前置项"
        placeholder="搜索计划项后勾选；当前项将在所选前置项完成后开始"
        value={query}
        onChange={(event) => setQuery(event.target.value)}
      />
      <fieldset className="plan-picker" aria-label="前置项">
        {filtered.length === 0 && <span className="plan-picker-empty">没有匹配的计划项</span>}
        {filtered.map((item) => (
          <label className="plan-check-row" key={item.id}>
            <input
              type="checkbox"
              checked={selected.includes(item.id)}
              onChange={(event) => {
                if (event.target.checked) onChange([...selected, item.id]);
                else onChange(selected.filter((id) => id !== item.id));
              }}
            />
            <span className={`plan-type type-${item.item_type}`}>{typeLabel(item.item_type)}</span>
            <span className="plan-check-item-title">{item.title}</span>
            {item.planned_start && <span className="plan-check-date">{item.planned_start}</span>}
          </label>
        ))}
      </fieldset>
      <span className="plan-field-hint">
        已选 {selected.length} 项。前置项完成后再开始当前项；循环依赖会被后端拒绝。
      </span>
    </div>
  );
}

/* -------------------------------------------------------------------------- */
/* Create stage / milestone                                                   */
/* -------------------------------------------------------------------------- */

function CreateItemDialog({
  plan,
  itemType,
  sendChanges,
  onClose,
  onSaved,
}: DialogBaseProps & { itemType: "stage" | "milestone"; sendChanges: ChangeSender }) {
  const isStage = itemType === "stage";
  const label = isStage ? "阶段" : "里程碑";
  const baseline = plan.baseline_revision ?? null;
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [plannedStart, setPlannedStart] = useState("");
  const [plannedEnd, setPlannedEnd] = useState("");
  const [owner, setOwner] = useState("");
  const [batchRef, setBatchRef] = useState("");
  const [predecessors, setPredecessors] = useState<string[]>([]);
  const [completionBasis, setCompletionBasis] = useState("");
  const [voucherRef, setVoucherRef] = useState("");
  const [reason, setReason] = useState("");
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    setError(null);
    const trimmedTitle = title.trim();
    if (!trimmedTitle) {
      setError(new Error("请填写标题"));
      return;
    }
    if (plannedStart && plannedEnd && plannedEnd < plannedStart) {
      setError(new Error("计划结束日期不能早于开始日期"));
      return;
    }
    if (baseline != null && !reason.trim()) {
      setError(new Error("调整已确认计划须填写原因"));
      return;
    }
    setBusy(true);
    try {
      const id = newUuid();
      const item: PlanItemInput = {
        id,
        item_type: itemType,
        title: trimmedTitle,
        planned_start: plannedStart || null,
        planned_end: plannedEnd || null,
        owner_membership_id: owner || null,
        predecessor_ids: predecessors,
      };
      if (description.trim()) item.description = description.trim();
      if (completionBasis.trim()) item.completion_basis = completionBasis.trim();
      if (isStage) item.batch_ref = batchRef || null;
      if (!isStage && voucherRef.trim()) item.voucher_ref = voucherRef.trim();
      await sendChanges(
        [{ op: "upsert_item", item }],
        reason.trim() || `新建${label}「${trimmedTitle}」`,
      );
      onSaved({
        expand: isStage ? [id] : undefined,
        highlight: id,
        message: `已新建${label}「${trimmedTitle}」`,
        clearFilters: true,
      });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <PlanDialogFrame
      title={`新建${label}`}
      description={
        isStage
          ? "创建后可纳入记录、添加关键节点。工期按北京时间计算，包含起止当天。"
          : "标记签约、部署或验收等关键日期，可附上完成凭证。"
      }
      onClose={onClose}
    >
      <form className="plan-form" onSubmit={submit}>
        <div className="plan-form-grid">
          <Field label="标题" required className="span-2">
            <input
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              maxLength={120}
              placeholder={isStage ? "例如：首批 · 需求与研发" : "例如：合同签约"}
            />
          </Field>
          <Field label="计划开始">
            <input
              type="date"
              value={plannedStart}
              onChange={(event) => setPlannedStart(event.target.value)}
            />
          </Field>
          <Field label="计划结束">
            <input
              type="date"
              value={plannedEnd}
              onChange={(event) => setPlannedEnd(event.target.value)}
            />
          </Field>
          <Field label="负责人" className={isStage && !plan.batches.length ? "span-2" : undefined}>
            <OwnerSelect value={owner} onChange={setOwner} members={plan.members} placeholder="未指定" />
          </Field>
          {isStage && plan.batches.length > 0 && (
            <Field label="批次" hint="也可以在纳入记录时带入批次。">
              <select value={batchRef} onChange={(event) => setBatchRef(event.target.value)}>
                <option value="">不指定批次</option>
                {plan.batches.map((batch) => (
                  <option key={batch.id} value={batch.id}>
                    {batch.title}
                  </option>
                ))}
              </select>
            </Field>
          )}
          {!isStage && (
            <Field label="凭证引用" hint="完成里程碑时需核对的凭证，例如双方签署文件。">
              <input
                value={voucherRef}
                onChange={(event) => setVoucherRef(event.target.value)}
                placeholder="例如：双方签署凭证"
              />
            </Field>
          )}
          <Field label="完成依据" className="span-2">
            <input
              value={completionBasis}
              onChange={(event) => setCompletionBasis(event.target.value)}
              placeholder={isStage ? "例如：本批必需需求全部验证通过" : "例如：取得双方签署的验收单"}
            />
          </Field>
          <Field label="描述" className="span-2">
            <textarea
              rows={2}
              value={description}
              onChange={(event) => setDescription(event.target.value)}
              placeholder="可选说明…"
            />
          </Field>
          {plan.items.length > 0 && (
            <PredecessorPicker
              items={plan.items}
              excludedIds={new Set()}
              selected={predecessors}
              onChange={setPredecessors}
            />
          )}
          <ReasonField baseline={baseline} value={reason} onChange={setReason} />
        </div>
        <Feedback error={error} />
        <DialogFooter className="plan-create-footer">
          <Button type="button" variant="outline" onClick={onClose}>
            取消
          </Button>
          <Button type="submit" disabled={busy}>
            {busy ? "保存中…" : "保存"}
          </Button>
        </DialogFooter>
      </form>
    </PlanDialogFrame>
  );
}

/* -------------------------------------------------------------------------- */
/* Edit any item (stage / milestone / record / node)                          */
/* -------------------------------------------------------------------------- */

function EditItemDialog({
  plan,
  item,
  tree,
  sendChanges,
  onClose,
  onSaved,
}: DialogBaseProps & { item: PlanItem; tree: PlanTree; sendChanges: ChangeSender }) {
  const baseline = plan.baseline_revision ?? null;
  const [title, setTitle] = useState(item.title);
  const [description, setDescription] = useState(item.description);
  const [plannedStart, setPlannedStart] = useState(item.planned_start ?? "");
  const [plannedEnd, setPlannedEnd] = useState(item.planned_end ?? "");
  const [expectedEnd, setExpectedEnd] = useState(item.expected_end ?? "");
  const [owner, setOwner] = useState(item.owner_membership_id ?? "");
  const [locked, setLocked] = useState(item.locked);
  const [planDays, setPlanDays] = useState(item.plan_days == null ? "" : String(item.plan_days));
  const [voucherRef, setVoucherRef] = useState(item.voucher_ref);
  const [completionBasis, setCompletionBasis] = useState(item.completion_basis);
  const [predecessors, setPredecessors] = useState<string[]>(() => [...item.predecessor_ids]);
  const [reason, setReason] = useState("");
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);
  const excluded = useMemo(() => {
    const set = descendantIdsOf(tree, item.id);
    set.add(item.id);
    return set;
  }, [tree, item.id]);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    setError(null);
    const trimmedTitle = title.trim();
    if (!trimmedTitle) {
      setError(new Error("请填写标题"));
      return;
    }
    if (trimmedTitle.length > 120) {
      setError(new Error("标题应为 1 到 120 个字符"));
      return;
    }
    if (plannedStart && plannedEnd && plannedEnd < plannedStart) {
      setError(new Error("计划结束日期不能早于开始日期"));
      return;
    }
    let nextPlanDays: number | null = null;
    if (planDays.trim() !== "") {
      const parsed = Number(planDays);
      if (!Number.isInteger(parsed) || parsed < 1 || parsed > 365) {
        setError(new Error("工期须为 1 到 365 的整数工作日"));
        return;
      }
      nextPlanDays = parsed;
    }
    if (baseline != null && !reason.trim()) {
      setError(new Error("调整已确认计划须填写原因"));
      return;
    }
    const patch: PlanItemInput = { id: item.id };
    if (trimmedTitle !== item.title) patch.title = trimmedTitle;
    if (description !== item.description) patch.description = description;
    if (plannedStart !== (item.planned_start ?? "")) patch.planned_start = plannedStart || null;
    if (plannedEnd !== (item.planned_end ?? "")) patch.planned_end = plannedEnd || null;
    if (expectedEnd !== (item.expected_end ?? "")) patch.expected_end = expectedEnd || null;
    if (owner !== (item.owner_membership_id ?? "")) patch.owner_membership_id = owner || null;
    if (locked !== item.locked) patch.locked = locked;
    if (nextPlanDays !== (item.plan_days ?? null)) patch.plan_days = nextPlanDays;
    if (voucherRef !== item.voucher_ref) patch.voucher_ref = voucherRef;
    if (completionBasis !== item.completion_basis) patch.completion_basis = completionBasis;
    const samePredecessors =
      [...predecessors].sort().join(",") === [...item.predecessor_ids].sort().join(",");
    if (!samePredecessors) patch.predecessor_ids = predecessors;
    if (Object.keys(patch).length <= 1) {
      setError(new Error("没有需要保存的修改"));
      return;
    }
    setBusy(true);
    try {
      await sendChanges(
        [{ op: "upsert_item", item: patch }],
        reason.trim() || `编辑${typeLabel(item.item_type)}「${trimmedTitle}」`,
      );
      onSaved({ highlight: item.id, message: `已保存「${trimmedTitle}」` });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <PlanDialogFrame
      title={`编辑${typeLabel(item.item_type)}`}
      description={`「${item.title}」 · 仅提交发生变化的字段；计划日期不覆盖记录的实际办理时限。`}
      onClose={onClose}
    >
      <form className="plan-form" onSubmit={submit}>
        <div className="plan-form-grid">
          <Field label="标题" required className="span-2">
            <input value={title} onChange={(event) => setTitle(event.target.value)} maxLength={120} />
          </Field>
          <Field label="描述" className="span-2">
            <textarea
              rows={2}
              value={description}
              onChange={(event) => setDescription(event.target.value)}
              placeholder="可选说明…"
            />
          </Field>
          <Field label="计划开始">
            <input
              type="date"
              value={plannedStart}
              onChange={(event) => setPlannedStart(event.target.value)}
            />
          </Field>
          <Field label="计划结束">
            <input
              type="date"
              value={plannedEnd}
              onChange={(event) => setPlannedEnd(event.target.value)}
            />
          </Field>
          <Field label="预计结束" hint="负责人可更新预计日期；留空表示不设置预计结束。">
            <input
              type="date"
              value={expectedEnd}
              onChange={(event) => setExpectedEnd(event.target.value)}
            />
          </Field>
          <Field label="负责人">
            <OwnerSelect value={owner} onChange={setOwner} members={plan.members} placeholder="未指定" />
          </Field>
          <Field label="工期（工作日）" hint="留空表示不设置；自动排期按租户日历推算。">
            <input
              type="number"
              min={1}
              max={365}
              step={1}
              value={planDays}
              onChange={(event) => setPlanDays(event.target.value)}
              placeholder="例如：2"
            />
          </Field>
          <div className="plan-field">
            <label className="plan-check-label">
              <input
                type="checkbox"
                checked={locked}
                onChange={(event) => setLocked(event.target.checked)}
              />
              <span>锁定计划日期</span>
            </label>
            <span className="plan-field-hint">锁定后自动排期不会改动该计划项的日期。</span>
          </div>
          <Field label="完成依据">
            <input
              value={completionBasis}
              onChange={(event) => setCompletionBasis(event.target.value)}
              placeholder="例如：本批必需需求全部验证通过"
            />
          </Field>
          <Field label="凭证引用" hint="里程碑完成时需核对的凭证。">
            <input
              value={voucherRef}
              onChange={(event) => setVoucherRef(event.target.value)}
              placeholder="例如：双方签署凭证"
            />
          </Field>
          <PredecessorPicker
            items={plan.items}
            excludedIds={excluded}
            selected={predecessors}
            onChange={setPredecessors}
          />
          <ReasonField baseline={baseline} value={reason} onChange={setReason} />
        </div>
        <Feedback error={error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            取消
          </Button>
          <Button type="submit" disabled={busy}>
            {busy ? "保存中…" : "保存"}
          </Button>
        </DialogFooter>
      </form>
    </PlanDialogFrame>
  );
}

/* -------------------------------------------------------------------------- */
/* Include delivery records into a stage                                      */
/* -------------------------------------------------------------------------- */

function ScopeList({
  stage,
  projectId,
  canAdjust,
  onRemoveScope,
  onCarryScope,
}: {
  stage: PlanItem;
  projectId: string;
  canAdjust: boolean;
  onRemoveScope: (scope: PlanScope) => void;
  onCarryScope: (scope: PlanScope) => void;
}) {
  const scopes = useMemo(
    () =>
      [...stage.scopes].sort(
        (left, right) =>
          Number(right.active) - Number(left.active) ||
          (right.included_at ?? "").localeCompare(left.included_at ?? ""),
      ),
    [stage.scopes],
  );
  const activeCount = scopes.filter((scope) => scope.active).length;
  return (
    <div className="plan-scope-section">
      <div className="plan-scope-head">
        <h4>本阶段已纳入范围</h4>
        <span className="muted text-xs">
          {activeCount} 生效 / {scopes.length} 合计
        </span>
      </div>
      {scopes.length === 0 ? (
        <p className="plan-diff-empty">尚未纳入任何交付记录。</p>
      ) : (
        <div className="plan-scope-list">
          {scopes.map((scope) => (
            <div
              key={scope.id}
              className={`plan-scope-row${scope.active ? "" : " is-inactive"}`}
              data-scope-state={scope.active ? "active" : "inactive"}
            >
              <div className="plan-scope-main">
                <span className={`plan-scope-state${scope.active ? " is-active" : " is-inactive"}`}>
                  {scope.active ? "生效中" : "已移出"}
                </span>
                <span className={`plan-type type-record`}>{scope.record_title}</span>
                {scope.required ? (
                  <span className="plan-risk-chip is-warning">必需</span>
                ) : (
                  <span className="plan-risk-chip is-more">可选</span>
                )}
                <Link
                  to={`/projects/${projectId}/views/${scope.record_view_key}?record=${scope.record_id}`}
                  className="plan-risk-open"
                  title={`打开记录：${scope.record_title}`}
                >
                  <ExternalLink size={12} /> 查看记录
                </Link>
                {scope.active && canAdjust && (
                  <span className="plan-scope-actions">
                    <button
                      type="button"
                      className="plan-scope-action"
                      onClick={() => onRemoveScope(scope)}
                    >
                      移出范围
                    </button>
                    <button
                      type="button"
                      className="plan-scope-action"
                      onClick={() => onCarryScope(scope)}
                    >
                      结转到其他阶段
                    </button>
                  </span>
                )}
              </div>
              <div className="plan-scope-meta">
                <span>
                  {scope.flow_name ?? "未指定流程"} · {scope.range_name ?? "全程"}
                </span>
                <span>
                  记录 v{scope.record_revision} · 确认版本 {scope.confirmed_version}
                </span>
                <span>范围状态 {stateLabel(scope.state)}</span>
                <span>
                  纳入：{scope.included_by_name || "—"} · {formatTime(scope.included_at)}
                </span>
                {scope.included_voucher && <span>纳入凭证：{scope.included_voucher}</span>}
                {scope.record_item_title && <span>计划项：{scope.record_item_title}</span>}
              </div>
              {!scope.active && (
                <div className="plan-scope-removal">
                  移出：{scope.removed_by_name || "—"} · {formatTime(scope.removed_at)}
                  {scope.removal_reason ? ` · 原因：${scope.removal_reason}` : ""}
                  {scope.removal_voucher ? ` · 凭证：${scope.removal_voucher}` : ""}
                </div>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function IncludeRecordsDialog({
  plan,
  stage,
  projectId,
  sendChanges,
  onClose,
  onSaved,
  onAdjustScope,
}: DialogBaseProps & {
  stage: PlanItem;
  projectId: string;
  sendChanges: ChangeSender;
  onAdjustScope: (kind: "remove" | "carry", scope: PlanScope) => void;
}) {
  const flows = plan.template.flows;
  const baseline = plan.baseline_revision ?? null;
  const options = useMemo(
    () =>
      plan.record_options.filter(
        (option) => option.view_key !== "batches" && !option.view_name.includes("批次"),
      ),
    [plan.record_options],
  );
  const [query, setQuery] = useState("");
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [flowKey, setFlowKey] = useState(flows[0]?.key ?? "");
  const [rangeKey, setRangeKey] = useState(() => defaultRangeForView(flows[0]));
  const [rangeTouched, setRangeTouched] = useState(false);
  const [required, setRequired] = useState(true);
  const [owner, setOwner] = useState("");
  const [voucher, setVoucher] = useState("");
  const [reason, setReason] = useState("");
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);
  const flow = resolveFlow(plan, flowKey);
  const range = resolveRange(flow, rangeKey);
  const keyword = query.trim().toLowerCase();
  const filteredOptions = keyword
    ? options.filter((option) =>
        [option.title, option.view_name, option.view_key, option.confirmed_version]
          .filter(Boolean)
          .join(" ")
          .toLowerCase()
          .includes(keyword),
      )
    : options;
  const selectedOptions = options.filter((option) => selectedIds.includes(option.id));
  const activeScopeRecords = new Set(
    stage.scopes.filter((scope) => scope.active).map((scope) => scope.record_id),
  );

  function toggleOption(option: PlanRecordOption) {
    const next = selectedIds.includes(option.id)
      ? selectedIds.filter((id) => id !== option.id)
      : [...selectedIds, option.id];
    setSelectedIds(next);
    setError(null);
    if (!rangeTouched) {
      const first = options.find((item) => item.id === next[0]);
      setRangeKey(defaultRangeForView(resolveFlow(plan, flowKey), first?.view_key, first?.view_name));
    }
  }

  function changeFlow(value: string) {
    setFlowKey(value);
    const nextFlow = flows.find((item) => item.key === value);
    const first = options.find((item) => item.id === selectedIds[0]);
    setRangeKey(defaultRangeForView(nextFlow, first?.view_key, first?.view_name));
    setRangeTouched(false);
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    setError(null);
    if (selectedOptions.length === 0) {
      setError(new Error("请至少选择一条要纳入的交付记录"));
      return;
    }
    if (!flow || !range) {
      setError(new Error("模板没有可用的流程或运行范围，无法纳入记录"));
      return;
    }
    if (baseline != null && !reason.trim()) {
      setError(new Error("调整已确认计划须填写原因"));
      return;
    }
    setBusy(true);
    try {
      const scopes: Models["ScopeInput"][] = selectedOptions.map((option) => ({
        record_id: option.id,
        record_revision: option.revision,
        confirmed_version: option.confirmed_version,
        flow_key: flow.key,
        range_key: range.key,
        required,
        owner_membership_id: owner || null,
        included_voucher: voucher.trim(),
      }));
      await sendChanges(
        [{ op: "include_scopes", stage_item_id: stage.id, scopes }],
        reason.trim() || `向「${stage.title}」纳入 ${scopes.length} 条交付记录`,
      );
      onSaved({
        expand: [stage.id],
        highlight: stage.id,
        message: `已向阶段「${stage.title}」纳入 ${scopes.length} 条交付记录`,
      });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <PlanDialogFrame
      title="纳入记录"
      wide="wide"
      description={`将交付记录纳入阶段「${stage.title}」。可一次勾选多条记录批量纳入；只会影响当前阶段（按其批次归属），不会改变其他阶段、其他批次或其他项目。`}
      onClose={onClose}
    >
      <form className="plan-form" onSubmit={submit}>
        <div className="plan-record-picker-wrap">
          <div className="plan-search plan-search-inline">
            <Search size={14} aria-hidden="true" />
            <input
              type="search"
              aria-label="搜索记录"
              placeholder="按标题、视图或版本搜索可纳入记录"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
          </div>
          <fieldset className="plan-record-picker" aria-label="可纳入的交付记录">
            {filteredOptions.length === 0 && <p className="plan-picker-empty">没有匹配的可纳入记录。</p>}
            {filteredOptions.map((option) => {
              const checked = selectedIds.includes(option.id);
              return (
                <label key={option.id} className={`plan-record-option${checked ? " is-checked" : ""}`}>
                  <input
                    type="checkbox"
                    checked={checked}
                    aria-label={option.title}
                    onChange={() => toggleOption(option)}
                  />
                  <span className="plan-record-main">
                    <span className="plan-record-title">{option.title}</span>
                    <span className="plan-record-meta">
                      <span className="plan-type type-record">{option.view_name}</span>
                      <span>v{option.revision}</span>
                      <span>确认版本 {option.confirmed_version}</span>
                      <span>计划 {option.planned_date ?? "未定"}</span>
                      <span>状态 {option.status}</span>
                      {activeScopeRecords.has(option.id) && (
                        <span className="plan-risk-chip is-warning">已纳入，将按所选版本更新</span>
                      )}
                    </span>
                  </span>
                </label>
              );
            })}
          </fieldset>
          <span className="plan-field-hint">
            共 {filteredOptions.length} 条可选记录，已选 {selectedIds.length} 条。
          </span>
        </div>
        <div className="plan-callout is-info">
          <Info size={14} />
          <span>
            一次纳入多条记录即批量纳入。所有所选记录使用下方同一流程与完成范围；若需不同范围，请分批纳入。同一阶段同一记录只保留一个生效版本，重新纳入会更新版本并保留原版本历史。
          </span>
        </div>
        <div className="plan-form-grid">
          <Field label="流程" hint="所选记录将按此流程的完成范围统计。">
            <select
              value={flowKey}
              onChange={(event) => changeFlow(event.target.value)}
              disabled={flows.length === 0}
            >
              {flows.map((item) => (
                <option key={item.key} value={item.key}>
                  {item.name}
                </option>
              ))}
            </select>
          </Field>
          <Field
            label="完成范围"
            hint={
              rangeTouched
                ? "已手动选择完成范围。"
                : "默认按首个所选记录的视图匹配范围；未匹配时使用全程。"
            }
          >
            <select
              value={range?.key ?? ""}
              onChange={(event) => {
                setRangeKey(event.target.value);
                setRangeTouched(true);
              }}
              disabled={!flow}
            >
              {(flow?.ranges ?? []).map((item) => (
                <option key={item.key} value={item.key}>
                  {item.name}
                  {item.is_full ? "" : `（${item.node_keys.length} 个节点）`}
                </option>
              ))}
            </select>
          </Field>
          <div className="plan-field">
            <label className="plan-check-label">
              <input
                type="checkbox"
                checked={required}
                onChange={(event) => setRequired(event.target.checked)}
              />
              <span>必需项</span>
            </label>
            <span className="plan-field-hint">
              阶段进度 = 已完成必需记录数 ÷ 已纳入必需记录数；未排期的必需项仍计入分母。
            </span>
          </div>
          <Field label="负责人" hint="可选；留空则沿用记录负责人或记录默认值。">
            <OwnerSelect
              value={owner}
              onChange={setOwner}
              members={plan.members}
              placeholder="沿用记录负责人"
            />
          </Field>
          <Field label="纳入凭证" hint="可选；记录本次纳入的依据，例如需求范围确认。">
            <input
              value={voucher}
              onChange={(event) => setVoucher(event.target.value)}
              placeholder="例如：需求范围确认"
            />
          </Field>
          <ReasonField baseline={baseline} value={reason} onChange={setReason} />
        </div>
        <ScopeList
          stage={stage}
          projectId={projectId}
          canAdjust={plan.can_manage && !plan.archived}
          onRemoveScope={(scope) => onAdjustScope("remove", scope)}
          onCarryScope={(scope) => onAdjustScope("carry", scope)}
        />
        <Feedback error={error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            取消
          </Button>
          <Button type="submit" disabled={busy}>
            {busy ? "纳入中…" : "纳入记录"}
          </Button>
        </DialogFooter>
      </form>
    </PlanDialogFrame>
  );
}

/* -------------------------------------------------------------------------- */
/* Add key nodes (project-level) under a stage                                */
/* -------------------------------------------------------------------------- */

function KeyNodesDialog({
  plan,
  stage,
  sendChanges,
  onClose,
  onSaved,
}: DialogBaseProps & { stage: PlanItem; sendChanges: ChangeSender }) {
  const flows = plan.template.flows;
  const baseline = plan.baseline_revision ?? null;
  const initialFlow = resolveFlow(plan);
  const initialRange = resolveRange(initialFlow);
  const [flowKey, setFlowKey] = useState(initialFlow?.key ?? "");
  const [rangeKey, setRangeKey] = useState(initialRange?.key ?? "");
  const [selectedKeys, setSelectedKeys] = useState<string[]>(() => initialRange?.node_keys ?? []);
  const [startDate, setStartDate] = useState(stage.planned_start ?? plan.today);
  const [preview, setPreview] = useState<PreviewResult | null>(null);
  const [previewBusy, setPreviewBusy] = useState(false);
  const [busy, setBusy] = useState(false);
  const [reason, setReason] = useState("");
  const [error, setError] = useState<Error | null>(null);
  const flow = resolveFlow(plan, flowKey);
  const range = resolveRange(flow, rangeKey);
  const availableNodes: PlanFlow["nodes"] = (range?.node_keys ?? [])
    .map((key) => flow?.nodes.find((node) => node.key === key))
    .filter((node): node is PlanFlow["nodes"][number] => Boolean(node));

  function changeFlow(value: string) {
    const nextFlow = flows.find((item) => item.key === value);
    const nextRange = resolveRange(nextFlow);
    setFlowKey(value);
    setRangeKey(nextRange?.key ?? "");
    setSelectedKeys(nextRange?.node_keys ?? []);
    setPreview(null);
    setError(null);
  }

  function changeRange(value: string) {
    const nextRange = resolveRange(flow, value);
    setRangeKey(value);
    setSelectedKeys(nextRange?.node_keys ?? []);
    setPreview(null);
    setError(null);
  }

  function toggleNode(key: string) {
    setSelectedKeys((previous) =>
      previous.includes(key) ? previous.filter((item) => item !== key) : [...previous, key],
    );
    setPreview(null);
    setError(null);
  }

  async function handlePreview() {
    if (previewBusy) return;
    setError(null);
    if (!flow || !range) {
      setError(new Error("模板没有可用的流程或运行范围"));
      return;
    }
    if (selectedKeys.length === 0) {
      setError(new Error("请至少勾选一个关键节点"));
      return;
    }
    if (!startDate) {
      setError(new Error("请选择起始日期"));
      return;
    }
    setPreviewBusy(true);
    try {
      const response = await api.POST("/api/v1/projects/{id}/plan/preview", {
        params: { path: { id: plan.project_id } },
        body: {
          flow_key: flow.key,
          range_key: range.key,
          node_keys: selectedKeys,
          start_date: startDate,
        },
      });
      if (!response.data) throw new Error("预览失败");
      setPreview(response.data);
    } catch (caught) {
      setPreview(null);
      setError(errorMessage(caught));
    } finally {
      setPreviewBusy(false);
    }
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy || previewBusy) return;
    setError(null);
    if (!preview) {
      setError(new Error("请先点击「预览」查看排期结果，再保存"));
      return;
    }
    if (preview.conflicts.length > 0) {
      setError(new Error("排期存在冲突，请调整流程、范围或起始日期后重新预览"));
      return;
    }
    if (baseline != null && !reason.trim()) {
      setError(new Error("调整已确认计划须填写原因"));
      return;
    }
    setBusy(true);
    try {
      await sendChanges(
        [
          {
            op: "apply_schedule",
            item_id: stage.id,
            schedule: {
              flow_key: flowKey,
              range_key: rangeKey,
              node_keys: selectedKeys,
              start_date: startDate,
            },
          },
        ],
        reason.trim() || `为阶段「${stage.title}」添加关键节点`,
      );
      onSaved({
        expand: [stage.id],
        highlight: stage.id,
        message: `已为阶段「${stage.title}」添加关键节点`,
      });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <PlanDialogFrame
      title="添加关键节点"
      wide="xl"
      description={`在阶段「${stage.title}」下生成项目级关键节点。先预览日期、负责人、待定与冲突，再保存；节点日期与负责人独立于记录计划，不会发起流程。`}
      onClose={onClose}
    >
      <form className="plan-form" onSubmit={submit}>
        <div className="plan-callout is-info">
          <Info size={14} />
          <span>
            保存会按本次勾选的范围同步阶段关键节点：未锁定且不在本次范围内的原有节点会被移除；已锁定或已有实际进度的节点保留。起始日期按租户日历推算，起止日均计入工期。
          </span>
        </div>
        <div className="plan-form-grid">
          <Field label="流程">
            <select value={flowKey} onChange={(event) => changeFlow(event.target.value)}>
              {flows.map((item) => (
                <option key={item.key} value={item.key}>
                  {item.name}
                </option>
              ))}
            </select>
          </Field>
          <Field label="运行范围" hint="只列出所选范围内包含的节点。">
            <select value={range?.key ?? ""} onChange={(event) => changeRange(event.target.value)}>
              {(flow?.ranges ?? []).map((item) => (
                <option key={item.key} value={item.key}>
                  {item.name}
                  {item.is_full ? "" : `（${item.node_keys.length} 个节点）`}
                </option>
              ))}
            </select>
          </Field>
          <Field label="起始日期" hint="首个节点从起始日开始排期，遇非工作日顺延。">
            <input
              type="date"
              value={startDate}
              onChange={(event) => {
                setStartDate(event.target.value);
                setPreview(null);
              }}
            />
          </Field>
          <div className="plan-field">
            <span className="plan-field-text">关键节点</span>
            <div className="plan-inline-actions">
              <button
                type="button"
                className="plan-text-btn"
                onClick={() => {
                  setSelectedKeys(availableNodes.map((node) => node.key));
                  setPreview(null);
                }}
              >
                全选
              </button>
              <button
                type="button"
                className="plan-text-btn"
                onClick={() => {
                  setSelectedKeys([]);
                  setPreview(null);
                }}
              >
                清空
              </button>
              <span className="plan-field-hint">
                已选 {selectedKeys.length} / {availableNodes.length}
              </span>
            </div>
          </div>
        </div>
        <fieldset className="plan-node-list" aria-label="关键节点">
          {availableNodes.length === 0 && (
            <span className="plan-picker-empty">当前运行范围没有节点。</span>
          )}
          {availableNodes.map((node) => (
            <label key={node.key} className="plan-node-check">
              <input
                type="checkbox"
                checked={selectedKeys.includes(node.key)}
                aria-label={node.name}
                onChange={() => toggleNode(node.key)}
              />
              <span className="plan-node-text">
                <span className="plan-node-name">{node.name}</span>
                <span className="plan-node-meta">
                  {node.plan_days != null ? `${node.plan_days} 天` : "未设工期"}
                  {node.join ? " · 汇合" : ""}
                  {node.terminal ? " · 终点" : ""}
                  {node.plan_role ? ` · ${roleLabels[node.plan_role] ?? node.plan_role}` : ""}
                </span>
              </span>
            </label>
          ))}
        </fieldset>
        <div className="plan-preview-actions">
          <Button
            type="button"
            variant="outline"
            onClick={() => void handlePreview()}
            disabled={previewBusy || availableNodes.length === 0}
          >
            {previewBusy ? "预览中…" : preview ? "重新预览" : "预览"}
          </Button>
          <span className="plan-field-hint">预览不会写入计划；保存时才生成变更修订。</span>
        </div>
        {preview && (
          <div className="plan-preview">
            <div className="plan-preview-summary">
              <span className="plan-preview-title">预览结果</span>
              <span>{preview.flow_name}</span>
              <span>· {preview.range_name}</span>
              <span>· 起始 {preview.start_date}</span>
            </div>
            {preview.conflicts.length > 0 && (
              <div className="plan-conflicts" role="alert">
                <strong>
                  <TriangleAlert size={14} /> 排期冲突 {preview.conflicts.length}
                </strong>
                <ul>
                  {preview.conflicts.map((conflict, index) => (
                    <li key={`${conflict.node_key ?? "global"}-${conflict.kind}-${index}`}>
                      {conflict.message}
                    </li>
                  ))}
                </ul>
              </div>
            )}
            <div className="plan-preview-table-wrap">
              <table className="plan-preview-table">
                <thead>
                  <tr>
                    <th scope="col">节点</th>
                    <th scope="col">计划开始</th>
                    <th scope="col">计划结束</th>
                    <th scope="col">负责人</th>
                    <th scope="col">工期</th>
                    <th scope="col">标记</th>
                  </tr>
                </thead>
                <tbody>
                  {preview.items.map((item) => (
                    <tr key={item.node_key}>
                      <td>
                        <div className="plan-preview-node">
                          <strong>{item.node_name}</strong>
                          {item.warnings.length > 0 && (
                            <span className="plan-warnings">{item.warnings.join("；")}</span>
                          )}
                        </div>
                      </td>
                      <td>{item.planned_start ?? "—"}</td>
                      <td>{item.planned_end ?? "—"}</td>
                      <td>{item.owner_name ?? "未指定"}</td>
                      <td>{item.plan_days != null ? `${item.plan_days} 天` : "—"}</td>
                      <td>
                        <span className="plan-preview-tags">
                          {item.is_new && <span className="plan-risk-chip is-more">新增</span>}
                          {item.changed && <span className="plan-risk-chip is-warning">有变更</span>}
                          {item.tentative && <span className="plan-risk-chip is-warning">待定</span>}
                          {item.locked && <span className="plan-risk-chip is-more">已锁定</span>}
                          {item.actual && <span className="plan-risk-chip is-more">实际</span>}
                          {!item.is_new &&
                            !item.changed &&
                            !item.tentative &&
                            !item.locked &&
                            !item.actual && <span className="plan-muted">—</span>}
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        )}
        <ReasonField baseline={baseline} value={reason} onChange={setReason} />
        <Feedback error={error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            取消
          </Button>
          <Button type="submit" disabled={busy || previewBusy || !preview}>
            {busy ? "保存中…" : "保存"}
          </Button>
        </DialogFooter>
      </form>
    </PlanDialogFrame>
  );
}

/* -------------------------------------------------------------------------- */
/* Schedule a record plan                                                     */
/* -------------------------------------------------------------------------- */

type ScheduleRow = {
  node_key: string;
  node_name: string;
  item_id: string | null;
  planned_start: string;
  planned_end: string;
  owner_membership_id: string;
  plan_days: string;
  locked: boolean;
  actual: boolean;
  tentative: boolean;
  is_new: boolean;
  changed: boolean;
  warnings: string[];
};

function scheduleRowFromPreview(item: PreviewItem): ScheduleRow {
  return {
    node_key: item.node_key,
    node_name: item.node_name,
    item_id: item.item_id ?? null,
    planned_start: item.planned_start ?? "",
    planned_end: item.planned_end ?? "",
    owner_membership_id: item.owner_membership_id ?? "",
    plan_days: item.plan_days == null ? "" : String(item.plan_days),
    locked: item.locked,
    actual: item.actual,
    tentative: item.tentative,
    is_new: item.is_new,
    changed: item.changed,
    warnings: item.warnings,
  };
}

function overridesFromRows(rows: ScheduleRow[]): PreviewOverride[] {
  return rows.map((row) => ({
    node_key: row.node_key,
    item_id: row.item_id ?? undefined,
    planned_start: row.planned_start || null,
    planned_end: row.planned_end || null,
    owner_membership_id: row.owner_membership_id || null,
    plan_days: row.plan_days.trim() === "" ? null : Number(row.plan_days),
    locked: row.locked,
  }));
}

function validateScheduleRows(rows: ScheduleRow[]): string | null {
  for (const row of rows) {
    if (row.planned_start && row.planned_end && row.planned_end < row.planned_start) {
      return `「${row.node_name}」的计划结束不能早于开始日期`;
    }
    if (row.plan_days.trim() !== "") {
      const parsed = Number(row.plan_days);
      if (!Number.isInteger(parsed) || parsed < 1 || parsed > 365) {
        return `「${row.node_name}」的工期须为 1 到 365 的整数工作日`;
      }
    }
  }
  return null;
}

function ScheduleDialog({
  plan,
  item,
  sendChanges,
  onClose,
  onSaved,
}: DialogBaseProps & { item: PlanItem; sendChanges: ChangeSender }) {
  const flows = plan.template.flows;
  const baseline = plan.baseline_revision ?? null;
  const recordOption = plan.record_options.find((option) => option.id === item.record_id);
  const viewName = recordOption?.view_name;
  const initialFlow = resolveFlow(plan, item.flow_key);
  const initialRangeKey = item.range_key
    ? (resolveRange(initialFlow, item.range_key)?.key ?? "")
    : defaultRangeForView(initialFlow, item.record_view_key ?? recordOption?.view_key, viewName);
  const [flowKey, setFlowKey] = useState(initialFlow?.key ?? "");
  const [rangeKey, setRangeKey] = useState(initialRangeKey);
  const [startDate, setStartDate] = useState(item.planned_start ?? plan.today);
  const [rows, setRows] = useState<ScheduleRow[]>([]);
  const [preview, setPreview] = useState<PreviewResult | null>(null);
  const [previewBusy, setPreviewBusy] = useState(false);
  const [busy, setBusy] = useState(false);
  const [reason, setReason] = useState("");
  const [error, setError] = useState<Error | null>(null);
  const flow = resolveFlow(plan, flowKey);
  const range = resolveRange(flow, rangeKey);
  const lockRange = Boolean(item.active_run);

  function clearPreview() {
    setPreview(null);
    setRows([]);
    setError(null);
  }

  function changeFlow(value: string) {
    const nextFlow = flows.find((candidate) => candidate.key === value);
    setFlowKey(value);
    setRangeKey(defaultRangeForView(nextFlow, item.record_view_key ?? recordOption?.view_key, viewName));
    clearPreview();
  }

  function changeRange(value: string) {
    setRangeKey(value);
    clearPreview();
  }

  function updateRow(nodeKey: string, patch: Partial<ScheduleRow>) {
    setRows((previous) =>
      previous.map((row) => (row.node_key === nodeKey ? { ...row, ...patch } : row)),
    );
    setError(null);
  }

  async function runPreview(useOverrides: boolean) {
    if (previewBusy) return;
    setError(null);
    if (!flow || !range) {
      setError(new Error("模板没有可用的流程或运行范围"));
      return;
    }
    if (!startDate) {
      setError(new Error("请选择起始日"));
      return;
    }
    if (useOverrides) {
      const validation = validateScheduleRows(rows);
      if (validation) {
        setError(new Error(validation));
        return;
      }
    }
    setPreviewBusy(true);
    try {
      const response = await api.POST("/api/v1/projects/{id}/plan/preview", {
        params: { path: { id: plan.project_id } },
        body: {
          record_item_id: item.id,
          flow_key: flow.key,
          range_key: range.key,
          start_date: startDate,
          overrides: useOverrides ? overridesFromRows(rows) : [],
        },
      });
      if (!response.data) throw new Error("预览失败");
      setPreview(response.data);
      setRows(response.data.items.map(scheduleRowFromPreview));
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setPreviewBusy(false);
    }
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy || previewBusy) return;
    setError(null);
    if (!preview) {
      setError(new Error("请先点击「预览」查看排期结果，再保存"));
      return;
    }
    if (preview.conflicts.length > 0) {
      setError(new Error("排期存在冲突，请调整日期、负责人或工期后点击「重新预览」"));
      return;
    }
    const validation = validateScheduleRows(rows);
    if (validation) {
      setError(new Error(validation));
      return;
    }
    if (baseline != null && !reason.trim()) {
      setError(new Error("调整已确认计划须填写原因"));
      return;
    }
    setBusy(true);
    try {
      await sendChanges(
        [
          {
            op: "apply_schedule",
            item_id: item.id,
            schedule: {
              record_item_id: item.id,
              flow_key: flowKey,
              range_key: rangeKey,
              start_date: startDate,
              overrides: overridesFromRows(rows),
            },
          },
        ],
        reason.trim() || `为记录「${item.title}」排期`,
      );
      onSaved({
        expand: [item.id],
        highlight: item.id,
        message: `已保存「${item.title}」的排期（不会发起流程）`,
      });
    } catch (caught) {
      const failure = caught as ApiFailure;
      if (failure.code === "schedule_conflict" && Array.isArray(failure.detail?.conflicts)) {
        const conflicts = failure.detail.conflicts as { message?: string }[];
        const messages = conflicts
          .map((conflict) => conflict.message)
          .filter((message): message is string => Boolean(message));
        setError(
          new Error(
            messages.length > 0 ? `${failure.message}：${messages.join("；")}` : failure.message,
          ),
        );
      } else {
        setError(errorMessage(caught));
      }
    } finally {
      setBusy(false);
    }
  }

  return (
    <PlanDialogFrame
      title="排期"
      wide="xl"
      description={`为记录计划「${item.title}」选择运行范围与起始日，预览并逐项调整节点日期、负责人、工期与锁定。`}
      onClose={onClose}
    >
      <form className="plan-form" onSubmit={submit}>
        <div className="plan-callout is-warn">
          <Info size={14} />
          <span>
            保存排期只写入计划日期、负责人与锁定状态，<strong>不会发起流程</strong>
            ；实际流程仍请在记录详情中发起。已有锁定或实际进度的节点保留原日期，负责人仍可调整。
          </span>
        </div>
        {recordOption && (
          <p className="plan-field-hint">
            交付记录：{recordOption.title} · {recordOption.view_name} · 记录 v{recordOption.revision} ·
            确认版本 {recordOption.confirmed_version}
          </p>
        )}
        <div className="plan-form-grid plan-schedule-base">
          <Field
            label="流程"
            hint={
              lockRange ? "记录计划已有有效运行，不能更换流程范围；请先在记录中解除绑定。" : undefined
            }
          >
            <select
              value={flowKey}
              onChange={(event) => changeFlow(event.target.value)}
              disabled={lockRange || flows.length === 0}
            >
              {flows.map((candidate) => (
                <option key={candidate.key} value={candidate.key}>
                  {candidate.name}
                </option>
              ))}
            </select>
          </Field>
          <Field label="运行范围" hint="记录计划只列出本次运行范围内的节点。">
            <select
              value={range?.key ?? ""}
              onChange={(event) => changeRange(event.target.value)}
              disabled={lockRange || !flow}
            >
              {(flow?.ranges ?? []).map((candidate) => (
                <option key={candidate.key} value={candidate.key}>
                  {candidate.name}
                  {candidate.is_full ? "" : `（${candidate.node_keys.length} 个节点）`}
                </option>
              ))}
            </select>
          </Field>
          <Field label="起始日" hint="首个节点从起始日开始排期，遇非工作日按租户日历顺延。">
            <input
              type="date"
              value={startDate}
              onChange={(event) => {
                setStartDate(event.target.value);
                clearPreview();
              }}
            />
          </Field>
          <div className="plan-field">
            <span className="plan-field-text">预览</span>
            <div className="plan-inline-actions">
              <Button
                type="button"
                variant="outline"
                onClick={() => void runPreview(rows.length > 0)}
                disabled={previewBusy || !flow || !range}
              >
                {previewBusy ? "预览中…" : preview ? "重新预览" : "预览"}
              </Button>
              <span className="plan-field-hint">预览不写入；可逐项调整后再重新预览或保存。</span>
            </div>
          </div>
        </div>

        {preview && (
          <div className="plan-preview">
            <div className="plan-preview-summary">
              <span className="plan-preview-title">预览结果</span>
              <span>
                {preview.flow_name} / {preview.range_name}
              </span>
              <span>· 起始 {preview.start_date}</span>
              <span>· {preview.items.length} 个节点</span>
              {preview.conflicts.length > 0 && (
                <span className="negative">· {preview.conflicts.length} 项冲突</span>
              )}
            </div>
            {preview.conflicts.length > 0 && (
              <div className="plan-conflicts" role="alert">
                <strong>
                  <TriangleAlert size={14} /> 排期冲突 {preview.conflicts.length}
                </strong>
                <ul>
                  {preview.conflicts.map((conflict, index) => (
                    <li key={`${conflict.node_key ?? "global"}-${conflict.kind}-${index}`}>
                      {conflict.message}
                    </li>
                  ))}
                </ul>
              </div>
            )}
            <div className="plan-preview-table-wrap">
              <table className="plan-preview-table plan-schedule-table">
                <thead>
                  <tr>
                    <th scope="col">节点</th>
                    <th scope="col">计划开始</th>
                    <th scope="col">计划结束</th>
                    <th scope="col">负责人</th>
                    <th scope="col">工期</th>
                    <th scope="col">锁定</th>
                    <th scope="col">状态</th>
                  </tr>
                </thead>
                <tbody>
                  {rows.map((row) => {
                    const dateLocked = row.locked || row.actual;
                    return (
                      <tr key={row.node_key} data-node-key={row.node_key}>
                        <td>
                          <div className="plan-preview-node">
                            <strong>{row.node_name}</strong>
                            {row.warnings.length > 0 && (
                              <span className="plan-warnings">{row.warnings.join("；")}</span>
                            )}
                          </div>
                        </td>
                        <td>
                          <input
                            type="date"
                            aria-label={`${row.node_name} 计划开始`}
                            value={row.planned_start}
                            disabled={dateLocked}
                            onChange={(event) =>
                              updateRow(row.node_key, { planned_start: event.target.value })
                            }
                          />
                        </td>
                        <td>
                          <input
                            type="date"
                            aria-label={`${row.node_name} 计划结束`}
                            value={row.planned_end}
                            disabled={dateLocked}
                            onChange={(event) =>
                              updateRow(row.node_key, { planned_end: event.target.value })
                            }
                          />
                        </td>
                        <td>
                          <OwnerSelect
                            ariaLabel={`${row.node_name} 负责人`}
                            value={row.owner_membership_id}
                            onChange={(value) => updateRow(row.node_key, { owner_membership_id: value })}
                            members={plan.members}
                            placeholder="默认（模板/未指定）"
                          />
                        </td>
                        <td>
                          <input
                            type="number"
                            min={1}
                            max={365}
                            step={1}
                            aria-label={`${row.node_name} 工期`}
                            value={row.plan_days}
                            onChange={(event) =>
                              updateRow(row.node_key, { plan_days: event.target.value })
                            }
                          />
                        </td>
                        <td>
                          <input
                            type="checkbox"
                            aria-label={`${row.node_name} 锁定`}
                            checked={row.locked || row.actual}
                            disabled={row.actual}
                            onChange={(event) =>
                              updateRow(row.node_key, { locked: event.target.checked })
                            }
                          />
                        </td>
                        <td>
                          <span className="plan-preview-tags">
                            {row.actual && <span className="plan-risk-chip is-more">实际</span>}
                            {row.locked && <span className="plan-risk-chip is-more">已锁定</span>}
                            {row.tentative && <span className="plan-risk-chip is-warning">待定</span>}
                            {row.is_new && <span className="plan-risk-chip is-more">新增</span>}
                            {row.changed && <span className="plan-risk-chip is-warning">有变更</span>}
                            {!row.actual &&
                              !row.locked &&
                              !row.tentative &&
                              !row.is_new &&
                              !row.changed && <span className="plan-muted">—</span>}
                          </span>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
            <p className="plan-field-hint">
              锁定或已有实际进度的节点保留原日期，仍可调整负责人；取消锁定后可重新排期。「重新预览」会带上当前调整重新计算，保存时也会一并提交这些覆盖值。
            </p>
          </div>
        )}

        <ReasonField baseline={baseline} value={reason} onChange={setReason} />
        <Feedback error={error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            取消
          </Button>
          <Button
            type="submit"
            disabled={busy || previewBusy || !preview || (preview?.conflicts.length ?? 0) > 0}
          >
            {busy ? "保存中…" : "保存"}
          </Button>
        </DialogFooter>
      </form>
    </PlanDialogFrame>
  );
}

/* -------------------------------------------------------------------------- */
/* Confirm a baseline                                                         */
/* -------------------------------------------------------------------------- */

function RiskSummaryList({ checks }: { checks: PlanChecks }) {
  return (
    <div className="plan-check-lists">
      {checks.blockers.length > 0 && (
        <div className="plan-check-group is-blocker">
          <p className="plan-check-title">
            <TriangleAlert size={14} /> 阻塞项 {checks.blockers.length}
          </p>
          <ul>
            {checks.blockers.map((risk, index) => (
              <li key={`${risk.item_id}-${risk.kind}-${index}`}>
                <span className="plan-risk-kind">{riskKindLabel(risk.kind)}</span>
                <span className="plan-risk-msg">{risk.message}</span>
                <span className="plan-risk-meta">· {risk.item_title}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {checks.warnings.length > 0 && (
        <div className="plan-check-group is-warning">
          <p className="plan-check-title">
            <Info size={14} /> 提示 {checks.warnings.length}
          </p>
          <ul>
            {checks.warnings.map((risk, index) => (
              <li key={`${risk.item_id}-${risk.kind}-${index}`}>
                <span className="plan-risk-kind">{riskKindLabel(risk.kind)}</span>
                <span className="plan-risk-msg">{risk.message}</span>
                <span className="plan-risk-meta">· {risk.item_title}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}

function BaselineDialog({
  plan,
  postBaseline,
  onClose,
  onSaved,
}: DialogBaseProps & {
  postBaseline: (force: boolean, reason: string) => Promise<Models["BaselineResponse"]>;
}) {
  const derived = useMemo(() => deriveChecks(plan), [plan]);
  const [serverChecks, setServerChecks] = useState<PlanChecks | null>(null);
  const [reason, setReason] = useState("");
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);
  const checks = serverChecks ?? derived;
  const needsForce = serverChecks != null && !serverChecks.ready;

  async function submit(force: boolean) {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const response = await postBaseline(force, reason.trim());
      onSaved({
        message: `已确认基线 v${response.baseline_revision}（修订 v${response.revision}）`,
      });
    } catch (caught) {
      const failure = caught as ApiFailure;
      if (failure.code === "plan_incomplete") {
        const detail = failure.detail as { checks?: PlanChecks } | undefined;
        if (detail?.checks) setServerChecks(detail.checks);
        setError(new Error("计划检查未通过：请先完善下列阻塞项，或点击「仍然确认基线」忽略后继续。"));
      } else if (failure.code === "revision_conflict") {
        setServerChecks(null);
        setError(errorMessage(caught));
      } else {
        setError(errorMessage(caught));
      }
    } finally {
      setBusy(false);
    }
  }

  return (
    <PlanDialogFrame
      title="确认基线"
      wide="wide"
      description={`确认后生成不可变基线 v${plan.revision + 1}，当前修订 v${plan.revision} 的计划与交付范围将成为后续比较的承诺。确认前请检查阻塞项与提示。`}
      onClose={onClose}
    >
      <div className="plan-form">
        {checks.partial && (
          <div className="plan-callout is-warn">
            <TriangleAlert size={14} />
            <span>
              {plan.visibility.note || "部分交付记录不可见，检查结果仅覆盖当前可见范围。"}
              确认基线将按当前可见范围记录，隐藏的必需范围不会被计入检查。
            </span>
          </div>
        )}
        {!checks.ready && !serverChecks && (
          <div className="plan-callout is-warn">
            <TriangleAlert size={14} />
            <span>
              当前存在阻塞项或统计范围不完整。点击「确认基线」后后端会再次检查并返回阻塞项；届时可选择忽略后继续。
            </span>
          </div>
        )}
        {needsForce && (
          <div className="plan-callout is-danger">
            <TriangleAlert size={14} />
            <span>
              计划检查未通过。请先完善以下阻塞项，或点击「仍然确认基线」忽略后继续；忽略原因与当前检查结果会随基线一并记录。
            </span>
          </div>
        )}
        {checks.ready && (
          <div className="plan-callout is-info">
            <CircleCheck size={14} />
            <span>检查通过，未发现阻塞项。确认后将生成基线 v{plan.revision + 1}。</span>
          </div>
        )}
        <RiskSummaryList checks={checks} />
        {checks.blockers.length === 0 && checks.warnings.length === 0 && (
          <p className="plan-diff-empty">未发现阻塞项或提示。</p>
        )}
        <Field label="基线说明" hint="可选；留空使用「确认计划基线」，会记入历史版本。">
          <input
            value={reason}
            onChange={(event) => setReason(event.target.value)}
            placeholder="例如：首批计划确认"
          />
        </Field>
        <Feedback error={error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            取消
          </Button>
          {needsForce ? (
            <Button type="button" onClick={() => void submit(true)} disabled={busy}>
              {busy ? "提交中…" : "仍然确认基线"}
            </Button>
          ) : (
            <Button type="button" onClick={() => void submit(false)} disabled={busy}>
              {busy ? "提交中…" : "确认基线"}
            </Button>
          )}
        </DialogFooter>
      </div>
    </PlanDialogFrame>
  );
}

/* -------------------------------------------------------------------------- */
/* Revision history and baseline comparison                                   */
/* -------------------------------------------------------------------------- */

type FieldChange = { label: string; before: string; after: string };
type SnapshotItem = Record<string, unknown> & { id?: string; title?: string; item_type?: string };
type SnapshotScope = Record<string, unknown> & {
  id?: string;
  record_id?: string;
  removed_at?: string | null;
  required?: boolean;
  record_revision?: number;
  confirmed_version?: string;
  flow_key?: string | null;
  range_key?: string | null;
  included_voucher?: string;
};
type SnapshotData = { items: SnapshotItem[]; scopes: SnapshotScope[]; templateVersion: number | null };
type DiffSummary = {
  added_items: number;
  removed_items: number;
  changed_items: number;
  added_scopes: number;
  removed_scopes: number;
  changed_scopes: number;
};
type DiffChangedItem = {
  id?: string;
  title?: string;
  changes?: Record<string, { before?: unknown; after?: unknown }>;
};
type DiffData = { summary: DiffSummary; changed_items: DiffChangedItem[] };
type ComparisonItem = {
  id: string;
  kind: "added" | "removed" | "changed";
  title: string;
  type: string;
  fields: FieldChange[];
  note?: string;
};
type ComparisonScope = {
  id: string;
  kind: "added" | "removed" | "changed";
  title: string;
  fields: FieldChange[];
  note?: string;
};
type SnapshotComparison = { items: ComparisonItem[]; scopes: ComparisonScope[] };

const KIND_ORDER: Record<ComparisonItem["kind"], number> = { added: 0, removed: 1, changed: 2 };

function emptyDiff(): DiffData {
  return {
    summary: {
      added_items: 0,
      removed_items: 0,
      changed_items: 0,
      added_scopes: 0,
      removed_scopes: 0,
      changed_scopes: 0,
    },
    changed_items: [],
  };
}

function parseSnapshot(value: unknown): SnapshotData {
  if (!value || typeof value !== "object") return { items: [], scopes: [], templateVersion: null };
  const record = value as Record<string, unknown>;
  const items = Array.isArray(record.items)
    ? record.items.filter((item): item is SnapshotItem => Boolean(item) && typeof item === "object")
    : [];
  const scopes = Array.isArray(record.scopes)
    ? record.scopes.filter(
        (scope): scope is SnapshotScope => Boolean(scope) && typeof scope === "object",
      )
    : [];
  return {
    items,
    scopes,
    templateVersion: typeof record.template_version === "number" ? record.template_version : null,
  };
}

function parseDiff(value: unknown): DiffData {
  if (!value || typeof value !== "object") return emptyDiff();
  const record = value as Record<string, unknown>;
  const summary =
    record.summary && typeof record.summary === "object"
      ? (record.summary as Record<string, unknown>)
      : {};
  const count = (key: string) => (typeof summary[key] === "number" ? (summary[key] as number) : 0);
  const changed = Array.isArray(record.changed_items)
    ? record.changed_items.filter(
        (item): item is DiffChangedItem => Boolean(item) && typeof item === "object",
      )
    : [];
  return {
    summary: {
      added_items: count("added_items"),
      removed_items: count("removed_items"),
      changed_items: count("changed_items"),
      added_scopes: count("added_scopes"),
      removed_scopes: count("removed_scopes"),
      changed_scopes: count("changed_scopes"),
    },
    changed_items: changed,
  };
}

function sameSnapshotValue(left: unknown, right: unknown): boolean {
  const before = left === undefined ? null : left;
  const after = right === undefined ? null : right;
  if ((before == null || before === "") && (after == null || after === "")) return true;
  if (Array.isArray(before) && Array.isArray(after)) {
    return JSON.stringify(before) === JSON.stringify(after);
  }
  return before === after;
}

function scopeFlowLabel(plan: PlanOverview, flowKey?: string | null, rangeKey?: string | null): string {
  const flow = plan.template.flows.find((candidate) => candidate.key === flowKey);
  const range = flow?.ranges.find((candidate) => candidate.key === rangeKey);
  if (!flow && !flowKey) return "未指定流程";
  return `${flow?.name ?? flowKey ?? "未指定流程"} / ${range?.name ?? rangeKey ?? "全程"}`;
}

function compareSnapshotToPlan(snapshot: SnapshotData, plan: PlanOverview): SnapshotComparison {
  const memberMap = new Map(plan.members.map((member) => [member.id, member]));
  const currentItemById = new Map(plan.items.map((item) => [item.id, item]));
  const snapshotItemById = new Map<string, SnapshotItem>();
  for (const item of snapshot.items) {
    if (typeof item.id === "string") snapshotItemById.set(item.id, item);
  }
  const items: ComparisonItem[] = [];
  for (const item of plan.items) {
    const old = snapshotItemById.get(item.id);
    if (!old) {
      items.push({
        id: item.id,
        kind: "added",
        title: item.title,
        type: item.item_type,
        fields: [],
      });
      continue;
    }
    const fields: FieldChange[] = [];
    const currentFields = item as unknown as Record<string, unknown>;
    for (const field of SNAPSHOT_FIELDS) {
      const before = old[field.key] ?? null;
      const after = currentFields[field.key] ?? null;
      if (sameSnapshotValue(before, after)) continue;
      fields.push({
        label: field.label,
        before: snapshotValue(field.key, before, plan, memberMap),
        after: snapshotValue(field.key, after, plan, memberMap),
      });
    }
    if (fields.length > 0) {
      items.push({
        id: item.id,
        kind: "changed",
        title: item.title,
        type: item.item_type,
        fields,
      });
    }
  }
  for (const old of snapshot.items) {
    if (typeof old.id !== "string" || currentItemById.has(old.id)) continue;
    items.push({
      id: old.id,
      kind: "removed",
      title: typeof old.title === "string" ? old.title : "未命名计划项",
      type: typeof old.item_type === "string" ? old.item_type : "stage",
      fields: [],
    });
  }
  items.sort(
    (left, right) =>
      KIND_ORDER[left.kind] - KIND_ORDER[right.kind] || left.title.localeCompare(right.title, "zh-CN"),
  );

  const currentScopes = new Map<string, PlanScope>();
  for (const item of plan.items) {
    for (const scope of item.scopes) currentScopes.set(scope.id, scope);
  }
  const oldScopes = new Map<string, SnapshotScope>();
  for (const scope of snapshot.scopes) {
    if (typeof scope.id === "string") oldScopes.set(scope.id, scope);
  }
  const recordTitles = new Map<string, string>();
  for (const option of plan.record_options) recordTitles.set(option.id, option.title);
  for (const item of plan.items) {
    if (item.record_id && item.record_title) recordTitles.set(item.record_id, item.record_title);
  }
  for (const scope of currentScopes.values()) {
    recordTitles.set(scope.record_id, scope.record_title);
  }
  const titleFor = (recordId: string | null | undefined) =>
    recordId ? (recordTitles.get(recordId) ?? `记录 ${recordId.slice(0, 8)}`) : "未知记录";
  const scopeDiffs: ComparisonScope[] = [];
  for (const scope of currentScopes.values()) {
    const old = oldScopes.get(scope.id);
    const oldActive = old != null && old.removed_at == null;
    const title = titleFor(scope.record_id);
    if (!scope.active) {
      if (oldActive) {
        const parts = ["当前计划中已移出"];
        if (scope.removed_by_name) parts.push(`移出人 ${scope.removed_by_name}`);
        if (scope.removed_at) parts.push(formatTime(scope.removed_at));
        if (scope.removal_reason) parts.push(`原因：${scope.removal_reason}`);
        if (scope.removal_voucher) parts.push(`凭证：${scope.removal_voucher}`);
        scopeDiffs.push({
          id: scope.id,
          kind: "removed",
          title,
          fields: [{ label: "状态", before: "生效中", after: "已移出" }],
          note: parts.join(" · "),
        });
      }
      continue;
    }
    if (!old || !oldActive) {
      scopeDiffs.push({
        id: scope.id,
        kind: "added",
        title,
        fields: [{ label: "状态", before: old ? "已移出" : "快照中不存在", after: "生效中" }],
      });
      continue;
    }
    const fields: FieldChange[] = [];
    const oldRequired = Boolean(old.required);
    if (oldRequired !== scope.required) {
      fields.push({
        label: "必需",
        before: oldRequired ? "必需" : "可选",
        after: scope.required ? "必需" : "可选",
      });
    }
    const oldRevision = typeof old.record_revision === "number" ? old.record_revision : null;
    if (oldRevision !== scope.record_revision) {
      fields.push({
        label: "记录版本",
        before: oldRevision == null ? "—" : `v${oldRevision}`,
        after: `v${scope.record_revision}`,
      });
    }
    const oldConfirmed = typeof old.confirmed_version === "string" ? old.confirmed_version : "";
    if (oldConfirmed !== (scope.confirmed_version ?? "")) {
      fields.push({
        label: "确认版本",
        before: oldConfirmed || "—",
        after: scope.confirmed_version || "—",
      });
    }
    const oldFlow = scopeFlowLabel(plan, old.flow_key ?? null, old.range_key ?? null);
    const newFlow = scopeFlowLabel(plan, scope.flow_key ?? null, scope.range_key ?? null);
    if (oldFlow !== newFlow) {
      fields.push({ label: "完成范围", before: oldFlow, after: newFlow });
    }
    const oldVoucher = typeof old.included_voucher === "string" ? old.included_voucher : "";
    if (oldVoucher !== (scope.included_voucher ?? "")) {
      fields.push({
        label: "纳入凭证",
        before: oldVoucher || "—",
        after: scope.included_voucher || "—",
      });
    }
    if (fields.length > 0) {
      scopeDiffs.push({ id: scope.id, kind: "changed", title, fields });
    }
  }
  for (const old of snapshot.scopes) {
    if (typeof old.id !== "string" || currentScopes.has(old.id)) continue;
    if (old.removed_at != null) continue;
    scopeDiffs.push({
      id: old.id,
      kind: "removed",
      title: titleFor(typeof old.record_id === "string" ? old.record_id : null),
      fields: [{ label: "状态", before: "生效中", after: "当前计划中不存在" }],
    });
  }
  scopeDiffs.sort(
    (left, right) =>
      KIND_ORDER[left.kind] - KIND_ORDER[right.kind] || left.title.localeCompare(right.title, "zh-CN"),
  );
  return { items, scopes: scopeDiffs };
}

function DiffCounts({ summary, compact = false }: { summary: DiffSummary; compact?: boolean }) {
  if (compact) {
    return (
      <span className="plan-history-summary">
        项 +{summary.added_items} ~{summary.changed_items} -{summary.removed_items} · 范围 +
        {summary.added_scopes} ~{summary.changed_scopes} -{summary.removed_scopes}
      </span>
    );
  }
  return (
    <div className="plan-diff-chips">
      <span className="plan-diff-chip">新增计划项 {summary.added_items}</span>
      <span className="plan-diff-chip">修改计划项 {summary.changed_items}</span>
      <span className="plan-diff-chip">移除计划项 {summary.removed_items}</span>
      <span className="plan-diff-chip">新增纳入 {summary.added_scopes}</span>
      <span className="plan-diff-chip">修改纳入 {summary.changed_scopes}</span>
      <span className="plan-diff-chip">移出纳入 {summary.removed_scopes}</span>
    </div>
  );
}

function ComparisonList({ comparison }: { comparison: SnapshotComparison }) {
  const { items, scopes } = comparison;
  if (items.length === 0 && scopes.length === 0) {
    return <p className="plan-diff-empty">与当前计划一致，没有差异。</p>;
  }
  const kindLabel = (kind: ComparisonItem["kind"]) =>
    kind === "added" ? "新增" : kind === "removed" ? "移除" : "修改";
  return (
    <div className="plan-compare">
      {items.length > 0 && (
        <div className="plan-compare-group">
          <p className="plan-compare-title">计划项差异 {items.length}</p>
          <div className="plan-diff-list">
            {items.map((item) => (
              <div className="plan-diff-item" key={item.id}>
                <div className="plan-diff-item-head">
                  <span className={`plan-diff-kind kind-${item.kind}`}>{kindLabel(item.kind)}</span>
                  <span className={`plan-type type-${item.type}`}>{typeLabel(item.type)}</span>
                  <strong>{item.title}</strong>
                </div>
                {item.fields.length > 0 && (
                  <div className="plan-diff-fields">
                    {item.fields.map((field) => (
                      <div className="plan-diff-field" key={field.label}>
                        <span className="plan-diff-label">{field.label}：</span>
                        <span className="old">{field.before}</span>
                        <span aria-hidden="true">→</span>
                        <span className="new">{field.after}</span>
                      </div>
                    ))}
                  </div>
                )}
                {item.note && <p className="plan-diff-note">{item.note}</p>}
              </div>
            ))}
          </div>
        </div>
      )}
      {scopes.length > 0 && (
        <div className="plan-compare-group">
          <p className="plan-compare-title">交付范围差异 {scopes.length}</p>
          <div className="plan-diff-list">
            {scopes.map((scope) => (
              <div className="plan-diff-item" key={scope.id}>
                <div className="plan-diff-item-head">
                  <span className={`plan-diff-kind kind-${scope.kind}`}>{kindLabel(scope.kind)}</span>
                  <span className="plan-type type-record">记录</span>
                  <strong>{scope.title}</strong>
                </div>
                {scope.fields.length > 0 && (
                  <div className="plan-diff-fields">
                    {scope.fields.map((field) => (
                      <div className="plan-diff-field" key={field.label}>
                        <span className="plan-diff-label">{field.label}：</span>
                        <span className="old">{field.before}</span>
                        <span aria-hidden="true">→</span>
                        <span className="new">{field.after}</span>
                      </div>
                    ))}
                  </div>
                )}
                {scope.note && <p className="plan-diff-note">{scope.note}</p>}
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

function HistoryDialog({
  plan,
  projectId,
  onClose,
}: {
  plan: PlanOverview;
  projectId: string;
  onClose: () => void;
}) {
  const [selectedVersion, setSelectedVersion] = useState<number | null>(null);
  const revisionsQuery = useQuery({
    queryKey: ["project-plan-revisions", projectId],
    queryFn: async () => {
      const response = await api.GET("/api/v1/projects/{id}/plan/revisions", {
        params: { path: { id: projectId } },
      });
      return response.data ?? null;
    },
  });
  const data = revisionsQuery.data ?? null;
  const revisionList = useMemo(
    () => [...(data?.revisions ?? [])].sort((left, right) => right.version - left.version),
    [data?.revisions],
  );
  useEffect(() => {
    if (
      selectedVersion != null &&
      revisionList.some((revision) => revision.version === selectedVersion)
    ) {
      return;
    }
    if (revisionList.length === 0) return;
    const initial = revisionList.find((revision) => revision.is_baseline) ?? revisionList[0];
    setSelectedVersion(initial.version);
  }, [revisionList, selectedVersion]);
  const selected =
    revisionList.find((revision) => revision.version === selectedVersion) ?? revisionList[0] ?? null;
  const selectedSnapshot = useMemo(
    () => (selected ? parseSnapshot(selected.snapshot) : null),
    [selected],
  );
  const selectedDiff = useMemo(() => (selected ? parseDiff(selected.diff) : null), [selected]);
  const comparison = useMemo(
    () => (selectedSnapshot ? compareSnapshotToPlan(selectedSnapshot, plan) : null),
    [selectedSnapshot, plan],
  );

  return (
    <PlanDialogFrame
      title="历史版本"
      wide="xl"
      description="查看每次修订的原因、操作人、差异摘要；选择任一基线或历史版本，可按快照与当前计划逐字段比较计划项与交付范围。"
      onClose={onClose}
    >
      {revisionsQuery.isPending ? (
        <Feedback error={null} loading />
      ) : revisionsQuery.error ? (
        <div className="plan-form">
          <Feedback error={revisionsQuery.error} />
          <div>
            <Button type="button" variant="outline" onClick={() => void revisionsQuery.refetch()}>
              重试
            </Button>
          </div>
        </div>
      ) : revisionList.length === 0 ? (
        <p className="plan-diff-empty">暂无历史版本。确认基线或保存首次变更后会生成修订记录。</p>
      ) : (
        <div className="plan-history-layout">
          <div className="plan-history-list">
            {revisionList.map((revision) => {
              const diff = parseDiff(revision.diff);
              return (
                <button
                  key={revision.version}
                  type="button"
                  className="plan-history-version"
                  aria-pressed={selected?.version === revision.version}
                  onClick={() => setSelectedVersion(revision.version)}
                >
                  <span className="plan-history-version-top">
                    <strong>v{revision.version}</strong>
                    {revision.is_baseline ? (
                      <span className="plan-base-badge">基线</span>
                    ) : (
                      <span className="plan-rev-badge">变更</span>
                    )}
                    {revision.current && <span className="tag">当前</span>}
                  </span>
                  <span className="plan-history-reason">
                    {revision.reason || (revision.is_baseline ? "确认计划基线" : "调整计划")}
                  </span>
                  <span className="plan-history-meta">
                    {revision.actor} · {formatTime(revision.created_at)}
                  </span>
                  <DiffCounts summary={diff.summary} compact />
                </button>
              );
            })}
          </div>
          {selected && selectedSnapshot && selectedDiff && comparison && (
            <div className="plan-history-detail">
              <div className="plan-history-detail-head">
                <div className="plan-title-row">
                  <h3>v{selected.version}</h3>
                  {selected.is_baseline ? (
                    <span className="plan-base-badge">基线</span>
                  ) : (
                    <span className="plan-rev-badge">变更</span>
                  )}
                  {selected.current && <span className="tag">当前修订</span>}
                  {selected.is_baseline && plan.baseline_revision === selected.version && (
                    <span className="tag">当前基线</span>
                  )}
                </div>
                <p className="plan-history-meta">
                  {selected.actor} · {formatTime(selected.created_at)} · 请求{" "}
                  {selected.request_id.slice(0, 8)}
                </p>
                <p className="plan-history-reason">原因：{selected.reason || "—"}</p>
              </div>
              {selected.visibility.partial && (
                <div className="plan-callout is-warn">
                  <TriangleAlert size={14} />
                  <span>
                    {selected.visibility.note || "该历史版本仅按当前可见范围展示。"}
                    （隐藏计划项 {selected.visibility.hidden_items} 个，隐藏必需范围{" "}
                    {selected.visibility.hidden_required_scopes} 个）
                  </span>
                </div>
              )}
              <div className="plan-history-section">
                <h4>本版相对上一版的变更</h4>
                <DiffCounts summary={selectedDiff.summary} />
                {selectedDiff.changed_items.length > 0 && (
                  <p className="plan-history-changed">
                    修改项：
                    {selectedDiff.changed_items
                      .map((item) => {
                        const fields = Object.keys(item.changes ?? {})
                          .map((key) => SNAPSHOT_FIELDS.find((field) => field.key === key)?.label ?? key)
                          .join("、");
                        return `${item.title ?? item.id ?? "计划项"}（${fields || "字段"}）`;
                      })
                      .join("；")}
                  </p>
                )}
              </div>
              <div className="plan-history-section">
                <h4>
                  与当前计划对比（v{selected.version} → v{plan.revision}）
                </h4>
                <p className="plan-field-hint">
                  基于该版本快照中的计划项与交付范围（模板快照 v{selectedSnapshot.templateVersion ?? "—"}
                  ），与当前计划逐字段比较。
                </p>
                <ComparisonList comparison={comparison} />
              </div>
            </div>
          )}
        </div>
      )}
    </PlanDialogFrame>
  );
}

/* -------------------------------------------------------------------------- */
/* Auto-plan rules                                                            */
/* -------------------------------------------------------------------------- */

function AutoPlanDialog({
  plan,
  sendChanges,
  onClose,
  onSaved,
}: DialogBaseProps & { sendChanges: ChangeSender }) {
  const baseline = plan.baseline_revision ?? null;
  const flows = plan.template.flows;
  const viewOptions = plan.template.record_views;
  const [rules, setRules] = useState<(PlanAutoRule & { key: string })[]>(() =>
    plan.auto_plan.map((rule) => ({
      ...rule,
      key: newUuid(),
      start_rule: rule.start_rule || "next_working_day",
    })),
  );
  const [reason, setReason] = useState("");
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);

  function changeView(index: number, viewKey: string) {
    setError(null);
    setRules((previous) =>
      previous.map((rule, current) => {
        if (current !== index) return rule;
        const picked = pickAutoRule(plan, viewKey, rule.flow_key);
        return { ...rule, view_key: viewKey, flow_key: picked.flow_key, range_key: picked.range_key };
      }),
    );
  }

  function changeFlow(index: number, flowKey: string) {
    setError(null);
    setRules((previous) =>
      previous.map((rule, current) => {
        if (current !== index) return rule;
        const flow = flows.find((item) => item.key === flowKey);
        const viewName = viewOptions.find((view) => view.key === rule.view_key)?.name ?? "";
        const explicit =
          flow?.ranges.find((range) => !range.is_full && rangeInputView(range) === rule.view_key) ??
          flow?.ranges.find((range) => rangeInputView(range) === rule.view_key);
        let nextRange = explicit?.key;
        if (!nextRange) {
          const candidate = defaultRangeForView(flow, rule.view_key, viewName);
          nextRange = flow?.ranges.some((range) => range.key === candidate)
            ? candidate
            : (flow?.ranges[0]?.key ?? "");
        }
        return { ...rule, flow_key: flowKey, range_key: nextRange };
      }),
    );
  }

  function addRule() {
    setError(null);
    if (rules.length >= 20) {
      setError(new Error("自动排期规则最多配置 20 条"));
      return;
    }
    const used = new Set(rules.map((rule) => rule.view_key));
    const view = viewOptions.find((option) => !used.has(option.key));
    if (!view) {
      setError(
        new Error(
          viewOptions.length === 0
            ? "模板没有可用的记录视图，无法配置自动排期"
            : "所有记录视图均已配置自动排期规则；同一记录视图只能配置一条规则",
        ),
      );
      return;
    }
    const picked = pickAutoRule(plan, view.key);
    setRules((previous) => [
      ...previous,
      {
        key: newUuid(),
        view_key: view.key,
        flow_key: picked.flow_key,
        range_key: picked.range_key,
        start_rule: "next_working_day",
      },
    ]);
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    setError(null);
    if (rules.length > 20) {
      setError(new Error("自动排期规则最多配置 20 条"));
      return;
    }
    const seen = new Set<string>();
    for (const [index, rule] of rules.entries()) {
      if (!rule.view_key || !viewOptions.some((view) => view.key === rule.view_key)) {
        setError(new Error(`第 ${index + 1} 条规则未选择有效的记录视图`));
        return;
      }
      if (seen.has(rule.view_key)) {
        setError(new Error("同一记录视图只能配置一条自动排期规则"));
        return;
      }
      seen.add(rule.view_key);
      const flow = flows.find((item) => item.key === rule.flow_key);
      if (!flow) {
        setError(new Error(`第 ${index + 1} 条规则未选择有效的流程`));
        return;
      }
      if (!flow.ranges.some((range) => range.key === rule.range_key)) {
        setError(new Error(`第 ${index + 1} 条规则未选择有效的运行范围`));
        return;
      }
      if (!AUTO_START_RULES.some((item) => item.value === rule.start_rule)) {
        setError(new Error(`第 ${index + 1} 条规则的起算规则无效`));
        return;
      }
    }
    if (baseline != null && !reason.trim()) {
      setError(new Error("调整已确认计划须填写原因"));
      return;
    }
    setBusy(true);
    try {
      const normalized: PlanAutoRule[] = rules.map((rule) => ({
        view_key: rule.view_key,
        flow_key: rule.flow_key,
        range_key: rule.range_key,
        start_rule: rule.start_rule || "next_working_day",
      }));
      await sendChanges(
        [{ op: "set_auto_plan", auto_plan: normalized }],
        reason.trim() || "更新自动排期规则",
      );
      onSaved({
        message:
          normalized.length > 0 ? `已保存自动排期规则（${normalized.length} 条）` : "已清空自动排期规则",
      });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <PlanDialogFrame
      title="自动排期"
      wide="wide"
      description="为记录视图预选局部流程、完成范围与起算日规则。配置后，在该视图新建记录时会自动生成一条计划草稿（不发起流程）。"
      onClose={onClose}
    >
      <form className="plan-form" onSubmit={submit}>
        <div className="plan-callout is-info">
          <Info size={14} />
          <span>
            配置规则后，在对应视图新建记录时，系统会按所选范围与起算规则自动生成一条
            <strong>已排期的草稿记录计划</strong>（节点日期按模板工期推算，未设工期的节点显示待排期），但
            <strong>不会发起流程</strong>
            。草稿出现在项目计划中，可继续调整节点日期与负责人；未配置规则的视图不会自动生成草稿。
          </span>
        </div>
        {rules.length === 0 ? (
          <p className="plan-auto-empty">
            尚未配置自动排期规则。新建记录不会自动生成计划草稿；可点击下方「添加规则」开始配置。
          </p>
        ) : (
          <div className="plan-auto-list">
            {rules.map((rule, index) => {
              const flow = flows.find((item) => item.key === rule.flow_key);
              const range = flow?.ranges.find((item) => item.key === rule.range_key);
              const view = viewOptions.find((item) => item.key === rule.view_key);
              const explicitRanges = [
                ...(flow?.ranges.filter(
                  (item) => !item.is_full && rangeInputView(item) === rule.view_key,
                ) ?? []),
                ...(flow?.ranges.filter(
                  (item) => item.is_full && rangeInputView(item) === rule.view_key,
                ) ?? []),
              ];
              const rangeOptions =
                explicitRanges.length > 0 && explicitRanges.some((item) => item.key === rule.range_key)
                  ? explicitRanges
                  : (flow?.ranges ?? []);
              return (
                <div className="plan-auto-rule" key={rule.key}>
                  <div className="plan-auto-rule-head">
                    <strong>规则 {index + 1}</strong>
                    {view && <span className="tag">{view.name}</span>}
                    <span className="plan-auto-rule-summary">
                      {flow?.name ?? "未选流程"} · {range?.name ?? "未选范围"} ·{" "}
                      {autoStartRuleLabel(rule.start_rule)}
                    </span>
                    <button
                      type="button"
                      className="plan-icon-btn is-danger"
                      aria-label="移除规则"
                      title="移除规则"
                      onClick={() => {
                        setRules((previous) => previous.filter((_, current) => current !== index));
                        setError(null);
                      }}
                    >
                      <Trash2 size={15} />
                    </button>
                  </div>
                  <div className="plan-auto-rule-grid">
                    <Field label="记录视图" required>
                      <select
                        value={rule.view_key}
                        onChange={(event) => changeView(index, event.target.value)}
                      >
                        {viewOptions.map((option) => (
                          <option
                            key={option.key}
                            value={option.key}
                            disabled={
                              option.key !== rule.view_key &&
                              rules.some((other) => other.view_key === option.key)
                            }
                          >
                            {option.name}
                          </option>
                        ))}
                      </select>
                    </Field>
                    <Field label="流程" required>
                      <select
                        value={rule.flow_key}
                        onChange={(event) => changeFlow(index, event.target.value)}
                      >
                        {flows.map((item) => (
                          <option key={item.key} value={item.key}>
                            {item.name}
                          </option>
                        ))}
                      </select>
                    </Field>
                    <Field
                      label="运行范围"
                      required
                      hint="范围须以所选记录视图作为输入；若后端校验提示不一致，请改选匹配该视图的局部范围。"
                    >
                      <select
                        value={rule.range_key}
                        onChange={(event) => {
                          const value = event.target.value;
                          setRules((previous) =>
                            previous.map((item, current) =>
                              current === index ? { ...item, range_key: value } : item,
                            ),
                          );
                        }}
                      >
                        {rangeOptions.map((item) => (
                          <option key={item.key} value={item.key}>
                            {item.name}
                            {item.is_full ? "" : `（${item.node_keys.length} 个节点）`}
                          </option>
                        ))}
                      </select>
                    </Field>
                    <Field
                      label="起算规则"
                      required
                      hint="按租户日历推算：首个工作日或创建当天（遇非工作日顺延）。"
                    >
                      <select
                        value={rule.start_rule || "next_working_day"}
                        onChange={(event) => {
                          const value = event.target.value;
                          setRules((previous) =>
                            previous.map((item, current) =>
                              current === index ? { ...item, start_rule: value } : item,
                            ),
                          );
                        }}
                      >
                        {AUTO_START_RULES.map((item) => (
                          <option key={item.value} value={item.value}>
                            {item.label}
                          </option>
                        ))}
                      </select>
                    </Field>
                  </div>
                </div>
              );
            })}
          </div>
        )}
        <div className="plan-inline-actions">
          <Button
            type="button"
            variant="outline"
            onClick={addRule}
            disabled={busy || rules.length >= 20 || viewOptions.length === 0}
          >
            <Plus size={14} /> 添加规则
          </Button>
          <span className="plan-field-hint">
            最多 20 条，每个记录视图只能配置一条；当前 {rules.length}{" "}
            条。移除全部规则并保存可关闭自动排期。
          </span>
        </div>
        <ReasonField baseline={baseline} value={reason} onChange={setReason} />
        <Feedback error={error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            取消
          </Button>
          <Button type="submit" disabled={busy}>
            {busy ? "保存中…" : "保存"}
          </Button>
        </DialogFooter>
      </form>
    </PlanDialogFrame>
  );
}

/* -------------------------------------------------------------------------- */
/* Copy a stage (optionally with its direct key nodes)                        */
/* -------------------------------------------------------------------------- */

function CopyStageDialog({
  plan,
  stage,
  sendChanges,
  onClose,
  onSaved,
}: DialogBaseProps & { stage: PlanItem; sendChanges: ChangeSender }) {
  const baseline = plan.baseline_revision ?? null;
  const members = useMemo(
    () => new Map(plan.members.map((member) => [member.id, member])),
    [plan.members],
  );
  const directNodes = useMemo(
    () => plan.items.filter((item) => item.parent_id === stage.id && item.item_type === "node"),
    [plan.items, stage.id],
  );
  const batchOptions = useMemo(() => {
    const options = new Map<string, string>();
    for (const batch of plan.batches) options.set(batch.id, batch.title);
    if (stage.batch_ref && !options.has(stage.batch_ref)) {
      options.set(stage.batch_ref, stage.batch_title ?? "源阶段批次");
    }
    return [...options.entries()].map(([id, title]) => ({ id, title }));
  }, [plan.batches, stage.batch_ref, stage.batch_title]);
  const [title, setTitle] = useState(`${stage.title}（副本）`);
  const [batchRef, setBatchRef] = useState(stage.batch_ref ?? "");
  const [startDate, setStartDate] = useState(stage.planned_start ?? "");
  const [endDate, setEndDate] = useState(stage.planned_end ?? "");
  const [owner, setOwner] = useState(stage.owner_membership_id ?? "");
  const [copyNodes, setCopyNodes] = useState(directNodes.length > 0);
  const [reason, setReason] = useState("");
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    setError(null);
    const trimmedTitle = title.trim();
    if (!trimmedTitle) {
      setError(new Error("请填写新阶段标题"));
      return;
    }
    if (trimmedTitle.length > 120) {
      setError(new Error("标题应为 1 到 120 个字符"));
      return;
    }
    if (startDate && endDate && endDate < startDate) {
      setError(new Error("计划结束日期不能早于开始日期"));
      return;
    }
    if (baseline != null && !reason.trim()) {
      setError(new Error("调整已确认计划须填写原因"));
      return;
    }
    setBusy(true);
    try {
      const stageId = newUuid();
      const stageItem: PlanItemInput = {
        id: stageId,
        item_type: "stage",
        title: trimmedTitle,
        batch_ref: batchRef || null,
        planned_start: startDate || null,
        planned_end: endDate || null,
        owner_membership_id: owner || null,
        predecessor_ids: [...stage.predecessor_ids],
        completion_basis: stage.completion_basis,
      };
      if (stage.description) stageItem.description = stage.description;
      const changes: PlanChange[] = [{ op: "upsert_item", item: stageItem }];
      let copiedCount = 0;
      if (copyNodes && directNodes.length > 0) {
        // New nodes are created in dependency order so mapped predecessors
        // already exist when the backend validates each upsert. Only copied
        // node predecessors are mapped; references outside the copied set are
        // intentionally dropped (copying a stage never pulls in records/runs).
        const ordered = orderCopiedNodes(directNodes);
        const createdIds = new Map<string, string>();
        for (const source of ordered) {
          const nodeId = newUuid();
          const predecessorIds = source.predecessor_ids
            .map((oldId) => createdIds.get(oldId))
            .filter((id): id is string => Boolean(id));
          const nodeItem: PlanItemInput = {
            id: nodeId,
            item_type: "node",
            parent_id: stageId,
            title: source.title,
            description: source.description,
            flow_key: source.flow_key ?? null,
            range_key: source.range_key ?? null,
            node_key: source.node_key ?? null,
            planned_start: source.planned_start ?? null,
            planned_end: source.planned_end ?? null,
            plan_days: source.plan_days ?? null,
            owner_membership_id: source.owner_membership_id ?? null,
            locked: source.locked,
            tentative: source.tentative,
            sort_order: source.sort_order,
            predecessor_ids: predecessorIds,
          };
          changes.push({ op: "upsert_item", item: nodeItem });
          createdIds.set(source.id, nodeId);
          copiedCount += 1;
        }
      }
      await sendChanges(changes, reason.trim() || `复制阶段「${stage.title}」`);
      onSaved({
        expand: [stageId],
        highlight: stageId,
        message:
          copiedCount > 0
            ? `已复制阶段为「${trimmedTitle}」（含 ${copiedCount} 个关键节点，不含交付记录）`
            : `已复制阶段为「${trimmedTitle}」（不含交付记录与关键节点）`,
        clearFilters: true,
      });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <PlanDialogFrame
      title="复制阶段"
      wide="wide"
      description={`以「${stage.title}」为模板复制一个新阶段。仅复制阶段字段与所选关键节点；不会复制交付记录、纳入范围或流程运行，新阶段不影响原批次进度。`}
      onClose={onClose}
    >
      <form className="plan-form" onSubmit={submit}>
        <div className="plan-callout is-info">
          <Info size={14} />
          <span>
            按批次复制：新阶段默认沿用源阶段的批次与起止日期，可改成目标批次。新阶段
            <strong>不包含任何交付记录与纳入范围</strong>
            ，需重新「纳入记录」；源阶段的记录、范围与原批次进度保持不变。
          </span>
        </div>
        <div className="plan-form-grid">
          <Field label="新阶段标题" required className="span-2">
            <input
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              maxLength={120}
              placeholder="例如：首批 · 需求与研发（副本）"
            />
          </Field>
          <Field label="目标批次" hint="留空表示不指定批次；新阶段及其复制的关键节点会归入该批次。">
            <select value={batchRef} onChange={(event) => setBatchRef(event.target.value)}>
              <option value="">不指定批次</option>
              {batchOptions.map((batch) => (
                <option key={batch.id} value={batch.id}>
                  {batch.title}
                </option>
              ))}
            </select>
          </Field>
          <Field label="负责人">
            <OwnerSelect value={owner} onChange={setOwner} members={plan.members} placeholder="未指定" />
          </Field>
          <Field label="计划开始">
            <input
              type="date"
              value={startDate}
              onChange={(event) => setStartDate(event.target.value)}
            />
          </Field>
          <Field label="计划结束">
            <input type="date" value={endDate} onChange={(event) => setEndDate(event.target.value)} />
          </Field>
          <div className="plan-field span-2">
            <label className="plan-check-label">
              <input
                type="checkbox"
                checked={copyNodes}
                disabled={directNodes.length === 0}
                onChange={(event) => setCopyNodes(event.target.checked)}
              />
              <span>同时复制阶段下的关键节点</span>
            </label>
            <span className="plan-field-hint">
              {directNodes.length > 0
                ? `将复制 ${directNodes.length} 个直接节点（沿用流程、范围、节点标识、日期、负责人与锁定状态；前置项仅映射到被复制的节点）。不会复制记录计划、交付范围与流程运行。`
                : "源阶段下没有直接关键节点可复制；记录计划与交付范围始终不会复制。"}
            </span>
          </div>
        </div>
        {directNodes.length > 0 && (
          <div className="plan-copy-nodes">
            <p className="plan-copy-nodes-title">
              将复制的直接关键节点 · {directNodes.length} 个
              {!copyNodes && <span className="plan-muted">（当前未勾选，不复制）</span>}
            </p>
            <div className="plan-copy-node-list">
              {directNodes.map((node) => (
                <div className="plan-copy-node" key={node.id}>
                  <span className="plan-type type-node">节点</span>
                  <span className="plan-copy-node-title">{node.title}</span>
                  <span className="plan-copy-node-meta">
                    {node.planned_start || node.planned_end
                      ? `${node.planned_start ?? "未定"} → ${node.planned_end ?? "未定"}`
                      : "未排期"}
                    {" · "}
                    {ownerNameFor(node, members) ?? "未指定"}
                  </span>
                </div>
              ))}
            </div>
          </div>
        )}
        <ReasonField baseline={baseline} value={reason} onChange={setReason} />
        <Feedback error={error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            取消
          </Button>
          <Button type="submit" disabled={busy}>
            {busy ? "复制中…" : "保存"}
          </Button>
        </DialogFooter>
      </form>
    </PlanDialogFrame>
  );
}

/* -------------------------------------------------------------------------- */
/* Delivery scope removal and batch carry-over                                */
/* -------------------------------------------------------------------------- */

function ScopeAdjustSummary({ stage, scope }: { stage: PlanItem; scope: PlanScope }) {
  return (
    <div className="plan-adjust-summary">
      <div className="plan-adjust-summary-main">
        <span className="plan-scope-state is-active">生效中</span>
        <span className="plan-type type-record">{scope.record_title}</span>
        {scope.required ? (
          <span className="plan-risk-chip is-warning">必需</span>
        ) : (
          <span className="plan-risk-chip is-more">可选</span>
        )}
      </div>
      <div className="plan-scope-meta">
        <span>所属阶段：{stage.title}</span>
        <span>
          {scope.flow_name ?? "未指定流程"} · {scope.range_name ?? "全程"}
        </span>
        <span>
          记录 v{scope.record_revision} · 确认版本 {scope.confirmed_version}
        </span>
        {scope.record_item_title && <span>当前计划项：{scope.record_item_title}</span>}
      </div>
    </div>
  );
}

function RemoveScopeDialog({
  plan,
  stage,
  scope,
  sendChanges,
  onClose,
  onSaved,
}: DialogBaseProps & { stage: PlanItem; scope: PlanScope; sendChanges: ChangeSender }) {
  const baseline = plan.baseline_revision ?? null;
  const [reason, setReason] = useState("");
  const [voucher, setVoucher] = useState("");
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    setError(null);
    const trimmedReason = reason.trim();
    const trimmedVoucher = voucher.trim();
    if (!trimmedReason) {
      setError(new Error("移出交付清单须填写调整原因"));
      return;
    }
    if (baseline != null && !trimmedVoucher) {
      setError(new Error("调整已确认计划须填写移出凭证"));
      return;
    }
    setBusy(true);
    try {
      const change: PlanChange = {
        op: "remove_scope",
        scope_id: scope.id,
        removal_reason: trimmedReason,
        removal_voucher: trimmedVoucher,
      };
      await sendChanges([change], trimmedReason);
      onSaved({
        expand: [stage.id],
        highlight: stage.id,
        message: `已移出「${scope.record_title}」的交付范围`,
      });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <PlanDialogFrame
      title="移出范围"
      wide="wide"
      description={`将「${scope.record_title}」从阶段「${stage.title}」的交付范围中移出。`}
      onClose={onClose}
    >
      <form className="plan-form" onSubmit={submit}>
        <ScopeAdjustSummary stage={stage} scope={scope} />
        <div className="plan-callout is-warn">
          <TriangleAlert size={14} />
          <span>
            移出后：本阶段不再统计该记录，阶段进度按剩余必需项重算；若该记录未在其他阶段生效，其记录计划与节点也会从当前计划中移除。交付记录本身、已有流程运行与历史基线快照保留；如需恢复可重新「纳入记录」。
          </span>
        </div>
        <div className="plan-form-grid">
          <Field label="调整原因" required className="span-2" hint="会写入变更历史与原范围的移出记录。">
            <input
              value={reason}
              onChange={(event) => setReason(event.target.value)}
              placeholder="例如：客户确认缩减首批交付范围"
              autoComplete="off"
            />
          </Field>
          {baseline != null && (
            <Field
              label="移出凭证"
              required
              className="span-2"
              hint={`计划已确认基线 v${baseline}，调整已确认计划须填写移出凭证。`}
            >
              <input
                value={voucher}
                onChange={(event) => setVoucher(event.target.value)}
                placeholder="例如：变更单 CHG-2027-001"
                autoComplete="off"
              />
            </Field>
          )}
        </div>
        <Feedback error={error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            取消
          </Button>
          <Button type="submit" disabled={busy}>
            {busy ? "移出中…" : "确认移出"}
          </Button>
        </DialogFooter>
      </form>
    </PlanDialogFrame>
  );
}

function CarryScopeDialog({
  plan,
  stage,
  scope,
  sendChanges,
  onClose,
  onSaved,
}: DialogBaseProps & { stage: PlanItem; scope: PlanScope; sendChanges: ChangeSender }) {
  const baseline = plan.baseline_revision ?? null;
  const targets = useMemo(() => {
    const seen = new Set<string>();
    return plan.items.filter((item) => {
      if (item.item_type !== "stage" || item.id === scope.stage_item_id || seen.has(item.id)) {
        return false;
      }
      seen.add(item.id);
      return true;
    });
  }, [plan.items, scope.stage_item_id]);
  const [targetStageId, setTargetStageId] = useState(() => targets[0]?.id ?? "");
  const [reason, setReason] = useState("");
  const [voucher, setVoucher] = useState("");
  const [copyDates, setCopyDates] = useState(false);
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);
  const targetStage = targets.find((item) => item.id === targetStageId) ?? null;

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    setError(null);
    const trimmedReason = reason.trim();
    const trimmedVoucher = voucher.trim();
    if (!targetStage) {
      setError(new Error("请选择结转的目标阶段"));
      return;
    }
    if (targetStage.id === scope.stage_item_id) {
      setError(new Error("结转目标阶段不能与当前阶段相同"));
      return;
    }
    if (!trimmedReason) {
      setError(new Error("结转须填写调整原因"));
      return;
    }
    if (baseline != null && !trimmedVoucher) {
      setError(new Error("调整已确认计划须填写变更凭证"));
      return;
    }
    setBusy(true);
    try {
      const change: PlanChange = {
        op: "carry_scope",
        scope_id: scope.id,
        target_stage_id: targetStage.id,
        removal_reason: trimmedReason,
        removal_voucher: trimmedVoucher,
        copy_dates: copyDates,
      };
      await sendChanges([change], trimmedReason);
      onSaved({
        expand: [scope.stage_item_id, targetStage.id],
        highlight: targetStage.id,
        clearFilters: true,
        message: `已把「${scope.record_title}」结转到「${targetStage.title}」`,
      });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <PlanDialogFrame
      title="结转到其他阶段"
      wide="wide"
      description={`将「${scope.record_title}」从阶段「${stage.title}」结转到另一个阶段。原批次保留移出记录与历史快照，目标阶段生成新的记录计划。`}
      onClose={onClose}
    >
      <form className="plan-form" onSubmit={submit}>
        <ScopeAdjustSummary stage={stage} scope={scope} />
        <div className="plan-callout is-info">
          <Info size={14} />
          <span>
            结转后：原阶段保留一条<strong>已移出</strong>
            的范围记录与审计信息，原批次进度按剩余必需项重算，历史基线快照保持不变；目标阶段新增一条记录计划（按原范围与版本，
            <strong>不发起流程</strong>
            ），其他阶段不受影响。勾选「同时复制原计划日期」会沿用原记录计划的起止日期与锁定状态；不勾选则新记录计划为
            <strong>待排期</strong>。
          </span>
        </div>
        <div className="plan-form-grid">
          <Field
            label="目标阶段"
            required
            className="span-2"
            hint={
              targets.length === 0
                ? "当前没有其他阶段可作为结转目标；请先新建阶段。"
                : "只能结转到其他阶段；同一阶段同一记录仅保留一个生效范围。"
            }
          >
            <select
              value={targetStageId}
              onChange={(event) => setTargetStageId(event.target.value)}
              disabled={targets.length === 0}
            >
              {targets.length === 0 && <option value="">没有其他阶段</option>}
              {targets.map((item) => (
                <option key={item.id} value={item.id}>
                  {item.title}
                </option>
              ))}
            </select>
          </Field>
          <Field label="调整原因" required className="span-2" hint="会写入变更历史与原范围的移出记录。">
            <input
              value={reason}
              onChange={(event) => setReason(event.target.value)}
              placeholder="例如：客户批准结转至下一批"
              autoComplete="off"
            />
          </Field>
          {baseline != null && (
            <Field
              label="变更凭证"
              required
              className="span-2"
              hint={`计划已确认基线 v${baseline}，调整已确认的交付范围须填写变更凭证。`}
            >
              <input
                value={voucher}
                onChange={(event) => setVoucher(event.target.value)}
                placeholder="例如：变更单 BC-2027-001"
                autoComplete="off"
              />
            </Field>
          )}
          <div className="plan-field span-2">
            <label className="plan-check-label">
              <input
                type="checkbox"
                checked={copyDates}
                onChange={(event) => setCopyDates(event.target.checked)}
              />
              <span>同时复制原计划日期</span>
            </label>
            <span className="plan-field-hint">
              勾选后将沿用原记录计划的计划起止、预计结束、工期与锁定状态；不勾选则目标阶段的新记录计划为待排期。
            </span>
          </div>
        </div>
        <Feedback error={error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            取消
          </Button>
          <Button type="submit" disabled={busy || targets.length === 0}>
            {busy ? "结转中…" : "确认结转"}
          </Button>
        </DialogFooter>
      </form>
    </PlanDialogFrame>
  );
}
