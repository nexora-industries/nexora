import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  ArrowUpRight,
  BadgeCheck,
  BarChart3,
  BriefcaseBusiness,
  CalendarClock,
  CalendarDays,
  Check,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  ClipboardCheck,
  Clock3,
  Filter,
  Lightbulb,
  Plus,
  Search,
  Settings2,
  ShieldCheck,
  Sparkles,
  TrendingUp,
  UserCheck,
  UserRound,
  UsersRound,
} from "lucide-react";
import { type FormEvent, type ReactNode, useEffect, useMemo, useState } from "react";
import { Link, Navigate, useLocation, useSearchParams } from "react-router-dom";
import { Feedback, field, Modal, Pagination } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import type { Props } from "./members";
import { DimensionCompareChart, TeamCoverageVisual } from "./portrait-visuals";
import "./portraits.css";

type Metric = Models["Metric"];
type Personal = Models["PersonalPortrait"];
type TeamOverview = Models["Overview"];
type MemberSummary = Models["MemberSummary"];
type ManagementInsight = Models["ManagementInsight"];
type ManagementFocus = Models["ManagementFocus"];
type TrendPoint = Models["TrendPoint"];
type Suggestion = Models["SuggestionView"];
type Goal = Models["GoalView"];
type PortraitCase = Models["CaseView"];
type QueryValues = {
  from?: string;
  to?: string;
  project_id?: string;
  member_id?: string;
  department?: string;
  job_title?: string;
  include_inactive?: boolean;
  page?: number;
  page_size?: number;
};

const metricIcons: Record<string, typeof BarChart3> = {
  delivery: BadgeCheck,
  efficiency: CalendarClock,
  quality: ClipboardCheck,
  collaboration: UsersRound,
  growth: TrendingUp,
  ai: Lightbulb,
};
const statusText: Record<string, string> = {
  active: "进行中",
  adopted: "已采纳",
  dismissed: "已忽略",
  pending: "待核实",
  resolved: "已处理",
  rejected: "未确认",
  completed: "已完成",
  cancelled: "已取消",
};
const sourceText: Record<string, string> = {
  plan_scope: "交付清单",
  task: "流程任务",
  workflow_review: "首次评审",
  workflow_review_action: "评审贡献",
  labor: "确认工时",
  git_review: "PR 评审",
  delegation: "AI 委托",
};

