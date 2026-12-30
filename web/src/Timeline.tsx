import { useEffect, useRef, useState } from "react";
import { RANGES, type Range, type UsageSegment, type UsageTimeline, fmt } from "./api";
import { BANDS, bandName } from "./Chart";
import { Tabs, useLoad } from "./ui";
import { LOCALE, t } from "./i18n";

const ORDER = Object.keys(RANGES) as Range[];
const DAY = 86_400_000;
const LENGTH: Record<Range, number> = { "24h": 1, "1w": 7, "1m": 30, "3m": 91, "6m": 182, "1y": 365 };
const LANE = 22;
const AXIS = 22;
/** The band also shows in the height: the more expensive, the taller. Color alone isn't enough. */
const HEIGHT = { low: 6, mid: 11, high: 16, none: 6, "fixed-price": 11 };
/** Without a band, the price is either missing or always the same. */
const look = (s: UsageSegment) => s.band ?? (s.cost === null ? "none" : "fixed-price");
/** A short use has to be visible too. */
const MIN_WIDTH = 2;
/** With less average power in use, or fewer kWh each time, it is grouped with the other small ones, like lights. */
const SMALL_WATTS = 60;
const SMALL_KWH = 0.1;
const OPEN_KEY = "wattmarea-small-open";
const GROUP = "small";

type Mark = UsageSegment & { who?: { name: string; secs: number }[] };
type Lane = Omit<UsageTimeline["devices"][number], "segments"> & { segments: Mark[]; inside?: boolean };

const add = (a: number | null, b: number | null) => (a === null || b === null ? null : a + b);

/** A single row with the uses of several devices. Those that overlap or touch are one mark. */
function together(list: Lane[]): Lane {
  const segments: Mark[] = [];
  const all = list
    .flatMap((d) => d.segments.map((s) => ({ ...s, name: d.name || d.id })))
    .sort((a, b) => Date.parse(a.from) - Date.parse(b.from));
  for (const { name, ...s } of all) {
    const last = segments.at(-1);
    if (!last || last.band !== s.band || Date.parse(s.from) > Date.parse(last.to)) {
      segments.push({ ...s, who: [{ name, secs: s.on_secs }] });
      continue;
    }
    if (Date.parse(s.to) > Date.parse(last.to)) last.to = s.to;
    last.kwh += s.kwh;
    last.cost = add(last.cost, s.cost);
    last.cost_base = add(last.cost_base, s.cost_base);
    const same = last.who!.find((w) => w.name === name);
    if (same) same.secs += s.on_secs;
    else last.who!.push({ name, secs: s.on_secs });
  }
  const sum = (f: (d: Lane) => number) => list.reduce((n, d) => n + f(d), 0);
  return {
    id: GROUP,
    name: t("{0} de poco consumo", list.length),
    detected: false,
    on_secs: 0,
    kwh: sum((d) => d.kwh),
    cost: sum((d) => d.cost),
    cost_base: sum((d) => d.cost_base),
    measured: list.flatMap((d) => d.measured),
    segments,
  };
}

const time = (iso: string, tz: string, options: Intl.DateTimeFormatOptions) =>
  new Date(iso).toLocaleString(LOCALE, { ...options, timeZone: tz });
const date = (iso: string, tz: string) => time(iso, tz, { weekday: "short", day: "numeric", month: "short" });

function duration(secs: number) {
  const m = Math.round(secs / 60);
  if (m < 60) return `${m} min`;
  return m % 60 ? `${Math.floor(m / 60)} h ${m % 60} min` : `${m / 60} h`;
}

/** «jue, 24 dic, 14:05–15:20», or just the day if the mark groups a whole day. */
function when(s: UsageSegment, data: UsageTimeline) {
  const tz = data.timezone;
  if (data.step_hours === 24) return date(s.from, tz);
  const [a, b] = [date(s.from, tz), date(s.to, tz)];
  const end = fmt.hour(s.to, tz);
  return `${a}, ${fmt.hour(s.from, tz)}–${a === b || end === "00:00" ? "" : `${b}, `}${end}`;
}

const bandText = (s: UsageSegment, data: UsageTimeline) =>
  !s.band ? (s.cost === null ? t("Sin precio") : t("Precio fijo")) : data.step_hours ? t("Sobre todo, franja {0}", bandName(s.band).toLowerCase()) : t("Franja {0}", bandName(s.band).toLowerCase());

