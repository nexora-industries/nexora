import { useQuery } from "@tanstack/react-query";
import { CalendarDays, ChevronLeft, ChevronRight } from "lucide-react";
import { Solar } from "lunar-typescript";
import { useState } from "react";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import type { Props } from "./members";

type CalendarEntry = Models["CalendarEntry"];

const weekdays = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
const weekdayNames = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];

function formatDate(date: Date) {
  const year = date.getFullYear();
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}

function monthOf(date: Date) {
  return formatDate(date).slice(0, 7);
}

function parseMonth(month: string) {
  const [year, value] = month.split("-").map(Number);
  return { year, month: value };
}

function dateFromYmd(value: string) {
  const [year, month, day] = value.split("-").map(Number);
  return new Date(year, month - 1, day);
}

function shiftMonth(month: string, delta: number) {
  const { year, month: value } = parseMonth(month);
  return monthOf(new Date(year, value - 1 + delta, 1));
}

function buildCells(month: string) {
  const { year, month: value } = parseMonth(month);
  const first = new Date(year, value - 1, 1);
  const offset = (first.getDay() + 6) % 7;
  const daysInMonth = new Date(year, value, 0).getDate();
  const total = Math.ceil((offset + daysInMonth) / 7) * 7;
  return Array.from({ length: total }, (_, index) => {
    const date = new Date(year, value - 1, 1 - offset + index);
    return {
      date,
      inMonth: date.getFullYear() === year && date.getMonth() === value - 1,
      key: formatDate(date),
    };
  });
}

function dayInfo(date: Date) {
  const solar = Solar.fromYmd(date.getFullYear(), date.getMonth() + 1, date.getDate());
  const lunar = solar.getLunar();
  const lunarMonth = lunar.getMonthInChinese();
  const lunarDay = lunar.getDayInChinese();
  return {
    lunarShort: lunar.getDay() === 1 ? `${lunarMonth}月` : lunarDay,
    lunarFull: `${lunarMonth}月${lunarDay}`,
    term: lunar.getJieQi(),
    festivals: lunar.getFestivals(),
    ganzhi: `${lunar.getYearInGanZhi()}年 · ${lunar.getYearShengXiao()}`,
  };
}

