import { BadgeCheck, Database, UsersRound } from "lucide-react";

export type PortraitDimension = {
  key: string;
  label: string;
  value: number | null;
  previousValue: number | null;
  unit: string;
  target?: number;
};

function formatValue(value: number | null, unit: string) {
  if (value === null) return "—";
  return `${new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 1 }).format(value)}${unit === "%" ? "%" : unit ? ` ${unit}` : ""}`;
}

export function TeamCoverageVisual({
  members,
  covered,
  deliveries,
  unassigned,
}: {
  members: number;
  covered: number;
  deliveries: number;
  unassigned: number;
}) {
  const coverage = members > 0 ? Math.min(100, Math.max(0, (covered / members) * 100)) : 0;
  const radius = 62;
  const circumference = 2 * Math.PI * radius;
  return (
    <div className="portrait-coverage-visual">
      <div className="portrait-coverage-ring">
        <svg viewBox="0 0 160 160" role="img" aria-label={`团队数据覆盖率 ${coverage.toFixed(1)}%，${covered} / ${members} 人有工作记录`}>
          <circle className="coverage-track" cx="80" cy="80" r={radius} />
          <circle
            className="coverage-value"
            cx="80"
            cy="80"
            r={radius}
            strokeDasharray={`${(coverage / 100) * circumference} ${circumference}`}
          />
        </svg>
        <div>
          <strong>{coverage.toFixed(0)}<small>%</small></strong>
          <span>数据覆盖率</span>
        </div>
      </div>
      <div className="portrait-coverage-facts">
        <div>
          <UsersRound size={17} />
          <span>有工作记录</span>
          <strong>{covered}<small> / {members} 人</small></strong>
        </div>
        <div>
          <BadgeCheck size={17} />
          <span>有效交付</span>
          <strong>{deliveries}<small> 项</small></strong>
        </div>
        <div>
          <Database size={17} />
          <span>成果归属</span>
          <strong>{unassigned ? `${unassigned} 项待确认` : "已全部确认"}</strong>
        </div>
      </div>
    </div>
  );
}

export function DimensionCompareChart({ dimensions }: { dimensions: PortraitDimension[] }) {
  return (
    <div className="portrait-dimension-chart" role="img" aria-label="团队六维指标本期与上期对比条形图">
      <div className="dimension-chart-legend" aria-hidden="true">
        <span><i className="current" />本期</span>
        <span><i className="previous" />上期位置</span>
      </div>
      <div className="dimension-chart-rows">
        {dimensions.map((item) => {
          const scale = Math.max(item.target ?? 0, item.value ?? 0, item.previousValue ?? 0, 1) * 1.12;
          const current = item.value === null ? 0 : Math.max(0, Math.min(100, (item.value / scale) * 100));
          const previous = item.previousValue === null ? null : Math.max(0, Math.min(100, (item.previousValue / scale) * 100));
          const delta = item.value !== null && item.previousValue !== null ? item.value - item.previousValue : null;
          return (
            <div className="dimension-chart-row" key={item.key}>
              <div className="dimension-chart-label">
                <span>{item.label}</span>
                <strong>{formatValue(item.value, item.unit)}</strong>
              </div>
              <div className="dimension-chart-track" aria-hidden="true">
                <i className="dimension-current" style={{ width: `${current}%` }} />
                {previous !== null && <i className="dimension-previous" style={{ left: `${previous}%` }} />}
              </div>
              <small className={delta !== null && delta > 0 ? "positive" : delta !== null && delta < 0 ? "negative" : ""}>
                {delta === null ? "暂无可比数据" : `${delta > 0 ? "+" : ""}${formatValue(delta, item.unit)} 较上期`}
              </small>
            </div>
          );
        })}
      </div>
    </div>
  );
}
