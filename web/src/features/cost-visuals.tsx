import { Link } from "react-router-dom";
import { ArrowDownRight, ArrowUpRight, BadgeCheck, CircleDollarSign, TimerReset } from "lucide-react";

export type CostVisualDatum = {
  key: string;
  label: string;
  value: number;
  color: string;
};

export function CostDonut({
  items,
  total,
  currency,
  compact = false,
  showLegend = true,
}: {
  items: CostVisualDatum[];
  total: number;
  currency: string;
  compact?: boolean;
  showLegend?: boolean;
}) {
  const visible = items.filter((item) => item.value > 0);
  const sum = visible.reduce((result, item) => result + item.value, 0);
  const radius = 66;
  const circumference = 2 * Math.PI * radius;
  let offset = 0;
  const money = (value: number) => `${Math.abs(value) >= 100000 ? new Intl.NumberFormat("zh-CN", { notation: "compact", maximumFractionDigits: 2 }).format(value) : amountText(value)} ${currency}`;
  return (
    <div className={`cost-donut-layout ${compact ? "is-compact" : ""}`}>
      <div className="cost-donut-chart">
        <svg viewBox="0 0 176 176" role="img" aria-label={`投入构成环图，已知总投入 ${money(total)}`}>
          <circle className="cost-donut-track" cx="88" cy="88" r={radius} />
          {visible.map((item) => {
            const length = sum > 0 ? (item.value / sum) * circumference : 0;
            const dashOffset = -offset;
            offset += length;
            return (
              <circle
                key={item.key}
                className="cost-donut-segment"
                cx="88"
                cy="88"
                r={radius}
                stroke={item.color}
                strokeDasharray={`${Math.max(0, length - 2)} ${circumference}`}
                strokeDashoffset={dashOffset}
              >
                <title>{item.label}：{money(item.value)}，占比 {sum > 0 ? ((item.value / sum) * 100).toFixed(1) : "0.0"}%</title>
              </circle>
            );
          })}
        </svg>
        <div>
          <span>已知投入</span>
          <strong>{money(total)}</strong>
          <small>{visible.length} 类费用</small>
        </div>
      </div>
      {showLegend && <div className="cost-donut-legend">
        {visible.slice(0, compact ? 4 : 6).map((item) => (
          <div key={item.key}>
            <i style={{ backgroundColor: item.color }} />
            <span>{item.label}</span>
            <strong>{sum > 0 ? ((item.value / sum) * 100).toFixed(1) : "0.0"}%</strong>
            {!compact && <small>{money(item.value)}</small>}
          </div>
        ))}
        {!visible.length && <p>暂无可绘制金额的投入记录。</p>}
      </div>}
    </div>
  );
}

export function amountText(value: number | null | undefined) {
  if (value == null || !Number.isFinite(value)) return "—";
  return new Intl.NumberFormat("zh-CN", {
    maximumFractionDigits: Math.abs(value) < 0.01 ? 6 : 2,
  }).format(value);
}

export function ProjectInvestmentChart({
  projects,
  projectQuery,
}: {
  projects: { id: string; name: string; total: number; previous_total: number }[];
  projectQuery: string;
}) {
  const items = projects.slice(0, 6);
  const maximum = Math.max(0, ...items.flatMap((item) => [item.total, item.previous_total]));
  const width = (value: number) => (maximum ? `${Math.max(0, (value / maximum) * 100)}%` : "0%");
  return (
    <section className="project-investment-chart" aria-label="项目本期与上期投入对比图">
      <div className="project-investment-row-head">
        <span>项目名称</span>
        <span />
        <span>
          <i />
          本期
        </span>
        <span>
          <i />
          上期
        </span>
      </div>
      {items.map((item) => (
        <Link
          className="project-investment-row"
          key={item.id}
          to={`/projects/${item.id}/costs${projectQuery}`}
        >
          <span title={item.name}>{item.name}</span>
          <div aria-hidden="true">
            <i style={{ width: width(item.total) }} />
            <i style={{ width: width(item.previous_total) }} />
          </div>
          <strong>{amountText(item.total)}</strong>
          <span>{amountText(item.previous_total)}</span>
        </Link>
      ))}
    </section>
  );
}

