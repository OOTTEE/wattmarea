import { useState } from "react";
import { type Price, type PriceHistory, type PriceView, fmt } from "./api";
import { type Bar, BarChart } from "./Chart";
import { monday, shift, title } from "./Period";
import { Tabs, useLoad } from "./ui";

/** How often to check for new prices or days that were missing. */
const REFRESH = 5 * 60_000;
const USAGE_KEY = "wattmarea-price-usage";
const REF_KEY = "wattmarea-reference";
/** €/kWh the axis always reaches: that way a cheap day looks cheap. */
const SCALE = 0.5;
/** kWh per hour the usage always reaches: a quiet hour doesn't look like a peak. */
const USAGE_SCALE = 0.5;
const REF = { on: true, value: 0.2 };
const MAX_REF = 5;
const validRef = (n: unknown): n is number => typeof n === "number" && n > 0 && n <= MAX_REF;

/** Reference line chosen in this browser. */
function useReference() {
  const [ref, setRef] = useState(() => {
    try {
      const saved = JSON.parse(localStorage.getItem(REF_KEY) ?? "null");
      return validRef(saved?.value) ? { on: saved.on !== false, value: saved.value } : REF;
    } catch {
      return REF;
    }
  });
  return [
    ref,
    (next: typeof REF) => {
      localStorage.setItem(REF_KEY, JSON.stringify(next));
      setRef(next);
    },
  ] as const;
}

function Reference({ value: ref, onChange }: { value: typeof REF; onChange: (r: typeof REF) => void }) {
  // What is being typed may not be valid yet.
  const [text, setText] = useState(String(ref.value));
  return (
    <div className="reference-control">
      <label className="check">
        <input type="checkbox" checked={ref.on} onChange={(e) => onChange({ ...ref, on: e.target.checked })} />
        Línea de referencia
      </label>
      {ref.on && (
        <label>
          <input
            type="number"
            aria-label="Precio de referencia en €/kWh"
            min={0.01}
            max={MAX_REF}
            step={0.01}
            value={text}
            onChange={(e) => {
              setText(e.target.value);
              if (validRef(e.target.valueAsNumber)) onChange({ ...ref, value: e.target.valueAsNumber });
            }}
            onBlur={() => setText(String(ref.value))}
          />{" "}
          €/kWh
        </label>
      )}
    </div>
  );
}

/** «10:00–11:00» */
export function hours(p: Price, tz: string) {
  const end = new Date(+new Date(p.starts_at) + p.duration_secs * 1000).toISOString();
  return `${fmt.hour(p.starts_at, tz)}–${fmt.hour(end, tz)}`;
}

/** Short date without the year, like «lun, 20 oct». */
const short = (date: string, options: Intl.DateTimeFormatOptions) =>
  new Date(`${date}T12:00:00Z`).toLocaleDateString("es-ES", { ...options, timeZone: "UTC" });
const weekday = (date: string) => short(date, { weekday: "short", day: "numeric", month: "short" });

const start = (date: string, zoom: PriceView) =>
  zoom === "day" ? date : zoom === "week" ? monday(date) : `${date.slice(0, 7)}-01`;

const TEXT: Record<PriceView, { chart: string; mean: string; note?: string }> = {
  day: { chart: "Precio por hora", mean: "Media del día" },
  week: {
    chart: "Precio por hora",
    mean: "Media de la semana",
    note: "El color compara cada hora con las demás de su día. Pulsa una barra para abrir el día.",
  },
  month: {
    chart: "Precio medio de cada día",
    mean: "Media del mes",
    note: "El color compara los días del mes entre sí. Pulsa una barra para abrir el día.",
  },
};

