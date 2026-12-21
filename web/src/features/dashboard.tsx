import { CalendarDays, ChevronDown, Clock3, type LucideIcon } from "lucide-react";
import { type ReactNode, useEffect, useRef } from "react";
import "./dashboard.css";

type Range = { from: string; to: string };

function rangeLabel(from: string, to: string) {
  const end = from.slice(0, 4) === to.slice(0, 4) ? to.slice(5) : to;
  return [from, end].map((date) => date.replaceAll("-", "/")).join(" – ");
}

export function DashboardHeading({
  title,
  period,
  updated,
  children,
  className = "",
}: {
  title: string;
  period?: (Range & { previous_from: string; previous_to: string }) | null;
  updated?: string | null;
  children: ReactNode;
  className?: string;
}) {
  const days = (from: string, to: string) => (Date.parse(to) - Date.parse(from)) / 86400000 + 1;
  const currentDays = period && days(period.from, period.to);
  const previousDays = period && days(period.previous_from, period.previous_to);
  return (
    <div className={`report-heading ${className}`}>
      <h1>{title}</h1>
      <div className="report-actions">{children}</div>
      {period && (
        <div className="report-dates">
          <span>
            <CalendarDays size={14} />
            {rangeLabel(period.from, period.to)}
          </span>
          <span>对比 {rangeLabel(period.previous_from, period.previous_to)}</span>
          {currentDays !== previousDays && (
            <span className="report-duration">
              本期 {currentDays} 天，对照期 {previousDays} 天
            </span>
          )}
          {updated && (
            <span>
              <Clock3 size={13} />
              更新于 {updated}
            </span>
          )}
        </div>
      )}
    </div>
  );
}

function monthRange(value: string) {
  const [year, month] = value.split("-").map(Number);
  const last = new Date(Date.UTC(year, month, 0)).getUTCDate();
  return { from: `${value}-01`, to: `${value}-${String(last).padStart(2, "0")}` };
}

// Both endpoints default to the 28 complete calendar days before today in Shanghai.
function periods() {
  const parts = new Intl.DateTimeFormat("en", {
    timeZone: "Asia/Shanghai",
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
  }).formatToParts(new Date());
  const { year, month, day: date } = Object.fromEntries(parts.map((part) => [part.type, part.value]));
  const today = `${year}-${month}-${date}`;
  const day = new Date(`${today}T00:00:00Z`);
  const shift = (days: number) => new Date(day.getTime() + days * 86400000).toISOString().slice(0, 10);
  const previous = new Date(Date.UTC(day.getUTCFullYear(), day.getUTCMonth() - 1, 1));
  return [
    { label: "近 7 天", from: shift(-7), to: shift(-1) },
    { label: "近 28 天", from: shift(-28), to: shift(-1) },
    { label: "本月", ...monthRange(today.slice(0, 7)) },
    { label: "上月", ...monthRange(previous.toISOString().slice(0, 7)) },
  ];
}

export function FilterPopover({
  label,
  icon: Icon,
  active,
  children,
}: {
  label: string;
  icon: LucideIcon;
  active: boolean;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDetailsElement>(null);
  useEffect(() => {
    const close = (event: Event) => {
      const element = ref.current;
      if (element?.open && !element.contains(event.target as Node)) element.open = false;
    };
    document.addEventListener("pointerdown", close);
    document.addEventListener("focusin", close);
    return () => {
      document.removeEventListener("pointerdown", close);
      document.removeEventListener("focusin", close);
    };
  }, []);
  return (
    <details
      ref={ref}
      className="report-popover"
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.currentTarget.open = false;
          event.currentTarget.querySelector("summary")?.focus();
        }
      }}
    >
      <summary className={active ? "active" : undefined}>
        <Icon size={15} />
        <span>{label}</span>
        <ChevronDown size={14} />
      </summary>
      <div className="report-popover-content">{children}</div>
    </details>
  );
}

export function ReportPeriod({
  from,
  to,
  onChange,
  labels,
}: Range & {
  onChange: (range: Range) => void;
  labels: [string, string, string];
}) {
  const options = periods();
  const selected = from || to ? options.findIndex((p) => p.from === from && p.to === to) : 1;
  return (
    <>
      <fieldset className="report-presets" aria-label="快捷统计周期">
        {options.map((period, index) => (
          <button
            type="button"
            key={period.label}
            aria-pressed={selected === index}
            onClick={() => onChange({ from: period.from, to: period.to })}
          >
            {period.label}
          </button>
        ))}
      </fieldset>
      <FilterPopover
        icon={CalendarDays}
        label={selected < 0 ? "自定义周期" : "自定义日期"}
        active={selected < 0}
      >
        <label>
          按月份查看
          <input
            aria-label={labels[0]}
            type="month"
            value={from.slice(0, 7)}
            onChange={(e) => {
              if (e.target.value) onChange(monthRange(e.target.value));
            }}
          />
        </label>
        <div className="report-custom-dates">
          <label>
            开始日期
            <input
              aria-label={labels[1]}
              type="date"
              value={from}
              onChange={(e) => onChange({ from: e.target.value, to })}
            />
          </label>
          <label>
            结束日期
            <input
              aria-label={labels[2]}
              type="date"
              value={to}
              onChange={(e) => onChange({ from, to: e.target.value })}
            />
          </label>
        </div>
      </FilterPopover>
    </>
  );
}

export function SummaryCard({
  icon: Icon,
  tone = "brand",
  label,
  value,
  unit,
  note,
  detail,
}: {
  icon: LucideIcon;
  tone?: "brand" | "teal" | "violet" | "amber" | "sky";
  label: string;
  value: string;
  unit?: string;
  note: ReactNode;
  detail?: string;
}) {
  return (
    <article className="report-kpi" data-tone={tone}>
      <div>
        <span>
          <Icon size={16} />
        </span>
        {label}
      </div>
      <strong title={detail} data-length={value.length + (unit?.length ?? 0) >= 10 ? "long" : undefined}>
        {value}
        {unit && value !== "—" && <span>{unit}</span>}
      </strong>
      <small>{note}</small>
    </article>
  );
}

export function ReportRing({
  slices,
  label,
  value,
  caption,
}: {
  slices: { label: string; value: number; color: string }[];
  label: string;
  value: string;
  caption: string;
}) {
  const positive = slices.filter((slice) => slice.value > 0);
  const sum = positive.reduce((total, slice) => total + slice.value, 0);
  let offset = 0;
  return (
    <div className="report-ring">
      <svg viewBox="0 0 120 120" role="img" aria-label={label}>
        <circle cx="60" cy="60" r="50" stroke="var(--soft)" />
        {positive.map((slice) => {
          const length = (slice.value / sum) * 100;
          const gap = positive.length > 1 ? Math.min(0.65, length * 0.15) : 0;
          const start = offset;
          offset += length;
          return (
            <circle
              key={slice.label}
              cx="60"
              cy="60"
              r="50"
              pathLength="100"
              stroke={slice.color}
              strokeDasharray={`${length - gap} 100`}
              strokeDashoffset={-start}
            >
              <title>{slice.label}</title>
            </circle>
          );
        })}
      </svg>
      <div>
        <strong>{value}</strong>
        <span>{caption}</span>
      </div>
    </div>
  );
}