function number(value: number | null | undefined, unit = "") {
  if (value === null || value === undefined) return "—";
  const normalized = value === 0 ? 0 : value;
  return `${new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 2 }).format(normalized)}${unit}`;
}
function dateText(value: string | null | undefined) {
  if (!value) return "—";
  return new Intl.DateTimeFormat("zh-CN", { year: "numeric", month: "2-digit", day: "2-digit" }).format(
    new Date(value.includes("T") ? value : `${value}T00:00:00+08:00`),
  );
}
function timeText(value: string | null | undefined) {
  if (!value) return "—";
  return new Intl.DateTimeFormat("zh-CN", {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  }).format(new Date(value));
}
function queryValues(params: URLSearchParams, pageSize = 30): QueryValues {
  const page = Number(params.get("page") ?? "1");
  return {
    from: params.get("from") || undefined,
    to: params.get("to") || undefined,
    project_id: params.get("project_id") || undefined,
    member_id: params.get("member_id") || undefined,
    department: params.get("department") || undefined,
    job_title: params.get("job_title") || undefined,
    include_inactive: params.get("include_inactive") === "true" || undefined,
    page: Number.isFinite(page) && page > 0 ? page : 1,
    page_size: pageSize,
  };
}
function setFilters(params: URLSearchParams, update: (next: URLSearchParams) => void): URLSearchParams {
  const next = new URLSearchParams(params);
  update(next);
  return next;
}
function monthRange(value: string) {
  const [year, month] = value.split("-").map(Number);
  if (!year || !month) return null;
  const last = new Date(Date.UTC(year, month, 0)).getUTCDate();
  return { from: `${value}-01`, to: `${value}-${String(last).padStart(2, "0")}` };
}
function shiftDate(value: string, days: number) {
  const date = new Date(`${value}T00:00:00Z`);
  date.setUTCDate(date.getUTCDate() + days);
  return date.toISOString().slice(0, 10);
}
function shanghaiToday() {
  const parts = new Intl.DateTimeFormat("en", {
    timeZone: "Asia/Shanghai",
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
  }).formatToParts(new Date());
  const value = Object.fromEntries(parts.map((part) => [part.type, part.value]));
  return `${value.year}-${value.month}-${value.day}`;
}
function recentRange() {
  const to = shiftDate(shanghaiToday(), -1);
  return { from: shiftDate(to, -27), to };
}
function previousMonthRange() {
  const today = shanghaiToday();
  const [year, month] = today.split("-").map(Number);
  const previous = new Date(Date.UTC(year, month - 2, 1));
  return monthRange(previous.toISOString().slice(0, 7));
}
function daysBetween(from: string, to: string) {
  const result: string[] = [];
  const cursor = new Date(`${from}T00:00:00Z`);
  const end = new Date(`${to}T00:00:00Z`);
  while (cursor <= end && result.length <= 400) {
    result.push(cursor.toISOString().slice(0, 10));
    cursor.setUTCDate(cursor.getUTCDate() + 1);
  }
  return result;
}
function metricValue(metric: Metric) {
  return number(metric.value, metric.unit === "%" ? "%" : metric.unit ? ` ${metric.unit}` : "");
}
function objectValue(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

const shortMetricLabels: Record<string, string> = {
  delivery: "产出",
  efficiency: "效率",
  quality: "质量",
  collaboration: "协作",
  growth: "成长",
  ai: "AI 应用",
  records: "记录",
};

function insightValue(item: ManagementInsight) {
  if (item.change_pp !== null && item.change_pp !== undefined) {
    return `${item.change_pp > 0 ? "+" : ""}${number(item.change_pp)} pp`;
  }
  return number(item.value, item.unit === "%" ? "%" : item.unit ? ` ${item.unit}` : "");
}

function insightSample(item: ManagementInsight) {
  if (item.metric_key === "records") return "等待有效工作记录";
  const samples = `${item.sample_count} 个样本`;
  if (item.change_pp !== null && item.change_pp !== undefined) return `${samples} · 同类任务前后对比`;
  if (item.denominator !== null && item.denominator !== undefined) {
    return `${number(item.numerator)} / ${number(item.denominator)} · ${samples}`;
  }
  return samples;
}

function PageHeading({ children }: { children?: ReactNode }) {
  return (
    <header className="portrait-heading">
      <div className="row gap-2 wrap">{children}</div>
    </header>
  );
}

function PeriodFilters({
  params,
  onChange,
  projects = [],
  departments = [],
  jobTitles = [],
  includeInactive = false,
}: {
  params: URLSearchParams;
  onChange: (next: URLSearchParams) => void;
  projects?: Models["PortraitProject"][];
  departments?: string[];
  jobTitles?: string[];
  includeInactive?: boolean;
}) {
  const from = params.get("from") ?? "";
  const to = params.get("to") ?? "";
  const recent = recentRange();
  const previous = previousMonthRange();
  const isRecent = (!from && !to) || (from === recent.from && to === recent.to);
  const isPrevious = from === previous?.from && to === previous?.to;
  function change(key: string, value: string | boolean) {
    onChange(
      setFilters(params, (next) => {
        if (value === "" || value === false) next.delete(key);
        else next.set(key, String(value));
        if (key !== "page") next.delete("page");
      }),
    );
  }
  function chooseRange(range: { from: string; to: string }) {
    onChange(
      setFilters(params, (next) => {
        next.set("from", range.from);
        next.set("to", range.to);
        next.delete("page");
      }),
    );
  }
  return (
    <section className="portrait-filterbar" aria-label="画像筛选">
      <div className="portrait-filter-title">
        <Filter size={16} />
        <span>统计范围</span>
      </div>
      <fieldset className="portrait-period-presets" aria-label="快捷统计周期">
        <button type="button" aria-pressed={isRecent} onClick={() => chooseRange(recent)}>
          近 28 天
        </button>
        <button type="button" aria-pressed={isPrevious} onClick={() => chooseRange(previous ?? recent)}>
          上月
        </button>
      </fieldset>
      <label>
        <span>月份</span>
        <input
          aria-label="切换画像月份"
          type="month"
          value={from.slice(0, 7)}
          onChange={(event) => {
            const range = monthRange(event.target.value);
            if (range) chooseRange(range);
          }}
        />
      </label>
      <label>
        <span>开始日期</span>
        <input
          aria-label="画像开始日期"
          type="date"
          value={from}
          onChange={(e) => change("from", e.target.value)}
        />
      </label>
      <label>
        <span>结束日期</span>
        <input
          aria-label="画像结束日期"
          type="date"
          value={to}
          onChange={(e) => change("to", e.target.value)}
        />
      </label>
      {projects.length > 0 && (
        <label className="portrait-project-filter">
          <span>项目</span>
          <select
            aria-label="筛选画像项目"
            value={params.get("project_id") ?? ""}
            onChange={(e) => change("project_id", e.target.value)}
          >
            <option value="">全部项目</option>
            {projects.map((project) => (
              <option key={project.id} value={project.id}>
                {project.name}
              </option>
            ))}
          </select>
        </label>
      )}
      {departments.length > 0 && (
        <label>
          <span>部门</span>
          <select
            aria-label="筛选画像部门"
            value={params.get("department") ?? ""}
            onChange={(e) => change("department", e.target.value)}
          >
            <option value="">全部部门</option>
            {departments.map((department) => (
              <option key={department}>{department}</option>
            ))}
          </select>
        </label>
      )}
      {jobTitles.length > 0 && (
        <label>
          <span>岗位</span>
          <select
            aria-label="筛选画像岗位"
            value={params.get("job_title") ?? ""}
            onChange={(e) => change("job_title", e.target.value)}
          >
            <option value="">全部岗位</option>
            {jobTitles.map((job) => (
              <option key={job}>{job}</option>
            ))}
          </select>
        </label>
      )}
      <div className="portrait-filter-actions">
        {includeInactive && (
          <label className="portrait-check">
            <input
              type="checkbox"
              checked={params.get("include_inactive") === "true"}
              onChange={(e) => change("include_inactive", e.target.checked)}
            />
            显示已停用成员
          </label>
        )}
        {(from ||
          to ||
          params.has("project_id") ||
          params.has("department") ||
          params.has("job_title")) && (
          <Button variant="ghost" onClick={() => onChange(new URLSearchParams())}>
            重置筛选
          </Button>
        )}
      </div>
    </section>
  );
}

function DataMeta({
  period,
  cutoff,
  error,
  rule,
  limited = false,
}: {
  period: Models["Period"];
  cutoff?: string | null;
  error: string;
  rule?: string;
  limited?: boolean;
}) {
  return (
    <div className="portrait-data-meta">
      <span className="portrait-data-period">
        <CalendarDays size={14} />
        {dateText(period.from)}—{dateText(period.to)}
        <b>{period.days} 天</b>
      </span>
      <span>
        <Clock3 size={14} />
        更新于 {timeText(cutoff)}
      </span>
      {rule && <span>规则 {rule}</span>}
      {limited && (
        <span>
          <ShieldCheck size={14} />
          仅统计已授权的可见范围
        </span>
      )}
      {error && (
        <span className="negative">
          <CircleAlert size={14} />
          同步异常：{error}，当前展示上一次有效结果
        </span>
      )}
    </div>
  );
}

function Panel({
  title,
  description,
  action,
  children,
  className = "",
}: {
  title: string;
  description?: string;
  action?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  return (
    <section className={`portrait-panel ${className}`}>
      <header className="portrait-panel-head">
        <div>
          <h2>{title}</h2>
          {description && <p>{description}</p>}
        </div>
        {action}
      </header>
      {children}
    </section>
  );
}

function RadarChart({
  metrics,
  targets,
  title,
}: {
  metrics: Metric[];
  targets: unknown;
  title: string;
}) {
  const targetMap = objectValue(targets);
  const axes = metrics.flatMap((metric) => {
    const target = targetMap[metric.key];
    if (
      typeof target !== "number" ||
      !Number.isFinite(target) ||
      target <= 0 ||
      metric.value === null ||
      metric.value === undefined
    )
      return [];
    return [{ metric, target, achievement: Math.max(0, Math.min(150, (metric.value / target) * 100)) }];
  });
  const cx = 180;
  const cy = 150;
  const radius = 100;
  const point = (index: number, value: number) => {
    const angle = -Math.PI / 2 + (index * Math.PI * 2) / axes.length;
    const length = (radius * value) / 150;
    return `${cx + Math.cos(angle) * length},${cy + Math.sin(angle) * length}`;
  };
  return (
    <div className="portrait-radar-wrap">
      {axes.length >= 3 ? (
        <svg
          className="portrait-radar"
          viewBox="0 0 360 310"
          role="img"
          aria-label={`${title}岗位目标达成度雷达图`}
        >
          {[50, 100, 150].map((ring) => (
            <polygon
              key={ring}
              className={ring === 100 ? "radar-ring target" : "radar-ring"}
              points={axes.map((_, index) => point(index, ring)).join(" ")}
            />
          ))}
          {axes.map((axis, index) => {
            const [x, y] = point(index, 165).split(",");
            return (
              <g key={axis.metric.key}>
                <line
                  className="radar-axis"
                  x1={cx}
                  y1={cy}
                  x2={point(index, 150).split(",")[0]}
                  y2={point(index, 150).split(",")[1]}
                />
                <text x={x} y={y} textAnchor="middle">
                  {axis.metric.label}
                </text>
                <title>
                  {axis.metric.label}：{metricValue(axis.metric)}，目标 {number(axis.target)}
                  {axis.metric.unit}
                </title>
              </g>
            );
          })}
          <polygon
            className="radar-value"
            points={axes.map((axis, index) => point(index, axis.achievement)).join(" ")}
          />
          {axes.map((axis, index) => (
            <circle
              key={axis.metric.key}
              className="radar-dot"
              cx={point(index, axis.achievement).split(",")[0]}
              cy={point(index, axis.achievement).split(",")[1]}
              r="4"
            />
          ))}
        </svg>
      ) : (
        <div className="portrait-empty compact">
          至少三项指标同时具有公开目标和有效数据后显示雷达图；缺项不会补零。
        </div>
      )}
      <div className="portrait-target-list">
        {metrics
          .filter((metric) => typeof targetMap[metric.key] === "number")
          .map((metric) => {
            const target = Number(targetMap[metric.key]);
            return (
              <div key={metric.key}>
                <span>{metric.label}</span>
                <strong>{metricValue(metric)}</strong>
                <small>
                  目标 {number(target)}
                  {metric.unit} ·{" "}
                  {metric.value === null || metric.value === undefined
                    ? "暂无有效值"
                    : `达成 ${number((metric.value / target) * 100, "%")}`}
                </small>
              </div>
            );
          })}
        {!Object.keys(targetMap).length && (
          <p className="muted">尚未配置该岗位的公开目标，请在画像设置中维护。</p>
        )}
      </div>
      <p className="portrait-chart-note">外环为目标的 150%，中间环为 100%。各轴独立展示，不合成总分。</p>
    </div>
  );
}

function ScatterChart({ members }: { members: MemberSummary[] }) {
  const points = members.filter(
    (member) =>
      member.on_time_rate !== null &&
      member.on_time_rate !== undefined &&
      member.first_pass_rate !== null &&
      member.first_pass_rate !== undefined,
  );
  const maxDelivery = Math.max(1, ...points.map((member) => member.delivery));
  return (
    <>
      {points.length ? (
        <svg
          className="portrait-scatter"
          viewBox="0 0 640 330"
          role="img"
          aria-label="成员效率与质量散点图"
        >
          <rect className="scatter-highlight" x="519" y="30" width="51" height="42" rx="8" />
          <line className="scatter-target" x1="519" y1="30" x2="519" y2="270" />
          <line className="scatter-target" x1="60" y1="72" x2="570" y2="72" />
          <text className="scatter-target-label" x="562" y="48" textAnchor="end">双高区域</text>
          {[0, 25, 50, 75, 100].map((tick) => {
            const x = 60 + tick * 5.1;
            const y = 270 - tick * 2.2;
            return (
              <g key={tick}>
                <line x1={x} y1="30" x2={x} y2="270" className="scatter-grid" />
                <line x1="60" y1={y} x2="570" y2={y} className="scatter-grid" />
                <text x={x} y="292" textAnchor="middle">
                  {tick}%
                </text>
                <text x="48" y={y + 4} textAnchor="end">
                  {tick}%
                </text>
              </g>
            );
          })}
          <text x="315" y="318" textAnchor="middle" className="scatter-label">
            按时完成率
          </text>
          <text
            x="17"
            y="150"
            textAnchor="middle"
            className="scatter-label"
            transform="rotate(-90 17 150)"
          >
            一次通过率
          </text>
          {points.map((member) => {
            const x = 60 + (member.on_time_rate ?? 0) * 5.1;
            const y = 270 - (member.first_pass_rate ?? 0) * 2.2;
            const r = 5 + Math.sqrt(member.delivery / maxDelivery) * 11;
            return (
              <g key={member.id} className="scatter-member">
                <circle cx={x} cy={y} r={r} className="scatter-dot">
                  <title>
                    {member.name}：按时 {number(member.on_time_rate, "%")}，一次通过{" "}
                    {number(member.first_pass_rate, "%")}，交付 {number(member.delivery)} 项
                  </title>
                </circle>
                <text className="scatter-member-name" x={x} y={y - r - 7} textAnchor="middle">
                  {member.name}
                </text>
              </g>
            );
          })}
        </svg>
      ) : (
        <div className="portrait-empty compact">
          当前成员没有同时具备按时率与一次通过率的有效样本，未绘制散点。
        </div>
      )}
      <p className="portrait-chart-note">
        圆点大小表示有效交付量；缺少任一比例的成员不进入图中，也不按 0 绘制。
      </p>
      <details className="portrait-equivalent">
        <summary>查看散点图等价数据</summary>
        <div className="portrait-table-wrap">
          <table>
            <thead>
              <tr>
                <th>成员</th>
                <th>按时完成率</th>
                <th>一次通过率</th>
                <th>有效交付</th>
              </tr>
            </thead>
            <tbody>
              {points.map((member) => (
                <tr key={member.id}>
                  <td>{member.name}</td>
                  <td>{number(member.on_time_rate, "%")}</td>
                  <td>{number(member.first_pass_rate, "%")}</td>
                  <td>{number(member.delivery)} 项</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </details>
    </>
  );
}

function TrendChart({ trends }: { trends: TrendPoint[] }) {
  const width = 700;
  const left = 45;
  const step = trends.length > 1 ? 590 / (trends.length - 1) : 0;
  const path = (key: "on_time_rate" | "first_pass_rate") => {
    let d = "";
    let open = false;
    trends.forEach((trend, index) => {
      const value = trend[key];
      if (value === null || value === undefined) {
        open = false;
        return;
      }
      const x = left + index * step;
      const y = 240 - value * 1.9;
      d += `${open ? "L" : "M"}${x},${y}`;
      open = true;
    });
    return d;
  };
  const latest = [...trends]
    .reverse()
    .find((trend) => trend.on_time_rate !== null || trend.first_pass_rate !== null);
  return (
    <>
      {latest && (
        <div className="portrait-trend-summary">
          <div>
            <span>
              <i className="efficiency" />
              按时完成率
            </span>
            <strong>{number(latest.on_time_rate, "%")}</strong>
            <small>
              {latest.month} · {latest.on_time_samples} 个样本
            </small>
          </div>
          <div>
            <span>
              <i className="quality" />
              一次通过率
            </span>
            <strong>{number(latest.first_pass_rate, "%")}</strong>
            <small>
              {latest.month} · {latest.first_pass_samples} 个样本
            </small>
          </div>
        </div>
      )}
      <svg
        className="portrait-trend"
        viewBox={`0 0 ${width} 290`}
        role="img"
        aria-label="近六个月按时率与一次通过率趋势"
      >
        {[0, 50, 100].map((tick) => (
          <g key={tick}>
            <line
              x1="45"
              y1={240 - tick * 1.9}
              x2="650"
              y2={240 - tick * 1.9}
              className="scatter-grid"
            />
            <text x="35" y={244 - tick * 1.9} textAnchor="end">
              {tick}%
            </text>
          </g>
        ))}
        <path d={path("on_time_rate")} className="trend-line efficiency" />
        <path d={path("first_pass_rate")} className="trend-line quality" />
        {trends.map((trend, index) => {
          const x = left + index * step;
          return (
            <g key={trend.month}>
              <text x={x} y="266" textAnchor="middle">
                {trend.month}
              </text>
              {(["on_time_rate", "first_pass_rate"] as const).map((key) => {
                const value = trend[key];
                return value === null || value === undefined ? null : (
                  <circle key={key} cx={x} cy={240 - value * 1.9} r="4" className={`trend-dot ${key}`}>
                    <title>
                      {trend.month} {key === "on_time_rate" ? "按时率" : "一次通过率"}{" "}
                      {number(value, "%")}
                    </title>
                  </circle>
                );
              })}
            </g>
          );
        })}
        <g className="trend-legend">
          <line x1="450" y1="20" x2="475" y2="20" className="trend-line efficiency" />
          <text x="482" y="24">
            按时完成率
          </text>
          <line x1="565" y1="20" x2="590" y2="20" className="trend-line quality" />
          <text x="597" y="24">
            一次通过率
          </text>
        </g>
      </svg>
      <details className="portrait-equivalent" open>
        <summary>查看六个月完整数据</summary>
        <div className="portrait-table-wrap">
          <table>
            <thead>
              <tr>
                <th>月份</th>
                <th>有效交付</th>
                <th>按时率（样本）</th>
                <th>一次通过率（样本）</th>
                <th>返工工时占比</th>
                <th>AI 成功率（样本）</th>
              </tr>
            </thead>
            <tbody>
              {trends.map((trend) => (
                <tr key={trend.month}>
                  <td>{trend.month}</td>
                  <td>{trend.delivery} 项</td>
                  <td>
                    {number(trend.on_time_rate, "%")}（{trend.on_time_samples}）
                  </td>
                  <td>
                    {number(trend.first_pass_rate, "%")}（{trend.first_pass_samples}）
                  </td>
                  <td>{number(trend.rework_rate, "%")}</td>
                  <td>
                    {number(trend.ai_success_rate, "%")}（{trend.ai_samples}）
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </details>
    </>
  );
}

type EvidenceSelection = {
  memberId: string;
  metric: string;
  from?: string;
  to?: string;
  projectId?: string;
  title: string;
  allowCase: boolean;
};
function EvidenceDialog({
  selection,
  close,
  onCase,
}: {
  selection: EvidenceSelection;
  close: () => void;
  onCase?: (factId?: string) => void;
}) {
  const [page, setPage] = useState(1);
  const [filter, setFilter] = useState<"all" | "included" | "excluded">("all");
  const query = useQuery({
    queryKey: ["portrait-evidence", selection, page],
    queryFn: async () =>
      (
        await api.GET("/api/v1/portraits/members/{id}/metrics/{key}/evidence", {
          params: {
            path: { id: selection.memberId, key: selection.metric },
            query: {
              from: selection.from,
              to: selection.to,
              project_id: selection.projectId,
              page,
              page_size: 30,
            },
          },
        })
      ).data,
  });
  const data = query.data;
  const visibleItems = (data?.items ?? []).filter(
    (item) => filter === "all" || (filter === "included" ? item.included : !item.included),
  );
  return (
    <Modal title={`${selection.title} · 计算证据`} close={close}>
      <Feedback error={query.error ?? null} loading={query.isPending} />
      {data && (
        <div className="portrait-evidence">
          <div className="portrait-formula">
            <div>
              <span>计算方式</span>
              <strong>{selection.title}</strong>
            </div>
            <p>{data.formula}</p>
            <div className="portrait-formula-meta">
              <span>
                {dateText(data.period.from)}—{dateText(data.period.to)}
              </span>
              <span className="positive">计入 {data.included_count} 条</span>
              <span>排除 {data.excluded_count} 条</span>
            </div>
          </div>
          <div className="portrait-evidence-toolbar">
            <fieldset aria-label="筛选计算证据">
              {(
                [
                  ["all", "全部"],
                  ["included", "已计入"],
                  ["excluded", "未计入"],
                ] as const
              ).map(([key, label]) => {
                const count =
                  key === "all"
                    ? data.items.length
                    : data.items.filter((item) => (key === "included" ? item.included : !item.included))
                        .length;
                return (
                  <button
                    type="button"
                    key={key}
                    aria-pressed={filter === key}
                    onClick={() => setFilter(key)}
                  >
                    {label}
                    <span>{count}</span>
                  </button>
                );
              })}
            </fieldset>
            <small>本页 {visibleItems.length} 条</small>
          </div>
          {!data.items.length && <div className="portrait-empty compact">该期间没有此类证据记录。</div>}
          {data.items.length > 0 && !visibleItems.length && (
            <div className="portrait-empty compact">本页没有符合当前筛选的证据。</div>
          )}
          {visibleItems.map((item) => (
            <article
              key={item.fact_id}
              className={item.included ? "evidence-item included" : "evidence-item excluded"}
            >
              <header>
                <div>
                  <span className="tag">{sourceText[item.source_type] ?? item.source_type}</span>
                  <strong>{item.title || "未命名记录"}</strong>
                </div>
                <span className={item.included ? "status enabled" : "status"}>
                  {item.included ? "已计入" : "未计入"}
                </span>
              </header>
              <div className="evidence-meta">
                <time>{timeText(item.event_at)}</time>
                <span>记录值 {number(item.value)}</span>
                <span>证据 {item.fact_id.slice(0, 8)}</span>
              </div>
              <p>{item.reason}</p>
              <small>{item.attribution_basis}</small>
              <div className="evidence-actions">
                {item.source_url && (
                  <Button asChild variant="link">
                    <Link to={item.source_url}>
                      打开原始记录
                      <ArrowUpRight size={14} />
                    </Link>
                  </Button>
                )}
                {onCase && (
                  <Button variant="link" onClick={() => onCase(item.fact_id)}>
                    针对此条申请核实
                  </Button>
                )}
              </div>
            </article>
          ))}
          {data.total_pages > 1 && (
            <Pagination
              page={page}
              totalPages={data.total_pages}
              onChange={(next) => {
                setPage(next);
                setFilter("all");
              }}
              label="证据分页"
            />
          )}
          {onCase && (
            <div className="portrait-evidence-footer">
              <span>发现归属或口径有误？</span>
              <Button variant="outline" onClick={() => onCase()}>
                申请核实整个指标
              </Button>
            </div>
          )}
        </div>
      )}
    </Modal>
  );
}

function CaseDialog({
  memberId,
  metric,
  period,
  projectId,
  factId,
  close,
}: {
  memberId: string;
  metric: string;
  period: Models["Period"];
  projectId?: string;
  factId?: string;
  close: () => void;
}) {
  const client = useQueryClient();
  const save = useMutation({
    mutationFn: (data: FormData) =>
      api.POST("/api/v1/portraits/cases", {
        body: {
          metric_key: metric,
          period_from: period.from,
          period_to: period.to,
          project_id: projectId || null,
          fact_id: factId || null,
          explanation: field(data, "explanation"),
        },
      }),
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["portrait-personal", memberId] });
      close();
    },
  });
  return (
    <Modal
      title="申请画像核实"
      close={close}
      onSave={save.mutate}
      error={save.error}
      busy={save.isPending}
      submit="提交核实"
    >
      <p className="muted text-sm">
        核实期间该指标会标记为“核实中”，原业务记录不会被直接修改。处理人需给出明确结论和理由。
      </p>
      <label>
        核实说明
        <textarea
          name="explanation"
          required
          minLength={2}
          maxLength={2000}
          rows={5}
          placeholder="说明哪条归属、期限、完成状态或计算口径需要核对"
        />
      </label>
    </Modal>
  );
}

function GoalDialog({
  personal,
  suggestion,
  close,
}: {
  personal: Personal;
  suggestion?: Suggestion;
  close: () => void;
}) {
  const client = useQueryClient();
  const metric =
    personal.metrics.find((item) => item.key === (suggestion?.metric_key ?? "efficiency")) ??
    personal.metrics[0];
  const save = useMutation({
    mutationFn: (data: FormData) =>
      api.POST("/api/v1/portraits/goals", {
        body: {
          suggestion_id: suggestion?.id ?? null,
          metric_key: field(data, "metric_key") || metric.key,
          title: field(data, "title"),
          action: field(data, "action"),
          target_value: field(data, "target_value") ? Number(field(data, "target_value")) : null,
          review_date: field(data, "review_date"),
        },
      }),
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["portrait-personal", personal.member.id] });
      close();
    },
  });
  return (
    <Modal
      title={suggestion ? "采纳建议并设置改进项" : "新建改进项"}
      close={close}
      onSave={save.mutate}
      error={save.error}
      busy={save.isPending}
      submit="创建改进项"
    >
      {suggestion ? (
        <input type="hidden" name="metric_key" value={suggestion.metric_key} />
      ) : (
        <label>
          指标
          <select name="metric_key" defaultValue={metric.key}>
            {personal.metrics
              .filter((item) => item.key !== "growth")
              .map((item) => (
                <option key={item.key} value={item.key}>
                  {item.label}
                </option>
              ))}
          </select>
        </label>
      )}
      <label>
        改进项标题
        <input
          name="title"
          required
          minLength={2}
          maxLength={120}
          defaultValue={suggestion?.title ?? `${metric.label}改进`}
        />
      </label>
      <label>
        具体行动
        <textarea
          name="action"
          required
          minLength={2}
          maxLength={2000}
          rows={4}
          defaultValue={suggestion?.summary ?? ""}
          placeholder="写下可执行、可复核的行动，不只填写结果目标"
        />
      </label>
      <div className="portrait-form-grid">
        <label>
          目标值
          <input
            name="target_value"
            type="number"
            step="0.01"
            defaultValue={suggestion?.suggested_target ?? ""}
          />
        </label>
        <label>
          复盘日期
          <input name="review_date" type="date" required />
        </label>
      </div>
      <p className="muted text-sm">基线为 {metricValue(metric)}；复盘时按同一规则与等长周期重新计算。</p>
    </Modal>
  );
}

function GoalReviewDialog({ goal, close }: { goal: Goal; close: () => void }) {
  const client = useQueryClient();
  const save = useMutation({
    mutationFn: (data: FormData) =>
      api.PATCH("/api/v1/portraits/goals/{id}", {
        params: { path: { id: goal.id } },
        body: {
          status: field(data, "status"),
          review_note: field(data, "review_note"),
          target_value: field(data, "target_value") ? Number(field(data, "target_value")) : null,
          review_date: field(data, "review_date") || null,
        },
      }),
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["portrait-personal", goal.membership_id] });
      close();
    },
  });
  return (
    <Modal
      title="复盘改进项"
      close={close}
      onSave={save.mutate}
      error={save.error}
      busy={save.isPending}
      submit="保存复盘"
    >
      <strong>{goal.title}</strong>
      <p className="muted text-sm">
        基线 {number(goal.baseline_value)} · 目标 {number(goal.target_value)} · 当前{" "}
        {number(goal.current_value)}
      </p>
      <label>
        状态
        <select name="status" defaultValue={goal.status}>
          <option value="active">继续改进</option>
          <option value="completed">完成并计算结果</option>
          <option value="cancelled">取消</option>
        </select>
      </label>
      <div className="portrait-form-grid">
        <label>
          目标值
          <input name="target_value" type="number" step="0.01" defaultValue={goal.target_value ?? ""} />
        </label>
        <label>
          复盘日期
          <input name="review_date" type="date" defaultValue={goal.review_date} />
        </label>
      </div>
      <label>
        复盘记录
        <textarea
          name="review_note"
          rows={4}
          defaultValue={goal.review_note}
          placeholder="记录结果、证据和后续安排"
        />
      </label>
    </Modal>
  );
}

