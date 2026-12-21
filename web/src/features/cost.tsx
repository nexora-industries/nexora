import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  CalendarDays,
  ChartNoAxesCombined,
  CircleCheck,
  CircleDashed,
  Gauge,
  History,
  Layers3,
  ListChecks,
  PieChart,
  RotateCcw,
  SlidersHorizontal,
  ArrowRight,
  BadgeCheck,
  BarChart3,
  Check,
  ChevronDown,
  ChevronRight,
  ClipboardList,
  Clock3,
  Coins,
  FileText,
  Lightbulb,
  PackageCheck,
  Play,
  Plus,
  RefreshCw,
  Search,
  Settings2,
  Target,
  Timer,
  TrendingDown,
  TrendingUp,
  TriangleAlert,
  Wallet,
} from "lucide-react";
import { type CSSProperties, type FormEvent, type ReactNode, useState } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { useSession } from "../lib/api";
import { usePrompt } from "../components/dialog-provider";
import { Feedback, Pagination } from "../components/common";
import { Button } from "../components/ui/button";
import { DialogFooter } from "../components/ui/dialog";
import { costFetch, dateText, Modal, queryString, useCostAction } from "./cost-shared";
import { AttentionPanel, BatchActions, BatchDialog, type LiveSummary, ModelAttribution, RecordPicker, type ViewOption } from "./cost-operations";
import type { Props } from "./members";
import { amountText, CostDonut, OpportunityVisual, ProjectInvestmentChart, UnitCostVisual } from "./cost-visuals";
import { DashboardHeading, ReportPeriod, ReportRing, SummaryCard } from "./dashboard";
import "./cost.css";
import "./project-cost.css";

// The analysis endpoints intentionally return flexible evidence maps; these
// interfaces describe the stable fields the pages consume.
type Ev = Record<string, unknown>;
type CostCategory = {
  has_amount?: boolean;
  estimated_amount?: number | null;
  pending?: "unpriced" | "unreconciled" | null;
  key: string;
  label: string;
  amount: number;
  previous_amount: number;
  delta: number;
  unit_amount: number | null;
  previous_unit_amount: number | null;
  unit_delta: number | null;
  unit_delta_pct: number | null;
};
type CostPeriod = {
  kind: "date" | "batch";
  from: string;
  to: string;
  previous_from: string;
  previous_to: string;
  label: string;
  comparison_label: string;
  batch_id: string | null;
  batch_name: string | null;
  compare_batch_id: string | null;
  data_cutoff: string;
};
type CostGap = { code: string; message: string };
type CostQuality = {
  currency: string;
  known_count: number;
  unreconciled_count: number;
  unpriced_count: number;
  submitted_labor_count: number;
  pending_amount: number;
  complete: boolean;
  gaps: CostGap[];
  gap_count: number;
  text: string;
};
type CostDecompositionCategory = {
  key: string;
  label: string;
  delta: number;
  volume_effect: number;
  unit_effect: number;
  previous_unit: number;
  current_unit: number;
  unit_change: number;
};
type CostDecomposition = {
  comparable: boolean;
  reasons: string[];
  total_delta: number;
  volume_effect: number;
  unit_effect: number;
  base_units: number;
  current_units: number;
  categories: CostDecompositionCategory[];
  top_driver: { label: string; delta: number } | null;
  per_item_drivers: { label: string; unit_change: number }[];
  weighted_mix: { available: boolean; note: string };
};
type CostSuggestion = {
  signal_key: string;
  category: string;
  title: string;
  summary: string;
  sample_count: number;
  basis: string;
  scope: string;
  blocking: boolean;
  priority_score: number;
  evidence: Ev;
  assumptions: Ev;
  expected_benefit_min: number | null;
  expected_benefit_max: number | null;
  benefit_unit: string;
  benefit_currency: string;
  estimated_value_min: number | null;
  estimated_value_max: number | null;
  effort: string;
  risk: string;
  review_metric: string;
  stop_condition: string;
};
type ImprovementSummary = {
  pending: number;
  trial: number;
  review: number;
  ended: number;
  verified_total: number;
};
type TrendPeriod = {
  from: string;
  to: string;
  value: number | null;
  samples: number;
  complete: boolean;
  triggered: boolean;
  threshold_value: number;
};
type TrendAlert = {
  metric: string;
  node_key: string;
  label: string;
  baseline: number;
  currency: string;
  threshold_pct: number;
  min_samples: number;
  triggered: boolean;
  periods: TrendPeriod[];
  message: string;
};
type CostBudget = {
  id: string;
  name: string;
  amount: number;
  currency: string;
  category: string | null;
  include_labor: boolean;
  period_start: string;
  period_end: string;
  currency_match: boolean;
  covers_period: boolean;
  applicable: boolean;
  reason: string;
  used: number | null;
  ratio_pct: number | null;
  remaining: number | null;
  exceeded: boolean;
  data_complete: boolean;
};
type CostOverview = {
  live?: LiveSummary;
  coverage?: { known_amount:number; estimated_amount:number; labor:string; unlinked_model_calls:number; has_units:boolean; total_amount:number|null };
  publication?: { unit_cost_allowed:boolean; reasons:string[] };
  project_id: string;
  project_name: string;
  archived: boolean;
  role: string;
  can_manage: boolean;
  generated_at: string;
  currency: string;
  period: CostPeriod;
  metrics: {
    total: number;
    previous_total: number;
    delta: number;
    delta_pct: number | null;
    delivered: number;
    previous_delivered: number;
    in_progress: number;
    unit_cost: number | null;
    previous_unit_cost: number | null;
    provisional_unit_cost: number | null;
    unit_delta: number | null;
    unit_delta_pct: number | null;
    final: boolean;
    cycle_median_days: number | null;
    previous_cycle_median_days: number | null;
    cycle_p90_days: number | null;
    first_pass_rate: number | null;
    previous_first_pass_rate: number | null;
    first_pass_passed: number;
    first_pass_total: number;
    first_pass_unknown: number;
    model_input_tokens: number;
    model_cached_input_tokens: number;
    model_cache_hit_rate: number | null;
    model_call_count: number;
    rework_minutes: number;
    labor_minutes: number;
  };
  settings: {
    flows?: (ViewOption & { ranges: ViewOption[] })[];
    views?: ViewOption[];
    configured: boolean;
    delivery_unit: string;
    completion_flow_key: string | null;
    completion_range_key: string | null;
    completion_scope: string;
    currency: string;
    revision: number;
  };
  categories: CostCategory[];
  decomposition: CostDecomposition;
  data_quality: CostQuality;
  suggestions: CostSuggestion[];
  suggestion_count: number;
  improvement_summary: ImprovementSummary;
  budgets: CostBudget[];
  budget_summary: { total: number; applicable: number; exceeded: number };
  trend_alerts: TrendAlert[];
  trend_alert_count: number;
};
type PortfolioProject = {
  id: string;
  name: string;
  template_name: string;
  archived: boolean;
  role: string;
  total: number;
  previous_total: number;
  delta: number;
  delta_pct: number | null;
  delivered: number;
  previous_delivered: number;
  unit_cost: number | null;
  previous_unit_cost: number | null;
  unit_delta_pct: number | null;
  in_progress: number;
  gap_count: number;
  suggestion_count: number;
  improvement_summary: ImprovementSummary;
  data_quality: { gap_count: number; complete: boolean; text: string };
};
type Portfolio = {
  generated_at: string;
  currency: string;
  period: CostPeriod | null;
  project_count: number;
  total: number;
  previous_total: number;
  delta: number;
  delta_pct: number | null;
  delivered: number;
  previous_delivered: number;
  unit_cost: number | null;
  previous_unit_cost: number | null;
  categories: { key: string; label: string; amount: number }[];
  projects: PortfolioProject[];
  alerts: { project_id: string; project_name: string; kind: string; message: string }[];
  data_quality: { gap_count: number; pending_amount: number; complete: boolean };
  unallocated: { visible: boolean; amount: { amount: number; count: number } | null };
};
type CostReminderImprovement = {
  id: string;
  project_id: string;
  project_name: string;
  title: string;
  status: string;
  review_date: string | null;
  owner_name: string | null;
  due_state: string;
};
type CostReminderWait = {
  id: string;
  project_id: string;
  project_name: string;
  from_node_key: string;
  target_node_key: string;
  kind: string;
  description: string;
  due_at: string | null;
  follower: string | null;
  overdue: boolean;
};
type CostReminders = {
  improvements: CostReminderImprovement[];
  waits: CostReminderWait[];
  counts: {
    improvements: number;
    overdue_reviews: number;
    due_soon_reviews: number;
    overdue_waits: number;
    waits: number;
  };
};
type Rate = {
  id: string;
  kind: string;
  rate_key: string;
  name: string;
  unit: string;
  currency: string;
  price: number;
  effective_from: string;
  effective_to: string | null;
  version: number;
  note: string;
};
type CostBatch = {
  stage_item_id:string|null;
  id: string;
  name: string;
  description: string;
  status: string;
  started_at: string;
  completed_at: string | null;
  from: string;
  to: string;
  attributed_amount: number;
  incoming_carryover: number;
  outgoing_carryover: number;
  delivery_cost: number;
  currency: string;
  delivered: number;
  in_progress: number;
  terminated: number;
  unit_cost: number | null;
  provisional_unit_cost: number | null;
  first_pass_rate: number | null;
  first_pass_passed: number;
  first_pass_total: number;
  cycle_median_days: number | null;
  data_complete: boolean;
  unreconciled_count: number;
  unpriced_count: number;
};
type CostEntry = {
  id: string;
  entry_id: string;
  category: string;
  category_label: string;
  status: string;
  description: string;
  source_system: string;
  source_line_id: string | null;
  date: string;
  occurred_at: string | null;
  quantity: number | null;
  unit: string | null;
  unit_price: number | null;
  amount: number | null;
  currency: string;
  batch_id: string | null;
  record_id: string | null;
  instance_id: string | null;
  task_id: string | null;
  node_key: string | null;
  round: number | null;
  detail: Ev;
  allocated_share: boolean;
};
type CostBreakdownRow = {
  key: string;
  label: string;
  amount: number;
  count: number;
  missing_count: number;
  quantity: number;
  details: CostEntry[];
};
type CostBreakdown = { currency: string; group_by: string; rows: CostBreakdownRow[]; total: number; line_count: number };
type ResourceUtilizationRow = {
  resource_ref: string;
  resource_kind: string;
  sample_count: number;
  observed_minutes: number;
  avg_cpu: number | null;
  p90_cpu: number | null;
  avg_memory: number | null;
  p90_memory: number | null;
  avg_gpu: number | null;
  allocated_cpu: number | null;
  allocated_memory_gib: number | null;
  cost: number;
  currency: string;
  underutilized: boolean;
  observed_enough: boolean;
  recommendation: string;
  estimated_saving_min: number | null;
  estimated_saving_max: number | null;
};
type ResourceUtilization = {
  currency: string;
  from: string;
  to: string;
  sample_count: number;
  underutilized_count: number;
  resources: ResourceUtilizationRow[];
};
type TimeEntry = {
  id: string;
  worker_name: string;
  work_date: string;
  minutes: number;
  kind: string;
  rework_reason: string;
  role_key: string;
  role_name: string;
  status: string;
  source_system: string;
  batch_id: string | null;
  batch_name: string | null;
  record_id: string | null;
  notes: string;
  correction_reason: string;
  supersedes_id: string | null;
  confirmed_by_name: string | null;
  amount: number | null;
  hourly_rate: number | null;
  currency: string | null;
};
type Improvement = {
  id: string;
  project_id: string;
  signal_key: string;
  category: string;
  title: string;
  summary: string;
  evidence: Ev;
  assumptions: Ev;
  expected_benefit_min: number | null;
  expected_benefit_max: number | null;
  benefit_unit: string;
  benefit_currency: string;
  effort: string;
  risk: string;
  scope: string;
  owner_membership_id: string | null;
  owner_name: string | null;
  review_date: string | null;
  baseline_snapshot: Ev;
  stop_condition: string;
  status: string;
  conclusion: string;
  outcome: string;
  target_record_id: string | null;
  review_count?: number;
  accepted_at: string | null;
};
type CostReview = {
  id: string;
  reviewed_at: string;
  period_start: string | null;
  period_end: string | null;
  conclusion: string;
  outcome: string;
  note: string;
  verified_amount: number | null;
  baseline_snapshot: Ev;
  current_snapshot: Ev;
  savings_key: string;
};
type TimelineNode = {
  id: string;
  node_key: string;
  name: string;
  kind: string;
  position: number;
  depends_on: string[];
  earliest_start: string;
  started_at: string;
  finished_at: string;
  reducible_minutes: number;
  reducible_kind: string;
  reduction_label: string;
  is_target: boolean;
  owner_name: string | null;
  evidence_ref: string;
};
type SimulationVariant = {
  label: string;
  node_id: string | null;
  finish_at?: string;
  advance_minutes: number;
  critical_path?: string[];
  critical_node_names?: string[];
  valid?: boolean;
};
type SimulationResult = {
  valid: boolean;
  instance_key: string;
  reason: string;
  baseline_finish?: string;
  actual_finish?: string;
  critical_path?: string[];
  critical_node_names?: string[];
  variants: SimulationVariant[];
  nodes?: TimelineNode[];
  warning?: string;
};
type BottleneckNode = {
  node_key: string;
  node_name: string;
  sample_count: number;
  median_seconds: number;
  p90_seconds: number;
  returned_count: number;
  first_pass_rate: number | null;
  critical_path_count: number;
};
type BottleneckResult = {
  nodes: BottleneckNode[];
  waits: {
    id: string;
    flow_name: string | null;
    from_node_key: string;
    target_node_key: string;
    due_at: string | null;
    waiting_minutes: number;
    follower: string | null;
    overdue: boolean;
  }[];
  waiting_count: number;
  pending_count: number;
  timeline_instances: { instance_key: string; node_count: number; valid: boolean; has_reducible: boolean; reducible_minutes: number }[];
};
type TimelineItem = {
  id: string;
  kind: string;
  label: string;
  status: string;
  start: string;
  end: string | null;
  description: string;
  due_at?: string | null;
};
type TimelineResult = {
  instances: { id: string; flow_key: string; flow_name: string; range_key: string; status: string; started_at: string; completed_at: string | null }[];
  selected: TimelineResult["instances"][number] | null;
  items: TimelineItem[];
};

const KIND_LABELS: Record<string, string> = {
  labor: "角色时薪",
  resource: "资源单价",
  model_input: "模型输入",
  model_cached_input: "命中输入",
  model_output: "模型输出",
  storage: "存储",
  network: "网络",
};
const CATEGORY_LABELS: Record<string, string> = {
  labor: "人工折算",
  model: "智能体模型",
  compute: "计算与执行",
  storage: "存储",
  network: "网络",
  other: "其他费用",
  rework: "返工",
  review_wait: "评审等待",
  agent_input: "智能体输入",
  external: "外部等待",
};
const STATUS_LABELS: Record<string, string> = {
  verified: "账单已核对",
  usage: "按用量计价",
  estimated: "估算",
  unreconciled: "待核对",
  free: "已确认免费",
  labor_imputed: "人工折算",
  submitted: "待确认",
  confirmed: "已确认",
  superseded: "已更正",
  rejected: "已驳回",
};
const WORK_KIND_LABELS: Record<string, string> = {
  initial: "首次办理",
  review: "评审",
  rework: "返工",
  takeover: "人工接管",
  other: "其他",
};
const IMPROVEMENT_STATUS: Record<string, string> = {
  pending: "待确认",
  trial: "试行中",
  review: "待复盘",
  ended: "已结束",
};
const CONCLUSION_LABELS: Record<string, string> = {
  pending: "待结论",
  observation: "观察结果",
  verified: "已验证",
};
const OUTCOME_LABELS: Record<string, string> = {
  retain: "保留",
  continue: "继续观察",
  withdraw: "撤回",
  end: "结束",
};

function money(value: number | null | undefined, currency = "CNY") {
  if (value === null || value === undefined || Number.isNaN(value)) return "—";
  return `${amountText(value)} ${currency}`;
}

function numberFmt(value: number | null | undefined) {
  if (value === null || value === undefined || Number.isNaN(value)) return "—";
  return new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 2 }).format(value);
}

function pctText(value: number | null | undefined, digits = 1) {
  if (value === null || value === undefined) return "—";
  return `${value > 0 ? "+" : ""}${value.toFixed(digits)}%`;
}

function shortDate(value: string | null | undefined) {
  if (!value) return "—";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleDateString("zh-CN", { month: "2-digit", day: "2-digit" });
}

function durationText(seconds: number | null | undefined) {
  if (seconds === null || seconds === undefined) return "—";
  if (seconds < 60) return seconds > 0 && seconds < 1 ? "不足 1 秒" : `${numberFmt(seconds)} 秒`;
  if (seconds < 3600) return `${Math.round(seconds / 60)} 分钟`;
  return `${(seconds / 3600).toFixed(1)} 小时`;
}

function unitBenefit(item: { expected_benefit_min: number | null; expected_benefit_max: number | null; benefit_unit: string; benefit_currency: string }) {
  if (item.expected_benefit_min === null && item.expected_benefit_max === null) return "待试验";
  const min = numberFmt(item.expected_benefit_min ?? undefined);
  const max = numberFmt(item.expected_benefit_max ?? undefined);
  const range = min === max ? min : `${min}–${max}`;
  return item.benefit_unit === "currency" ? `${range} ${item.benefit_currency}` : `${range} 小时`;
}

