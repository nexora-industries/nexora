import {
  BadgeCheck,
  ChevronRight,
  CircleAlert,
  ClipboardCheck,
  Clock3,
  PackageCheck,
  ShieldCheck,
  UsersRound,
} from "lucide-react";
import type { Models } from "../lib/api";
import { ReportRing, SummaryCard } from "./dashboard";

type Overview = Models["Overview"];
type Metric = Models["Metric"];
const formatter = new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 2 });
function format(value: number | undefined | null, unit = "") {
  return value == null ? "—" : formatter.format(value) + unit;
}

export function memberCount(items: Models["ManagementInsight"][]) {
  return new Set(items.map((item) => item.id)).size;
}

export function TeamSummary({ data }: { data: Overview }) {
  const { metrics, management } = data;
  return (
    <section className="report-summary portrait-summary-grid" aria-label="团队画像汇总">
      <SummaryCard
        icon={PackageCheck}
        label="有效交付"
        value={format(metrics.delivery)}
        unit="项"
        note={
          metrics.unassigned_delivery
            ? `${metrics.unassigned_delivery} 项待确认归属`
            : metrics.delivery
              ? "已全部确认归属"
              : "本期暂无有效交付"
        }
      />
      <SummaryCard
        icon={Clock3}
        label="按时完成率"
        value={format(metrics.on_time_rate)}
        unit="%"
        tone="sky"
        note={
          metrics.on_time_denominator
            ? `${format(metrics.on_time_numerator)} / ${format(metrics.on_time_denominator)} 项按时完成`
            : "暂无到期任务"
        }
      />
      <SummaryCard
        icon={ClipboardCheck}
        label="一次通过率"
        value={format(metrics.first_pass_rate)}
        unit="%"
        tone="teal"
        note={
          metrics.first_pass_denominator
            ? `${format(metrics.first_pass_numerator)} / ${format(metrics.first_pass_denominator)} 项首次通过`
            : "暂无首次评审"
        }
      />
      <SummaryCard
        icon={UsersRound}
        label="团队成员"
        value={format(metrics.member_count)}
        unit="人"
        tone="violet"
        note={
          <a href="#portrait-members">
            {metrics.data_member_count} 人有工作记录
            <ChevronRight size={13} />
          </a>
        }
      />
      <SummaryCard
        icon={CircleAlert}
        label="需要支持"
        value={format(memberCount(management.support))}
        unit="人"
        tone="amber"
        note={
          <a href="#portrait-support">
            {management.support.length} 项支持建议
            <ChevronRight size={13} />
          </a>
        }
      />
    </section>
  );
}

export function TeamCoverageVisual({ data }: { data: Overview }) {
  const { metrics, management } = data;
  const total = metrics.member_count;
  const covered = metrics.data_member_count;
  const coverage = total ? format((covered / total) * 100, "%") : "—";
  const slices = [
    { label: "有工作记录", value: covered, color: "var(--primary)" },
    { label: "暂无记录", value: total - covered, color: "light-dark(#dce3f4,#414965)" },
  ];
  return (
    <section className="report-panel portrait-coverage">
      <div className="report-panel-title">
        <h2>团队数据覆盖</h2>
        <span>{data.limited ? "仅限已授权成员" : `共 ${total} 名成员`}</span>
      </div>
      <div className="report-breakdown">
        <ReportRing
          label={
            total ? `团队数据覆盖率 ${coverage}，${covered} / ${total} 人有工作记录` : "暂无团队成员"
          }
          slices={slices}
          value={coverage}
          caption="数据覆盖率"
        />
        <div className="report-legend">
          {slices.map((slice) => (
            <div key={slice.label}>
              <i style={{ background: slice.color }} />
              {slice.label}
              <strong>{format(slice.value)} 人</strong>
            </div>
          ))}
          <div className="portrait-unassigned">
            待确认归属的交付<strong>{format(metrics.unassigned_delivery)} 项</strong>
          </div>
        </div>
      </div>
      <div className="portrait-shortcuts">
        <a href="#portrait-strengths">
          <BadgeCheck size={16} />
          表现突出<strong>{memberCount(management.strengths)} 人</strong>
          <ChevronRight size={14} />
        </a>
        <a href="#portrait-attention">
          <ShieldCheck size={16} />
          数据提醒<strong>{management.data_attention.length} 项</strong>
          <ChevronRight size={14} />
        </a>
      </div>
    </section>
  );
}

function GrowthRow({ dimensions }: { dimensions: Metric[] }) {
  const trends = dimensions.filter(
    (item) =>
      ["quality", "efficiency"].includes(item.key) &&
      item.trend_allowed &&
      !item.disputed &&
      !item.gaps.length &&
      item.change_pp != null,
  );
  return (
    <div className="dimension-growth">
      <span>个人成长</span>
      {trends.length ? (
        trends.map((item) => (
          <span key={item.key}>
            同类任务{item.key === "quality" ? "一次通过率" : "按时率"}{" "}
            {Number(item.change_pp) > 0 ? "+" : ""}
            {format(item.change_pp)} 个百分点
          </span>
        ))
      ) : (
        <span>暂无足够的同类任务样本</span>
      )}
    </div>
  );
}

export function DimensionCompareChart({
  dimensions,
  targets,
}: {
  dimensions: Metric[];
  targets: Record<string, unknown>;
}) {
  const measures = dimensions.filter((item) => item.key !== "growth");
  const rates = measures.filter((item) => item.unit === "%");
  const quantities = measures.filter((item) => item.unit !== "%");
  return (
    <section className="report-panel portrait-dimension-chart" aria-label="团队六维指标本期与上期对比">
      <div className="report-panel-title">
        <h2>六维表现</h2>
        <span>比率按百分比展示，数量各自计量</span>
      </div>
      <div className="dimension-chart-row dimension-head">
        <span>维度</span>
        <span />
        <span>本期</span>
        <span>上期</span>
      </div>
      {[...rates, ...quantities].map((item) => {
        const goal = targets[item.key];
        const target = typeof goal === "number" && goal > 0 ? goal : null;
        const scale = Math.max(
          item.unit === "%" ? 100 : 1,
          item.value ?? 0,
          item.previous_value ?? 0,
          target ?? 0,
        );
        const ratio = (value: number) => `${Math.max(0, (value / scale) * 100)}%`;
        const hasValues = item.value != null || item.previous_value != null || target !== null;
        return (
          <div
            className={`dimension-chart-row ${item.unit === "%" ? "rate" : "quantity"}`}
            key={item.key}
          >
            <span>{item.label}</span>
            {hasValues ? (
              <div className="dimension-chart-track">
                {item.value != null && (
                  <i className="dimension-current" style={{ width: ratio(item.value) }} />
                )}
                {item.previous_value != null && (
                  <i className="dimension-previous" style={{ left: ratio(item.previous_value) }} />
                )}
                {target !== null && (
                  <span
                    className="dimension-target"
                    style={{ left: ratio(target) }}
                    title={`岗位目标 ${format(target, item.unit)}`}
                  >
                    <span className="sr-only">岗位目标 {format(target, item.unit)}</span>
                  </span>
                )}
              </div>
            ) : (
              <span className="dimension-missing">暂无记录</span>
            )}
            <strong>{format(item.value, item.unit)}</strong>
            <span>{format(item.previous_value, item.unit)}</span>
          </div>
        );
      })}
      <GrowthRow dimensions={dimensions} />
      <div className="dimension-legend">
        <span>上期位置</span>
        {measures.some((item) => Number(targets[item.key]) > 0) && <span>岗位目标</span>}
        <span>— 暂无数据</span>
      </div>
    </section>
  );
}
