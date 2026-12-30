import { useState } from "react";
import type { EnergyView, PriceView } from "./api";
import { Tabs } from "./ui";
import { LOCALE, t } from "./i18n";

/** Adds periods to a YYYY-MM-DD date. For month and year it returns the 1st. */
export function shift(date: string, view: EnergyView | PriceView, n: number) {
  const d = new Date(`${date}T12:00:00Z`);
  if (view === "day" || view === "week") d.setUTCDate(d.getUTCDate() + n * (view === "week" ? 7 : 1));
  else {
    d.setUTCDate(1);
    if (view === "month") d.setUTCMonth(d.getUTCMonth() + n);
    else d.setUTCFullYear(d.getUTCFullYear() + n, 0);
  }
  return d.toISOString().slice(0, 10);
}
const LENGTH = { day: 10, month: 7, year: 4 };
const period = (date: string, view: EnergyView) => date.slice(0, LENGTH[view]);

/** Monday of a date's week. */
export const monday = (date: string) => shift(date, "day", -((new Date(`${date}T12:00:00Z`).getUTCDay() + 6) % 7));

export function title(date: string, view: EnergyView | PriceView) {
  if (view === "week") {
    const from = monday(date);
    return new Intl.DateTimeFormat(LOCALE, { day: "numeric", month: "long", year: "numeric", timeZone: "UTC" }).formatRange(
      new Date(`${from}T12:00:00Z`),
      new Date(`${shift(from, "day", 6)}T12:00:00Z`),
    );
  }
  const options: Record<EnergyView, Intl.DateTimeFormatOptions> = {
    day: { weekday: "long", day: "numeric", month: "long", year: "numeric" },
    month: { month: "long", year: "numeric" },
    year: { year: "numeric" },
  };
  return new Date(`${date}T12:00:00Z`).toLocaleDateString(LOCALE, { ...options[view], timeZone: "UTC" });
}

/** Chosen period. Without a date it is the current one, which the server decides in the account's zone. */
export function usePeriod() {
  const [view, setView] = useState<EnergyView>("month");
  const [date, setDate] = useState<string>();
  return { view, setView, date, setDate, query: `view=${view}${date ? `&date=${date}` : ""}` };
}

/** Day, month and year tabs, and arrows between the first day with data and today. */
export function PeriodHeader(props: { period: ReturnType<typeof usePeriod>; today: string; first: string | null }) {
  const { today, first } = props;
  const { view, setView, date, setDate } = props.period;
  const now = date ?? today;
  const go = (n: number) => {
    const next = shift(now, view, n);
    setDate(period(next, view) >= period(today, view) ? undefined : next);
  };
  return (
    <div className="head">
      <Tabs
        label={t("Periodo")}
        value={view}
        onChange={setView}
        options={[
          ["day", t("Día")],
          ["month", t("Mes")],
          ["year", t("Año")],
        ]}
      />
      <div className="pager">
        <button
          className="quiet"
          aria-label={t("Periodo anterior")}
          disabled={!first || period(now, view) <= period(first, view)}
          onClick={() => go(-1)}
        >
          ‹
        </button>
        <strong aria-live="polite">{title(now, view)}</strong>
        <button
          className="quiet"
          aria-label={t("Periodo siguiente")}
          disabled={period(now, view) >= period(today, view)}
          onClick={() => go(1)}
        >
          ›
        </button>
      </div>
    </div>
  );
}