function statusClass(value: string) {
  return `cost-status status-${value}`;
}

function Kpi({
  label,
  value,
  hint,
  tone,
  icon,
}: {
  label: string;
  value: ReactNode;
  hint?: ReactNode;
  tone?: "positive" | "negative" | "";
  icon?: ReactNode;
}) {
  return (
    <div className={`cost-kpi ${tone ? `is-${tone}` : ""}`}>
      <span className="cost-kpi-label">
        {icon && <i className="cost-kpi-icon" aria-hidden="true">{icon}</i>}
        {label}
      </span>
      <strong>{value}</strong>
      {hint && <small>{hint}</small>}
    </div>
  );
}

function Empty({ children }: { children: ReactNode }) {
  return <div className="cost-empty">{children}</div>;
}

// ---------------------------------------------------------------------------
// Portfolio
// ---------------------------------------------------------------------------

const compactAmount = new Intl.NumberFormat("zh-CN", { notation: "compact", maximumFractionDigits: 2 });
function summaryAmount(value: number | null | undefined) {
  return value != null && Math.abs(value) >= 100000 ? compactAmount.format(value) : amountText(value);
}

function PortfolioSummary({ data }: { data: Portfolio }) {
  const { currency, data_quality: quality, unallocated } = data;
  const unassigned = unallocated.visible ? unallocated.amount : null;
  return (
    <section className="report-summary" aria-label="成本汇总">
      <SummaryCard
        icon={Wallet}
        label="项目已知投入"
        value={summaryAmount(data.total)}
        detail={money(data.total, currency)}
        unit={currency}
        note={
          <>
            上期 {summaryAmount(data.previous_total)}
            {data.delta_pct != null && (
              <span className="portfolio-change">{pctText(data.delta_pct)}</span>
            )}
          </>
        }
      />
      <SummaryCard
        icon={PackageCheck}
        tone="teal"
        label="已交付成果"
        value={numberFmt(data.delivered)}
        unit="条"
        note={`上期 ${numberFmt(data.previous_delivered)} 条`}
      />
      <SummaryCard
        icon={Target}
        tone="violet"
        label="每条交付投入"
        value={summaryAmount(data.unit_cost)}
        detail={money(data.unit_cost, currency)}
        unit={currency}
        note={
          data.unit_cost === null
            ? "暂无交付，无法核算"
            : data.previous_unit_cost === null
              ? "上期暂无交付"
              : `上期 ${money(data.previous_unit_cost, currency)}`
        }
      />
      <SummaryCard
        icon={TriangleAlert}
        tone="amber"
        label="待核对与缺价"
        value={numberFmt(quality.gap_count)}
        unit="项"
        note={quality.complete ? "已知数据完整" : `待核金额 ${money(quality.pending_amount, currency)}`}
      />
      <SummaryCard
        icon={Coins}
        tone="sky"
        label="未归属费用"
        value={summaryAmount(unassigned?.amount)}
        detail={money(unassigned?.amount, currency)}
        unit={currency}
        note={unassigned ? `${unassigned.count} 条未计入项目` : "需成本管理员授权"}
      />
    </section>
  );
}