/** Price chart for a day, a week or a month, from June 2021 to tomorrow. */
export function PriceExplorer({ taxes, today, current }: { taxes: boolean; today: string; current?: string }) {
  /** Today and tomorrow go straight in; the rest shows the date controls. */
  const [tab, setTab] = useState<"today" | "tomorrow" | "more">("today");
  const [chosen, setZoom] = useState<PriceView>("day");
  const zoom = tab === "more" ? chosen : "day";
  // Without a date it is today, also after midnight.
  const [picked, setPicked] = useState<string>();
  const [reference, setReference] = useReference();
  const [usage, setUsage] = useState(() => localStorage.getItem(USAGE_KEY) !== "no");
  const last = shift(today, "day", 1);
  const date = tab === "today" ? today : tab === "tomorrow" ? last : (picked ?? today);
  const { data, error } = useLoad<PriceHistory>(`/prices/history?view=${zoom}&date=${date}`, REFRESH);

  const first = data?.first ?? today;
  const goTo = (d: string) => {
    const next = d < first ? first : d > last ? last : d;
    setPicked(start(next, zoom) === start(today, zoom) && (zoom !== "day" || next === today) ? undefined : next);
  };
  const open = (d: string) => {
    setZoom("day");
    setPicked(d === today ? undefined : d);
  };
  // While the new data arrives, the old isn't shown under another title.
  const ready = data?.view === zoom && data.from === start(date, zoom) ? data : undefined;
  const text = TEXT[zoom];
  const label = taxes ? "con impuestos" : "sin impuestos";

  return (
    <>
      <div className="head">
        <h2>Precio por horas</h2>
        <Tabs
          label="Qué precios ver"
          value={tab}
          onChange={setTab}
          options={[
            ["today", "Hoy"],
            ["tomorrow", "Mañana"],
            ["more", "Más fechas"],
          ]}
        />
      </div>
      {tab === "more" && (
        <>
          <div className="explorer">
            <Tabs
              label="Zoom de la gráfica de precios"
              value={zoom}
              onChange={setZoom}
              options={[
                ["day", "Día"],
                ["week", "Semana"],
                ["month", "Mes"],
              ]}
            />
            <div className="jump">
              {start(date, zoom) !== start(today, zoom) && (
                <button className="quiet" aria-label="Volver a hoy" onClick={() => setPicked(undefined)}>
                  Hoy
                </button>
              )}
              <input
                type="date"
                aria-label="Ir a una fecha"
                min={first}
                max={last}
                value={date}
                onChange={(e) => {
                  // Typing the year goes through partial values, like 0002.
                  const d = e.target.value;
                  if (d >= first && d <= last) goTo(d);
                }}
              />
            </div>
          </div>
          <div className="pager">
            <button
              className="quiet"
              aria-label="Precios anteriores"
              disabled={start(date, zoom) <= start(first, zoom)}
              onClick={() => goTo(shift(date, zoom, -1))}
            >
              ‹
            </button>
            <strong aria-live="polite">{title(date, zoom)}</strong>
            <button
              className="quiet"
              aria-label="Precios siguientes"
              disabled={start(date, zoom) >= start(last, zoom)}
              onClick={() => goTo(shift(date, zoom, 1))}
            >
              ›
            </button>
          </div>
        </>
      )}
      {error && <p className="note bad">⚠ {error}</p>}
      {!ready ? (
        !error && (
          <p className="empty-state chart-wait" role="status">
            Cargando precios… La primera vez que se abre una fecha puede tardar unos segundos.
          </p>
        )
      ) : ready.days.length === 0 ? (
        <p className="empty-state">
          {date > today
            ? "Los precios de mañana se publican sobre las 20:15 (hora de Madrid)."
            : "No se han podido descargar estos precios. Se reintenta cada pocos minutos."}
        </p>
      ) : (
        <>
          <Prices {...{ data: ready, taxes, today, current, open, usage, brief: tab === "today" }} reference={reference.on ? reference.value : undefined}>
            {`${text.chart}, ${title(date, zoom)} (€/kWh, ${label})`}
          </Prices>
          {text.note && ready.days.some((d) => d.band) && <p className="muted small">{text.note}</p>}
          {taxes && ready.to.slice(0, 7) < today.slice(0, 7) && (
            <p className="muted small">
              Se aplican tus porcentajes de impuestos actuales. En esa fecha pudieron ser otros.
            </p>
          )}
          {ready.missing > 0 && (
            <p className="note bad">
              ⚠ {ready.missing === 1 ? "Falta 1 día" : `Faltan ${ready.missing} días`} por descargar. Se reintenta cada
              pocos minutos.
            </p>
          )}
          <details>
            <summary>Opciones de la gráfica</summary>
            <div className="reference-control">
              <Reference value={reference} onChange={setReference} />
              {ready.days.some((d) => d.kwh !== null || d.prices.some((p) => p.kwh !== null)) && (
                <label className="check">
                  <input
                    type="checkbox"
                    checked={usage}
                    onChange={(e) => {
                      localStorage.setItem(USAGE_KEY, e.target.checked ? "yes" : "no");
                      setUsage(e.target.checked);
                    }}
                  />
                  Consumo de la casa
                </label>
              )}
            </div>
          </details>
        </>
      )}
    </>
  );
}