export function UnitCostVisual({
  current,
  previous,
  currency,
  unit,
  firstPass,
  previousFirstPass,
  cycle,
  previousCycle,
  verified,
}: {
  current: number | null;
  previous: number | null;
  currency: string;
  unit: string;
  firstPass: number | null;
  previousFirstPass: number | null;
  cycle: number | null;
  previousCycle: number | null;
  verified: number;
}) {
  const maximum = Math.max(current ?? 0, previous ?? 0, 1);
  const delta = current !== null && previous !== null && previous !== 0 ? ((current - previous) / previous) * 100 : null;
  const money = (value: number | null) => value === null ? "待核算" : `${new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 2 }).format(value)} ${currency}`;
  return (
    <div className="unit-cost-visual">
      <div className="unit-cost-heading">
        <div><span>单位交付投入 · {unit}</span><strong>{money(current)}</strong></div>
        {delta !== null && <em className={delta > 0 ? "negative" : "positive"}>{delta > 0 ? <ArrowUpRight size={14} /> : <ArrowDownRight size={14} />}{Math.abs(delta).toFixed(1)}%</em>}
      </div>
      {current === null && previous === null ? (
        <p className="pc-unit-note">批次结束且费用核对完成后，可对比本期与上期的单位投入。</p>
      ) : <div className="unit-cost-bars" role="img" aria-label={`单位交付投入对比，本期 ${money(current)}，上期 ${money(previous)}`}>
        <div><span>上期</span><div><i className="previous" style={{ width: `${previous === null ? 0 : (previous / maximum) * 100}%` }} /></div><strong>{money(previous)}</strong></div>
        <div><span>本期</span><div><i className="current" style={{ width: `${current === null ? 0 : (current / maximum) * 100}%` }} /></div><strong>{money(current)}</strong></div>
      </div>}
      <div className="unit-cost-outcomes">
        <div><BadgeCheck size={16} /><span>首次通过率</span><strong>{firstPass === null ? "—" : `${(firstPass * 100).toFixed(1)}%`}</strong><small>上期 {previousFirstPass === null ? "—" : `${(previousFirstPass * 100).toFixed(1)}%`}</small></div>
        <div><TimerReset size={16} /><span>周期中位数</span><strong>{cycle === null || previousCycle === null ? "等待对照" : cycle < previousCycle ? `缩短 ${(previousCycle - cycle).toFixed(1)} 天` : cycle > previousCycle ? `增加 ${(cycle - previousCycle).toFixed(1)} 天` : "与上期持平"}</strong><small>本期 {cycle === null ? "—" : `${cycle.toFixed(1)} 天`} · 上期 {previousCycle === null ? "—" : `${previousCycle.toFixed(1)} 天`}</small></div>
        <div><CircleDollarSign size={16} /><span>已验证收益</span><strong>{money(verified)}</strong><small>复盘确认后计入</small></div>
      </div>
    </div>
  );
}

export function OpportunityVisual({
  items,
  currency,
}: {
  items: { key: string; label: string; min: number | null; max: number | null }[];
  currency: string;
}) {
  const visible = items.filter((item) => item.max !== null || item.min !== null).slice(0, 4);
  const maximum = Math.max(1, ...visible.map((item) => item.max ?? item.min ?? 0));
  const money = (value: number) => `${new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 0, notation: Math.abs(value) >= 100000 ? "compact" : "standard" }).format(value)} ${currency}`;
  return (
    <div className="opportunity-visual" role="img" aria-label="改进建议预计优化空间区间图">
      {visible.length ? visible.map((item) => {
        const min = item.min ?? 0;
        const max = item.max ?? item.min ?? 0;
        return (
          <div className="opportunity-row" key={item.key}>
            <div><strong>{item.label}</strong><span>{money(min)}–{money(max)}</span></div>
            <div className="opportunity-track" aria-hidden="true">
              <i style={{ left: `${Math.min(96, (min / maximum) * 100)}%`, width: `${Math.min(100 - Math.min(96, (min / maximum) * 100), Math.max(3, ((max - min) / maximum) * 100))}%` }} />
              <b style={{ left: `${Math.min(98, (max / maximum) * 100)}%` }} />
            </div>
            <small>预期收益 · 需试行复盘验证</small>
          </div>
        );
      }) : <div className="opportunity-empty"><CircleDollarSign size={26} /><strong>暂无可量化的优化建议</strong><p>可在「效率与瓶颈」查看节点耗时和等待情况。</p></div>}
    </div>
  );
}