function PortfolioComposition({ data }: { data: Portfolio }) {
  const categories = data.categories
    .map((category, index) => ({
      label: category.label,
      value: category.amount,
      color: CATEGORY_COLORS[index % CATEGORY_COLORS.length],
    }))
    .sort((a, b) => b.value - a.value);
  const largest = categories[0];
  const hasShares = data.total > 0 && !categories.some((item) => item.value < 0);
  function share(value: number) {
    const percent = (value / data.total) * 100;
    if (percent > 0 && percent < 0.1) return "<0.1%";
    if (percent > 99.9 && percent < 100) return ">99.9%";
    return `${Number(percent.toFixed(1))}%`;
  }
  return (
    <section className="report-panel">
      <div className="report-panel-title">
        <h2>投入构成</h2>
        <span>全部可见项目 · {data.currency}</span>
      </div>
      <div className="report-breakdown">
        <ReportRing
          label={
            hasShares && largest ? `${largest.label}占投入的 ${share(largest.value)}` : "无可用占比"
          }
          slices={hasShares ? categories : []}
          value={hasShares && largest ? share(largest.value) : "—"}
          caption={hasShares && largest ? largest.label : "暂无占比"}
        />
        <div className="report-legend portfolio-legend">
          {categories.map((item) => (
            <div key={item.label}>
              <i style={{ background: item.color }} />
              <span>{item.label}</span>
              <strong title={money(item.value, data.currency)}>{summaryAmount(item.value)}</strong>
              <span>{hasShares ? share(item.value) : "—"}</span>
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}

function PortfolioReminders({ reminders }: { reminders: CostReminders }) {
  const { counts, waits, improvements } = reminders;
  return (
    <div className="portfolio-reminders">
      <h3>关键等待 · {counts.waits}</h3>
      {waits.length ? (
        waits.map((wait) => (
          <Link
            key={wait.id}
            to={`/projects/${wait.project_id}/costs?tab=bottlenecks`}
            className="cost-reminder-row is-wait"
          >
            <Clock3 size={14} />
            <div>
              <strong>
                {wait.project_name} · {wait.from_node_key} → {wait.target_node_key}
              </strong>
              <small>
                {wait.description || wait.kind} · 约定 {dateText(wait.due_at)}
                {wait.overdue ? " · 已逾期" : ""}
                {wait.follower ? ` · ${wait.follower}` : ""}
              </small>
            </div>
            <ArrowRight size={14} />
          </Link>
        ))
      ) : (
        <p className="cost-muted">没有逾期或 24 小时内到期的等待。</p>
      )}
      <h3>改进复盘 · {counts.improvements}</h3>
      {improvements.length ? (
        improvements.map((item) => (
          <Link
            key={item.id}
            to={`/projects/${item.project_id}/costs?tab=improvements`}
            className="cost-reminder-row"
          >
            <span
              className={`cost-status ${item.due_state === "overdue" ? "status-unreconciled" : item.due_state === "due_soon" ? "status-estimated" : ""}`}
            >
              {item.due_state === "overdue"
                ? "已逾期"
                : item.due_state === "due_soon"
                  ? "即将到期"
                  : item.due_state === "unscheduled"
                    ? "待定复查"
                    : "已排复查"}
            </span>
            <div>
              <strong>{item.title}</strong>
              <small>
                {item.project_name} · {IMPROVEMENT_STATUS[item.status] ?? item.status} · 复查{" "}
                {item.review_date ?? "待定"}
                {item.owner_name ? ` · ${item.owner_name}` : ""}
              </small>
            </div>
            <ArrowRight size={14} />
          </Link>
        ))
      ) : (
        <p className="cost-muted">暂无待跟进的改进项。</p>
      )}
    </div>
  );
}

export function CostsPage({ me }: Props) {
  const [{ from, to }, setPeriod] = useState({ from: "", to: "" });
  const [currency, setCurrency] = useState("CNY");
  const [currencyInput, setCurrencyInput] = useState("CNY");
  const [keyword, setKeyword] = useState("");
  const [template, setTemplate] = useState("");
  const [sort, setSort] = useState("delta");
  const [dialog, setDialog] = useState<"reminders" | "alerts" | null>(null);
  const [projectPage, setProjectPage] = useState(1);
  const [projectPageSize, setProjectPageSize] = useState(10);
  const q = useQuery({
    queryKey: ["cost", "portfolio", from, to, currency],
    queryFn: () => costFetch<Portfolio>(`/costs/overview${queryString({ from, to, currency })}`),
  });
  const remindersQ = useQuery({
    queryKey: ["cost", "reminders"],
    queryFn: () => costFetch<CostReminders>("/costs/reminders"),
  });
  const counts = remindersQ.data?.counts;
  const overdue = counts ? counts.overdue_reviews + counts.overdue_waits : 0;
  const data = q.data;
  const templates = [...new Set((data?.projects ?? []).map((item) => item.template_name))];
  const projects = (data?.projects ?? []).filter(
    (item) =>
      (!keyword.trim() || item.name.toLowerCase().includes(keyword.trim().toLowerCase())) &&
      (!template || item.template_name === template),
  );
  if (sort === "total") projects.sort((a, b) => b.total - a.total);
  if (sort === "delivered") projects.sort((a, b) => b.delivered - a.delivered);
  if (sort === "gap_count") projects.sort((a, b) => b.gap_count - a.gap_count);
  const projectPageCount = Math.max(1, Math.ceil(projects.length / projectPageSize));
  const currentProjectPage = Math.min(projectPage, projectPageCount);
  const projectPageStart = (currentProjectPage - 1) * projectPageSize;
  const pagedProjects = projects.slice(projectPageStart, projectPageStart + projectPageSize);
  const projectQuery = queryString({ from, to, currency });
  const alertProjects = new Map(data?.projects.map((project) => [project.id, project]));

  return (
    <div className="cost-page portfolio-page">
      <DashboardHeading
        title="降本增效"
        period={data?.period}
        updated={data && dateText(data.generated_at)}
      >
        {me.permissions.includes("cost.manage") && (
          <Button asChild variant="outline">
            <Link to="/costs/settings">
              <Settings2 size={15} />
              费率与费用配置
            </Link>
          </Button>
        )}
        <Button onClick={() => setDialog("reminders")}>
          <ClipboardList size={16} />
          待我跟进
          {counts && <span className="portfolio-badge">{counts.improvements + counts.waits}</span>}
        </Button>
      </DashboardHeading>
      <fieldset className="report-filters" aria-label="组合筛选">
        <ReportPeriod
          from={from}
          to={to}
          labels={["切换统计月份", "统计起始日", "统计截止日"]}
          onChange={(range) => {
            setPeriod(range);
            setProjectPage(1);
          }}
        />
        <label className="portfolio-currency">
          币种
          <input
            value={currencyInput}
            maxLength={3}
            onChange={(event) => {
              const code = event.target.value.toUpperCase().replace(/[^A-Z]/g, "");
              setCurrencyInput(code);
              if (code.length === 3) {
                setCurrency(code);
                setProjectPage(1);
              }
            }}
            onBlur={() => setCurrencyInput(currency)}
            aria-label="币种"
          />
        </label>
        {(from || to || currency !== "CNY") && (
          <Button
            variant="ghost"
            onClick={() => {
              setPeriod({ from: "", to: "" });
              setCurrency("CNY");
              setCurrencyInput("CNY");
              setProjectPage(1);
            }}
          >
            重置筛选
          </Button>
        )}
        {data && (
          <div className="portfolio-attention">
            {overdue > 0 && (
              <button type="button" onClick={() => setDialog("reminders")}>
                <Clock3 size={14} />
                {overdue} 项逾期
              </button>
            )}
            {data.alerts.length > 0 && (
              <button type="button" onClick={() => setDialog("alerts")}>
                <TrendingUp size={15} />
                {data.alerts.length} 条项目提醒
                <ChevronRight size={14} />
              </button>
            )}
          </div>
        )}
      </fieldset>
      <Feedback error={q.error} loading={q.isPending} />
      {data && (
        <>
          <PortfolioSummary data={data} />
          <div className="report-charts">
            <section className="report-panel">
              <div className="report-panel-title">
                <h2>项目投入对比</h2>
                <span>
                  第 {currentProjectPage} 页{pagedProjects.length > 6 ? "前 6 个项目" : ""} ·{" "}
                  {data.currency}
                </span>
              </div>
              {projects.length ? (
                <ProjectInvestmentChart projects={pagedProjects} projectQuery={projectQuery} />
              ) : (
                <Empty>暂无可比较的项目</Empty>
              )}
            </section>
            <PortfolioComposition data={data} />
          </div>
          <section className="report-panel cost-panel portfolio-details">
            <div className="report-panel-title">
              <h2>项目投入与交付</h2>
              <span>
                {projects.length === data.project_count
                  ? `共 ${data.project_count}`
                  : `${projects.length} / ${data.project_count}`}{" "}
                个项目 · {data.currency}
              </span>
              <div className="portfolio-tools">
                <label>
                  <Search size={15} />
                  <input
                    type="search"
                    aria-label="过滤项目"
                    value={keyword}
                    onChange={(event) => {
                      setKeyword(event.target.value);
                      setProjectPage(1);
                    }}
                    placeholder="按项目名称筛选"
                  />
                </label>
                <select
                  aria-label="模板"
                  value={template}
                  onChange={(event) => {
                    setTemplate(event.target.value);
                    setProjectPage(1);
                  }}
                >
                  <option value="">全部模板</option>
                  {templates.map((name) => (
                    <option key={name} value={name}>
                      {name}
                    </option>
                  ))}
                </select>
                <select
                  aria-label="项目排序"
                  value={sort}
                  onChange={(event) => {
                    setSort(event.target.value);
                    setProjectPage(1);
                  }}
                >
                  <option value="delta">投入增量优先</option>
                  <option value="total">本期投入优先</option>
                  <option value="delivered">交付量优先</option>
                  <option value="gap_count">数据缺口优先</option>
                </select>
              </div>
            </div>
            {projects.length ? (
              <>
                <div className="cost-table-wrap">
                  <table className="cost-table">
                    <thead>
                      <tr>
                        <th>项目</th>
                        <th>本期投入</th>
                        <th>较上期</th>
                        <th>交付量</th>
                        <th>单位投入</th>
                        <th>数据状态</th>
                        <th>待确认建议</th>
                        <th>操作</th>
                      </tr>
                    </thead>
                    <tbody>
                      {pagedProjects.map((item) => (
                        <tr key={item.id}>
                          <td>
                            <div className="cost-project-cell">
                              <strong>{item.name}</strong>
                              <small>
                                {item.template_name}
                                {item.archived ? " · 已归档" : ""}
                              </small>
                            </div>
                          </td>
                          <td data-label="本期投入">{amountText(item.total)}</td>
                          <td
                            data-label="较上期"
                            className={
                              item.delta > 0 ? "portfolio-increase" : item.delta < 0 ? "positive" : ""
                            }
                          >
                            {item.delta > 0 ? "+" : ""}
                            {amountText(item.delta)}
                            {item.delta_pct != null && <small>{pctText(item.delta_pct)}</small>}
                          </td>
                          <td data-label="交付量">
                            {numberFmt(item.delivered)}
                            {item.in_progress > 0 && <small>在制 {item.in_progress}</small>}
                          </td>
                          <td data-label="单位投入">{amountText(item.unit_cost)}</td>
                          <td data-label="数据状态">
                            {item.gap_count ? (
                              <span className="cost-status status-estimated">
                                {item.gap_count} 项缺口
                              </span>
                            ) : (
                              <span className="cost-status status-verified">口径完整</span>
                            )}
                          </td>
                          <td data-label="待确认建议">
                            {item.suggestion_count}
                            {item.improvement_summary.trial > 0 && (
                              <small>试行 {item.improvement_summary.trial}</small>
                            )}
                          </td>
                          <td>
                            <Link
                              className="cost-text-link"
                              to={`/projects/${item.id}/costs${projectQuery}`}
                            >
                              打开复盘 <ArrowRight size={14} />
                            </Link>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
                <div className="cost-project-pagination">
                  <label>
                    每页项目
                    <select
                      aria-label="每页项目数"
                      value={projectPageSize}
                      onChange={(event) => {
                        setProjectPageSize(Number(event.target.value));
                        setProjectPage(1);
                      }}
                    >
                      <option value={10}>10 个</option>
                      <option value={20}>20 个</option>
                      <option value={50}>50 个</option>
                    </select>
                  </label>
                  {projectPageCount > 1 && (
                    <Pagination
                      page={currentProjectPage}
                      totalPages={projectPageCount}
                      onChange={setProjectPage}
                      label="成本项目分页"
                      className="cost-project-pages"
                    />
                  )}
                </div>
              </>
            ) : data.project_count ? (
              <Empty>
                没有符合条件的项目。
                <Button
                  variant="link"
                  onClick={() => {
                    setKeyword("");
                    setTemplate("");
                    setProjectPage(1);
                  }}
                >
                  清除项目筛选
                </Button>
              </Empty>
            ) : (
              <Empty>
                当前可见范围内没有可分析的项目。<Link to="/projects">去项目空间</Link>
              </Empty>
            )}
          </section>
          <Modal
            open={dialog === "alerts"}
            onOpenChange={() => setDialog(null)}
            title="项目提醒"
            description="当前统计周期内全部可见项目的投入与交付变化"
          >
            {data.alerts.map((alert) => {
              const project = alertProjects.get(alert.project_id);
              return (
                <Link
                  key={`${alert.project_id}-${alert.kind}`}
                  to={`/projects/${alert.project_id}/costs${projectQuery}`}
                  className="cost-alert-item"
                >
                  <TrendingUp size={15} />
                  <span>
                    <strong>{alert.project_name}</strong>
                    {alert.kind === "cost_growth" && project
                      ? `投入增加 ${money(project.delta, data.currency)}`
                      : alert.message}
                  </span>
                  <ArrowRight size={14} />
                </Link>
              );
            })}
          </Modal>
        </>
      )}
      <Modal
        open={dialog === "reminders"}
        onOpenChange={() => setDialog(null)}
        title="待我跟进"
        description="当前待复盘的改进项和即将到期的关键等待，独立于统计周期。"
      >
        <Feedback error={remindersQ.error} loading={remindersQ.isPending} />
        {remindersQ.data && <PortfolioReminders reminders={remindersQ.data} />}
      </Modal>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Global rate settings
// ---------------------------------------------------------------------------

export function CostSettingsPage() {
  const qc = useQueryClient();
  const ratesQ = useQuery({
    queryKey: ["cost", "rates"],
    queryFn: () => costFetch<{ rates: Rate[] }>("/costs/rates"),
  });
  const { busy, error, run } = useCostAction();
  const managedRates = (ratesQ.data?.rates ?? []).filter(
    (rate) => rate.kind === "storage" || rate.kind === "network",
  );
  function create(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const fd = new FormData(event.currentTarget);
    void run(async () => {
      await costFetch("/costs/rates", {
        method: "POST",
        body: JSON.stringify({
          kind: String(fd.get("kind") ?? "storage"),
          rate_key: String(fd.get("rate_key") ?? ""),
          name: String(fd.get("name") ?? ""),
          unit: String(fd.get("unit") ?? "小时"),
          currency: String(fd.get("currency") ?? "CNY"),
          price: Number(fd.get("price") ?? 0),
          effective_from: new Date(String(fd.get("effective_from") ?? new Date().toISOString())).toISOString(),
          note: String(fd.get("note") ?? ""),
        }),
      });
      await qc.invalidateQueries({ queryKey: ["cost", "rates"] });
      event.currentTarget?.reset?.();
    });
  }
  return (
    <div className="cost-page">
      <div className="cost-workspace-bar">
        <Link className="cost-outline-link" to="/costs"><ArrowLeft size={15} /> 返回降本增效</Link>
        <div className="cost-workspace-actions">
          <span className="cost-count">其他成本在各自入口维护：</span>
          <Link className="cost-outline-link" to="/admin/users" title="人工成本按成员在用户管理中设置">用户管理</Link>
          <Link className="cost-outline-link" to="/agents/models?tab=prices" title="模型输入、命中输入与输出价格">模型价格</Link>
          <Link className="cost-outline-link" to="/resources" title="计算与执行成本按资源池设置">资源与节点</Link>
        </div>
      </div>
      <div className="cost-two-col">
        <section className="cost-panel">
          <div className="cost-panel-head"><div><h3>已生效的版本</h3><p>历史版本保留；发生日期会匹配当时生效的单价。</p></div><span className="cost-count">{managedRates.length} 个版本</span></div>
          <Feedback error={ratesQ.error} loading={ratesQ.isPending} />
          <div className="cost-table-wrap">
            <table className="cost-table">
              <thead><tr><th>类型</th><th>对象</th><th>单价</th><th>生效区间</th><th>版本</th></tr></thead>
              <tbody>
                {managedRates.map((rate) => (
                  <tr key={rate.id}>
                    <td><span className="cost-cat-dot" />{KIND_LABELS[rate.kind] ?? rate.kind}</td>
                    <td><strong>{rate.name}</strong><small>{rate.rate_key}</small></td>
                    <td>{numberFmt(rate.price)} {rate.currency}<small>/ {rate.unit}</small></td>
                    <td>{dateText(rate.effective_from)}<small>{rate.effective_to ? `至 ${dateText(rate.effective_to)}` : "至今"}</small></td>
                    <td>v{rate.version}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            {ratesQ.data && managedRates.length === 0 && <Empty>尚未配置补充费率。没有费率时页面仍可定位等待和用量，金额显示“待计价”。</Empty>}
          </div>
        </section>
        <section className="cost-panel">
          <div className="cost-panel-head"><div><h3>新增补充费率版本</h3><p>这里只配置存储、网络等补充费率。</p></div></div>
          <p className="cost-muted">人工、模型与资源成本分别在顶部「用户管理」「模型价格」「资源与节点」入口维护，本页不重复配置。保存后按生效时间形成新版本，历史账期仍按当时单价计算。</p>
          <form className="cost-form" onSubmit={create}>
            <label>费率类型<select name="kind" defaultValue="storage"><option value="storage">存储</option><option value="network">网络</option></select></label>
            <label>对象标识<input name="rate_key" placeholder="存储或网络计费项标识" required /></label>
            <label>显示名称<input name="name" placeholder="例如：归档存储单价" required /></label>
            <div className="cost-form-row">
              <label>单价<input name="price" type="number" step="0.000001" min="0" required /></label>
              <label>单位<input name="unit" defaultValue="小时" /></label>
              <label>币种<input name="currency" defaultValue="CNY" maxLength={3} /></label>
            </div>
            <label>生效时间<input name="effective_from" type="datetime-local" required /></label>
            <label>备注<input name="note" placeholder="依据的合同或审批单" /></label>
            <Feedback error={error} />
            <Button type="submit" disabled={busy}>保存新版本</Button>
          </form>
        </section>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Shared project filters and dialogs
// ---------------------------------------------------------------------------

const CATEGORY_COLORS = ["#5b7fe8", "#1fa8a0", "#8b6fd8", "#d9933c", "#d2668a", "#7c8aa5"];

function categoryColor(index: number): CSSProperties {
  return { "--cat-color": CATEGORY_COLORS[index % CATEGORY_COLORS.length] } as CSSProperties;
}

function AdoptDialog({
  projectId,
  suggestion,
  onClose,
}: {
  projectId: string;
  suggestion: CostSuggestion | null;
  onClose: () => void;
}) {
  const { busy, error, run } = useCostAction();
  const item = suggestion;
  if (!item) return null;
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!item) return;
    const fd = new FormData(event.currentTarget);
    const key = crypto.randomUUID();
    void run(async () => {
      await costFetch(`/projects/${projectId}/costs/improvements`, {
        method: "POST",
        headers: { "Idempotency-Key": key },
        body: JSON.stringify({
          signal_key: item.signal_key,
          category: item.category,
          title: item.title,
          summary: item.summary,
          evidence: item.evidence,
          assumptions: item.assumptions,
          expected_benefit_min: item.expected_benefit_min,
          expected_benefit_max: item.expected_benefit_max,
          benefit_unit: item.benefit_unit,
          benefit_currency: item.benefit_currency,
          effort: item.effort,
          risk: item.risk,
          scope: String(fd.get("scope") ?? item.scope),
          owner_membership_id: String(fd.get("owner_membership_id") ?? "") || null,
          review_date: String(fd.get("review_date") ?? "") || null,
          baseline_snapshot: { period: item.basis, sample_count: item.sample_count, evidence: item.evidence },
          stop_condition: String(fd.get("stop_condition") ?? item.stop_condition),
          expected_note: "采用建议时冻结的范围、负责人、复查日期与停止条件",
        }),
      });
    }, onClose);
  }
  return (
    <Modal open={Boolean(suggestion)} onOpenChange={(open) => { if (!open) onClose(); }} title="采纳并建改进项" description={suggestion.title}>
      <form className="cost-form" onSubmit={submit}>
        <div className="cost-callout"><Lightbulb size={16} /><p>{suggestion.summary}</p></div>
        <label>试行范围<textarea name="scope" rows={2} defaultValue={suggestion.scope} /></label>
        <div className="cost-form-row">
          <label>负责人 ID<input name="owner_membership_id" placeholder="可稍后在改进项里指派" /></label>
          <label>复查日期<input name="review_date" type="date" /></label>
        </div>
        <label>停止条件<textarea name="stop_condition" rows={2} defaultValue={suggestion.stop_condition} /></label>
        <p className="cost-muted">预期收益：{unitBenefit(suggestion)}。采纳后会冻结当前证据、范围、负责人和复查日；同一原因试行中不会重复建项。</p>
        <Feedback error={error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>取消</Button>
          <Button type="submit" disabled={busy}>确认采纳</Button>
        </DialogFooter>
      </form>
    </Modal>
  );
}

function SettingsDialog({
  open,
  onClose,
  projectId,
  settings,
}: {
  open: boolean;
  onClose: () => void;
  projectId: string;
  settings: CostOverview["settings"];
}) {
  const { busy, error, run } = useCostAction();
  const [flow,setFlow]=useState(settings.completion_flow_key ?? "");
  const ranges=settings.flows?.find(item=>item.key===flow)?.ranges ?? [];
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const fd = new FormData(event.currentTarget);
    void run(async () => {
      await costFetch(`/projects/${projectId}/costs/settings`, {
        method: "PUT",
        body: JSON.stringify({
          delivery_unit: String(fd.get("delivery_unit") ?? "需求"),
          completion_flow_key: String(fd.get("completion_flow_key") ?? "") || null,
          completion_range_key: String(fd.get("completion_range_key") ?? "") || null,
          completion_scope: String(fd.get("completion_scope") ?? "effective_instance"),
          currency: String(fd.get("currency") ?? "CNY").toUpperCase(),
          revision: settings.revision,
        }),
      });
    }, onClose);
  }
  return (
    <Modal open={open} onOpenChange={(value) => { if (!value) onClose(); }} title="交付口径与设置" description="请核对当前项目的交付单位和完成条件。保存后按项目设置显示。">
      <form className="cost-form" onSubmit={submit}>
        <div className="cost-form-row">
          <label>交付单位<input name="delivery_unit" defaultValue={settings.delivery_unit} required /></label>
          <label>币种<input name="currency" defaultValue={settings.currency} maxLength={3} required /></label>
        </div>
        <label>完成条件<select name="completion_scope" defaultValue={settings.completion_scope}><option value="effective_instance">按计划有效实例和确认版本</option><option value="record_instance">按明确关联记录的完成实例</option><option value="manual">由负责人手工登记</option></select></label>
        <div className="cost-form-row">
          <label>交付流程<select name="completion_flow_key" value={flow} onChange={e=>setFlow(e.target.value)}>
            <option value="">未指定</option>{settings.flows?.map(item=><option key={item.key} value={item.key}>{item.name}</option>)}
          </select></label>
          <label>流程范围<select name="completion_range_key" key={flow} defaultValue={flow===settings.completion_flow_key ? settings.completion_range_key ?? "" : ""}>
            <option value="">完整流程</option>{ranges.map(item=><option key={item.key} value={item.key}>{item.name}</option>)}
          </select></label>
        </div>
        <p className="cost-muted">当前修订号 v{settings.revision}。更正后的批次和结转会沿原口径重新计算，不重复记账。</p>
        <Feedback error={error} />
        <DialogFooter><Button type="button" variant="outline" onClick={onClose}>取消</Button><Button type="submit" disabled={busy}>保存口径</Button></DialogFooter>
      </form>
    </Modal>
  );
}

function EntryDialog({ open, onClose, projectId, currency, batches }: { open: boolean; onClose: () => void; projectId: string; currency: string; batches: CostBatch[] }) {
  const { busy, error, run } = useCostAction();
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const fd = new FormData(event.currentTarget);
    void run(async () => {
      await costFetch(`/projects/${projectId}/costs/entries`, {
        method: "POST",
        body: JSON.stringify({
          category: String(fd.get("category") ?? "other"),
          description: String(fd.get("description") ?? ""),
          occurred_at: new Date(String(fd.get("occurred_at") ?? new Date().toISOString())).toISOString(),
          currency: String(fd.get("currency") ?? currency).toUpperCase(),
          amount: Number(fd.get("amount") ?? 0),
          status: String(fd.get("status") ?? "estimated"),
          unit: String(fd.get("unit") ?? "次"),
          quantity: fd.get("quantity") ? Number(fd.get("quantity")) : null,
          source_system: String(fd.get("source_system") ?? "manual"),
          source_line_id: String(fd.get("source_line_id") ?? "") || null,
          batch_id: String(fd.get("batch_id") ?? "") || null,
        }),
      });
    }, onClose);
  }
  return (
    <Modal open={open} onOpenChange={(value) => { if (!value) onClose(); }} title="记录一笔费用" description="直接归属优先；共享账单先记到付款项目，再做有依据的分摊。">
      <form className="cost-form" onSubmit={submit}>
        <div className="cost-form-row">
          <label>类别<select name="category" defaultValue="other"><option value="other">其他费用</option><option value="model">智能体模型</option><option value="compute">计算与执行</option><option value="storage">存储</option><option value="network">网络</option></select></label>
          <label>状态<select name="status" defaultValue="estimated"><option value="verified">账单已核对</option><option value="usage">按用量计价</option><option value="estimated">估算</option><option value="unreconciled">待核对</option><option value="free">已确认免费</option></select></label>
          <label>币种<input name="currency" defaultValue={currency} maxLength={3} /></label>
        </div>
        <label>说明<input name="description" placeholder="合同、账单行或资源用途" required /></label>
        <div className="cost-form-row">
          <label>金额<input name="amount" type="number" step="0.000001" min="0" /></label>
          <label>数量<input name="quantity" type="number" step="0.000001" min="0" /></label>
          <label>单位<input name="unit" defaultValue="次" /></label>
        </div>
        <div className="cost-form-row">
          <label>发生时间<input name="occurred_at" type="datetime-local" required /></label>
          <label>批次<select name="batch_id" defaultValue=""><option value="">不归入批次</option>{batches.map((batch) => <option key={batch.id} value={batch.id}>{batch.name}</option>)}</select></label>
        </div>
        <div className="cost-form-row">
          <label>来源系统<input name="source_system" defaultValue="manual" /></label>
          <label>原始行标识<input name="source_line_id" placeholder="用于重复导入去重" /></label>
        </div>
        <Feedback error={error} />
        <DialogFooter><Button type="button" variant="outline" onClick={onClose}>取消</Button><Button type="submit" disabled={busy}>保存费用</Button></DialogFooter>
      </form>
    </Modal>
  );
}

function TimeDialog({
  views, activeBatch,
  open,
  onClose,
  projectId,
  batches,
}: {
  open: boolean;
  onClose: () => void;
  projectId: string;
  batches: CostBatch[];
  views: ViewOption[]; activeBatch:string;
}) {
  const { busy, error, run } = useCostAction();
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const fd = new FormData(event.currentTarget);
    const minutes = Number(fd.get("minutes") ?? 0);
    void run(async () => {
      await costFetch(`/projects/${projectId}/costs/time-entries`, {
        method: "POST",
        body: JSON.stringify({
          record_id: fd.get("record") ? JSON.parse(String(fd.get("record"))).id : null,
          work_date: String(fd.get("work_date") ?? ""),
          minutes,
          kind: String(fd.get("kind") ?? "initial"),
          role_key: String(fd.get("role_key") ?? "default"),
          role_name: String(fd.get("role_name") ?? "开发"),
          rework_reason: String(fd.get("rework_reason") ?? ""),
          batch_id: String(fd.get("batch_id") ?? "") || null,
          notes: String(fd.get("notes") ?? ""),
        }),
      });
    }, onClose);
  }
  return (
    <Modal open={open} onOpenChange={(value) => { if (!value) onClose(); }} title="填报实际工时" description="成员提交后由项目指定的确认人核对；只计已确认且未被更正替代的版本。人工成本按成员在用户管理中设置的生效时薪计价。">
      <form className="cost-form" onSubmit={submit}>
        <div className="cost-form-row">
          <label>工作日期<input name="work_date" type="date" required /></label>
          <label>实际分钟<input name="minutes" type="number" min="0" max="1440" step="1" required /></label>
          <label>类型<select name="kind" defaultValue="initial">{Object.entries(WORK_KIND_LABELS).map(([key, label]) => <option key={key} value={key}>{label}</option>)}</select></label>
        </div>
        <div className="cost-form-row">
          <label>角色标签（仅分类）<input name="role_key" defaultValue="member" /></label>
          <label>角色显示名<input name="role_name" defaultValue="成员" /></label>
          <label>批次<select name="batch_id" defaultValue={activeBatch}><option value="">不归入批次</option>{batches.map((batch) => <option key={batch.id} value={batch.id}>{batch.name}</option>)}</select></label>
        </div>
        {views.length>0 && <RecordPicker projectId={projectId} views={views} required={false}/>}
        <label>返工原因<input name="rework_reason" placeholder="仅返工工时填写；将按原因归并建议" /></label>
        <label>说明<input name="notes" /></label>
        <Feedback error={error} />
        <DialogFooter><Button type="button" variant="outline" onClick={onClose}>取消</Button><Button type="submit" disabled={busy}>提交工时</Button></DialogFooter>
      </form>
    </Modal>
  );
}

// ---------------------------------------------------------------------------
// Overview, analysis, bottleneck and improvement tabs
// ---------------------------------------------------------------------------

function BudgetDialog({
  open,
  onClose,
  projectId,
  currency,
  defaultStart,
  defaultEnd,
}: {
  open: boolean;
  onClose: () => void;
  projectId: string;
  currency: string;
  defaultStart: string;
  defaultEnd: string;
}) {
  const { busy, error, run } = useCostAction();
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const fd = new FormData(event.currentTarget);
    void run(async () => {
      await costFetch(`/projects/${projectId}/costs/budgets`, {
        method: "POST",
        body: JSON.stringify({
          name: String(fd.get("name") ?? ""),
          amount: Number(fd.get("amount") ?? 0),
          currency: String(fd.get("currency") ?? currency).toUpperCase(),
          category: String(fd.get("category") ?? "") || null,
          include_labor: fd.get("include_labor") === "on",
          period_start: String(fd.get("period_start") ?? ""),
          period_end: String(fd.get("period_end") ?? ""),
        }),
      });
    }, onClose);
  }
  return (
    <Modal open={open} onOpenChange={(value) => { if (!value) onClose(); }} title="设置投入预算" description="只对照约定范围和费用类别；范围、币种、期间不匹配时不显示已用比例。">
      <form className="cost-form" onSubmit={submit}>
        <label>预算名称<input name="name" placeholder="例如：本季度交付投入上限" required /></label>
        <div className="cost-form-row">
          <label>金额<input name="amount" type="number" step="0.01" min="0.01" required /></label>
          <label>币种<input name="currency" defaultValue={currency} maxLength={3} /></label>
          <label>费用类别<select name="category" defaultValue=""><option value="">全部费用</option><option value="labor">人工折算</option><option value="model">智能体模型</option><option value="compute">计算与执行</option><option value="storage">存储</option><option value="network">网络</option><option value="other">其他费用</option></select></label>
        </div>
        <div className="cost-form-row">
          <label>开始日期<input name="period_start" type="date" defaultValue={defaultStart} required /></label>
          <label>结束日期<input name="period_end" type="date" defaultValue={defaultEnd} required /></label>
        </div>
        <label className="cost-check-single"><input name="include_labor" type="checkbox" defaultChecked /> 含人工折算（不勾选则只对照外部现金费用）</label>
        <p className="cost-muted">含人工的投入预算才计入人工折算；现金支出预算只对照约定的外部费用。</p>
        <Feedback error={error} />
        <DialogFooter><Button type="button" variant="outline" onClick={onClose}>取消</Button><Button type="submit" disabled={busy}>保存预算</Button></DialogFooter>
      </form>
    </Modal>
  );
}

function BaselineDialog({
  open,
  onClose,
  projectId,
  currency,
}: {
  open: boolean;
  onClose: () => void;
  projectId: string;
  currency: string;
}) {
  const { busy, error, run } = useCostAction();
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const fd = new FormData(event.currentTarget);
    void run(async () => {
      await costFetch(`/projects/${projectId}/costs/trend-baselines`, {
        method: "PUT",
        body: JSON.stringify({
          metric: String(fd.get("metric") ?? "unit_cost"),
          node_key: String(fd.get("node_key") ?? "") || "",
          currency: String(fd.get("currency") ?? currency).toUpperCase(),
          baseline: Number(fd.get("baseline") ?? 0),
          threshold_pct: Number(fd.get("threshold_pct") ?? 20),
          min_samples: Number(fd.get("min_samples") ?? 10),
        }),
      });
    }, onClose);
  }
  return (
    <Modal open={open} onOpenChange={(value) => { if (!value) onClose(); }} title="设置趋势基线" description="提醒只使用事先选定的非零基线；连续两个互不重叠的完整 28 天周期各有不少于最小样本数的同类样本，且均高出基线阈值时才提醒。">
      <form className="cost-form" onSubmit={submit}>
        <div className="cost-form-row">
          <label>指标<select name="metric" defaultValue="unit_cost"><option value="unit_cost">单位交付投入</option><option value="wait_median">流程节点等待中位数</option></select></label>
          <label>节点 key（等待指标可选）<input name="node_key" placeholder="留空为全部已完成节点" /></label>
          <label>币种<input name="currency" defaultValue={currency} maxLength={3} /></label>
        </div>
        <div className="cost-form-row">
          <label>基线（非零）<input name="baseline" type="number" step="0.01" min="0.01" required /></label>
          <label>高出基线 %<input name="threshold_pct" type="number" step="0.1" min="0.1" max="1000" defaultValue="20" required /></label>
          <label>最小样本数<input name="min_samples" type="number" step="1" min="2" max="10000" defaultValue="10" required /></label>
        </div>
        <p className="cost-muted">单位投入的样本按完成日期统计；等待中位数使用已完成节点轮次。预算超限和关键项逾期独立提醒，不受本基线影响。</p>
        <Feedback error={error} />
        <DialogFooter><Button type="button" variant="outline" onClick={onClose}>取消</Button><Button type="submit" disabled={busy}>保存基线</Button></DialogFooter>
      </form>
    </Modal>
  );
}

function SuggestionActions({
  item,
  onAdopt,
  onDisposition,
}: {
  item: CostSuggestion;
  onAdopt: (item: CostSuggestion) => void;
  onDisposition: (item: CostSuggestion, state: "deferred" | "rejected") => void;
}) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <div className="cost-suggestion-actions">
        <Button variant="ghost" className="cost-link-button" aria-expanded={open} onClick={() => setOpen(!open)}>
          查看依据 <ChevronDown size={14} />
        </Button>
        <Button variant="outline" onClick={() => onAdopt(item)}>采纳并建改进项</Button>
        <Button variant="ghost" onClick={() => onDisposition(item, "deferred")}>暂缓至下批</Button>
        <Button variant="ghost" onClick={() => onDisposition(item, "rejected")}>原因不符</Button>
      </div>
      {open && (
        <div className="cost-evidence">
          <div><strong>样本</strong><span>{item.sample_count} 个 · {item.basis}</span></div>
          <div><strong>影响范围</strong><span>{item.scope}</span></div>
          <div><strong>推算假设</strong><pre>{JSON.stringify(item.assumptions, null, 2)}</pre></div>
          <div><strong>证据</strong><pre>{JSON.stringify(item.evidence, null, 2)}</pre></div>
          <div><strong>复查指标与停止条件</strong><span>{item.review_metric}。{item.stop_condition}。</span></div>
        </div>
      )}
    </>
  );
}

function BudgetPanel({ data, onCreateBudget }: { data: CostOverview; onCreateBudget: () => void }) {
  return (
    <section className="cost-panel pc-budget">
      <div className="cost-section-head">
        <div>
          <h3>
            <Wallet size={18} />
            投入预算对照
          </h3>
        </div>
        <div className="cost-budget-actions">
          <span className="cost-count">
            {data.budget_summary.applicable} 个适用 · {data.budget_summary.exceeded} 个超出
          </span>
          {data.can_manage && (
            <Button variant="outline" onClick={onCreateBudget}>
              <Plus size={14} /> 设置预算
            </Button>
          )}
        </div>
      </div>
      {data.budgets.length ? (
        <div className="cost-budgets">
          {data.budgets.map((budget) => (
            <article
              className={`cost-budget-card ${budget.exceeded ? "is-exceeded" : ""}`}
              key={budget.id}
            >
              <div className="cost-budget-head">
                <strong>{budget.name}</strong>
                <span>
                  {budget.include_labor ? "含人工折算" : "外部费用"} ·{" "}
                  {budget.category ? (CATEGORY_LABELS[budget.category] ?? budget.category) : "全部费用"}{" "}
                  · {budget.period_start} 至 {budget.period_end}
                </span>
              </div>
              {budget.applicable && budget.used !== null && budget.ratio_pct !== null ? (
                <>
                  <div className="cost-budget-line">
                    <strong>{money(budget.used, budget.currency)}</strong>
                    <span>
                      / {money(budget.amount, budget.currency)} · {budget.ratio_pct.toFixed(1)}%
                    </span>
                    <em className={budget.exceeded ? "negative" : ""}>
                      {budget.exceeded
                        ? `超出 ${money((budget.remaining ?? 0) * -1, budget.currency)}`
                        : `剩余 ${money(budget.remaining, budget.currency)}`}
                    </em>
                  </div>
                  <div className="cost-budget-bar">
                    <i
                      className={budget.exceeded ? "is-exceeded" : ""}
                      style={{ width: `${Math.min(100, Math.max(0, budget.ratio_pct))}%` }}
                    />
                  </div>
                  {!budget.data_complete && (
                    <small>当前预算对照基于已知金额，另有缺价或待核对费用未计入。</small>
                  )}
                </>
              ) : (
                <small>不显示已用比例：{budget.reason || "预算范围与当前分析范围不匹配"}</small>
              )}
            </article>
          ))}
        </div>
      ) : (
        <p className="cost-muted">
          尚未设置预算。预算只对照约定的范围、币种、期间和费用类别，不与建议收益混算。
        </p>
      )}
    </section>
  );
}

function OverviewTab({
  attention,
  data,
  onAdopt,
  onDisposition,
  onOpenAnalysis,
  onCreateBatch,
  onCreateBudget,
  onCreateBaseline,
}: {
  data: CostOverview;
  onAdopt: (item: CostSuggestion) => void;
  onDisposition: (item: CostSuggestion, state: "deferred" | "rejected") => void;
  attention: ReactNode;
  onOpenAnalysis: (category?: string) => void;
  onCreateBatch: () => void;
  onCreateBudget: () => void;
  onCreateBaseline: () => void;
}) {
  const m = data.metrics;
  const d = data.decomposition;
  const gaps = [
    ...new Set([
      ...data.data_quality.gaps.map((gap) => gap.message),
      ...(data.period.batch_id ? (data.publication?.reasons ?? []) : []),
    ]),
  ];
  return (
    <div className="cost-tab-content pc-overview">
      <section className="cost-section" aria-label="经营指标">
        <div className="cost-kpis">
          <Kpi
            icon={<Wallet size={15} />}
            label="已知投入"
            value={money(data.coverage?.known_amount ?? m.total, data.currency)}
            hint={
              data.coverage?.estimated_amount
                ? `另有估算 ${money(data.coverage.estimated_amount, data.currency)}`
                : data.coverage?.labor === "not_reported"
                  ? "尚未报工 · 总成本待核算"
                  : data.coverage?.labor === "pending"
                    ? "工时待确认"
                    : data.coverage?.labor === "unpriced"
                      ? "人工待计价"
                      : data.coverage?.total_amount == null
                        ? "总成本待核算"
                        : "已核算本批投入"
            }
          />
          <Kpi
            icon={<Target size={15} />}
            label={`每${data.settings.delivery_unit === "物料清单" ? "份物料清单" : data.settings.delivery_unit}投入`}
            value={money(data.period.batch_id ? m.unit_cost : null, data.currency)}
            hint={
              m.final && data.period.batch_id
                ? `上期 ${money(m.previous_unit_cost, data.currency)} · ${pctText(m.unit_delta_pct)}`
                : (data.publication?.reasons[0] ?? "请按交付批次复盘")
            }
            tone={
              m.unit_delta !== null && m.unit_delta > 0
                ? "negative"
                : m.unit_delta !== null
                  ? "positive"
                  : ""
            }
          />
          <Kpi
            icon={<PackageCheck size={15} />}
            label="有效完成交付"
            value={m.delivered}
            hint={`上期 ${m.previous_delivered} · ${!data.coverage?.has_units ? "未登记交付成果" : m.in_progress > 0 ? `在制 ${m.in_progress} 条已单列` : "无在制项"}`}
          />
          <Kpi
            icon={<Timer size={15} />}
            label="交付周期中位数"
            value={m.cycle_median_days === null ? "—" : `${m.cycle_median_days.toFixed(1)} 天`}
            hint={`P90 ${m.cycle_p90_days === null ? "—" : `${m.cycle_p90_days.toFixed(1)} 天`} · 上期中位数 ${m.previous_cycle_median_days === null ? "—" : `${m.previous_cycle_median_days.toFixed(1)} 天`}`}
          />
          <Kpi
            icon={<BadgeCheck size={15} />}
            label="首次验证通过"
            value={m.first_pass_rate === null ? "—" : `${(m.first_pass_rate * 100).toFixed(1)}%`}
            hint={
              m.first_pass_total === 0
                ? "暂无首次验证样本"
                : `${m.first_pass_passed}/${m.first_pass_total}${m.first_pass_unknown > 0 ? `，另有 ${m.first_pass_unknown} 条无结论` : ""} · 上期 ${m.previous_first_pass_rate === null ? "—" : `${(m.previous_first_pass_rate * 100).toFixed(1)}%`}`
            }
          />
        </div>
      </section>
      {attention}
      {gaps.length > 0 && (
        <details className="pc-coverage">
          <summary>
            <TriangleAlert size={16} />
            <strong>核算与交付依据</strong>
            <span>{data.data_quality.text}</span>
            <span className="pc-coverage-count">{gaps.length} 项待完善</span>
            <ChevronDown size={16} />
          </summary>
          <ul>
            {gaps.map((message) => (
              <li key={message}>{message}</li>
            ))}
          </ul>
        </details>
      )}
      <section className="cost-visual-grid" aria-label="投入与改进价值可视化">
        <section className="cost-panel cost-visual-panel">
          <div className="cost-panel-head">
            <h3>
              <PieChart size={18} />
              费用构成
            </h3>
            <button type="button" className="cost-visual-link" onClick={() => onOpenAnalysis()}>
              查看费用明细 <ArrowRight size={14} />
            </button>
          </div>
          <div className="pc-composition">
            <CostDonut
              showLegend={false}
              currency={data.currency}
              total={data.coverage?.known_amount ?? m.total}
              items={data.categories.map((item, index) => ({
                key: item.key,
                label: item.label,
                value: item.amount,
                color: CATEGORY_COLORS[index % CATEGORY_COLORS.length],
              }))}
            />
            <div className="pc-categories">
              {data.categories.map((cat, index) => {
                const pending =
                  cat.pending === "unreconciled"
                    ? "待核对"
                    : cat.pending === "unpriced"
                      ? "待计价"
                      : null;
                const empty =
                  cat.key === "labor"
                    ? data.coverage?.labor === "pending"
                      ? "待确认"
                      : "未填报"
                    : "暂无记录";
                const share =
                  cat.has_amount !== false && m.total > 0 ? (cat.amount / m.total) * 100 : null;
                const notes = [
                  share === null ? null : `${share.toFixed(1)}%`,
                  cat.has_amount !== false && pending,
                  cat.estimated_amount != null && `含估算 ${money(cat.estimated_amount, data.currency)}`,
                  m.final &&
                    data.period.batch_id &&
                    cat.has_amount !== false &&
                    cat.unit_amount !== null &&
                    `每条 ${money(cat.unit_amount, data.currency)}`,
                ].filter(Boolean);
                return (
                  <button
                    type="button"
                    className="cost-compose-button"
                    key={cat.key}
                    style={categoryColor(index)}
                    onClick={() => onOpenAnalysis(cat.key)}
                  >
                    <span>
                      <i />
                      {cat.label}
                    </span>
                    <strong>
                      {cat.has_amount === false ? (pending ?? empty) : money(cat.amount, data.currency)}
                    </strong>
                    <small>{notes.join(" · ")}</small>
                  </button>
                );
              })}
            </div>
          </div>
        </section>
        <section className="cost-panel cost-visual-panel">
          <div className="cost-panel-head">
            <h3>
              <ChartNoAxesCombined size={18} />
              交付表现
            </h3>
            <span className="cost-count">本期与上期</span>
          </div>
          <UnitCostVisual
            current={data.period.batch_id && m.final ? m.unit_cost : null}
            previous={data.period.batch_id && m.final ? m.previous_unit_cost : null}
            currency={data.currency}
            unit={data.settings.delivery_unit}
            firstPass={m.first_pass_rate}
            previousFirstPass={m.previous_first_pass_rate}
            cycle={m.cycle_median_days}
            previousCycle={m.previous_cycle_median_days}
            verified={data.improvement_summary.verified_total}
          />
        </section>
      </section>

      {data.suggestions.length > 0 && (
        <section className="cost-section">
          <div className="cost-section-head">
            <div>
              <h3>
                <Lightbulb size={18} />
                下一批先改什么？
              </h3>
            </div>
            <span className="cost-count">最多展示 3 条 · 系统先按统一口径计算差异</span>
          </div>
          <div className="cost-suggestions">
            {data.suggestions.slice(0, 3).map((item, index) => (
              <article
                className={`cost-suggestion ${item.blocking ? "is-blocking" : ""}`}
                key={item.signal_key}
              >
                <div className="cost-suggestion-index">{String(index + 1).padStart(2, "0")}</div>
                <div className="cost-suggestion-main">
                  <div className="cost-suggestion-title">
                    <span className="cost-category-tag">
                      {CATEGORY_LABELS[item.category] ?? item.category}
                    </span>
                    {item.blocking && (
                      <span className="cost-status status-unreconciled">当前关键阻塞</span>
                    )}
                    <span className="cost-count">{item.sample_count} 条样本</span>
                  </div>
                  <h4>{item.title}</h4>
                  <p>{item.summary}</p>
                  <dl className="cost-suggestion-facts">
                    <div>
                      <dt>预期收益</dt>
                      <dd>
                        {unitBenefit(item)}
                        {item.estimated_value_max !== null
                          ? `（约 ${money(item.estimated_value_max, data.currency)}）`
                          : ""}
                      </dd>
                    </div>
                    <div>
                      <dt>实施代价</dt>
                      <dd>{item.effort}</dd>
                    </div>
                    <div>
                      <dt>风险</dt>
                      <dd>{item.risk}</dd>
                    </div>
                  </dl>
                  <SuggestionActions item={item} onAdopt={onAdopt} onDisposition={onDisposition} />
                </div>
              </article>
            ))}
          </div>
        </section>
      )}
      <div className={data.budgets.length || data.trend_alerts.length ? "pc-stack" : "pc-pair"}>
        <BudgetPanel data={data} onCreateBudget={onCreateBudget} />
        <section className="cost-panel pc-budget">
          <div className="cost-section-head">
            <div>
              <h3>
                <TrendingUp size={18} />
                趋势提醒
              </h3>
            </div>
            <div className="cost-budget-actions">
              <span className="cost-count">{data.trend_alert_count} 项达到提醒条件</span>
              {data.can_manage && (
                <Button variant="outline" onClick={onCreateBaseline}>
                  <Plus size={14} /> 设置趋势基线
                </Button>
              )}
            </div>
          </div>
          {data.trend_alerts.length ? (
            <div className="cost-trend-grid">
              {data.trend_alerts.map((alert) => (
                <article
                  className={`cost-trend-card ${alert.triggered ? "is-triggered" : ""}`}
                  key={`${alert.metric}-${alert.node_key}-${alert.currency}`}
                >
                  <div className="cost-trend-head">
                    <div>
                      <strong>{alert.label}</strong>
                      <small>
                        {alert.currency} · 基线{" "}
                        {alert.metric === "unit_cost"
                          ? money(alert.baseline, alert.currency)
                          : `${numberFmt(alert.baseline)} 分钟`}{" "}
                        · 阈值 +{alert.threshold_pct}% · 最小样本 {alert.min_samples}
                      </small>
                    </div>
                    <span
                      className={alert.triggered ? "cost-status status-unreconciled" : "cost-status"}
                    >
                      {alert.triggered ? "达到提醒条件" : "未触发"}
                    </span>
                  </div>
                  <div className="cost-trend-periods">
                    {alert.periods.map((period, index) => (
                      <div
                        key={`${period.from}-${period.to}`}
                        className={period.triggered ? "is-over" : ""}
                      >
                        <span>
                          {index === 0 ? "上一完整周期" : "最近完整周期"} · {period.from} 至 {period.to}
                        </span>
                        <strong>
                          {period.value === null
                            ? "—"
                            : alert.metric === "unit_cost"
                              ? money(period.value, alert.currency)
                              : `${period.value.toFixed(1)} 分钟`}
                        </strong>
                        <small>
                          {period.samples} 个样本 · 阈值{" "}
                          {alert.metric === "unit_cost"
                            ? money(period.threshold_value, alert.currency)
                            : `${period.threshold_value.toFixed(1)} 分钟`}{" "}
                          · {period.triggered ? "高于阈值" : "未达到"}
                        </small>
                      </div>
                    ))}
                  </div>
                  <p>{alert.message}</p>
                </article>
              ))}
            </div>
          ) : (
            <p className="cost-muted">
              设置非零基线后，连续两个完整的 28 天周期超出阈值时提醒。默认每期至少需要 10 个同类样本。
            </p>
          )}
        </section>
      </div>
      <section className="cost-panel cost-decomposition">
        <div className="cost-panel-head">
          <div>
            <h3>
              {!d.comparable
                ? "投入变化待核实"
                : m.delta >= 0
                  ? `为什么多花了 ${money(m.delta, data.currency)}？`
                  : `为什么少花了 ${money(-m.delta, data.currency)}？`}
            </h3>
            <p>同一组可比的已结束批次：交付量变化 × 上批单位投入 + 本批交付量 × 单位投入变化。</p>
          </div>
        </div>
        {d.comparable ? (
          <>
            <div className="cost-formula">
              <div>
                <span>交付量变化</span>
                <strong>
                  {d.volume_effect > 0 ? "+" : ""}
                  {money(d.volume_effect, data.currency)}
                </strong>
                <small>
                  {d.base_units} → {d.current_units} 条 × 上批单位投入
                </small>
              </div>
              <div>
                <span>单位投入变化</span>
                <strong>
                  {d.unit_effect > 0 ? "+" : ""}
                  {money(d.unit_effect, data.currency)}
                </strong>
                <small>{d.current_units} 条 × 单位变化</small>
              </div>
              <div className="is-total">
                <span>总变化</span>
                <strong>
                  {d.total_delta > 0 ? "+" : ""}
                  {money(d.total_delta, data.currency)}
                </strong>
                <small>原始金额与数量核对</small>
              </div>
            </div>
            {d.top_driver && (
              <p className="cost-reading">
                金额增加最多的是<strong>{d.top_driver.label}</strong>（
                {money(d.top_driver.delta, data.currency)}）；单位投入变化最大的是
                {d.per_item_drivers[0] ? (
                  <strong>
                    {d.per_item_drivers[0].label}（每条{" "}
                    {d.per_item_drivers[0].unit_change > 0 ? "+" : ""}
                    {money(d.per_item_drivers[0].unit_change, data.currency)}）
                  </strong>
                ) : (
                  "暂无"
                )}
                。
              </p>
            )}
            <div className="cost-table-wrap">
              <table className="cost-table cost-table-compact">
                <thead>
                  <tr>
                    <th>类别</th>
                    <th>本批金额</th>
                    <th>上批金额</th>
                    <th>变化</th>
                    <th>其中量变化</th>
                    <th>其中单位变化</th>
                  </tr>
                </thead>
                <tbody>
                  {d.categories.map((row) => (
                    <tr key={row.key}>
                      <td>{row.label}</td>
                      <td>{money(row.current_unit * d.current_units, data.currency)}</td>
                      <td>{money(row.previous_unit * d.base_units, data.currency)}</td>
                      <td>
                        {row.delta > 0 ? "+" : ""}
                        {money(row.delta, data.currency)}
                      </td>
                      <td>{money(row.volume_effect, data.currency)}</td>
                      <td>{money(row.unit_effect, data.currency)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <p className="cost-muted">
              按同类对象比较还要求固定模板版本、流程范围、成果类型和完成标准。
              {!d.weighted_mix.available && d.weighted_mix.note}
            </p>
          </>
        ) : (
          <div className="cost-quality">
            <div className="cost-quality-title">
              <TriangleAlert size={16} />
              <strong>暂不比较节省结论</strong>
            </div>
            <ul>
              {d.reasons.map((reason) => (
                <li key={reason}>{reason}</li>
              ))}
            </ul>
            <p>原始金额和数量仍可按本期查看；补录金额、确认工时或补齐对照后可重新比较。</p>
          </div>
        )}
      </section>
      <div className="pc-pair">
        <section className="cost-panel opportunity-panel">
          <div className="cost-panel-head">
            <div>
              <h3>
                <Lightbulb size={18} />
                优化空间
              </h3>
              <p>预计节省范围，实际收益需复盘确认。</p>
            </div>
            <span className="cost-count">{data.suggestion_count} 条建议</span>
          </div>
          <OpportunityVisual
            currency={data.currency}
            items={data.suggestions.map((item) => ({
              key: item.signal_key,
              label: item.title,
              min: item.estimated_value_min,
              max: item.estimated_value_max,
            }))}
          />
        </section>
        <section className="cost-panel cost-improvement-brief">
          <div className="cost-panel-head">
            <div>
              <h3>
                <ListChecks size={18} />
                改进进度
              </h3>
              <p>建议采纳后跟踪实际投入、交付周期和质量。</p>
            </div>
          </div>
          <div className="cost-mini-metrics">
            <div>
              <strong>{data.improvement_summary.trial}</strong>
              <span>试行中</span>
            </div>
            <div>
              <strong>{data.improvement_summary.review}</strong>
              <span>待复盘</span>
            </div>
            <div>
              <strong>{data.improvement_summary.pending + data.suggestion_count}</strong>
              <span>待确认</span>
            </div>
            <div>
              <strong>{money(data.improvement_summary.verified_total, data.currency)}</strong>
              <span>已验证收益</span>
            </div>
          </div>
          <div className="cost-callout">
            <InfoIcon />
            <p>只有观察期结束、质量条件通过、数据完整且有对照或直接证据时，负责人才能确认收益。</p>
          </div>
        </section>
      </div>
      {data.can_manage && !data.period.batch_id && data.metrics.delivered === 0 && (
        <Empty>
          尚无有效完成交付。先
          <button type="button" className="cost-text-link" onClick={onCreateBatch}>
            建立交付批次
          </button>
          并登记完成的交付成果，或从计划有效实例同步。没有交付量时不发布最终单位成本。
        </Empty>
      )}
    </div>
  );
}

function InfoIcon() {
  return (
    <span className="cost-info-icon" aria-hidden="true">
      i
    </span>
  );
}

function AnalysisTab({
  views,
  projectId,
  data,
  filters,
  onCreateEntry,
  onCreateBudget,
  canManage,
}: {
  projectId: string;
  data: CostOverview;
  filters: { from: string; to: string; batch: string; currency: string };
  views: ViewOption[];
  onCreateEntry: () => void;
  onCreateBudget: () => void;
  canManage: boolean;
}) {
  const [params] = useSearchParams();
  const focus = params.get("focus") ?? "";
  const [groupBy, setGroupBy] = useState(focus === "model" ? "record" : "category");
  const [category, setCategory] = useState(
    ["labor", "model", "compute", "storage", "network", "other"].includes(focus) ? focus : "",
  );
  const [entryPage, setEntryPage] = useState(1);
  const common = {
    from: filters.from,
    to: filters.to,
    batch_id: filters.batch,
    currency: filters.currency,
  };
  const q = useQuery({
    queryKey: [
      "cost",
      "breakdown",
      projectId,
      filters.from,
      filters.to,
      filters.batch,
      filters.currency,
      groupBy,
      category,
    ],
    queryFn: () =>
      costFetch<CostBreakdown>(
        `/projects/${projectId}/costs/breakdown${queryString({ ...common, group_by: groupBy, category: category || undefined })}`,
      ),
  });
  const entriesQ = useQuery({
    queryKey: [
      "cost",
      "entries",
      projectId,
      filters.from,
      filters.to,
      filters.batch,
      filters.currency,
      category,
    ],
    queryFn: () =>
      costFetch<{ entries: CostEntry[]; total: number; currency: string }>(
        `/projects/${projectId}/costs/entries${queryString({ ...common, category, limit: "300" })}`,
      ),
  });
  const entries = entriesQ.data?.entries ?? [];
  const pageSize = 8;
  const pageCount = Math.ceil(entries.length / pageSize);
  const currentPage = Math.min(entryPage, Math.max(1, pageCount));
  return (
    <div className="cost-tab-content">
      <div className="cost-analysis-kpis">
        <div className="cost-mini-panel">
          <Wallet size={16} />
          <span>已知投入</span>
          <strong>{money(data.coverage?.known_amount ?? data.metrics.total, data.currency)}</strong>
          <small>{data.data_quality.text}</small>
        </div>
        <div className="cost-mini-panel">
          <BarChart3 size={16} />
          <span>模型输入量</span>
          <strong>{numberFmt(data.metrics.model_input_tokens)}</strong>
          <small>
            {data.metrics.model_call_count} 次调用 · 命中率{" "}
            {data.metrics.model_cache_hit_rate === null
              ? "—"
              : `${(data.metrics.model_cache_hit_rate * 100).toFixed(1)}%`}
          </small>
        </div>
        <div className="cost-mini-panel">
          <Timer size={16} />
          <span>已确认工时</span>
          <strong>
            {data.coverage?.labor === "not_reported"
              ? "尚未填报"
              : `${numberFmt(data.metrics.labor_minutes / 60)} h`}
          </strong>
          <small>
            其中返工 {numberFmt(data.metrics.rework_minutes / 60)} h（
            {(data.metrics.labor_minutes > 0
              ? (data.metrics.rework_minutes / data.metrics.labor_minutes) * 100
              : 0
            ).toFixed(1)}
            %）
          </small>
        </div>
        <div className="cost-mini-panel">
          <Coins size={16} />
          <span>待计价与核对</span>
          <strong>{data.data_quality.unreconciled_count + data.data_quality.unpriced_count} 条</strong>
          <small>
            待核对 {data.data_quality.unreconciled_count} · 缺价 {data.data_quality.unpriced_count} ·
            工时待确认 {data.data_quality.submitted_labor_count}
          </small>
        </div>
      </div>
      <div className="cost-toolbar">
        <div className="cost-toolbar-left">
          <label>
            分组方式
            <select value={groupBy} onChange={(event) => setGroupBy(event.target.value)}>
              <option value="category">费用类别</option>
              <option value="batch">交付批次</option>
              <option value="record">记录</option>
              <option value="node">流程节点</option>
              <option value="task">任务</option>
              <option value="call">模型调用</option>
              <option value="billing_line">账单行</option>
              <option value="status">核对状态</option>
              <option value="period">发生期间</option>
            </select>
          </label>
          <label>
            类别
            <select
              value={category}
              onChange={(event) => {
                setEntryPage(1);
                setCategory(event.target.value);
              }}
            >
              <option value="">全部</option>
              {Object.entries(CATEGORY_LABELS)
                .filter(([key]) =>
                  ["labor", "model", "compute", "storage", "network", "other"].includes(key),
                )
                .map(([key, label]) => (
                  <option key={key} value={key}>
                    {label}
                  </option>
                ))}
            </select>
          </label>
        </div>
        <div className="cost-toolbar-right">
          {data.can_manage && (
            <Button variant="outline" onClick={onCreateEntry}>
              <Plus size={15} /> 记录费用
            </Button>
          )}
        </div>
      </div>
      <Feedback error={q.error} loading={q.isPending} />
      {q.data && (
        <div className="cost-analysis-grid">
          <section className="cost-panel">
            <div className="cost-panel-head">
              <div>
                <h3>
                  <Layers3 size={18} />按{groupBy === "category" ? "费用类别" : "所选维度"}展开
                </h3>
                <p>按金额从高到低排列，展开可查看数量、单价和核对状态。</p>
              </div>
              <span className="cost-count">{q.data.line_count} 条明细</span>
            </div>
            {q.data.rows.length ? (
              q.data.rows.map((row) => (
                <details className="cost-breakdown-row" key={row.key}>
                  <summary>
                    <ChevronRight size={16} />
                    <div>
                      <strong>{row.label}</strong>
                      <small>
                        {row.count} 条{row.missing_count > 0 ? ` · ${row.missing_count} 条待补证` : ""}
                      </small>
                    </div>
                    <div className="cost-breakdown-bar">
                      <i
                        style={{
                          width: `${q.data.total > 0 ? Math.max(0, (row.amount / q.data.total) * 100) : 0}%`,
                        }}
                      />
                    </div>
                    <div className="cost-breakdown-amount">
                      <strong>{money(row.amount, q.data.currency)}</strong>
                      <small>数量 {numberFmt(row.quantity)}</small>
                    </div>
                  </summary>
                  <div className="cost-details-list">
                    {row.details.map((entry) => (
                      <EntryDetail
                        key={`${entry.id}-${entry.entry_id}`}
                        entry={entry}
                        currency={q.data.currency}
                      />
                    ))}
                  </div>
                </details>
              ))
            ) : (
              <Empty>当前范围内暂无费用。可调整筛选条件或同步费用。</Empty>
            )}
          </section>
          <section className="cost-panel pc-ledger">
            <div className="cost-panel-head">
              <div>
                <h3>
                  <FileText size={18} />
                  原始费用行
                </h3>
                <p>共享账单仅显示本项目获授权的份额。</p>
              </div>
              {entriesQ.data && <span className="cost-count">共 {entriesQ.data.total} 条</span>}
            </div>
            <Feedback error={entriesQ.error} loading={entriesQ.isPending} />
            <div className="cost-entry-list">
              {entries.slice((currentPage - 1) * pageSize, currentPage * pageSize).map((entry) => (
                <div key={entry.id}>
                  <EntryDetail entry={entry} currency={entriesQ.data?.currency ?? "CNY"} compact />
                  {canManage && entry.category === "model" && !entry.allocated_share && (
                    <ModelAttribution
                      projectId={projectId}
                      views={views}
                      entryId={entry.entry_id}
                      revision={Number(entry.detail.attribution_revision ?? 0)}
                      assigned={!!entry.record_id || entry.detail.attribution === "shared"}
                    />
                  )}
                </div>
              ))}
              {entriesQ.data && entriesQ.data.total > entriesQ.data.entries.length && (
                <p>仅展示前 {entriesQ.data.entries.length} 条，请缩小时间范围继续查看。</p>
              )}
              {entriesQ.data && entries.length === 0 && <Empty>暂无原始费用记录。</Empty>}
            </div>
            {pageCount > 1 && (
              <Pagination
                label="原始费用分页"
                page={currentPage}
                totalPages={pageCount}
                onChange={setEntryPage}
              />
            )}
          </section>
        </div>
      )}
      <BudgetPanel data={data} onCreateBudget={onCreateBudget} />
      <TimeEntriesPanel projectId={projectId} filters={filters} canManage={canManage} />
      <ResourceUtilizationPanel projectId={projectId} data={data} canManage={canManage} />
    </div>
  );
}

function ResourceSampleDialog({
  open,
  onClose,
  projectId,
  currency,
}: {
  open: boolean;
  onClose: () => void;
  projectId: string;
  currency: string;
}) {
  const { busy, error, run } = useCostAction();
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const fd = new FormData(event.currentTarget);
    const numeric = (name: string) => fd.get(name) ? Number(fd.get(name)) : null;
    void run(async () => {
      await costFetch(`/projects/${projectId}/costs/resources/samples`, {
        method: "POST",
        body: JSON.stringify({
          samples: [{
            resource_kind: String(fd.get("resource_kind") ?? "pool"),
            resource_ref: String(fd.get("resource_ref") ?? ""),
            window_start: new Date(String(fd.get("window_start") ?? "")).toISOString(),
            window_end: new Date(String(fd.get("window_end") ?? "")).toISOString(),
            cpu_cores: numeric("cpu_cores"),
            memory_gib: numeric("memory_gib"),
            gpu_count: numeric("gpu_count"),
            cpu_utilization: numeric("cpu_utilization"),
            memory_utilization: numeric("memory_utilization"),
            gpu_utilization: numeric("gpu_utilization"),
            source: String(fd.get("source") ?? "reported"),
            note: String(fd.get("note") ?? ""),
          }],
        }),
      });
    }, onClose);
  }
  return (
    <Modal open={open} onOpenChange={(value) => { if (!value) onClose(); }} title="导入资源利用率采样" description="每个窗口至少填写 CPU、内存或 GPU 中的一项利用率；规格上限不代表空闲，必须用真实采样和费用对照。">
      <form className="cost-form" onSubmit={submit}>
        <div className="cost-form-row">
          <label>资源类型<select name="resource_kind" defaultValue="pool"><option value="pool">资源池</option><option value="runner">Runner</option><option value="container">容器</option><option value="agent_run">智能体运行</option><option value="pipeline_task">流水线任务</option><option value="deployment">部署</option></select></label>
          <label>资源标识<input name="resource_ref" placeholder="资源池 ID 或任务 ID" required /></label>
          <label>来源<input name="source" defaultValue="prometheus" /></label>
        </div>
        <div className="cost-form-row">
          <label>窗口开始<input name="window_start" type="datetime-local" required /></label>
          <label>窗口结束<input name="window_end" type="datetime-local" required /></label>
        </div>
        <div className="cost-form-row">
          <label>分配 CPU 核<input name="cpu_cores" type="number" step="0.001" min="0" /></label>
          <label>分配内存 GiB<input name="memory_gib" type="number" step="0.001" min="0" /></label>
          <label>GPU 数量<input name="gpu_count" type="number" step="0.001" min="0" /></label>
        </div>
        <div className="cost-form-row">
          <label>CPU 利用率（0–1）<input name="cpu_utilization" type="number" step="0.0001" min="0" max="1" /></label>
          <label>内存利用率（0–1）<input name="memory_utilization" type="number" step="0.0001" min="0" max="1" /></label>
          <label>GPU 利用率（0–1）<input name="gpu_utilization" type="number" step="0.0001" min="0" max="1" /></label>
        </div>
        <label>说明<input name="note" placeholder="采样来源、窗口范围或已知峰值" /></label>
        <p className="cost-muted">按 {currency} 分析时，费用只匹配已归集并关联该资源池/资源标识的计算费用；仅用于采样试调判断，不自动修改生产规格。</p>
        <Feedback error={error} />
        <DialogFooter><Button type="button" variant="outline" onClick={onClose}>取消</Button><Button type="submit" disabled={busy}>保存采样</Button></DialogFooter>
      </form>
    </Modal>
  );
}

function ResourceUtilizationPanel({
  projectId,
  data,
  canManage,
}: {
  projectId: string;
  data: CostOverview;
  canManage: boolean;
}) {
  const [open, setOpen] = useState(false);
  const q = useQuery({
    queryKey: ["cost", "resource-utilization", projectId, data.period.from, data.period.to, data.currency],
    queryFn: () => costFetch<ResourceUtilization>(`/projects/${projectId}/costs/resources/utilization${queryString({ from: data.period.from, to: data.period.to, currency: data.currency })}`),
  });
  return (
    <section className="cost-panel">
      <div className="cost-panel-head">
        <div><h3><Gauge size={18}/>资源利用率采样</h3><p>结合实际用量与费用判断闲置情况，按峰谷用量评估规格。</p></div>
        {canManage && <Button variant="outline" onClick={() => setOpen(true)}><Plus size={15} /> 导入利用率采样</Button>}
      </div>
      <Feedback error={q.error} loading={q.isPending} />
      {q.data && q.data.resources.length > 0 ? (
        <div className="cost-table-wrap">
          <table className="cost-table">
            <thead><tr><th>资源</th><th>采样 / 时长</th><th>CPU 平均 / P90</th><th>内存平均 / P90</th><th>同期费用</th><th>判断</th></tr></thead>
            <tbody>
              {q.data.resources.map((row) => (
                <tr key={row.resource_ref}>
                  <td><strong>{row.resource_ref}</strong><small>{row.resource_kind} · 分配 {row.allocated_cpu === null ? "—" : `${numberFmt(row.allocated_cpu)} 核`}{row.allocated_memory_gib !== null ? ` / ${numberFmt(row.allocated_memory_gib)} GiB` : ""}</small></td>
                  <td>{row.sample_count} 个窗口<small>{numberFmt(row.observed_minutes)} 分钟</small></td>
                  <td>{row.avg_cpu === null ? "—" : `${(row.avg_cpu * 100).toFixed(1)}%`} <small>P90 {row.p90_cpu === null ? "—" : `${(row.p90_cpu * 100).toFixed(1)}%`}</small></td>
                  <td>{row.avg_memory === null ? "—" : `${(row.avg_memory * 100).toFixed(1)}%`} <small>P90 {row.p90_memory === null ? "—" : `${(row.p90_memory * 100).toFixed(1)}%`}</small></td>
                  <td>{money(row.cost, row.currency)}</td>
                  <td>{row.underutilized ? <span className="cost-status status-estimated">可试调规格</span> : row.observed_enough ? <span className="cost-status status-verified">未见持续低利用</span> : <span className="cost-status">采样不足</span>}<small>{row.recommendation}</small></td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : <Empty>暂无采样数据。导入 CPU、内存或 GPU 利用率后可查看。</Empty>}
      <p className="cost-muted">共 {q.data?.sample_count ?? 0} 个采样窗口 · 低利用资源 {q.data?.underutilized_count ?? 0} 个 · 分析期间 {q.data?.from ?? data.period.from} 至 {q.data?.to ?? data.period.to}</p>
      <ResourceSampleDialog open={open} onClose={() => setOpen(false)} projectId={projectId} currency={data.currency} />
    </section>
  );
}

function TimeEntriesPanel({
  projectId,
  filters,
  canManage,
}: {
  projectId: string;
  filters: { from: string; to: string; batch: string; currency: string };
  canManage: boolean;
}) {
  const q = useQuery({
    queryKey: ["cost", "time-entries", projectId, filters.from, filters.to, filters.batch, filters.currency],
    queryFn: () => costFetch<{ entries: TimeEntry[]; total: number; currency: string; visibility: string }>(
      `/projects/${projectId}/costs/time-entries${queryString({ from: filters.from, to: filters.to, batch_id: filters.batch, limit: "200" })}`,
    ),
  });
  const { busy, error, run } = useCostAction();
  function confirm(entry: TimeEntry) {
    void run(() => costFetch(`/projects/${projectId}/costs/time-entries/${entry.id}/confirm`, { method: "POST" }));
  }
  const prompt = usePrompt();
  async function correct(entry: TimeEntry) {
    const next = await prompt({
      title: "更正工时",
      description: `${entry.worker_name} · ${entry.work_date} · 原工时 ${entry.minutes} 分钟`,
      label: "更正后的分钟数",
      defaultValue: String(entry.minutes),
      required: true,
      validate: value => Number.isFinite(Number(value)) && Number(value) >= 0 && Number(value) <= 1440
        ? null : "请输入 0 到 1440 之间的分钟数",
      confirmText: "下一步",
    });
    if (next === null) return;
    const minutes = Number(next);
    const reason = await prompt({
      title: "确认更正工时",
      description: `工时将从 ${entry.minutes} 分钟调整为 ${minutes} 分钟，原记录保留。`,
      label: "更正原因",
      multiline: true,
      required: true,
      confirmText: "提交更正",
    });
    if (!reason?.trim()) return;
    void run(() => costFetch(`/projects/${projectId}/costs/time-entries/${entry.id}/correct`, {
      method: "POST",
      body: JSON.stringify({ minutes, reason }),
    }));
  }
  return (
    <section className="cost-panel">
      <div className="cost-panel-head">
        <div><h3><Clock3 size={18}/>实际工时与确认</h3><p>仅最新确认的工时计入费用，更正后保留历史记录。</p></div>
        <span className="cost-count">{q.data?.total ?? 0} 条 · {q.data?.visibility === "project" ? "项目可见" : "仅本人"}</span>
      </div>
      <Feedback error={q.error ?? error} loading={q.isPending} />
      {q.data && q.data.entries.length > 0 ? (
        <div className="cost-table-wrap">
          <table className="cost-table">
            <thead><tr><th>日期</th><th>成员 / 角色</th><th>类型</th><th>分钟</th><th>状态</th><th>依据</th><th /></tr></thead>
            <tbody>
              {q.data.entries.map((entry) => (
                <tr key={entry.id}>
                  <td>{entry.work_date}</td>
                  <td><strong>{entry.worker_name}</strong><small>{entry.role_name} · {entry.kind === "rework" ? "返工" : (WORK_KIND_LABELS[entry.kind] ?? entry.kind)}</small></td>
                  <td>{entry.rework_reason || "—"}</td>
                  <td>{entry.minutes}<small>{entry.amount === null ? "待计价" : money(entry.amount, entry.currency ?? q.data?.currency)}</small></td>
                  <td><span className={statusClass(entry.status)}>{STATUS_LABELS[entry.status] ?? entry.status}</span>{entry.correction_reason && <small>{entry.correction_reason}</small>}</td>
                  <td>{entry.source_system}{entry.supersedes_id ? " · 更正版本" : ""}</td>
                  <td>
                    {canManage && entry.status === "submitted" && <Button type="button" variant="outline" disabled={busy} onClick={() => confirm(entry)}>确认</Button>}
                    {canManage && entry.status === "confirmed" && <Button type="button" variant="ghost" disabled={busy} onClick={() => correct(entry)}>更正</Button>}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : <Empty>暂无工时记录。未填报工时不会按零工时计算。</Empty>}
    </section>
  );
}

function EntryDetail({ entry, currency, compact = false }: { entry: CostEntry; currency: string; compact?: boolean }) {
  return (
    <div className={`cost-entry ${compact ? "is-compact" : ""}`}>
      <div className="cost-entry-main">
        <span className={statusClass(entry.status)}>{STATUS_LABELS[entry.status] ?? entry.status}</span>
        <strong>{entry.description || entry.category_label}</strong>
        {entry.detail.attribution==="shared" && <span className="cost-share-tag">项目公共费用</span>}
        {entry.allocated_share && <span className="cost-share-tag">已分摊份额</span>}
      </div>
      <div className="cost-entry-meta">
        <span>{dateText(entry.occurred_at)}</span>
        <span>{entry.source_system}</span>
        {entry.quantity !== null && <span>{numberFmt(entry.quantity)} {entry.unit ?? ""}{entry.unit_price !== null ? ` × ${numberFmt(entry.unit_price)}` : ""}</span>}
        {entry.record_id && <span>记录 {entry.record_id.slice(0, 8)}</span>}
        {entry.node_key && <span>节点 {entry.node_key}</span>}
      </div>
      <strong className="cost-entry-amount">{entry.amount === null ? "待计价" : money(entry.amount, entry.currency || currency)}</strong>
    </div>
  );
}

function BottlenecksTab({ projectId, data }: { projectId: string; data: CostOverview }) {
  const scope = queryString(
    data.period.batch_id
      ? { batch_id: data.period.batch_id }
      : { from: data.period.from, to: data.period.to },
  );
  const q = useQuery({
    queryKey: ["cost", "bottlenecks", projectId, scope],
    queryFn: () => costFetch<BottleneckResult>(`/projects/${projectId}/costs/bottlenecks${scope}`),
  });
  const timelineQ = useQuery({
    queryKey: ["cost", "timeline", projectId, scope],
    queryFn: () => costFetch<TimelineResult>(`/projects/${projectId}/costs/timeline${scope}`),
  });
  const [selected, setSelected] = useState("");
  const [sourceInstance, setSourceInstance] = useState("");
  const { busy: deriveBusy, error: deriveError, run: runDerive } = useCostAction();
  const completedFlows = (timelineQ.data?.instances ?? []).filter((item) => item.status === "completed");
  function deriveFromFlow() {
    if (!sourceInstance) return;
    void runDerive(async () => {
      const result = await costFetch<{ instance_key: string }>(
        `/projects/${projectId}/costs/timeline/derive`,
        {
          method: "POST",
          body: JSON.stringify({ instance_id: sourceInstance }),
        },
      );
      setSelected(result.instance_key);
    });
  }
  const simKeys = q.data?.timeline_instances ?? [];
  const activeKey =
    selected ||
    simKeys.find((item) => item.has_reducible)?.instance_key ||
    simKeys[0]?.instance_key ||
    "";
  const simQ = useQuery({
    queryKey: ["cost", "simulation", projectId, activeKey],
    enabled: Boolean(activeKey),
    queryFn: () =>
      costFetch<SimulationResult>(`/projects/${projectId}/costs/simulations`, {
        method: "POST",
        body: JSON.stringify({ instance_key: activeKey }),
      }),
  });
  const longest = Math.max(
    1,
    ...(q.data?.nodes ?? []).map((node) => Math.max(node.p90_seconds, node.median_seconds)),
  );
  return (
    <div className="cost-tab-content pc-efficiency">
      <Feedback error={q.error} loading={q.isPending} />
      <div className="pc-stack">
        <section className="cost-panel pc-nodes">
          <div className="cost-panel-head">
            <div>
              <h3>
                <BarChart3 size={18} />
                同类节点耗时分布
              </h3>
              <p>仅统计已完成的节点。P90 表示约九成样本在该时长内完成，耗时不等于人工工时。</p>
            </div>
            <span className="cost-count">{q.data?.nodes.length ?? 0} 类节点</span>
          </div>
          {q.data?.nodes.length ? (
            <div className="cost-table-wrap">
              <table className="cost-table">
                <thead>
                  <tr>
                    <th>节点</th>
                    <th>样本</th>
                    <th>中位数</th>
                    <th>P90</th>
                    <th>首次通过率</th>
                    <th>关键路径</th>
                  </tr>
                </thead>
                <tbody>
                  {q.data.nodes.map((node) => (
                    <tr key={node.node_key}>
                      <td>
                        <strong>{node.node_name}</strong>
                        <small>{node.node_key}</small>
                      </td>
                      <td data-label="样本">{node.sample_count}</td>
                      {[node.median_seconds, node.p90_seconds].map((value, index) => (
                        <td
                          data-label={index === 0 ? "中位数" : "P90"}
                          key={index === 0 ? "median" : "p90"}
                        >
                          <div className="pc-duration">
                            {durationText(value)}
                            <span aria-hidden="true">
                              <i style={{ width: `${(100 * value) / longest}%` }} />
                            </span>
                          </div>
                        </td>
                      ))}
                      <td data-label="首次通过率">
                        {node.first_pass_rate === null
                          ? "—"
                          : `${(node.first_pass_rate * 100).toFixed(1)}%`}
                        <small>{node.returned_count} 次退回</small>
                      </td>
                      <td data-label="关键路径">{node.critical_path_count}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <Empty>尚未有已完成的流程节点样本。等待数据和导入的并行时间线会分别显示。</Empty>
          )}
        </section>
        <section className="cost-panel">
          <div className="cost-panel-head">
            <div>
              <h3>
                <Clock3 size={18} />
                当前阻塞与到期提醒
              </h3>
            </div>
            <span className="cost-count">
              等待 {q.data?.waiting_count ?? 0} · 待办 {q.data?.pending_count ?? 0}
            </span>
          </div>
          {(q.data?.waits ?? []).length ? (
            q.data?.waits.map((wait) => (
              <div className={`cost-wait-item ${wait.overdue ? "is-overdue" : ""}`} key={wait.id}>
                <Clock3 size={15} />
                <div>
                  <strong>
                    {wait.flow_name ?? "流程等待"} · {wait.from_node_key} → {wait.target_node_key}
                  </strong>
                  <small>
                    已等待 {numberFmt(wait.waiting_minutes)} 分钟
                    {wait.due_at ? ` · 约定 ${dateText(wait.due_at)}` : ""}
                    {wait.follower ? ` · 跟进 ${wait.follower}` : ""}
                  </small>
                </div>
                {wait.overdue && <span className="cost-status status-unreconciled">即将逾期</span>}
              </div>
            ))
          ) : (
            <Empty>当前没有等待中的流程。</Empty>
          )}
        </section>
      </div>

      <section className="cost-panel cost-simulation-panel">
        <div className="cost-panel-head">
          <div>
            <h3>
              <Play size={17} />
              并行时间线与关键路径模拟
            </h3>
            <p>先还原实际放行时间，再比较不同方案。关键事件或依赖不完整时无法估算提前量。</p>
          </div>
          <label className="cost-inline-select">
            模拟实例
            <select value={activeKey} onChange={(event) => setSelected(event.target.value)}>
              {simKeys.length === 0 && <option value="">暂无已导入的时间线</option>}
              {simKeys.map((item) => (
                <option key={item.instance_key} value={item.instance_key}>
                  {item.instance_key} · {item.node_count} 节点 ● {item.valid ? "可还原" : "待核实"}
                </option>
              ))}
            </select>
          </label>
        </div>
        <div className="cost-derive-bar">
          <label>
            从实际流程实例派生
            <select value={sourceInstance} onChange={(event) => setSourceInstance(event.target.value)}>
              <option value="">选择已完成流程实例</option>
              {completedFlows.map((item) => (
                <option key={item.id} value={item.id}>
                  {item.flow_name} · {dateText(item.started_at)} → {dateText(item.completed_at)}
                </option>
              ))}
            </select>
          </label>
          <Button
            type="button"
            variant="outline"
            disabled={!sourceInstance || deriveBusy}
            onClick={deriveFromFlow}
          >
            <Play size={14} /> {deriveBusy ? "正在派生…" : "派生时间线"}
          </Button>
          <span className="cost-muted">
            根据实际节点顺序和流程依赖生成时间线。再次生成会替换该实例的快照。
          </span>
        </div>
        <Feedback error={deriveError} />
        {!activeKey ? (
          <Empty>暂无模拟数据。可选择已完成的流程生成时间线，或导入包含排队和响应时长的节点。</Empty>
        ) : simQ.isPending ? (
          <p className="cost-muted">正在按原始事件重算…</p>
        ) : simQ.error ? (
          <Feedback error={simQ.error} />
        ) : (
          simQ.data && (
            <div className="cost-simulation-body">
              {simQ.data.valid ? (
                <>
                  <div className="cost-simulation-summary">
                    <span className="cost-status status-verified">
                      <Check size={12} /> 已还原实际放行时刻
                    </span>
                    <span>
                      最早完成 <strong>{dateText(simQ.data.baseline_finish)}</strong>
                    </span>
                    <span>
                      关键路径 <strong>{simQ.data.critical_node_names?.join(" → ") || "—"}</strong>
                    </span>
                  </div>
                  {simQ.data.nodes && <SimulationTimeline nodes={simQ.data.nodes} />}
                  <div className="cost-table-wrap">
                    <table className="cost-table">
                      <thead>
                        <tr>
                          <th>模拟调整</th>
                          <th>最早完成</th>
                          <th>最早可提前</th>
                          <th>影响</th>
                        </tr>
                      </thead>
                      <tbody>
                        <tr>
                          <td>保持现状</td>
                          <td>{dateText(simQ.data.baseline_finish)}</td>
                          <td>—</td>
                          <td>按原事件重算</td>
                        </tr>
                        {simQ.data.variants.map((variant) => (
                          <tr key={variant.label}>
                            <td>{variant.label}</td>
                            <td>{dateText(variant.finish_at)}</td>
                            <td>
                              <strong className={variant.advance_minutes > 0 ? "positive" : ""}>
                                {variant.advance_minutes > 0
                                  ? `+${variant.advance_minutes} 分钟`
                                  : "0 小时"}
                              </strong>
                            </td>
                            <td>
                              {variant.critical_node_names?.join(" → ") ||
                                (variant.valid === false ? variant.label : "—")}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                  <p className="cost-muted">
                    {simQ.data.warning} {data.currency} 金额和实际交付日仍需结合后续审批与发布窗口核对。
                  </p>
                </>
              ) : (
                <div className="cost-quality">
                  <div className="cost-quality-title">
                    <TriangleAlert size={16} />
                    <strong>无法还原放行条件，不给出提前量</strong>
                  </div>
                  <p>{simQ.data.reason}</p>
                  {simQ.data.nodes && <SimulationTimeline nodes={simQ.data.nodes} />}
                </div>
              )}
            </div>
          )
        )}
      </section>

      <section className="cost-panel">
        <div className="cost-panel-head">
          <div>
            <h3>
              <History size={18} />
              实际流程时间线
            </h3>
            <p>按实际记录展示任务、认领、办理和等待区间。</p>
          </div>
        </div>
        <Feedback error={timelineQ.error} loading={timelineQ.isPending} />
        {timelineQ.data && <TimelineBars items={timelineQ.data.items} />}
        {timelineQ.data?.items.length === 0 && (
          <Empty>尚无可显示的任务或流程区间。没有计划时仍可从实际流程时间线分析。</Empty>
        )}
      </section>
    </div>
  );
}

function SimulationTimeline({ nodes }: { nodes: TimelineNode[] }) {
  const times = nodes.flatMap((node) => [Date.parse(node.started_at), Date.parse(node.finished_at)]).filter(Number.isFinite);
  const min = Math.min(...times);
  const max = Math.max(...times);
  const span = Math.max(max - min, 1);
  return (
    <figure className="cost-gantt" aria-label="并行关口时间线">
      {nodes.map((node) => {
        const start = ((Date.parse(node.started_at) - min) / span) * 100;
        const width = Math.max(2, ((Date.parse(node.finished_at) - Date.parse(node.started_at)) / span) * 100);
        return (
          <div className="cost-gantt-row" key={node.id}>
            <div className="cost-gantt-label"><strong>{node.name}</strong><small>{dateText(node.started_at)} → {dateText(node.finished_at)}</small></div>
            <div className="cost-gantt-track"><i style={{ left: `${start}%`, width: `${width}%` }} /><span>{node.reducible_minutes > 0 ? `可调整 ${node.reducible_minutes} 分钟 · ${node.reducible_kind === "queue" ? "排队" : "响应"}` : "无明确可调整区间"}</span></div>
          </div>
        );
      })}
    </figure>
  );
}

function TimelineBars({ items }: { items: TimelineItem[] }) {
  const now = Date.now();
  const ends = items.map((item) => Date.parse(item.end ?? item.start)).filter(Number.isFinite);
  const min = Math.min(...items.map((item) => Date.parse(item.start)).filter(Number.isFinite));
  const max = Math.max(...ends, ...items.filter((item) => !item.end).map(() => now), min + 1);
  const span = Math.max(max - min, 1);
  return (
    <div className="cost-timeline">
      {items.filter((item) => Number.isFinite(Date.parse(item.start))).slice(0, 80).map((item) => {
        const start = (Date.parse(item.start) - min) / span * 100;
        const end = Date.parse(item.end ?? new Date(now).toISOString());
        const width = Math.max(2, (end - Date.parse(item.start)) / span * 100);
        return (
          <div className="cost-timeline-row" key={`${item.kind}-${item.id}`}>
            <span className="cost-timeline-kind">{item.kind === "wait" ? "等待" : item.kind === "claim_wait" ? "待响应" : item.kind === "active" ? "办理" : item.kind === "timeline_node" ? "关口" : "节点"}</span>
            <span className="cost-timeline-label" title={[item.label, item.description].filter(Boolean).join(" · ")}>{item.label}<small>{item.description}</small></span>
            <div className="cost-timeline-track"><i className={`kind-${item.kind}`} style={{ left: `${start}%`, width: `${Math.min(width, 100 - start)}%` }} /></div>
            <span className="cost-timeline-date">{shortDate(item.start)} → {item.end ? shortDate(item.end) : "进行中"}</span>
          </div>
        );
      })}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Improvements and reviews
// ---------------------------------------------------------------------------

function ImprovementDetail({
  projectId,
  improvement,
  onClose,
}: {
  projectId: string;
  improvement: Improvement | null;
  onClose: () => void;
}) {
  const q = useQuery({
    queryKey: ["cost", "improvement", projectId, improvement?.id],
    enabled: Boolean(improvement),
    queryFn: () => costFetch<{ improvement: Improvement; reviews: CostReview[] }>(`/projects/${projectId}/costs/improvements/${improvement?.id}`),
  });
  const [reviewOpen, setReviewOpen] = useState(false);
  const prompt = usePrompt();
  const { busy, error, run } = useCostAction();
  if (!improvement) return null;
  function submitReview(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const fd = new FormData(event.currentTarget);
    void run(async () => {
      await costFetch(`/projects/${projectId}/costs/improvements/${improvement?.id}/reviews`, {
        method: "POST",
        body: JSON.stringify({
          conclusion: String(fd.get("conclusion") ?? "observation"),
          outcome: String(fd.get("outcome") ?? "continue"),
          period_start: String(fd.get("period_start") ?? "") || null,
          period_end: String(fd.get("period_end") ?? "") || null,
          quality_passed: fd.get("quality_passed") === "on",
          data_complete: fd.get("data_complete") === "on",
          comparison_available: fd.get("comparison_available") === "on",
          direct_evidence: fd.get("direct_evidence") === "on",
          verified_amount: fd.get("verified_amount") ? Number(fd.get("verified_amount")) : null,
          savings_key: String(fd.get("savings_key") ?? "") || null,
          note: String(fd.get("note") ?? ""),
        }),
      });
    }, () => setReviewOpen(false));
  }
  async function reopen() {
    const reason = await prompt({
      title: "转回待复盘",
      label: "转回原因",
      placeholder: "例如，迟到的账单改变了净收益结论",
      required: true,
      multiline: true,
      confirmText: "转回待复盘",
    });
    if (!reason) return;
    void run(() => costFetch(`/projects/${projectId}/costs/improvements/${improvement?.id}/reopen`, { method: "POST", body: JSON.stringify({ reason }) }));
  }
  return (
    <Modal open={Boolean(improvement)} onOpenChange={(value) => { if (!value) onClose(); }} title={improvement.title} description={`${IMPROVEMENT_STATUS[improvement.status] ?? improvement.status} · ${CONCLUSION_LABELS[improvement.conclusion] ?? improvement.conclusion}`}>
      <div className="cost-improvement-detail">
        <p>{improvement.summary}</p>
        <dl className="cost-suggestion-facts">
          <div><dt>范围</dt><dd>{improvement.scope || "—"}</dd></div>
          <div><dt>负责人 / 复查日</dt><dd>{improvement.owner_name || "待指派"} · {improvement.review_date ?? "待定"}</dd></div>
          <div><dt>预期收益</dt><dd>{unitBenefit(improvement)}</dd></div>
          <div><dt>停止条件</dt><dd>{improvement.stop_condition || "—"}</dd></div>
          <div><dt>基线快照</dt><dd><pre>{JSON.stringify(improvement.baseline_snapshot, null, 2)}</pre></dd></div>
        </dl>
        <div className="cost-review-list">
          <h4>历次复盘</h4>
          {q.isPending ? <p className="cost-muted">加载中…</p> : q.data?.reviews.length ? q.data.reviews.map((review) => (
            <div className="cost-review-card" key={review.id}>
              <div><span className={`cost-status cost-conclusion-${review.conclusion}`}>{CONCLUSION_LABELS[review.conclusion] ?? review.conclusion}</span><span>{OUTCOME_LABELS[review.outcome] ?? review.outcome}</span><small>{dateText(review.reviewed_at)} · {review.period_start ?? "—"} 至 {review.period_end ?? "—"}</small></div>
              <p>{review.note || "无补充说明"}</p>
              {review.verified_amount !== null && <strong>核实净收益 {money(review.verified_amount, improvement.benefit_currency)}</strong>}
              {review.savings_key && <small>收益证据组 {review.savings_key}（同组只计一次）</small>}
            </div>
          )) : <p className="cost-muted">尚无复盘。系统将按冻结范围重新取数，并列出期间的版本、人员与数据缺口。</p>}
        </div>
        <Feedback error={error} />
        <DialogFooter>
          <Button variant="outline" onClick={() => setReviewOpen(true)}>填写复盘</Button>
          {improvement.conclusion === "verified" && <Button variant="outline" onClick={reopen}>转回待复盘</Button>}
          <Button variant="ghost" onClick={onClose}>关闭</Button>
        </DialogFooter>
        {reviewOpen && (
          <form className="cost-form cost-review-form" onSubmit={submitReview}>
            <h4>本次复盘</h4>
            <div className="cost-form-row"><label>观察期开始<input name="period_start" type="date" /></label><label>观察期结束<input name="period_end" type="date" /></label></div>
            <div className="cost-form-row"><label>结论<select name="conclusion" defaultValue="observation"><option value="observation">观察结果（不计已验证）</option><option value="pending">待复盘</option><option value="verified">已验证</option></select></label><label>处置<select name="outcome" defaultValue="continue"><option value="retain">保留</option><option value="continue">继续观察</option><option value="withdraw">撤回</option><option value="end">结束</option></select></label><label>核实净收益<input name="verified_amount" type="number" step="0.01" /></label></div>
            <div className="cost-check-row"><label><input type="checkbox" name="quality_passed" /> 质量条件通过</label><label><input type="checkbox" name="data_complete" /> 数据完整</label><label><input type="checkbox" name="comparison_available" /> 有同类对照</label><label><input type="checkbox" name="direct_evidence" /> 有直接证据</label></div>
            <label>复盘说明<textarea name="note" rows={2} placeholder="列出范围调整、版本变动、人员变化和数据缺口" /></label>
            <label>收益证据组<input name="savings_key" placeholder="同一批节省被多条建议引用时填同一个组标识，已验证合计只计一次" /></label>
            <p className="cost-muted">“已验证”必须同时满足质量通过、数据完整，并有同类对照或可单独核实的直接证据；仅前后变化只能保留为观察结果。</p>
            <DialogFooter><Button type="button" variant="outline" onClick={() => setReviewOpen(false)}>取消</Button><Button type="submit" disabled={busy}>保存复盘</Button></DialogFooter>
          </form>
        )}
      </div>
    </Modal>
  );
}

function ImprovementsTab({
  projectId,
  data,
  suggestions,
  improvements,
  onAdopt,
  onDisposition,
}: {
  projectId: string;
  data: CostOverview;
  suggestions: CostSuggestion[];
  improvements: Improvement[];
  onAdopt: (item: CostSuggestion) => void;
  onDisposition: (item: CostSuggestion, state: "deferred" | "rejected") => void;
}) {
  const [selected, setSelected] = useState<Improvement | null>(null);
  const [status, setStatus] = useState("all");
  const groups: { key: string; label: string }[] = [
    { key: "pending", label: "待确认" },
    { key: "trial", label: "试行中" },
    { key: "review", label: "待复盘" },
    { key: "ended", label: "已结束" },
  ];
  return (
    <div className="cost-tab-content pc-improvements">
      <section className="pc-benefit cost-panel" aria-label="收益概况">
        <div>
          <span>
            <CircleCheck size={17} />
            已验证收益
          </span>
          <strong>{money(data.improvement_summary.verified_total, data.currency)}</strong>
        </div>
        {groups.map((group) => (
          <div key={group.key}>
            <span>{group.label}</span>
            <strong>{improvements.filter((item) => item.status === group.key).length}</strong>
          </div>
        ))}
      </section>
      <section className="cost-panel">
        <div className="cost-section-head">
          <h3>
            <Lightbulb size={18} />
            待确认的系统建议
          </h3>
          <span className="cost-count">{suggestions.length} 条</span>
        </div>
        {suggestions.length ? (
          <div className="cost-suggestions">
            {suggestions.map((item) => (
              <article className="cost-suggestion" key={item.signal_key}>
                <div className="cost-suggestion-index">
                  <Lightbulb size={18} />
                </div>
                <div className="cost-suggestion-main">
                  <div className="cost-suggestion-title">
                    <span className="cost-category-tag">
                      {CATEGORY_LABELS[item.category] ?? item.category}
                    </span>
                    <span className="cost-count">{item.sample_count} 条样本</span>
                  </div>
                  <h4>{item.title}</h4>
                  <p>{item.summary}</p>
                  <dl className="cost-suggestion-facts">
                    <div>
                      <dt>预期收益</dt>
                      <dd>{unitBenefit(item)}</dd>
                    </div>
                    <div>
                      <dt>实施代价</dt>
                      <dd>{item.effort}</dd>
                    </div>
                    <div>
                      <dt>复查</dt>
                      <dd>{item.review_metric}</dd>
                    </div>
                  </dl>
                  <SuggestionActions item={item} onAdopt={onAdopt} onDisposition={onDisposition} />
                </div>
              </article>
            ))}
          </div>
        ) : (
          <div className="pc-no-suggestions">
            <Lightbulb size={32} />
            <strong>暂无待确认建议</strong>
            <p>出现可核实的成本差异或流程阻塞时，相关建议会显示在这里。</p>
          </div>
        )}
      </section>
      <section className="cost-panel pc-tracker">
        <div className="cost-panel-head">
          <h3>
            <ListChecks size={18} />
            改进跟踪
          </h3>
          {improvements.length > 0 && (
            <select aria-label="改进状态" value={status} onChange={(e) => setStatus(e.target.value)}>
              <option value="all">全部状态</option>
              {groups.map((group) => (
                <option key={group.key} value={group.key}>
                  {group.label}
                </option>
              ))}
            </select>
          )}
        </div>
        {!improvements.some((item) => status === "all" || item.status === status) && (
          <div className="pc-no-items">
            <CircleDashed size={19} />
            {improvements.length
              ? "该状态下暂无改进项"
              : "采纳建议后，可在这里跟踪试行进度、负责人和复盘结果。"}
          </div>
        )}
        {groups.map((group) => {
          const rows = improvements.filter((item) => item.status === group.key);
          if (!rows.length || (status !== "all" && status !== group.key)) return null;
          return (
            <section className="cost-section" key={group.key}>
              <div className="cost-section-head">
                <h4>{group.label}</h4>
                <span className="cost-count">{rows.length} 项</span>
              </div>
              <div className="cost-improvement-cards">
                {rows.map((item) => (
                  <button
                    type="button"
                    className="cost-improvement-card"
                    key={item.id}
                    onClick={() => setSelected(item)}
                  >
                    <div>
                      <span className="cost-category-tag">
                        {CATEGORY_LABELS[item.category] ?? item.category}
                      </span>
                      <span className={`cost-status cost-conclusion-${item.conclusion}`}>
                        {CONCLUSION_LABELS[item.conclusion] ?? item.conclusion}
                      </span>
                    </div>
                    <h4>{item.title}</h4>
                    <p>{item.summary}</p>
                    <div className="cost-improvement-meta">
                      <span>{unitBenefit(item)}</span>
                      <span>负责人 {item.owner_name ?? "待指派"}</span>
                      <span>复查 {item.review_date ?? "待定"}</span>
                      <span>{item.review_count ?? 0} 次复盘</span>
                    </div>
                  </button>
                ))}
              </div>
            </section>
          );
        })}
        <p className="cost-muted">新增账单、后续缺陷或范围变化可能触发重新复盘，历次结论均会保留。</p>
      </section>
      <ImprovementDetail
        projectId={projectId}
        improvement={selected}
        onClose={() => setSelected(null)}
      />
    </div>
  );
}

// ---------------------------------------------------------------------------
// Project cost workspace
// ---------------------------------------------------------------------------

export function ProjectCostPage({
  projectId,
  canExport = false,
}: {
  projectId: string;
  canExport?: boolean;
}) {
  const [params, setParams] = useSearchParams();
  const tab = params.get("tab") ?? "overview";
  const batch = params.get("batch") ?? "";
  const byBatch = !!batch || params.get("mode") === "batch";
  const selecting = byBatch && !batch;
  const compare = params.get("compare") ?? "";
  const from = params.get("from") ?? "";
  const to = params.get("to") ?? "";
  const currency = params.get("currency") ?? "";
  const [dialog, setDialog] = useState<
    "settings" | "batch" | "entry" | "time" | "budget" | "baseline" | null
  >(null);
  const [adopt, setAdopt] = useState<CostSuggestion | null>(null);
  const [notice, setNotice] = useState("");
  const [exportError, setExportError] = useState<Error | null>(null);
  const prompt = usePrompt();
  const [showFilters, setShowFilters] = useState(false);
  const [pendingDisposition, setPendingDisposition] = useState(false);
  const { busy, error, run } = useCostAction();
  const settingsQ = useQuery({
    queryKey: ["cost", "settings", projectId],
    queryFn: () =>
      costFetch<CostOverview["settings"] & { can_manage: boolean }>(
        `/projects/${projectId}/costs/settings`,
      ),
  });
  const filters = {
    from: batch ? "" : from,
    to: batch ? "" : to,
    batch_id: batch,
    compare_batch_id: batch ? compare : "",
    currency,
  };
  const overviewQ = useQuery({
    queryKey: ["cost", "overview", projectId, filters],
    enabled: !selecting,
    queryFn: () =>
      costFetch<CostOverview>(`/projects/${projectId}/costs/overview${queryString(filters)}`),
  });
  const batchesQ = useQuery({
    queryKey: ["cost", "batches", projectId, currency],
    queryFn: () =>
      costFetch<{ batches: CostBatch[] }>(
        `/projects/${projectId}/costs/batches${queryString({ currency })}`,
      ),
  });
  const suggestionQ = useQuery({
    queryKey: ["cost", "suggestions", projectId, filters],
    enabled: !selecting && tab === "improvements",
    queryFn: () =>
      costFetch<{ suggestions: CostSuggestion[] }>(
        `/projects/${projectId}/costs/suggestions${queryString(filters)}`,
      ),
  });
  const improvementsQ = useQuery({
    queryKey: ["cost", "improvements", projectId],
    enabled: !selecting && tab === "improvements",
    queryFn: () =>
      costFetch<{ improvements: Improvement[]; counts: Record<string, number> }>(
        `/projects/${projectId}/costs/improvements`,
      ),
  });
  const data = selecting ? undefined : overviewQ.data;
  const canManage = settingsQ.data?.can_manage ?? data?.can_manage ?? false;
  const views = settingsQ.data?.views ?? [];
  const batches = batchesQ.data?.batches ?? [];
  const activeBatch = batches.find((item) => item.id === batch);
  function patch(next: Record<string, string | null>) {
    const updated = new URLSearchParams(params);
    for (const [key, value] of Object.entries(next)) {
      if (value === null || value === "") updated.delete(key);
      else updated.set(key, value);
    }
    setParams(updated, { replace: true });
  }
  function setTab(next: string) {
    setNotice("");
    patch({ tab: next === "overview" ? null : next, focus: null });
  }
  function sync() {
    void run(async () => {
      const result = await costFetch<{ inserted: number; errors: string[] }>(
        `/projects/${projectId}/costs/sync`,
        { method: "POST" },
      );
      setNotice(
        result.errors.length
          ? `同步完成，但部分来源失败：${result.errors.join("；")}`
          : `同步完成，新归集 ${result.inserted} 条费用；重复回执未重复计入。`,
      );
    });
  }
  async function downloadExport() {
    setExportError(null);
    try {
      const response = await fetch(`/api/v1/projects/${projectId}/costs/export${queryString(filters)}`);
      if (!response.ok) {
        const payload = (await response.json().catch(() => ({}))) as { message?: string };
        throw new Error(payload.message ?? `导出失败（${response.status}）`);
      }
      const blob = await response.blob();
      const url = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = url;
      link.download = `costs-${projectId.slice(0, 8)}.csv`;
      document.body.appendChild(link);
      link.click();
      link.remove();
      URL.revokeObjectURL(url);
      setNotice("已导出当前口径下你获权查看的费用 CSV，并记录审计。");
    } catch (failure) {
      setExportError(failure instanceof Error ? failure : new Error("导出失败"));
    }
  }
  async function dispose(item: CostSuggestion, state: "deferred" | "rejected") {
    const defer = state === "deferred";
    const reason = await prompt({
      title: defer ? "暂缓至下批" : "标记原因不符",
      description: item.title,
      label: defer ? "暂缓原因（可选）" : "请说明不符的原因",
      required: !defer,
      multiline: true,
      confirmText: defer ? "确认暂缓" : "确认提交",
    });
    if (reason === null) return;
    setPendingDisposition(true);
    void run(async () => {
      await costFetch(
        `/projects/${projectId}/costs/suggestions/${encodeURIComponent(item.signal_key)}/disposition`,
        {
          method: "POST",
          body: JSON.stringify({
            state,
            reason,
            defer_until:
              state === "deferred"
                ? new Date(Date.now() + 7 * 86400000).toISOString().slice(0, 10)
                : null,
          }),
        },
      );
      setNotice(
        state === "deferred"
          ? "已暂缓至下一复盘周期；同类建议不会重复建项。"
          : "已记录原因不符；如以后证据更新可重新评估。",
      );
    }).finally(() => setPendingDisposition(false));
  }
  const attention =
    data && (tab === "overview" || tab === "bottlenecks") ? (
      <AttentionPanel
        key={batch}
        projectId={projectId}
        batch={data.period.batch_id}
        live={data.live}
        unlinked={data.coverage?.unlinked_model_calls ?? 0}
        openFees={() => patch({ tab: "analysis", focus: "model" })}
      />
    ) : null;
  function tabContent() {
    if (!data) return null;
    if (tab === "analysis")
      return (
        <AnalysisTab
          views={views}
          projectId={projectId}
          data={data}
          filters={{
            from: filters.from,
            to: filters.to,
            batch: filters.batch_id,
            currency: filters.currency,
          }}
          onCreateEntry={() => setDialog("entry")}
          onCreateBudget={() => setDialog("budget")}
          canManage={data.can_manage}
        />
      );
    if (tab === "bottlenecks")
      return (
        <>
          {attention}
          <BottlenecksTab key={JSON.stringify(filters)} projectId={projectId} data={data} />
        </>
      );
    if (tab === "improvements")
      return (
        <ImprovementsTab
          projectId={projectId}
          data={data}
          suggestions={suggestionQ.data?.suggestions ?? []}
          improvements={improvementsQ.data?.improvements ?? []}
          onAdopt={setAdopt}
          onDisposition={dispose}
        />
      );
    return (
      <OverviewTab
        attention={attention}
        data={data}
        onAdopt={setAdopt}
        onDisposition={dispose}
        onOpenAnalysis={(category) => patch({ tab: "analysis", focus: category ?? null })}
        onCreateBatch={() => setDialog("batch")}
        onCreateBudget={() => setDialog("budget")}
        onCreateBaseline={() => setDialog("baseline")}
      />
    );
  }
  return (
    <div className="cost-page project-cost">
      <Feedback
        error={overviewQ.error ?? settingsQ.error ?? batchesQ.error}
        loading={!selecting && overviewQ.isPending}
      />
      <div className="cost-workspace-bar">
        <div className="pc-heading">
          <h1>降本增效</h1>
          {data && (
            <span>
              按{data.settings.delivery_unit}核算 · {data.currency} · 更新于{" "}
              {dateText(data.generated_at)}
            </span>
          )}
        </div>
        <div className="cost-workspace-actions">
          {data?.archived && <span className="cost-status">已归档 · 只读</span>}
          {canManage && (
            <Button variant="outline" onClick={() => setDialog("settings")}>
              <Settings2 size={15} /> 口径与设置
            </Button>
          )}
          {canManage && (
            <Button
              variant="outline"
              onClick={sync}
              disabled={busy}
              aria-label="同步模型及资源费用"
              title="同步模型及资源费用"
            >
              <RefreshCw size={15} /> 同步费用
            </Button>
          )}
          {data && canExport && (
            <Button onClick={() => void downloadExport()}>
              <FileText size={15} /> 导出 CSV
            </Button>
          )}
        </div>
      </div>
      <section className="pc-controls" aria-label="分析范围">
        <div className="pc-tabline">
          <div className="cost-tabs" role="tablist" aria-label="降本增效页签">
            {[
              { key: "overview", label: "经营总览", icon: TrendingDown },
              { key: "analysis", label: "成本与预算", icon: BarChart3 },
              { key: "bottlenecks", label: "效率与瓶颈", icon: Clock3 },
              { key: "improvements", label: "改进与收益", icon: Lightbulb },
            ].map(({ key, label, icon: Icon }) => (
              <button
                type="button"
                key={key}
                role="tab"
                aria-selected={tab === key}
                className={tab === key ? "is-active" : ""}
                onClick={() => setTab(key)}
              >
                <Icon size={15} /> {label}
                {key === "improvements" &&
                data &&
                data.suggestion_count +
                  data.improvement_summary.trial +
                  data.improvement_summary.review >
                  0 ? (
                  <span>
                    {data.suggestion_count +
                      data.improvement_summary.trial +
                      data.improvement_summary.review}
                  </span>
                ) : null}
              </button>
            ))}
          </div>
          <div className="cost-workspace-actions">
            {canManage && (
              <Button variant="outline" onClick={() => setDialog("batch")}>
                <Plus size={15} /> 新建批次
              </Button>
            )}
            {data && !data.archived && (
              <Button variant="outline" onClick={() => setDialog("time")}>
                <Clock3 size={15} /> 填报工时
              </Button>
            )}
          </div>
        </div>
        <button
          type="button"
          className="pc-filter-toggle"
          aria-expanded={showFilters || selecting}
          disabled={selecting}
          onClick={() => setShowFilters(!showFilters)}
        >
          <SlidersHorizontal size={15} />
          {data?.period.label ?? "选择分析范围"}
          <ChevronDown size={15} />
        </button>
        <fieldset className="cost-filterbar" aria-label="成本筛选" data-open={showFilters || selecting}>
          <div className="pc-filters" data-batch={byBatch}>
            <label>
              时间口径
              <select
                value={byBatch ? "batch" : "date"}
                onChange={(e) => {
                  setShowFilters(true);
                  patch({ mode: e.target.value, batch: null, compare: null });
                }}
              >
                <option value="date">{from || to ? "自定义日期" : "最近 28 个完整自然日"}</option>
                <option value="batch">按交付批次</option>
              </select>
            </label>
            {byBatch ? (
              <>
                <label>
                  当前批次
                  <select
                    value={batch}
                    onChange={(event) => {
                      const next = event.target.value;
                      patch({ batch: next, compare: null });
                    }}
                  >
                    <option value="">请选择</option>
                    {batches.map((item) => (
                      <option key={item.id} value={item.id}>
                        {item.name}
                      </option>
                    ))}
                  </select>
                </label>
                <label>
                  对照批次
                  <select
                    disabled={!batch}
                    value={compare}
                    onChange={(event) => patch({ compare: event.target.value })}
                  >
                    <option value="">自动取上一完成批次</option>
                    {batches
                      .filter((item) => item.id !== batch && item.status === "closed")
                      .map((item) => (
                        <option key={item.id} value={item.id}>
                          {item.name}
                        </option>
                      ))}
                  </select>
                </label>
              </>
            ) : (
              <>
                <label>
                  开始日期
                  <input
                    type="date"
                    value={from || data?.period.from?.slice(0, 10) || ""}
                    onChange={(event) => patch({ from: event.target.value })}
                  />
                </label>
                <label>
                  结束日期
                  <input
                    type="date"
                    value={to || data?.period.to?.slice(0, 10) || ""}
                    onChange={(event) => patch({ to: event.target.value })}
                  />
                </label>
              </>
            )}
            <label>
              币种
              <input
                value={currency || settingsQ.data?.currency || data?.currency || "CNY"}
                maxLength={3}
                onChange={(event) => patch({ currency: event.target.value.toUpperCase() })}
                aria-label="币种"
              />
            </label>
            <div className="cost-filterbar-actions">
              <Button
                variant="ghost"
                title="恢复默认"
                aria-label="恢复默认"
                onClick={() =>
                  patch({ mode: null, from: null, to: null, batch: null, compare: null, currency: null })
                }
              >
                <RotateCcw size={14} /> 重置
              </Button>
            </div>
          </div>
          {data && (
            <span className="cost-period-meta">
              <CalendarDays size={14} />
              {byBatch && `${data.period.label} · `}对比 {data.period.comparison_label}
            </span>
          )}
          {activeBatch && canManage && (
            <BatchActions
              notify={setNotice}
              key={batch}
              projectId={projectId}
              batch={activeBatch}
              views={views}
            />
          )}
        </fieldset>
      </section>
      {selecting && (
        <Empty>
          {batches.length
            ? "请选择当前批次，再查看交付、费用和流程。"
            : "尚无交付批次。创建批次后可同步计划清单，或手工登记成果。"}
        </Empty>
      )}
      {(notice || busy) && <output className="cost-notice">{busy ? "正在处理…" : notice}</output>}
      <Feedback error={error ?? exportError} />
      {tab === "improvements" && (
        <Feedback
          error={suggestionQ.error ?? improvementsQ.error}
          loading={suggestionQ.isFetching || improvementsQ.isFetching}
        />
      )}
      {tabContent()}
      {dialog === "settings" && settingsQ.data && (
        <SettingsDialog
          open
          onClose={() => setDialog(null)}
          projectId={projectId}
          settings={settingsQ.data}
        />
      )}
      {dialog === "batch" && (
        <BatchDialog
          projectId={projectId}
          views={views}
          close={() => setDialog(null)}
          created={(id) => patch({ mode: "batch", batch: id, compare: null })}
        />
      )}
      {data && (
        <>
          <EntryDialog
            open={dialog === "entry"}
            onClose={() => setDialog(null)}
            projectId={projectId}
            currency={data.currency}
            batches={batches}
          />
          <BudgetDialog
            open={dialog === "budget"}
            onClose={() => setDialog(null)}
            projectId={projectId}
            currency={data.currency}
            defaultStart={data.period.from}
            defaultEnd={data.period.to}
          />
          <BaselineDialog
            open={dialog === "baseline"}
            onClose={() => setDialog(null)}
            projectId={projectId}
            currency={data.currency}
          />
          <TimeDialog
            views={views}
            activeBatch={batch}
            open={dialog === "time"}
            onClose={() => setDialog(null)}
            projectId={projectId}
            batches={batches}
          />
          <AdoptDialog projectId={projectId} suggestion={adopt} onClose={() => setAdopt(null)} />
          {pendingDisposition && <p className="cost-muted">正在记录建议处置…</p>}
        </>
      )}
    </div>
  );
}
/**
 * Compact 投入与耗时 section shown inside a record's detail view. It gives
 * every record a direct path back to the exact cost lines that reference it.
 */
export function RecordCostSection({
  projectId,
  recordId,
}: {
  projectId: string;
  recordId: string;
}) {
  const me = useSession();
  const allowed = me.data?.permissions?.includes("cost") ?? false;
  const q = useQuery({
    queryKey: ["cost", "record-entries", projectId, recordId],
    enabled: allowed,
    queryFn: () => costFetch<{ entries: CostEntry[]; total: number; currency: string }>(
      `/projects/${projectId}/costs/entries?record_id=${recordId}&limit=200`,
    ),
  });
  if (!allowed) return null;
  const entries = q.data?.entries ?? [];
  const currency = q.data?.currency ?? "CNY";
  const knownTotal = entries.reduce(
    (sum, entry) => sum + (entry.status !== "unreconciled" && entry.amount !== null ? entry.amount : 0),
    0,
  );
  const laborMinutes = entries
    .filter((entry) => entry.category === "labor")
    .reduce((sum, entry) => sum + (entry.quantity ?? 0), 0);
  const reworkMinutes = entries
    .filter((entry) => entry.category === "labor" && entry.detail.work_kind === "rework")
    .reduce((sum, entry) => sum + (entry.quantity ?? 0), 0);
  return (
    <section className="detail-section record-cost-section">
      <div className="record-cost-head">
        <h3><Coins size={15} /> 投入与耗时</h3>
        <Link className="cost-text-link" to={`/projects/${projectId}/costs?tab=analysis`}>
          在成本分析查看 <ArrowRight size={13} />
        </Link>
      </div>
      <Feedback error={q.error} loading={q.isPending} />
      {q.data && entries.length === 0 && (
        <p className="muted text-sm">该记录尚无归属的工时、模型、资源或其他费用。</p>
      )}
      {entries.length > 0 && (
        <>
          <div className="record-cost-summary">
            <span>已知投入 <strong>{money(knownTotal, currency)}</strong></span>
            <span>已确认人工 <strong>{numberFmt(laborMinutes / 60)} 小时</strong></span>
            <span>其中返工 <strong>{numberFmt(reworkMinutes / 60)} 小时</strong></span>
            <span>明细 <strong>{entries.length} 条</strong></span>
          </div>
          <div className="record-cost-list">
            {entries.slice(0, 30).map((entry) => (
              <EntryDetail key={`${entry.id}-${entry.entry_id}`} entry={entry} currency={currency} compact />
            ))}
          </div>
          {entries.length > 30 && <p className="cost-muted">仅显示前 30 条，完整明细请打开成本分析。</p>}
        </>
      )}
    </section>
  );
}