export function CalendarPage(_props: Props) {
  const [today] = useState(() => new Date());
  const [month, setMonth] = useState(() => monthOf(today));
  const [selected, setSelected] = useState(() => formatDate(today));
  const calendar = useQuery({
    queryKey: ["calendar", month],
    queryFn: async () =>
      (await api.GET("/api/v1/calendar", { params: { query: { month } } })).data,
  });
  const cells = buildCells(month);
  const events = new Map<string, CalendarEntry>(
    (calendar.data ?? []).map((entry) => [entry.date, entry]),
  );
  const selectedDate = dateFromYmd(selected);
  const selectedInfo = dayInfo(selectedDate);
  const selectedEvent = events.get(selected);
  const selectedWeekend = selectedDate.getDay() === 0 || selectedDate.getDay() === 6;
  const { year: shownYear, month: shownMonth } = parseMonth(month);
  function goMonth(next: string) {
    setMonth(next);
    setSelected(`${next}-01`);
  }
  return (
    <>
      <div className="calendar-toolbar">
        <div className="calendar-toolbar-title">
          <CalendarDays size={18} />
          <h2>
            {shownYear} 年 {shownMonth} 月
          </h2>
        </div>
        <div className="calendar-toolbar-controls">
          <Button
            variant="ghost"
            className="calendar-nav-button"
            aria-label="上个月"
            title="上个月"
            onClick={() => goMonth(shiftMonth(month, -1))}
          >
            <ChevronLeft size={18} />
          </Button>
          <input
            type="month"
            aria-label="选择月份"
            value={month}
            onChange={(event) => {
              if (event.target.value) goMonth(event.target.value);
            }}
          />
          <Button
            variant="ghost"
            className="calendar-nav-button"
            aria-label="下个月"
            title="下个月"
            onClick={() => goMonth(shiftMonth(month, 1))}
          >
            <ChevronRight size={18} />
          </Button>
          <Button
            variant="outline"
            onClick={() => {
              setMonth(monthOf(today));
              setSelected(formatDate(today));
            }}
          >
            回到今天
          </Button>
        </div>
        <span className="calendar-legend">
          <span className="calendar-badge off">休</span> 节假日
          <span className="calendar-badge on">班</span> 调休上班
        </span>
      </div>
      <Feedback error={calendar.error} loading={calendar.isPending} />
      <div className="calendar-board">
        <div className="calendar-weekdays">
          {weekdays.map((weekday) => (
            <div className="calendar-weekday" key={weekday}>
              {weekday}
            </div>
          ))}
        </div>
        <div className="calendar-grid">
          {cells.map((cell) => {
            const info = dayInfo(cell.date);
            const entry = events.get(cell.key);
            const weekend = cell.date.getDay() === 0 || cell.date.getDay() === 6;
            const classes = [
              "calendar-cell",
              !cell.inMonth ? "outside" : "",
              weekend && entry?.day_type !== "workday" ? "weekend" : "",
              entry?.day_type === "holiday" ? "holiday" : "",
              entry?.day_type === "workday" ? "workday" : "",
              cell.key === formatDate(today) ? "today" : "",
              cell.key === selected ? "selected" : "",
            ]
              .filter(Boolean)
              .join(" ");
            return (
              <button
                key={cell.key}
                type="button"
                className={classes}
                aria-label={`${cell.key} ${weekdayNames[cell.date.getDay()]} ${info.lunarFull}${
                  info.term ? ` ${info.term}` : ""
                }${entry ? ` ${entry.name}` : ""}`}
                onClick={() => {
                  setSelected(cell.key);
                  if (!cell.inMonth) setMonth(monthOf(cell.date));
                }}
              >
                <span className="calendar-cell-top">
                  <span className="calendar-day-number">{cell.date.getDate()}</span>
                  {entry?.day_type === "holiday" && <span className="calendar-badge off">休</span>}
                  {entry?.day_type === "workday" && <span className="calendar-badge on">班</span>}
                </span>
                <span className="calendar-cell-lunar">{info.lunarShort}</span>
                {info.term && <span className="calendar-cell-term">{info.term}</span>}
                {entry && <span className="calendar-cell-event">{entry.name}</span>}
              </button>
            );
          })}
        </div>
      </div>
      <section className="calendar-detail" aria-label="日期详情">
        <h3>
          {selected} {weekdayNames[selectedDate.getDay()]}
        </h3>
        <dl>
          <div>
            <dt>星期</dt>
            <dd>{weekdayNames[selectedDate.getDay()]}</dd>
          </div>
          <div>
            <dt>农历</dt>
            <dd>{selectedInfo.lunarFull}</dd>
          </div>
          <div>
            <dt>节气</dt>
            <dd>{selectedInfo.term || "无"}</dd>
          </div>
          <div>
            <dt>农历节日</dt>
            <dd>{selectedInfo.festivals.join("、") || "无"}</dd>
          </div>
          <div>
            <dt>干支生肖</dt>
            <dd>{selectedInfo.ganzhi}</dd>
          </div>
          <div>
            <dt>节假日</dt>
            <dd>{selectedEvent?.day_type === "holiday" ? selectedEvent.name : "无"}</dd>
          </div>
          <div>
            <dt>调休上班</dt>
            <dd>{selectedEvent?.day_type === "workday" ? selectedEvent.name : "无"}</dd>
          </div>
          <div>
            <dt>周末</dt>
            <dd>{selectedWeekend ? "是" : "否"}</dd>
          </div>
        </dl>
      </section>
    </>
  );
}
