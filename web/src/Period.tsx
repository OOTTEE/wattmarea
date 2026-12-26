import { useState } from "react";
import type { View, Zoom } from "./api";
import { Tabs } from "./ui";

/** Suma periodos a una fecha AAAA-MM-DD. En mes y año devuelve el día 1. */
export function shift(date: string, view: View | Zoom, n: number) {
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
const period = (date: string, view: View) => date.slice(0, LENGTH[view]);

/** Lunes de la semana de una fecha. */
export const monday = (date: string) => shift(date, "day", -((new Date(`${date}T12:00:00Z`).getUTCDay() + 6) % 7));

export function title(date: string, view: View | Zoom) {
  if (view === "week") {
    const from = monday(date);
    return new Intl.DateTimeFormat("es-ES", { day: "numeric", month: "long", year: "numeric", timeZone: "UTC" }).formatRange(
      new Date(`${from}T12:00:00Z`),
      new Date(`${shift(from, "day", 6)}T12:00:00Z`),
    );
  }
  const options: Record<View, Intl.DateTimeFormatOptions> = {
    day: { weekday: "long", day: "numeric", month: "long", year: "numeric" },
    month: { month: "long", year: "numeric" },
    year: { year: "numeric" },
  };
  return new Date(`${date}T12:00:00Z`).toLocaleDateString("es-ES", { ...options[view], timeZone: "UTC" });
}

/** Periodo elegido. Sin fecha es el actual, que decide el servidor en la zona de la cuenta. */
export function usePeriod() {
  const [view, setView] = useState<View>("day");
  const [date, setDate] = useState<string>();
  return { view, setView, date, setDate, query: `view=${view}${date ? `&date=${date}` : ""}` };
}

/** Título con las pestañas día, mes y año, y flechas entre el primer día con datos y hoy. */
export function PeriodHeader(props: {
  heading: string;
  period: ReturnType<typeof usePeriod>;
  today: string;
  first: string | null;
}) {
  const { today, first, heading } = props;
  const { view, setView, date, setDate } = props.period;
  const now = date ?? today;
  const go = (n: number) => {
    const next = shift(now, view, n);
    setDate(period(next, view) >= period(today, view) ? undefined : next);
  };
  return (
    <>
      <div className="now">
        <h2>{heading}</h2>
        <Tabs
          label={`Periodo de ${heading}`}
          value={view}
          onChange={setView}
          options={[
            ["day", "Día"],
            ["month", "Mes"],
            ["year", "Año"],
          ]}
        />
      </div>
      <div className="pager">
        <button
          className="quiet"
          aria-label="Periodo anterior"
          disabled={!first || period(now, view) <= period(first, view)}
          onClick={() => go(-1)}
        >
          ‹
        </button>
        <strong aria-live="polite">{title(now, view)}</strong>
        <button
          className="quiet"
          aria-label="Periodo siguiente"
          disabled={period(now, view) >= period(today, view)}
          onClick={() => go(1)}
        >
          ›
        </button>
      </div>
    </>
  );
}