/** One row per device, painted only when in use and with the color of the price band. */
export function Timeline({ taxes }: { taxes: boolean }) {
  const [range, setRange] = useState<Range>("24h");
  /** End of the period. Without it, now. */
  const [to, setTo] = useState<string>();
  const { data, error } = useLoad<UsageTimeline>(
    `/energy/usage?range=${range}${to ? `&to=${to}` : ""}`,
    range === "24h" ? 60_000 : 5 * 60_000,
  );
  const [open, setOpen] = useState(() => localStorage.getItem(OPEN_KEY) === "yes");
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [active, setActive] = useState<[row: number, index: number]>();
  /** Only what is navigated with the keyboard is read aloud, not mouse movement. */
  const [byKey, setByKey] = useState(false);
  const some = !!data && data.devices.length > 0;
  useEffect(() => {
    const ro = new ResizeObserver(([e]) => e && setWidth(e.contentRect.width));
    if (box.current) ro.observe(box.current);
    return () => ro.disconnect();
  }, [some]);
  useEffect(() => setActive(undefined), [data]);

  if (!data) return <section className="panel">{error ?? t("Cargando aparatos…")}</section>;
  if (!some) {
    return (
      <section className="panel">
        <h2>{t("Cuándo se usan")}</h2>
        <p className="empty-state">
          {t("Aquí se verá cuándo funciona cada aparato. En")}{" "}<a href="#/ajustes">{t("Ajustes")}</a>{t(", añade una pinza que mida una línea o activa el asistente para reconocerlos.")}
        </p>
      </section>
    );
  }

  const tz = data.timezone;
  // Empty rows only push away the interesting ones: they are named below.
  const used = data.devices.filter((d) => d.segments.length > 0);
  /** Clamp where an appliance was recognized. The server names it «Horno (en Cocina)». */
  const parent = (d: Lane) => (d.detected ? used.find((m) => !m.detected && d.name.endsWith(t(" (en {0})", m.name))) : undefined);
  const inside = (m: Lane): Lane[] =>
    used.filter((d) => parent(d) === m).map((d) => ({ ...d, inside: true, name: d.name.slice(0, -t(" (en {0})", m.name).length) }));
  const low = used.filter(
    (d) =>
      !d.detected &&
      inside(d).length === 0 &&
      ((d.on_secs > 0 && (d.kwh * 3.6e6) / d.on_secs < SMALL_WATTS) || d.kwh / d.segments.length < SMALL_KWH),
  );
  // Grouping a single one saves nothing.
  const small = low.length > 1 ? low : [];
  const devices: Lane[] = used.filter((d) => !small.includes(d) && !parent(d)).flatMap((d) => [d, ...inside(d)]);
  if (small.length) devices.push(together(small), ...(open ? small : []));
  const idle = data.devices.filter((d) => d.segments.length === 0);
  const names = (list: typeof idle) => list.map((d) => d.name || d.id).join(", ");
  const unused = names(idle.filter((d) => d.measured.length > 0));
  const unread = names(idle.filter((d) => d.measured.length === 0));
  const [t0, t1] = [+new Date(data.from), +new Date(data.to)];
  const x = (iso: string) => ((+new Date(iso) - t0) / (t1 - t0)) * width;
  const cost = (s: { cost: number | null; cost_base: number | null }) => (taxes ? s.cost : s.cost_base);
  const eur = (s: UsageSegment) => (cost(s) === null ? t("sin precio") : fmt.eur(cost(s)!));

  /** Moves or zooms the period. On reaching the present, it follows the clock again. */
  const show = (next: Range, end: number) => {
    setRange(next);
    setTo(end >= Date.now() - 60_000 ? undefined : new Date(end).toISOString());
  };
  const finer = ORDER[ORDER.indexOf(data.range) - 1];
  const zoom = (at: number) => finer && show(finer, at + (LENGTH[finer] * DAY) / 2);

  const seg = active && devices[active[0]]?.segments[active[1]];
  /** Mark under the pointer, or the nearest one if it is less than 6 pixels away. */
  const find = (row: number, px: number) => {
    setByKey(false);
    let best: number | undefined;
    let near = 6;
    devices[row]!.segments.forEach((s, i) => {
      const [a, b] = [x(s.from), Math.max(x(s.to), x(s.from) + MIN_WIDTH)];
      const d = px < a ? a - px : px > b ? px - b : 0;
      if (d < near) [near, best] = [d, i];
    });
    setActive(best === undefined ? undefined : [row, best]);
  };
  const move = (rows: number, marks: number) => {
    let [row, i] = active ?? [0, marks < 0 ? Infinity : -1];
    if (rows) {
      const next = devices.findIndex((d, n) => (rows > 0 ? n > row : n >= row + rows) && d.segments.length > 0);
      if (next < 0 || next === row) return;
      row = next;
      i = 0;
    }
    const last = devices[row]!.segments.length - 1;
    if (last < 0) return;
    setByKey(true);
    setActive([row, Math.max(0, Math.min(last, i + marks))]);
  };

  const label = (iso: string) => {
    if (data.range === "24h") return fmt.hour(iso, tz).slice(0, 2);
    if (data.range === "1w") return time(iso, tz, { weekday: "short", day: "numeric" });
    if (data.range === "6m" || data.range === "1y") return time(iso, tz, { month: "short" });
    return time(iso, tz, { day: "numeric", month: "short" });
  };
  let free = -Infinity;
  const ticks = data.ticks.map((t) => {
    const at = x(t);
    const half = data.range === "24h" ? 10 : 24;
    // A label that would overlap the previous one or run off the edge is skipped.
    const text = at - half > free && at - half >= 0 && at + half <= width ? label(t) : undefined;
    if (text) free = at + half;
    return { t, at, text };
  });
  const short = (iso: string) =>
    data.step_hours
      ? time(iso, tz, { day: "numeric", month: "short", year: "numeric" })
      : time(iso, tz, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
  const anyMark = (ok: (s: UsageSegment) => boolean) => devices.some((d) => d.segments.some(ok));
  const anyWithout = anyMark((s) => !s.band && s.cost === null);
  const anyFixed = anyMark((s) => !s.band && s.cost !== null);
  const anyBand = !anyFixed || anyMark((s) => !!s.band);

  return (
    <section className="panel timeline">
      <div className="now">
        <h2>{t("Cuándo se usan")}</h2>
        <Tabs
          label={t("Periodo de la línea de tiempo")}
          value={range}
          onChange={setRange}
          options={ORDER.map((r) => [r, RANGES[r]])}
        />
      </div>
      <div className="pager">
        <button
          type="button"
          className="quiet"
          aria-label={t("Periodo anterior")}
          disabled={!data.first || t0 <= +new Date(data.first)}
          onClick={() => show(range, t1 - LENGTH[range] * DAY)}
        >
          ‹
        </button>
        <strong aria-live="polite">
          {short(data.from)} – {to ? short(data.to) : t("ahora")}
        </strong>
        <button
          type="button"
          className="quiet"
          aria-label={t("Periodo siguiente")}
          disabled={!to}
          onClick={() => show(range, t1 + LENGTH[range] * DAY)}
        >
          ›
        </button>
      </div>
      {error && <p className="note bad">⚠ {error}</p>}
      <ul className="legend">
        {anyBand && BANDS.map(([band, name]) => (
          <li key={band}>
            <i className={`swatch step ${band}`} style={{ height: HEIGHT[band] }} /> {name}
          </li>
        ))}
        {anyFixed && (
          <li>
            <i className="swatch step fixed-price" style={{ height: HEIGHT["fixed-price"] }} />{" "}{t("Precio fijo")}
          </li>
        )}
        {anyWithout && (
          <li>
            <i className="swatch none" />{" "}{t("Sin precio")}
          </li>
        )}
      </ul>
      <div
        ref={box}
        className={`plot ${finer ? "zoom" : ""} ${data.range === range ? "" : "loading"}`}
        aria-busy={data.range !== range}
        tabIndex={0}
        role="group"
        aria-label={t("Cuándo se usa cada dispositivo, {0}. Flechas para recorrer los usos. Los valores están en la tabla.", RANGES[data.range])}
        onPointerLeave={() => setActive(undefined)}
        onBlur={() => setActive(undefined)}
        onKeyDown={(e) => {
          // The grouped row's button has its own keys.
          if (e.target !== e.currentTarget) return;
          if (e.key === "ArrowRight") move(0, 1);
          else if (e.key === "ArrowLeft") move(0, -1);
          else if (e.key === "ArrowDown") move(1, 0);
          else if (e.key === "ArrowUp") move(-1, 0);
          else if (e.key === "Enter" && seg) zoom((+new Date(seg.from) + +new Date(seg.to)) / 2);
          else return;
          e.preventDefault();
        }}
      >
        {devices.map((d, row) => (
          <div
            key={d.id}
            className={d.inside || small.some((x) => x.id === d.id) ? "small-lane" : undefined}
            onPointerMove={(e) => find(row, e.clientX - e.currentTarget.getBoundingClientRect().left)}
            onClick={(e) => {
              // With a finger, tapping only shows the detail.
              if ((e.nativeEvent as PointerEvent).pointerType === "touch" || !e.detail) return;
              zoom(t0 + ((e.clientX - e.currentTarget.getBoundingClientRect().left) / width) * (t1 - t0));
            }}
          >
            <div className="lane-name">
              {d.id === GROUP ? (
                <button
                  type="button"
                  className="fold"
                  aria-expanded={open}
                  onClick={(e) => {
                    e.stopPropagation();
                    localStorage.setItem(OPEN_KEY, open ? "no" : "yes");
                    setActive(undefined);
                    setOpen(!open);
                  }}
                >
                  {d.name}
                </button>
              ) : (
                <strong>{d.name || d.id}</strong>
              )}
              <span className="muted small">
                {d.detected && t("Detectado · ")}
                {d.id !== GROUP && `${duration(d.on_secs)} · `}
                {fmt.kwh(d.kwh)} kWh · {fmt.eur(cost(d)!)}
              </span>
            </div>
            {width > 0 && (
              <svg className="lane" width={width} height={LANE} aria-hidden="true">
                {ticks.map((t) => (
                  <line key={t.t} x1={t.at} x2={t.at} y1={0} y2={LANE} className="grid" />
                ))}
                {d.measured.map(([a, b], i) => (
                  <rect key={i} x={x(a)} width={Math.max(1, x(b) - x(a))} y={LANE - 3} height={2} className="measured" />
                ))}
                {d.segments.map((s, i) => (
                  <rect
                    key={i}
                    x={Math.min(x(s.from), width - MIN_WIDTH)}
                    width={Math.max(MIN_WIDTH, x(s.to) - x(s.from))}
                    y={LANE - 3 - HEIGHT[look(s)]}
                    height={HEIGHT[look(s)]}
                    className={`bar ${look(s)} ${seg && !(active[0] === row && active[1] === i) ? "dim" : ""}`}
                  />
                ))}
              </svg>
            )}
            {seg && active[0] === row && (
              <div
                className="tip"
                style={{
                  left: Math.min(Math.max((x(seg.from) + x(seg.to)) / 2, 100), Math.max(100, width - 100)),
                  top: (box.current?.children[row] as HTMLElement).offsetTop + 28,
                }}
              >
                <strong>{d.name || d.id}</strong>
                <span>{when(seg, data)}</span>
                {seg.who ? (
                  seg.who.map((w) => (
                    <span key={w.name}>
                      {w.name}, {duration(w.secs)}
                    </span>
                  ))
                ) : (
                  <span>{t("En uso {0}", duration(seg.on_secs))}</span>
                )}
                <span>
                  {fmt.kwh(seg.kwh)} kWh · {eur(seg)}
                </span>
                <span>{bandText(seg, data)}</span>
              </div>
            )}
          </div>
        ))}
        {devices.length === 0 && <p className="empty-state">{t("Ningún dispositivo se ha usado en este periodo.")}</p>}
        {width > 0 && devices.length > 0 && (
          <svg className="lane" width={width} height={AXIS} aria-hidden="true">
            {ticks.map(
              (t) =>
                t.text && (
                  <text key={t.t} x={t.at} y={15} textAnchor="middle">
                    {t.text}
                  </text>
                ),
            )}
          </svg>
        )}
      </div>
      <p className="sr-only" aria-live="polite">
        {byKey && seg && `${devices[active[0]]!.name}, ${when(seg, data)}, ${fmt.kwh(seg.kwh)} kWh, ${eur(seg)}, ${bandText(seg, data)}`}
      </p>
      {devices.length > 0 && unused && <p className="muted small">{t("Sin uso en este periodo: {0}.", unused)}</p>}
      {unread && <p className="muted small">{t("Sin lecturas en este periodo: {0}.", unread)}</p>}
      <p className="muted small">
        {t("{0}En uso: más de {1} W de media. {2}{3}Donde falta la línea gris no hay lecturas{4}.", anyBand && t("Cuanto más alta la marca, más cara la hora. "), data.min_watts, small.length > 0 && t("Poco consumo: menos de {0} W de media o de {1} kWh cada vez, como las luces. ", SMALL_WATTS, fmt.kwh(SMALL_KWH)), data.step_hours
          ? t("Cada marca es {0} con algún uso, y su color, la franja en la que más se gastó. ", data.step_hours === 24 ? t("un día") : data.step_hours === 1 ? t("una hora") : t("un tramo de {0} horas", data.step_hours))
          : "", devices.some((d) => d.detected) && t("; los detectados no la llevan"))}
      </p>
      <details>
        <summary>{t("Ver tabla")}</summary>
        <table>
          <caption>{t("Uso de cada dispositivo")}</caption>
          <thead>
            <tr>
              <th scope="col">{t("Cuándo")}</th>
              <th scope="col">{t("Dispositivo")}</th>
              <th scope="col">{t("En uso")}</th>
              <th scope="col">kWh</th>
              <th scope="col">{t("Coste")}</th>
              <th scope="col">{t("Franja")}</th>
            </tr>
          </thead>
          <tbody>
            {used.flatMap((d) =>
              d.segments.map((s) => (
                <tr key={`${d.id} ${s.from}`}>
                  <th scope="row">{when(s, data)}</th>
                  <td>{d.name || d.id}</td>
                  <td>{duration(s.on_secs)}</td>
                  <td>{fmt.kwh(s.kwh)}</td>
                  <td>{eur(s)}</td>
                  <td>{s.band ? bandName(s.band) : s.cost === null ? "—" : t("Precio fijo")}</td>
                </tr>
              )),
            )}
          </tbody>
        </table>
      </details>
    </section>
  );
}