function HandleCaseDialog({ item, close }: { item: PortraitCase; close: () => void }) {
  const client = useQueryClient();
  const save = useMutation({
    mutationFn: (data: FormData) =>
      api.PATCH("/api/v1/portraits/cases/{id}", {
        params: { path: { id: item.id } },
        body: { status: field(data, "status"), resolution: field(data, "resolution") },
      }),
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["portrait-personal", item.membership_id] });
      close();
    },
  });
  return (
    <Modal
      title="处理画像核实"
      close={close}
      onSave={save.mutate}
      error={save.error}
      busy={save.isPending}
      submit="保存处理结论"
    >
      <div className="portrait-case-before">
        <strong>申请说明</strong>
        <p>{item.explanation}</p>
      </div>
      <label>
        处理结论
        <select name="status" defaultValue={item.status}>
          <option value="resolved">确认并完成处理</option>
          <option value="rejected">未确认数据错误</option>
          <option value="pending">重新打开</option>
        </select>
      </label>
      <label>
        处理理由
        <textarea
          name="resolution"
          required
          minLength={2}
          maxLength={2000}
          rows={4}
          defaultValue={item.resolution}
        />
      </label>
    </Modal>
  );
}

function PersonalPortraitPage({ me, memberId }: Props & { memberId?: string }) {
  const [params, setParams] = useSearchParams();
  const personalQuery = useQuery({
    queryKey: ["portrait-personal", memberId ?? me.membership_id, params.toString()],
    queryFn: async () => {
      const query = queryValues(params);
      if (memberId)
        return (
          await api.GET("/api/v1/portraits/members/{id}", { params: { path: { id: memberId }, query } })
        ).data;
      return (await api.GET("/api/v1/portraits/me", { params: { query } })).data;
    },
  });
  const [evidence, setEvidence] = useState<EvidenceSelection | null>(null);
  const [caseDraft, setCaseDraft] = useState<{ metric: string; factId?: string } | null>(null);
  const [goalDraft, setGoalDraft] = useState<{ suggestion?: Suggestion } | null>(null);
  const [reviewGoal, setReviewGoal] = useState<Goal | null>(null);
  const [handleCase, setHandleCase] = useState<PortraitCase | null>(null);
  const data = personalQuery.data;
  const canTeam =
    me.permissions.includes("portraits.team") || me.permissions.includes("portraits.admin");
  const canHandle =
    me.permissions.includes("portraits.cases") || me.permissions.includes("portraits.admin");
  if (personalQuery.isPending)
    return (
      <div className="portrait-page">
        <Feedback error={null} loading />
      </div>
    );
  if (personalQuery.error || !data)
    return (
      <div className="portrait-page">
        <Feedback error={personalQuery.error} />
      </div>
    );
  const projectId = params.get("project_id") || undefined;
  return (
    <div className="portrait-page portrait-personal-page">
      <PageHeading>
        {canTeam && (
          <Button asChild variant="outline">
            <Link to={`/portraits?${params.toString()}`}>
              <ArrowLeft size={16} />
              返回团队
            </Link>
          </Button>
        )}
        {!data.is_self && (
          <Button asChild variant="outline">
            <Link to={`/portraits/me?${params.toString()}`}>
              <UserRound size={16} />
              我的画像
            </Link>
          </Button>
        )}
        {data.is_self && (
          <Button onClick={() => setGoalDraft({})}>
            <Plus size={16} />
            新建改进项
          </Button>
        )}
      </PageHeading>
      <PeriodFilters params={params} onChange={setParams} projects={data.projects} />
      <DataMeta
        period={data.period}
        cutoff={data.data_cutoff}
        error={data.sync_error}
        rule={data.rule_version}
        limited={data.limited}
      />
      <section className="portrait-profile-card" aria-label="成员信息">
        <div className="portrait-profile-identity">
          <span className="portrait-profile-avatar" aria-hidden="true">
            {data.member.name.slice(0, 1)}
          </span>
          <div>
            <div>
              <h2>{data.member.name}</h2>
              <span className={data.member.active ? "status enabled" : "status"}>
                {data.member.active ? "启用成员" : "已停用"}
              </span>
            </div>
            <p>
              {data.member.department || "未设置部门"}
              <span>·</span>
              {data.member.job_title || "未设置岗位"}
            </p>
          </div>
        </div>
        <div className="portrait-profile-projects">
          <div className="portrait-profile-projects-title">
            <BriefcaseBusiness size={17} />
            <span>参与项目</span>
            <strong>{data.projects.length}</strong>
          </div>
          {data.projects.length ? (
            <>
              <div className="portrait-project-preview">
                {data.projects.slice(0, 3).map((project) => (
                  <span key={project.id}>{project.name}</span>
                ))}
              </div>
              {data.projects.length > 3 && (
                <details className="portrait-project-details">
                  <summary>
                    查看全部 {data.projects.length} 个项目
                    <ChevronDown size={14} />
                  </summary>
                  <div>
                    {data.projects.map((project) => (
                      <span key={project.id}>{project.name}</span>
                    ))}
                  </div>
                </details>
              )}
            </>
          ) : (
            <p>暂无参与项目</p>
          )}
        </div>
      </section>
      <section className="portrait-metric-grid" aria-label="六维画像指标">
        {data.metrics.map((metric) => {
          const Icon = metricIcons[metric.key] ?? BarChart3;
          return (
            <button
              type="button"
              data-metric={metric.key}
              className={metric.disputed ? "portrait-metric disputed" : "portrait-metric"}
              key={metric.key}
              onClick={() =>
                setEvidence({
                  memberId: data.member.id,
                  metric: metric.key,
                  from: data.period.from,
                  to: data.period.to,
                  projectId,
                  title: metric.label,
                  allowCase: data.is_self,
                })
              }
            >
              <span className="portrait-metric-top">
                <span className="portrait-metric-icon">
                  <Icon size={19} />
                </span>
                <span className="portrait-metric-open">
                  查看证据
                  <ChevronRight size={15} />
                </span>
              </span>
              <span className="portrait-metric-label">
                {metric.label}
                {metric.disputed && <span className="tag">核实中</span>}
              </span>
              <strong>{metricValue(metric)}</strong>
              {metric.unit === "%" && metric.value !== null && metric.value !== undefined && (
                <span className="portrait-metric-progress" aria-hidden="true">
                  <i style={{ width: `${Math.max(0, Math.min(100, metric.value))}%` }} />
                </span>
              )}
              <span className="portrait-metric-sample">
                {metric.denominator !== null && metric.denominator !== undefined
                  ? `${number(metric.numerator)} / ${number(metric.denominator)} · ${metric.sample_count} 个样本`
                  : `${metric.sample_count} 个样本`}
              </span>
              <span
                className={
                  metric.change_pp !== null && metric.change_pp !== undefined && metric.trend_allowed
                    ? "portrait-metric-change has-change"
                    : "portrait-metric-change"
                }
              >
                {metric.change_pp !== null && metric.change_pp !== undefined && metric.trend_allowed ? (
                  <>
                    <TrendingUp size={14} />
                    较前期 {metric.change_pp > 0 ? "+" : ""}
                    {number(metric.change_pp)} 个百分点
                  </>
                ) : metric.key === "growth" ? (
                  "仅比较同类任务，样本不足时不判断趋势"
                ) : (
                  "查看口径、证据与未计入原因"
                )}
              </span>
              {metric.peer_median !== null && metric.peer_median !== undefined && (
                <span className="portrait-peer">
                  同岗匿名中位数 {number(metric.peer_median)}
                  {metric.unit} · {metric.peer_count} 名有效成员
                </span>
              )}
              {metric.gaps.length > 0 && (
                <span className="portrait-gap">
                  <CircleAlert size={13} />
                  {metric.gaps.join("；")}
                </span>
              )}
            </button>
          );
        })}
      </section>
      <div className="portrait-two-column">
        <Panel title="近六个月趋势" description="完整自然月；空值保持为空，样本数在等价表格中逐项列出。">
          <TrendChart trends={data.trends} />
        </Panel>
        <Panel title="岗位目标达成" description="只展示公开目标与实际值同时存在的维度。">
          <RadarChart metrics={data.metrics} targets={data.job_targets} title={data.member.name} />
        </Panel>
      </div>
      <div className="portrait-two-column lower">
        <Panel title="代表性交付成果" description="按有效交付完成时间排序，最多展示八项。">
          {data.deliveries.length ? (
            <div className="portrait-delivery-list">
              {data.deliveries.map((item) => (
                <article key={item.fact_id}>
                  <BadgeCheck size={18} />
                  <div>
                    <strong>{item.title}</strong>
                    <p>{item.attribution_basis}</p>
                    <span>
                      {timeText(item.completed_at)}
                      {item.project_id &&
                        ` · ${data.projects.find((project) => project.id === item.project_id)?.name ?? "项目"}`}
                    </span>
                  </div>
                </article>
              ))}
            </div>
          ) : (
            <div className="portrait-empty compact">
              该期间暂无已归属的有效交付；未归属成果只在团队合计中披露。
            </div>
          )}
        </Panel>
        <Panel
          title="改进建议"
          description={
            data.ai_enabled
              ? `AI 诊断状态：${data.ai_status}；模型不可用时仍保留规则建议。`
              : "建议基于可解释规则生成，采纳前请先核对证据。"
          }
        >
          {data.suggestions.length ? (
            <div className="portrait-suggestions">
              {data.suggestions.map((suggestion) => (
                <article key={suggestion.id}>
                  <div className="row gap-2 wrap">
                    <span className="tag">
                      <Sparkles size={12} />
                      {suggestion.kind === "ai" ? "AI 辅助" : "规则建议"}
                    </span>
                    <span className="tag">{statusText[suggestion.status] ?? suggestion.status}</span>
                  </div>
                  <strong>{suggestion.title}</strong>
                  <p>{suggestion.summary}</p>
                  <small>
                    基线 {number(suggestion.baseline_value)} · 建议目标{" "}
                    {number(suggestion.suggested_target)} · {suggestion.evidence_ids.length} 条关联证据
                  </small>
                  {data.is_self && suggestion.status === "active" && (
                    <Button variant="outline" onClick={() => setGoalDraft({ suggestion })}>
                      采纳并设置复盘
                      <ArrowUpRight size={14} />
                    </Button>
                  )}
                </article>
              ))}
            </div>
          ) : (
            <div className="portrait-empty compact">
              当前没有新增建议。可查看指标证据，或使用右上角“新建改进项”主动记录行动。
            </div>
          )}
        </Panel>
      </div>
      <div className="portrait-two-column lower">
        <Panel title="改进计划与复盘" description="复盘结果保留基线、目标、当前值和处理记录。">
          {data.goals.length ? (
            <div className="portrait-goal-list">
              {data.goals.map((goal) => (
                <article key={goal.id}>
                  <header>
                    <strong>{goal.title}</strong>
                    <span className={goal.status === "active" ? "status enabled" : "status"}>
                      {statusText[goal.status] ?? goal.status}
                    </span>
                  </header>
                  <p>{goal.action}</p>
                  <div>
                    <span>基线 {number(goal.baseline_value)}</span>
                    <span>目标 {number(goal.target_value)}</span>
                    <span>复盘结果 {number(goal.current_value)}</span>
                  </div>
                  <small>
                    复盘日 {dateText(goal.review_date)}
                    {goal.review_note && ` · ${goal.review_note}`}
                  </small>
                  {data.is_self && (
                    <Button variant="link" onClick={() => setReviewGoal(goal)}>
                      更新与复盘
                    </Button>
                  )}
                </article>
              ))}
            </div>
          ) : (
            <div className="portrait-empty compact">暂无改进计划。</div>
          )}
        </Panel>
        <Panel title="画像核实记录" description="更正会保留处理前后结果，并向申请人发送收件箱提醒。">
          {data.cases.length ? (
            <div className="portrait-case-list">
              {data.cases.map((item) => (
                <article key={item.id}>
                  <header>
                    <strong>
                      {data.metrics.find((metric) => metric.key === item.metric_key)?.label ??
                        item.metric_key}
                    </strong>
                    <span className={item.status === "pending" ? "status" : "status enabled"}>
                      {statusText[item.status] ?? item.status}
                    </span>
                  </header>
                  <p>{item.explanation}</p>
                  {item.resolution && <blockquote>{item.resolution}</blockquote>}
                  <small>
                    {dateText(item.period_from)}—{dateText(item.period_to)} · 更新于{" "}
                    {timeText(item.updated_at)}
                  </small>
                  {canHandle && (
                    <Button variant="link" onClick={() => setHandleCase(item)}>
                      处理核实单
                    </Button>
                  )}
                </article>
              ))}
            </div>
          ) : (
            <div className="portrait-empty compact">
              暂无核实记录。点击上方指标即可查看证据并申请核实。
            </div>
          )}
        </Panel>
      </div>
      {evidence && (
        <EvidenceDialog
          selection={evidence}
          close={() => setEvidence(null)}
          onCase={
            evidence.allowCase
              ? (factId) => {
                  setCaseDraft({ metric: evidence.metric, factId });
                  setEvidence(null);
                }
              : undefined
          }
        />
      )}
      {caseDraft && (
        <CaseDialog
          memberId={data.member.id}
          metric={caseDraft.metric}
          factId={caseDraft.factId}
          period={data.period}
          projectId={projectId}
          close={() => setCaseDraft(null)}
        />
      )}
      {goalDraft && (
        <GoalDialog personal={data} suggestion={goalDraft.suggestion} close={() => setGoalDraft(null)} />
      )}
      {reviewGoal && <GoalReviewDialog goal={reviewGoal} close={() => setReviewGoal(null)} />}
      {handleCase && <HandleCaseDialog item={handleCase} close={() => setHandleCase(null)} />}
    </div>
  );
}