function Prices(props: {
  data: PriceHistory;
  taxes: boolean;
  today: string;
  current?: string;
  reference?: number;
  /** Also shows what the home has used. */
  usage: boolean;
  /** Folds away the cheapest, the most expensive and the average. */
  brief: boolean;
  open: (date: string) => void;
  children: string;
}) {
  const { view, days, timezone: tz } = props.data;
  const value = (p: { price_kwh: number; base_kwh: number }) => (props.taxes ? p.price_kwh : p.base_kwh);
  const day = view === "day";

  const bars: (Bar & { date: string })[] =
    view === "month"
      ? days.map((d) => ({
          date: d.date,
          key: weekday(d.date),
          label: String(Number(d.date.slice(8))),
          value: value(d.mean),
          extra: `${fmt.price(value(d.min))} a ${fmt.price(value(d.max))}`,
          also: d.kwh ?? undefined,
          band: d.band ?? undefined,
          fixed: !d.band,
          current: d.date === props.today,
        }))
      : days.flatMap((d) => {
          // On the day the clock goes back, the 02 hour appears twice.
          const seen = new Set<string>();
          return d.prices.map((p, i) => {
            const range = hours(p, tz);
            const again = seen.has(range);
            seen.add(range);
            const middle = i === Math.floor(d.prices.length / 2);
            return {
              date: d.date,
              key: `${day ? "" : `${weekday(d.date)}, `}${range}${again ? " (repetida)" : ""}`,
              narrow: !day && middle ? short(d.date, { weekday: "short" }) : "",
              label: day ? fmt.hour(p.starts_at, tz).slice(0, 2) : middle ? short(d.date, { weekday: "short", day: "numeric" }) : "",
              value: value(p),
              extra: `${fmt.price(p.price_kwh - p.base_kwh)} de impuestos`,
              also: p.kwh ?? undefined,
              band: p.band ?? undefined,
              fixed: !p.band,
              current: p.starts_at === props.current,
              divider: !day && i === 0,
            };
          });
        });
  const sorted = [...bars].sort((a, b) => a.value - b.value);
  const mean = days.reduce((s, d) => s + value(d.mean), 0) / days.length;
  // With a fixed price there is nothing cheaper or more expensive.
  const flat = bars.every((b) => !b.band);
  const perHour = 3600 / (days[0]?.prices[0]?.duration_secs ?? 3600);

  const facts = (
    <dl className="facts">
      {(
        [
          [view === "month" ? "Día más barato" : "Más barata", sorted[0]!],
          [view === "month" ? "Día más caro" : "Más cara", sorted.at(-1)!],
        ] as const
      ).map(([name, b]) => (
        <div key={name}>
          <dt>{name}</dt>
          <dd>{b.key}</dd>
          <dd className="muted">{fmt.price(b.value)} €/kWh</dd>
        </div>
      ))}
      <div>
        <dt>{TEXT[view].mean}</dt>
        <dd>{fmt.price(mean)}</dd>
        <dd className="muted">€/kWh</dd>
      </div>
    </dl>
  );
  return (
    <>
      <BarChart
        title={props.children}
        bars={bars}
        format={fmt.price}
        unit="€/kWh"
        extraName={view === "month" ? "Mínimo y máximo" : "Impuestos"}
        labelEvery={day ? 3 * perHour : view === "week" ? "given" : 1}
        atLeast={SCALE}
        reference={props.reference}
        also={props.usage ? { name: "Consumo de la casa", unit: "kWh", format: fmt.kwh, atLeast: view === "month" ? 0 : USAGE_SCALE } : undefined}
        here={view === "month" ? "Hoy" : "Ahora"}
        legendRange={view !== "week"}
        onPick={day ? undefined : (i) => props.open(bars[i]!.date)}
      />
      {flat ? null : props.brief ? (
        <details>
          <summary>Hora más barata, más cara y media</summary>
          {facts}
        </details>
      ) : (
        facts
      )}
    </>
  );
}