function Heatmap({
  data,
  onEvidence,
}: {
  data: TeamOverview;
  onEvidence: (selection: EvidenceSelection) => void;
}) {
  const [memberSearch, setMemberSearch] = useState("");
  const [onlyWithTasks, setOnlyWithTasks] = useState(false);
  const days = daysBetween(data.period.from, data.period.to);
  const cells = useMemo(
    () => new Map(data.heatmap.map((cell) => [`${cell.membership_id}:${cell.date}`, cell])),
    [data.heatmap],
  );
  const taskTotals = useMemo(() => {
    const totals = new Map<string, number>();
    for (const cell of data.heatmap) {
      totals.set(cell.membership_id, (totals.get(cell.membership_id) ?? 0) + cell.due_count);
    }
    return totals;
  }, [data.heatmap]);
  const members = useMemo(() => {
    const keyword = memberSearch.trim().toLocaleLowerCase("zh-CN");
    return data.members.filter((member) => {
      if (onlyWithTasks && !taskTotals.get(member.id)) return false;
      return (
        !keyword ||
        `${member.name} ${member.department ?? ""} ${member.job_title ?? ""}`
          .toLocaleLowerCase("zh-CN")
          .includes(keyword)
      );
    });
  }, [data.members, memberSearch, onlyWithTasks, taskTotals]);
  if (!data.members.length)
    return <div className="portrait-empty compact">当前筛选下没有成员，暂无可展示的任务分布。</div>;
  return (
    <div className="portrait-heatmap-view">
      <div className="heatmap-toolbar">
        <label className="heatmap-search">
          <span>查找成员</span>
          <div>
            <Search size={15} />
            <input
              type="search"
              aria-label="搜索热力图成员"
              placeholder="搜索姓名、部门或岗位"
              value={memberSearch}
              onChange={(event) => setMemberSearch(event.target.value)}
            />
          </div>
        </label>
        <label className="heatmap-only-tasks">
          <input
            type="checkbox"
            checked={onlyWithTasks}
            onChange={(event) => setOnlyWithTasks(event.target.checked)}
          />
          仅看有到期任务
        </label>
        <span className="heatmap-member-count">显示 {members.length} / {data.members.length} 人</span>
      </div>
      {members.length ? (
        <section
          className="portrait-heatmap-scroll"
          aria-label="每日到期任务热力图，可滚动查看成员和日期"
        >
          <div className="portrait-heatmap">
            <div
              className="heatmap-header"
              style={{ gridTemplateColumns: `156px repeat(${days.length}, minmax(34px, 1fr))` }}
            >
              <div className="heatmap-corner">成员 / 日期</div>
              {days.map((day) => (
                <div className="heatmap-day" key={day} title={day}>
                  <strong>{day.slice(8)}</strong>
                  <small>
                    {new Intl.DateTimeFormat("zh-CN", { weekday: "short", timeZone: "UTC" }).format(
                      new Date(`${day}T00:00:00Z`),
                    )}
                  </small>
                </div>
              ))}
            </div>
            {members.map((member) => (
              <div
                className="heatmap-row"
                key={member.id}
                style={{ gridTemplateColumns: `156px repeat(${days.length}, minmax(34px, 1fr))` }}
              >
                <div className="heatmap-member">
                  <strong>{member.name}</strong>
                  <span>{member.job_title || "未设岗位"}</span>
                </div>
                <div
                  className="heatmap-days"
                  style={{ gridTemplateColumns: `repeat(${days.length}, minmax(34px, 1fr))` }}
                >
                  {days.map((day) => {
                    const cell = cells.get(`${member.id}:${day}`);
                    if (!cell)
                      return (
                        <span
                          key={day}
                          className="heatmap-cell is-empty"
                          role="img"
                          aria-label={`${member.name} ${day} 无到期任务`}
                        />
                      );
                    return (
                      <button
                        type="button"
                        key={day}
                        className={`heatmap-cell level-${Math.min(4, Math.ceil(cell.due_count / 2))} ${cell.late_count ? "has-late" : ""}`}
                        onClick={() =>
                          onEvidence({
                            memberId: member.id,
                            metric: "efficiency",
                            from: day,
                            to: day,
                            projectId: undefined,
                            title: `${member.name} ${day} 到期任务`,
                            allowCase: false,
                          })
                        }
                        aria-label={`${member.name} ${day} 到期 ${cell.due_count} 项，按时 ${cell.on_time_count} 项`}
                      >
                        <span>{cell.due_count}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
            ))}
          </div>
        </section>
      ) : (
        <div className="portrait-empty compact">没有符合当前条件的成员，可清除搜索或关闭任务筛选。</div>
      )}
      <p className="heatmap-scroll-note">上下滚动查看成员，左右滚动查看日期；与上方成员筛选和分页联动。</p>
    </div>
  );
}

type FocusKind = "strengths" | "support" | "data_attention";
type MemberView = "all" | FocusKind;

function ManagementInsightItem({
  item,
  kind,
  params,
  period,
  projectId,
  onEvidence,
}: {
  item: ManagementInsight;
  kind: FocusKind;
  params: URLSearchParams;
  period: Models["Period"];
  projectId?: string;
  onEvidence: (selection: EvidenceSelection) => void;
}) {
  const personalUrl = `/portraits/members/${item.id}?${params.toString()}`;
  return (
    <article className={`portrait-insight ${kind}`}>
      <div className="portrait-insight-member">
        <Link to={personalUrl}>
          {item.name}
          <ArrowUpRight size={13} />
        </Link>
        <small>
          {item.department || "未设部门"} · {item.job_title || "未设岗位"}
        </small>
      </div>
      <div className="portrait-insight-measure">
        <span>{item.metric_label}</span>
        <strong>{insightValue(item)}</strong>
      </div>
      <p>{item.detail}</p>
      <footer>
        <small>{insightSample(item)}</small>
        {item.metric_key === "records" ? (
          <Link to={personalUrl}>
            打开个人画像
            <ChevronRight size={13} />
          </Link>
        ) : (
          <button
            type="button"
            onClick={() =>
              onEvidence({
                memberId: item.id,
                metric: item.metric_key,
                from: period.from,
                to: period.to,
                projectId,
                title: `${item.name} · ${item.metric_label}`,
                allowCase: false,
              })
            }
          >
            查看证据
            <ChevronRight size={13} />
          </button>
        )}
      </footer>
    </article>
  );
}

function ManagementInsightList({
  items,
  kind,
  empty,
  params,
  period,
  projectId,
  onEvidence,
}: {
  items: ManagementInsight[];
  kind: FocusKind;
  empty: string;
  params: URLSearchParams;
  period: Models["Period"];
  projectId?: string;
  onEvidence: (selection: EvidenceSelection) => void;
}) {
  if (!items.length) return <div className="portrait-focus-empty">{empty}</div>;
  const renderItem = (item: ManagementInsight, index: number) => (
    <ManagementInsightItem
      key={`${item.id}-${item.metric_key}-${item.metric_label}-${index}`}
      item={item}
      kind={kind}
      params={params}
      period={period}
      projectId={projectId}
      onEvidence={onEvidence}
    />
  );
  return (
    <div className="portrait-insight-list">
      {items.slice(0, 4).map(renderItem)}
      {items.length > 4 && (
        <details className="portrait-insight-more">
          <summary>
            展开其余 {items.length - 4} 条<ChevronDown size={14} />
          </summary>
          <div>{items.slice(4).map(renderItem)}</div>
        </details>
      )}
    </div>
  );
}

function ManagementFocusPanel({
  focus,
  total,
  minSamples,
  hasJobTargets,
  params,
  period,
  projectId,
  onEvidence,
}: {
  focus: ManagementFocus;
  total: number;
  minSamples: number;
  hasJobTargets: boolean;
  params: URLSearchParams;
  period: Models["Period"];
  projectId?: string;
  onEvidence: (selection: EvidenceSelection) => void;
}) {
  const shared = { params, period, projectId, onEvidence };
  const memberCount = (items: ManagementInsight[]) => new Set(items.map((item) => item.id)).size;
  return (
    <section className="portrait-focus" aria-labelledby="portrait-focus-title">
      <header className="portrait-focus-head">
        <div>
          <h2 id="portrait-focus-title">本期管理重点</h2>
          <p>覆盖当前筛选下全部 {total} 名成员，不受成员分页影响。先看具体维度，再打开证据判断背景。</p>
        </div>
        <span>
          <ShieldCheck size={15} />
          规则提示，不是综合绩效结论
        </span>
      </header>
      <div className="portrait-focus-grid">
        <section className="portrait-focus-column strengths" aria-label="表现突出">
          <header>
            <div>
              <BadgeCheck size={18} />
              <h3>表现突出</h3>
            </div>
            <span>
              {memberCount(focus.strengths)} 人 · {focus.strengths.length} 项
            </span>
          </header>
          <ManagementInsightList
            items={focus.strengths}
            kind="strengths"
            empty="当前没有触发突出规则的维度；未触发不等于表现不佳。"
            {...shared}
          />
        </section>
        <section className="portrait-focus-column support" aria-label="需要支持">
          <header>
            <div>
              <CircleAlert size={18} />
              <h3>需要支持</h3>
            </div>
            <span>
              {memberCount(focus.support)} 人 · {focus.support.length} 项
            </span>
          </header>
          <ManagementInsightList
            items={focus.support}
            kind="support"
            empty="当前没有触发待支持规则的维度，可继续结合交付背景观察。"
            {...shared}
          />
        </section>
      </div>
      <section className="portrait-focus-data" aria-label="数据与样本提醒">
        <header>
          <div>
            <ShieldCheck size={17} />
            <h3>数据与样本提醒</h3>
            <span>{focus.data_attention.length} 项</span>
          </div>
          <small>这些事项单独处理，不归入“需要支持”</small>
        </header>
        <ManagementInsightList
          items={focus.data_attention}
          kind="data_attention"
          empty="当前没有数据缺口、核实中或样本不足提醒。"
          {...shared}
        />
      </section>
      <details className="portrait-focus-rules">
        <summary>
          查看判断规则与使用边界
          <ChevronDown size={14} />
        </summary>
        <div>
          <p>
            <strong>样本前提</strong>质量判断至少需要 {minSamples}{" "}
            个有效样本；核实中、数据缺口、样本不足只进入提醒，不作表现结论。
          </p>
          <p>
            <strong>突出</strong>按时完成率或一次通过率 ≥90%；同类任务指标较前期提升至少 5
            个百分点时，提示成长。
          </p>
          <p>
            <strong>需要支持</strong>按时完成率 &lt;70%，或一次通过率 &lt;75%；同类任务指标下降至少 5
            个百分点时，提示复核。
          </p>
          <p>
            <strong>目标与归因</strong>
            {hasJobTargets
              ? "当前已按岗位筛选，产出与协作同时对照公开岗位目标。"
              : "按岗位筛选后，才会判断产出与协作是否达到公开目标。"}{" "}
            外部等待不自动归为个人责任；不生成综合评分或总排名。
          </p>
        </div>
      </details>
    </section>
  );
}

function TeamPortraitPage({ me }: Props) {
  const [params, setParams] = useSearchParams();
  const query = useQuery({
    queryKey: ["portrait-overview", params.toString()],
    queryFn: async () =>
      (await api.GET("/api/v1/portraits/overview", { params: { query: queryValues(params) } })).data,
  });
  const [evidence, setEvidence] = useState<EvidenceSelection | null>(null);
  const [memberSearch, setMemberSearch] = useState("");
  const [onlyWithData, setOnlyWithData] = useState(false);
  const [memberView, setMemberView] = useState<MemberView>("all");
  const [sortBy, setSortBy] = useState("default");
  const data = query.data;
  const memberParam = params.get("member_id") ?? "";
  const signalsByMember = useMemo(() => {
    const result = new Map<string, Record<FocusKind, ManagementInsight[]>>();
    if (!data) return result;
    for (const kind of ["strengths", "support", "data_attention"] as const) {
      for (const item of data.management[kind]) {
        const signals = result.get(item.id) ?? { strengths: [], support: [], data_attention: [] };
        signals[kind].push(item);
        result.set(item.id, signals);
      }
    }
    return result;
  }, [data]);
  const visibleMembers = useMemo(() => {
    const keyword = memberSearch.trim().toLocaleLowerCase("zh-CN");
    const result = (data?.members ?? []).filter((member) => {
      if (memberParam && member.id !== memberParam) return false;
      if (onlyWithData && !member.has_data) return false;
      if (memberView !== "all" && !signalsByMember.get(member.id)?.[memberView].length) return false;
      return (
        !keyword ||
        `${member.name} ${member.department ?? ""} ${member.job_title ?? ""}`
          .toLocaleLowerCase("zh-CN")
          .includes(keyword)
      );
    });
    if (sortBy === "delivery") result.sort((a, b) => b.delivery - a.delivery);
    if (sortBy === "on_time") result.sort((a, b) => (b.on_time_rate ?? -1) - (a.on_time_rate ?? -1));
    if (sortBy === "quality")
      result.sort((a, b) => (b.first_pass_rate ?? -1) - (a.first_pass_rate ?? -1));
    return result;
  }, [data?.members, memberParam, memberSearch, memberView, onlyWithData, signalsByMember, sortBy]);
  const viewCounts = (["strengths", "support", "data_attention"] as const).reduce<
    Record<FocusKind, number>
  >(
    (counts, kind) => {
      counts[kind] = (data?.members ?? []).filter(
        (member) => signalsByMember.get(member.id)?.[kind].length,
      ).length;
      return counts;
    },
    { strengths: 0, support: 0, data_attention: 0 },
  );
  function memberBadges(memberId: string) {
    const signals = signalsByMember.get(memberId);
    if (!signals) return null;
    const badges = [
      ...signals.support
        .slice(0, 1)
        .map((item) => ({ item, kind: "support" as const, suffix: "待支持" })),
      ...signals.strengths
        .slice(0, 1)
        .map((item) => ({ item, kind: "strengths" as const, suffix: "突出" })),
      ...signals.data_attention
        .slice(0, 1)
        .map((item) => ({ item, kind: "data_attention" as const, suffix: "待补齐" })),
    ].slice(0, 2);
    return (
      <div className="portrait-member-signals">
        {badges.map(({ item, kind, suffix }) => (
          <span key={`${kind}-${item.metric_key}`} className={kind}>
            {shortMetricLabels[item.metric_key] ?? item.metric_label}
            {suffix}
          </span>
        ))}
      </div>
    );
  }
  return (
    <div className="portrait-page portrait-team-page">
      <PageHeading>
        <Button asChild variant="outline">
          <Link to={`/portraits/me?${params.toString()}`}>
            <UserRound size={16} />
            我的画像
          </Link>
        </Button>
        {me.permissions.includes("portraits.admin") && (
          <Button asChild variant="outline">
            <Link to="/portraits/settings">
              <Settings2 size={16} />
              画像设置
            </Link>
          </Button>
        )}
      </PageHeading>
      <PeriodFilters
        params={params}
        onChange={setParams}
        projects={data?.projects}
        departments={data?.departments}
        jobTitles={data?.job_titles}
        includeInactive
      />
      {data && (
        <DataMeta
          period={data.period}
          cutoff={data.data_cutoff}
          error={data.sync_error}
          limited={data.limited}
        />
      )}
      <Feedback error={query.error} loading={query.isPending} />
      {data && (
        <>
          <section className="portrait-summary-grid" aria-label="团队画像汇总">
            {[
              {
                key: "members",
                label: "成员总数",
                value: number(data.metrics.member_count),
                note: `${data.metrics.data_member_count} 人有工作记录`,
                icon: UsersRound,
              },
              {
                key: "active",
                label: "有数据人数",
                value: number(data.metrics.data_member_count),
                note: `覆盖率 ${data.metrics.member_count ? number((data.metrics.data_member_count / data.metrics.member_count) * 100, "%") : "—"}`,
                icon: UserCheck,
              },
              {
                key: "delivery",
                label: "有效交付量",
                value: number(data.metrics.delivery, " 项"),
                note: data.metrics.unassigned_delivery
                  ? `${data.metrics.unassigned_delivery} 项待确认归属`
                  : "全部成果已确认归属",
                icon: BadgeCheck,
              },
              {
                key: "efficiency",
                label: "按时完成率",
                value: number(data.metrics.on_time_rate, "%"),
                note: `${number(data.metrics.on_time_numerator)} / ${number(data.metrics.on_time_denominator)} 项按时完成`,
                icon: CalendarClock,
                rate: data.metrics.on_time_rate,
              },
              {
                key: "quality",
                label: "一次通过率",
                value: number(data.metrics.first_pass_rate, "%"),
                note: `${number(data.metrics.first_pass_numerator)} / ${number(data.metrics.first_pass_denominator)} 项首次通过`,
                icon: ClipboardCheck,
                rate: data.metrics.first_pass_rate,
              },
            ].map((item) => (
              <article key={item.key} data-summary={item.key}>
                <div className="portrait-summary-label">
                  <span>{item.label}</span>
                  <item.icon size={17} />
                </div>
                <strong>{item.value}</strong>
                <small>{item.note}</small>
                {item.rate !== undefined && (
                  <div className="portrait-summary-meter" aria-hidden="true">
                    <i style={{ width: `${Math.max(0, Math.min(100, item.rate ?? 0))}%` }} />
                  </div>
                )}
              </article>
            ))}
          </section>
          <div className="portrait-visual-grid">
            <Panel
              title="团队数据覆盖"
              description="先确认画像覆盖了多少真实工作，再解读表现；未归属成果单独披露。"
              className="portrait-visual-panel coverage-panel"
            >
              <TeamCoverageVisual
                members={data.metrics.member_count}
                covered={data.metrics.data_member_count}
                deliveries={data.metrics.delivery}
                unassigned={data.metrics.unassigned_delivery}
              />
            </Panel>
            <Panel
              title="六维表现，一期看清"
              description="条形表示本期实际值，刻度标记上期位置；不同单位分别比较，不合成总分。"
              className="portrait-visual-panel dimension-panel"
            >
              <DimensionCompareChart
                dimensions={data.dimensions.map((metric) => ({
                  key: metric.key,
                  label: metric.label,
                  value: metric.value ?? null,
                  previousValue: metric.previous_value ?? null,
                  unit: metric.unit,
                  target: typeof objectValue(data.job_targets)[metric.key] === "number" ? Number(objectValue(data.job_targets)[metric.key]) : undefined,
                }))}
              />
            </Panel>
          </div>
          <ManagementFocusPanel
            focus={data.management}
            total={data.total}
            minSamples={data.min_samples}
            hasJobTargets={Object.keys(objectValue(data.job_targets)).length > 0}
            params={params}
            period={data.period}
            projectId={params.get("project_id") || undefined}
            onEvidence={setEvidence}
          />
          <Panel
            title="成员画像"
            description={`共 ${data.total} 名成员，当前页显示 ${visibleMembers.length} 名；选择姓名进入个人页，返回保留筛选。`}
            className="portrait-members-panel"
          >
            <fieldset className="portrait-member-view-filter">
              <legend>当前页管理筛选</legend>
              {(
                [
                  ["all", "全部", data.members.length],
                  ["strengths", "有突出表现", viewCounts.strengths],
                  ["support", "需要支持", viewCounts.support],
                  ["data_attention", "数据待补齐", viewCounts.data_attention],
                ] as const
              ).map(([key, label, count]) => (
                <button
                  type="button"
                  key={key}
                  aria-pressed={memberView === key}
                  onClick={() => setMemberView(key)}
                >
                  {label}
                  <span>{count}</span>
                </button>
              ))}
            </fieldset>
            <div className="portrait-member-filter">
              <label className="portrait-member-search">
                <span>查找成员</span>
                <div>
                  <Search size={16} />
                  <input
                    type="search"
                    aria-label="搜索画像成员"
                    placeholder="搜索姓名、部门或岗位"
                    value={memberSearch}
                    onChange={(event) => setMemberSearch(event.target.value)}
                  />
                </div>
              </label>
              <label>
                <span>指定成员</span>
                <select
                  aria-label="筛选画像成员"
                  value={memberParam}
                  onChange={(event) =>
                    setParams(
                      setFilters(params, (next) => {
                        if (event.target.value) next.set("member_id", event.target.value);
                        else next.delete("member_id");
                        next.delete("page");
                      }),
                    )
                  }
                >
                  <option value="">全部成员</option>
                  {data.members.map((member) => (
                    <option key={member.id} value={member.id}>
                      {member.name}
                    </option>
                  ))}
                </select>
              </label>
              <label>
                <span>列表排序</span>
                <select
                  aria-label="成员画像排序"
                  value={sortBy}
                  onChange={(event) => setSortBy(event.target.value)}
                >
                  <option value="default">默认排序</option>
                  <option value="delivery">有效交付优先</option>
                  <option value="on_time">按时完成率优先</option>
                  <option value="quality">一次通过率优先</option>
                </select>
              </label>
              <label className="portrait-check portrait-data-check">
                <input
                  type="checkbox"
                  checked={onlyWithData}
                  onChange={(event) => setOnlyWithData(event.target.checked)}
                />
                仅看有数据成员
              </label>
            </div>
            <div className="portrait-table-wrap portrait-members-table">
              <table>
                <thead>
                  <tr>
                    <th>成员</th>
                    <th>部门 / 岗位</th>
                    <th>有效交付</th>
                    <th>按时完成率</th>
                    <th>一次通过率</th>
                    <th>数据完整性</th>
                  </tr>
                </thead>
                <tbody>
                  {visibleMembers.map((member) => (
                    <tr key={member.id}>
                      <td data-label="成员">
                        <div className="portrait-member-identity">
                          <span className="portrait-member-avatar" aria-hidden="true">
                            {member.name.slice(0, 1)}
                          </span>
                          <div>
                            <Link
                              className="portrait-member-link"
                              to={`/portraits/members/${member.id}?${params.toString()}`}
                            >
                              {member.name}
                              <ArrowUpRight size={14} />
                            </Link>
                            <small>
                              {!member.active ? "已停用" : member.has_data ? "查看个人画像" : "暂无数据"}
                            </small>
                            {memberBadges(member.id)}
                          </div>
                        </div>
                      </td>
                      <td data-label="部门 / 岗位">
                        <span>{member.department || "未设置部门"}</span>
                        <small>{member.job_title || "未设置岗位"}</small>
                      </td>
                      <td data-label="有效交付">
                        <strong className="portrait-delivery-value">
                          {member.has_data ? number(member.delivery) : "—"}
                        </strong>
                        <small>{member.has_data ? "项有效交付" : "等待记录"}</small>
                      </td>
                      <td data-label="按时完成率">
                        <div className="portrait-rate-cell">
                          <strong>{number(member.on_time_rate, "%")}</strong>
                          <small>
                            {number(member.on_time_numerator)} / {number(member.on_time_denominator)}
                          </small>
                          {member.on_time_rate !== null && member.on_time_rate !== undefined && (
                            <span aria-hidden="true">
                              <i
                                style={{ width: `${Math.max(0, Math.min(100, member.on_time_rate))}%` }}
                              />
                            </span>
                          )}
                        </div>
                      </td>
                      <td data-label="一次通过率">
                        <div className="portrait-rate-cell quality">
                          <strong>{number(member.first_pass_rate, "%")}</strong>
                          <small>
                            {number(member.first_pass_numerator)} /{" "}
                            {number(member.first_pass_denominator)}
                          </small>
                          {member.first_pass_rate !== null && member.first_pass_rate !== undefined && (
                            <span aria-hidden="true">
                              <i
                                style={{
                                  width: `${Math.max(0, Math.min(100, member.first_pass_rate))}%`,
                                }}
                              />
                            </span>
                          )}
                        </div>
                      </td>
                      <td data-label="数据完整性">
                        {member.gap_count ? (
                          <span className="portrait-gap-count">
                            <CircleAlert size={14} />
                            {member.gap_count} 类缺口
                          </span>
                        ) : (
                          <span className="portrait-complete">
                            <Check size={14} />
                            已披露
                          </span>
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {!visibleMembers.length && (
                <div className="portrait-empty compact">
                  没有符合当前条件的成员，可清除搜索或调整筛选。
                </div>
              )}
            </div>
            {!memberParam && data.total_pages > 1 && (
              <Pagination
                page={data.page}
                totalPages={data.total_pages}
                onChange={(page) =>
                  setParams(setFilters(params, (next) => next.set("page", String(page))))
                }
                label="成员画像分页"
              />
            )}
          </Panel>
          <Panel
            title="每日到期任务热力图"
            description="颜色表示任务集中程度，红点表示含逾期；点击数字查看当天证据。"
          >
            <Heatmap data={{ ...data, members: visibleMembers }} onEvidence={setEvidence} />
            <div className="heatmap-legend">
              <span>少</span>
              {[1, 2, 3, 4].map((level) => (
                <i key={level} className={`level-${level}`} />
              ))}
              <span>多</span>
              <span className="heatmap-late-key">
                <i />
                含逾期
              </span>
              <span className="heatmap-note">任务集中不代表空闲或超负荷</span>
            </div>
          </Panel>
          <div className="portrait-two-column">
            <Panel
              title="效率、质量与交付散点"
              description="横轴为按时率，纵轴为一次通过率，圆点大小为交付量。"
            >
              <ScatterChart members={visibleMembers} />
            </Panel>
            <Panel
              title="团队岗位目标雷达"
              description={
                params.get("job_title")
                  ? `当前岗位：${params.get("job_title")}；各轴不合成总分。`
                  : "先按岗位筛选，再对照该岗位的公开目标。"
              }
            >
              <RadarChart metrics={data.dimensions} targets={data.job_targets} title="团队" />
            </Panel>
          </div>
        </>
      )}
      {evidence && <EvidenceDialog selection={evidence} close={() => setEvidence(null)} />}
    </div>
  );
}

function RulesSettings({ canEdit }: { canEdit: boolean }) {
  const client = useQueryClient();
  const rules = useQuery({
    queryKey: ["portrait-rules"],
    queryFn: async () => (await api.GET("/api/v1/portraits/rules")).data,
  });
  const [enabled, setEnabled] = useState(true);
  const [aiEnabled, setAiEnabled] = useState(false);
  const [minSamples, setMinSamples] = useState(5);
  const [definition, setDefinition] = useState('{"node_mappings":{},"job_targets":{}}');
  const [parseError, setParseError] = useState("");
  useEffect(() => {
    if (!rules.data) return;
    setEnabled(rules.data.enabled);
    setAiEnabled(rules.data.ai_enabled);
    setMinSamples(rules.data.min_samples);
    const active = rules.data.versions.find((version) => version.active) ?? rules.data.versions[0];
    if (active) setDefinition(JSON.stringify(active.definition, null, 2));
  }, [rules.data]);
  const save = useMutation({
    mutationFn: async (event: FormEvent) => {
      event.preventDefault();
      let parsed: unknown;
      try {
        parsed = JSON.parse(definition);
      } catch {
        setParseError("规则定义不是有效 JSON");
        return;
      }
      setParseError("");
      await api.PUT("/api/v1/portraits/rules", {
        body: { enabled, ai_enabled: aiEnabled, min_samples: minSamples, definition: parsed },
      });
    },
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["portrait-rules"] });
      await client.invalidateQueries({ queryKey: ["portrait-overview"] });
      await client.invalidateQueries({ queryKey: ["portrait-personal"] });
    },
  });
  return (
    <Panel
      title="规则与功能开关"
      description="每次保存生成新的规则版本；关闭功能会停止查询、同步和提醒，原业务记录保持不变。"
    >
      <Feedback error={rules.error} loading={rules.isPending} />
      {rules.data && (
        <form className="portrait-settings-form" onSubmit={save.mutate}>
          <div className="portrait-setting-switches">
            <label className="portrait-switch-card">
              <input
                type="checkbox"
                checked={enabled}
                disabled={!canEdit}
                onChange={(e) => {
                  setEnabled(e.target.checked);
                  save.reset();
                }}
              />
              <span>
                <strong>启用用户画像</strong>
                <small>开启查询、数据同步与复盘提醒</small>
              </span>
            </label>
            <label className="portrait-switch-card">
              <input
                type="checkbox"
                checked={aiEnabled}
                disabled={!canEdit}
                onChange={(e) => {
                  setAiEnabled(e.target.checked);
                  save.reset();
                }}
              />
              <span>
                <strong>启用 AI 辅助诊断</strong>
                <small>只传入脱敏指标和证据编号</small>
              </span>
            </label>
            <label className="portrait-sample-setting">
              <span>最小同类样本量</span>
              <input
                aria-label="最小同类样本量"
                type="number"
                min={1}
                max={100}
                value={minSamples}
                disabled={!canEdit}
                onChange={(e) => {
                  setMinSamples(Number(e.target.value));
                  save.reset();
                }}
              />
              <small>样本不足时暂停趋势判断和自动建议</small>
            </label>
          </div>
          <label>
            <span>版本化规则定义（JSON）</span>
            <textarea
              aria-label="版本化规则定义"
              className="portrait-rule-editor"
              rows={14}
              value={definition}
              disabled={!canEdit}
              onChange={(e) => {
                setDefinition(e.target.value);
                save.reset();
                setParseError("");
              }}
              spellCheck={false}
            />
          </label>
          <p className="muted text-sm">
            支持 <code>node_mappings</code> 节点映射与 <code>job_targets</code> 岗位目标。岗位目标示例：
            {`{"job_targets":{"后端工程师":{"delivery":10,"efficiency":90,"quality":95,"collaboration":4}}}`}
            。AI 失败时回退规则结果。
          </p>
          {parseError && (
            <p role="alert" className="negative">
              {parseError}
            </p>
          )}
          <Feedback error={save.error} />
          {canEdit && (
            <div className="portrait-form-actions">
              <Button type="submit" disabled={save.isPending}>
                {save.isPending ? (
                  "保存中…"
                ) : save.isSuccess ? (
                  <>
                    <Check size={16} />
                    已保存新版本
                  </>
                ) : (
                  "保存为新规则版本"
                )}
              </Button>
            </div>
          )}
        </form>
      )}
      {rules.data && (
        <details className="portrait-versions">
          <summary>历史规则版本（{rules.data.versions.length}）</summary>
          <div className="portrait-table-wrap">
            <table>
              <thead>
                <tr>
                  <th>版本</th>
                  <th>状态</th>
                  <th>创建时间</th>
                  <th>定义</th>
                </tr>
              </thead>
              <tbody>
                {rules.data.versions.map((version) => (
                  <tr key={version.version}>
                    <td>v{version.version}</td>
                    <td>{version.active ? "当前生效" : "历史版本"}</td>
                    <td>{timeText(version.created_at)}</td>
                    <td>
                      <pre>{JSON.stringify(version.definition)}</pre>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </details>
      )}
    </Panel>
  );
}

function ScopeSettings() {
  const client = useQueryClient();
  const scopes = useQuery({
    queryKey: ["portrait-scopes"],
    queryFn: async () => (await api.GET("/api/v1/portraits/scopes")).data,
  });
  const members = useQuery({
    queryKey: ["member-options"],
    queryFn: async () => (await api.GET("/api/v1/member-options")).data,
  });
  const projects = useQuery({
    queryKey: ["projects", "", "all"],
    queryFn: async () => (await api.GET("/api/v1/projects")).data,
  });
  const [viewer, setViewer] = useState("");
  const [kind, setKind] = useState("member");
  const [target, setTarget] = useState("");
  const save = useMutation({
    mutationFn: (
      items: {
        viewer_membership_id: string;
        subject_membership_id?: string | null;
        project_id?: string | null;
      }[],
    ) => api.PUT("/api/v1/portraits/scopes", { body: { scopes: items } }),
    onSuccess: async () => {
      setTarget("");
      await client.invalidateQueries({ queryKey: ["portrait-scopes"] });
    },
  });
  const current = (scopes.data ?? []).map((item) => ({
    viewer_membership_id: item.viewer_membership_id,
    subject_membership_id: item.subject_membership_id,
    project_id: item.project_id,
  }));
  function add() {
    if (!viewer || !target) return;
    save.mutate([
      ...current,
      {
        viewer_membership_id: viewer,
        subject_membership_id: kind === "member" ? target : null,
        project_id: kind === "project" ? target : null,
      },
    ]);
  }
  return (
    <Panel
      title="团队查看授权"
      description="管理员可查看租户范围；其他管理者只能查看明确授权的成员或项目，撤权后旧链接立即失效。"
    >
      <Feedback error={scopes.error ?? members.error ?? projects.error} loading={scopes.isPending} />
      <div className="portrait-scope-add">
        <label>
          查看人
          <select value={viewer} onChange={(e) => setViewer(e.target.value)}>
            <option value="">选择成员</option>
            {members.data?.map((member) => (
              <option key={member.id} value={member.id}>
                {member.name} · {member.username}
              </option>
            ))}
          </select>
        </label>
        <label>
          范围类型
          <select
            value={kind}
            onChange={(e) => {
              setKind(e.target.value);
              setTarget("");
            }}
          >
            <option value="member">指定成员</option>
            <option value="project">指定项目</option>
          </select>
        </label>
        <label>
          授权对象
          <select value={target} onChange={(e) => setTarget(e.target.value)}>
            <option value="">选择{kind === "member" ? "成员" : "项目"}</option>
            {kind === "member"
              ? members.data
                  ?.filter((member) => member.id !== viewer)
                  .map((member) => (
                    <option key={member.id} value={member.id}>
                      {member.name}
                    </option>
                  ))
              : projects.data?.map((project) => (
                  <option key={project.id} value={project.id}>
                    {project.name}
                  </option>
                ))}
          </select>
        </label>
        <Button disabled={!viewer || !target || save.isPending} onClick={add}>
          <Plus size={16} />
          添加授权
        </Button>
      </div>
      <Feedback error={save.error} />
      <div className="portrait-scope-list">
        {scopes.data?.map((item) => (
          <article key={item.id}>
            <div>
              <strong>{item.viewer_name}</strong>
              <span>
                可查看 {item.subject_name ?? item.project_name}
                {item.project_id ? "（项目范围）" : "（成员范围）"}
              </span>
            </div>
            <Button
              variant="outline"
              disabled={save.isPending}
              onClick={() =>
                save.mutate(
                  current.filter(
                    (scope) =>
                      !(
                        scope.viewer_membership_id === item.viewer_membership_id &&
                        scope.subject_membership_id === item.subject_membership_id &&
                        scope.project_id === item.project_id
                      ),
                  ),
                )
              }
            >
              撤销
            </Button>
          </article>
        ))}
        {scopes.data?.length === 0 && (
          <div className="portrait-empty compact">暂无额外授权，普通成员仍始终可以查看本人画像。</div>
        )}
      </div>
    </Panel>
  );
}

function AttributeSettings() {
  const client = useQueryClient();
  const members = useQuery({
    queryKey: ["member-options"],
    queryFn: async () => (await api.GET("/api/v1/member-options")).data,
  });
  const [member, setMember] = useState("");
  const save = useMutation({
    mutationFn: (data: FormData) =>
      api.PUT("/api/v1/portraits/members/{id}/attributes", {
        params: { path: { id: member } },
        body: {
          department: field(data, "department"),
          job_title: field(data, "job_title"),
          manager_membership_id: field(data, "manager") || null,
          effective_from: field(data, "effective_from"),
          effective_to: field(data, "effective_to") || null,
        },
      }),
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["portrait-overview"] });
      await client.invalidateQueries({ queryKey: ["portrait-personal"] });
    },
  });
  return (
    <Panel
      title="部门、岗位与汇报关系"
      description="组织属性按生效日期保存，不从系统角色猜测岗位。同一成员的生效区间不能重叠。"
    >
      <form
        className="portrait-settings-form"
        onSubmit={(event) => {
          event.preventDefault();
          if (member) save.mutate(new FormData(event.currentTarget));
        }}
      >
        <div className="portrait-form-grid three">
          <label>
            成员
            <select required value={member} onChange={(e) => setMember(e.target.value)}>
              <option value="">选择成员</option>
              {members.data?.map((item) => (
                <option key={item.id} value={item.id}>
                  {item.name}
                </option>
              ))}
            </select>
          </label>
          <label>
            部门
            <input name="department" maxLength={100} placeholder="如：研发部" />
          </label>
          <label>
            岗位
            <input name="job_title" maxLength={100} placeholder="如：后端工程师" />
          </label>
          <label>
            汇报对象
            <select name="manager">
              <option value="">未设置</option>
              {members.data
                ?.filter((item) => item.id !== member)
                .map((item) => (
                  <option key={item.id} value={item.id}>
                    {item.name}
                  </option>
                ))}
            </select>
          </label>
          <label>
            生效日期
            <input name="effective_from" type="date" required />
          </label>
          <label>
            失效日期（可选）
            <input name="effective_to" type="date" />
          </label>
        </div>
        <Feedback error={save.error} />
        <div className="portrait-form-actions">
          <Button type="submit" disabled={!member || save.isPending}>
            {save.isPending ? (
              "保存中…"
            ) : save.isSuccess ? (
              <>
                <Check size={16} />
                已保存组织属性
              </>
            ) : (
              "保存组织属性"
            )}
          </Button>
        </div>
      </form>
    </Panel>
  );
}

export function PortraitSettingsPage({ me }: Props) {
  const canEdit =
    me.permissions.includes("portraits.rules") || me.permissions.includes("portraits.admin");
  const [section, setSection] = useState<"rules" | "scopes" | "attributes">("rules");
  const sections = [
    {
      key: "rules" as const,
      label: "指标与规则",
      description: "功能开关、样本量和版本化定义",
      icon: Settings2,
    },
    {
      key: "scopes" as const,
      label: "查看授权",
      description: "控制管理者可见的成员与项目",
      icon: ShieldCheck,
    },
    {
      key: "attributes" as const,
      label: "组织属性",
      description: "维护部门、岗位和汇报关系",
      icon: BriefcaseBusiness,
    },
  ];
  return (
    <div className="portrait-page portrait-settings-page">
      <PageHeading>
        <Button asChild variant="outline">
          <Link to="/portraits">
            <ArrowLeft size={16} />
            返回团队全景
          </Link>
        </Button>
      </PageHeading>
      <nav className="portrait-settings-tabs" aria-label="画像设置分类">
        {sections.map((item) => (
          <button
            type="button"
            key={item.key}
            aria-pressed={section === item.key}
            onClick={() => setSection(item.key)}
          >
            <item.icon size={19} />
            <span>
              <strong>{item.label}</strong>
              <small>{item.description}</small>
            </span>
            <ChevronRight size={16} />
          </button>
        ))}
      </nav>
      <div className="portrait-settings-layout">
        {section === "rules" && <RulesSettings canEdit={canEdit} />}
        {section === "scopes" && <ScopeSettings />}
        {section === "attributes" && <AttributeSettings />}
      </div>
    </div>
  );
}

export function PortraitsEntry({ me }: Props) {
  const path = useLocation().pathname;
  const match = path.match(/^\/portraits\/members\/([^/]+)\/?$/);
  if (match) return <PersonalPortraitPage me={me} memberId={decodeURIComponent(match[1])} />;
  if (path === "/portraits/me") return <PersonalPortraitPage me={me} />;
  if (path === "/portraits" || path === "/portraits/") {
    return me.permissions.includes("portraits.team") || me.permissions.includes("portraits.admin") ? (
      <TeamPortraitPage me={me} />
    ) : (
      <Navigate to="/portraits/me" replace />
    );
  }
  return (
    <div className="empty">
      <h2>页面不存在</h2>
      <Link to="/portraits">返回用户画像</Link>
    </div>
  );
}
