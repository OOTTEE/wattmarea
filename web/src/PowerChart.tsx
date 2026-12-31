import { useEffect, useId, useRef, useState } from "react";
import { APPLIANCES, type Appliance, type PowerDay, type PowerUse, api, fmt } from "./api";
import { bandName, slider, ticksFor } from "./Chart";
import { LOCALE, t } from "./i18n";
import { Note, useAction, useLoad } from "./ui";

const MINUTE = 60_000;
const H = 220;
const LEFT = 52;
const RIGHT = 6;
/** Below this peak, like the lights, a use stays in grey: it is named when touching and in the table. */
const BIG_WATTS = 200;
/** Uses in the list before «Ver todos». */
const FEW = 8;
/** Space for the names, in up to this many rows. */
const ROWS = 3;
/** Height of the prices below. */
const PRICES = 44;

/** A use, with its power in any minute of the day. */
interface Placed {
  use: PowerUse;
  at: (minute: number) => number;
  big: boolean;
}

const unsure = (u: PowerUse) => u.state === "unknown" || u.state === "likely";

function name(u: PowerUse, unknown = t("¿Qué fue?")) {
  if (u.state === "measured") return u.meter!;
  if (u.state === "unknown" || !u.kind) return unknown;
  if (u.kind === "other") return t("Otro aparato");
  return u.state === "likely" ? t("¿{0}?", APPLIANCES[u.kind]) : APPLIANCES[u.kind];
}

let ruler: CanvasRenderingContext2D | null;
function textWidth(text: string) {
  ruler ??= document.createElement("canvas").getContext("2d");
  if (!ruler) return text.length * 8;
  ruler.font = "600 13px system-ui, sans-serif";
  return ruler.measureText(text).width;
}

/** A day's power with what was on, and the price of each hour below. */
export function PowerChart({ date, taxes }: { date: string; taxes: boolean }) {
  const { data, error, reload } = useLoad<PowerDay>(`/energy/power?date=${date}`, MINUTE);
  const { busy, note, run } = useAction();
  const [open, setOpen] = useState<string>();
  const [all, setAll] = useState(false);
  useEffect(() => {
    setOpen(undefined);
    setAll(false);
  }, [date]);
  if (!data) return error ? <p className="note bad">⚠ {error}</p> : null;
  if (data.watts.every((w) => w === null)) return null;

  const tz = data.timezone;
  const placed: Placed[] = data.uses.map((use) => ({
    use,
    at: (m) => use.watts[m - use.first] ?? 0,
    big: Math.max(...use.watts) >= BIG_WATTS,
  }));
  const big = placed.filter((p) => p.big);
  const top = new Set([...big].sort((a, b) => b.use.kwh - a.use.kwh).slice(0, FEW));
  const list = all ? big : big.filter((p) => top.has(p));
  const cost = (u: PowerUse) => {
    const c = taxes ? u.cost : u.cost_base;
    return c === null ? t("sin precio") : fmt.eur(c);
  };
  const span = (u: PowerUse) => `${fmt.hour(u.from, tz)}–${u.running ? t("ahora") : fmt.hour(u.to, tz)}`;
  const answer = (id: string, kind: string) =>
    run(async () => {
      await api("PUT", `/assistant/activations/${id}`, { kind });
      await reload();
      setOpen(undefined);
      return kind === "other" ? t("Anotado.") : t("Anotado. Servirá de ejemplo.");
    });

  return (
    <figure className="chart power">
      <figcaption>
        <h3>{t("Potencia y aparatos")}</h3>
      </figcaption>
      {error && <p className="note bad">⚠ {error}</p>}
      <Plot key={data.from} data={data} placed={placed} list={list} taxes={taxes} onAsk={setOpen} />
      <ul className="legend">
        {(
          [
            ["sure", t("Aparato"), big.some((p) => !unsure(p.use))],
            ["likely", t("Probable"), big.some((p) => p.use.state === "likely")],
            ["unknown", t("Sin identificar"), big.some((p) => p.use.state === "unknown")],
            ["rest", t("Resto de la casa"), true],
          ] as const
        ).map(
          ([key, text, shown]) =>
            shown && (
              <li key={key}>
                <i className={`swatch use-${key}`} /> {text}
              </li>
            ),
        )}
      </ul>
      {list.length > 0 && (
        <ol className="power-uses">
          {list.map(({ use: u }, i) => {
            const id = u.activation;
            const asking = id !== null && open === id;
            return (
              <li key={id ?? `${u.meter}${u.from}`}>
                <b className="number" aria-hidden="true">
                  {i + 1}
                </b>
                <span>
                  {id && unsure(u) ? (
                    <button
                      type="button"
                      className="link"
                      aria-expanded={asking}
                      aria-label={t("{0} Responder qué era, {1}", name(u), span(u))}
                      onClick={() => setOpen(asking ? undefined : id)}
                    >
                      {name(u)}
                    </button>
                  ) : (
                    <strong>{name(u)}</strong>
                  )}{" "}
                  <span className="muted when">{span(u)}</span>
                </span>
                <span>{fmt.kwh(u.kwh)} kWh</span>
                <span>{cost(u)}</span>
                {asking && (
                  <Answer use={u} known={data.known} busy={busy} when={span(u)} onAnswer={(kind) => answer(id, kind)} />
                )}
              </li>
            );
          })}
        </ol>
      )}
      {big.length > FEW && (
        <button type="button" className="quiet" aria-expanded={all} onClick={() => setAll(!all)}>
          {all ? t("Ver menos") : t("Ver los {0} usos", big.length)}
        </button>
      )}
      <Note note={note} />
      <details>
        <summary>{t("Ver tabla")}</summary>
        {placed.length > 0 && (
          <table>
            <caption>{t("Usos de aparatos")}</caption>
            <thead>
              <tr>
                <th scope="col">{t("Cuándo")}</th>
                <th scope="col">{t("Aparato")}</th>
                <th scope="col">{t("Máximo")}</th>
                <th scope="col">kWh</th>
                <th scope="col">{t("Coste")}</th>
              </tr>
            </thead>
            <tbody>
              {data.uses.map((u) => (
                <tr key={u.activation ?? `${u.meter}${u.from}`}>
                  <th scope="row">{span(u)}</th>
                  <td>{name(u, t("Sin identificar"))}</td>
                  <td>{fmt.watts(Math.max(...u.watts))}</td>
                  <td>{fmt.kwh(u.kwh)}</td>
                  <td>{cost(u)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        <Hours data={data} taxes={taxes} />
      </details>
    </figure>
  );
}

function Answer(props: {
  use: PowerUse;
  known: Appliance[];
  busy: boolean;
  when: string;
  onAnswer: (kind: string) => void;
}) {
  const box = useRef<HTMLSelectElement>(null);
  // It may have been opened from the name in the chart, far from here.
  useEffect(() => {
    box.current?.focus({ preventScroll: true });
    box.current?.scrollIntoView({ block: "nearest" });
  }, []);
  const guess = props.use.kind;
  return (
    <span className="answer-use">
      <select
        ref={box}
        value=""
        disabled={props.busy}
        aria-label={t("¿Qué era? {0}", props.when)}
        onChange={(e) => props.onAnswer(e.target.value)}
      >
        <option value="" disabled>
          {t("Elige el aparato")}
        </option>
        {[...props.known]
          .sort((a, b) => Number(b === guess) - Number(a === guess))
          .map((k) => (
            <option key={k} value={k}>
              {APPLIANCES[k]}
            </option>
          ))}
      </select>
    </span>
  );
}

/** Average power and price of each hour: what the chart shows, in text. */
function Hours({ data, taxes }: { data: PowerDay; taxes: boolean }) {
  const prices = new Map(data.prices.map((p) => [Date.parse(p.at), p]));
  const rows = Array.from({ length: data.watts.length / 60 }, (_, h) => {
    const at = Date.parse(data.from) + h * 60 * MINUTE;
    const read = data.watts.slice(h * 60, h * 60 + 60).filter((w) => w !== null);
    return { at, price: prices.get(at), watts: read.length ? read.reduce((a, b) => a + b, 0) / read.length : undefined };
  });
  return (
    <table>
      <caption>{t("Potencia media y precio de cada hora")}</caption>
      <thead>
        <tr>
          <th scope="col">{t("Hora")}</th>
          <th scope="col">{t("Potencia")}</th>
          <th scope="col">€/kWh</th>
          <th scope="col">{t("Franja")}</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((r) => (
          <tr key={r.at}>
            <th scope="row">{fmt.hour(new Date(r.at).toISOString(), data.timezone)}</th>
            <td>{r.watts === undefined ? "–" : fmt.watts(r.watts)}</td>
            <td>{r.price ? fmt.price(taxes ? r.price.price : r.price.price_base) : "–"}</td>
            <td>{r.price?.band && bandName(r.price.band)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function Plot(props: {
  data: PowerDay;
  placed: Placed[];
  /** The ones with a name or number above. */
  list: Placed[];
  taxes: boolean;
  onAsk: (id: string) => void;
}) {
  const { data, placed, list, taxes } = props;
  const box = useRef<HTMLDivElement>(null);
  const hatch = useId().replace(/\W/g, "");
  const [width, setWidth] = useState(0);
  const [active, setActive] = useState<number>();
  useEffect(() => {
    const ro = new ResizeObserver(([e]) => e && setWidth(e.contentRect.width));
    if (box.current) ro.observe(box.current);
    return () => ro.disconnect();
  }, []);

  const count = data.watts.length;
  const few = width < 560;
  const step = few ? 10 : 5;
  const big = placed.filter((p) => p.big);
  // Each bar averages several minutes: one by one they would take less than a pixel.
  const bars = Array.from({ length: Math.ceil(count / step) }, (_, b) => {
    const read = Array.from({ length: step }, (_, k) => b * step + k).filter((m) => typeof data.watts[m] === "number");
    if (!read.length) return undefined;
    const mean = (f: (m: number) => number) => read.reduce((n, m) => n + f(m), 0) / read.length;
    const total = mean((m) => data.watts[m]!);
    const uses = big.map((p) => mean(p.at));
    return { total, uses, rest: total - uses.reduce((a, b) => a + b, 0) };
  });
  const { ticks, lo, hi } = ticksFor(
    bars.map((b) => b?.total ?? 0),
    100,
  );
  const rowHeight = few ? 21 : 18;
  const T = list.length > 0 ? 12 + ROWS * rowHeight : 24;
  const B = T + H;
  const priced = data.prices.length > 0;
  const priceTop = B + 28;
  const bottom = priced ? priceTop + PRICES : B;
  const height = bottom + 24;
  const x = (m: number) => LEFT + (m / count) * Math.max(0, width - LEFT - RIGHT);
  const y = (w: number) => T + ((hi - w) / (hi - lo)) * H;
  type Read = NonNullable<(typeof bars)[number]>;
  const area = (from: (b: Read) => number, to: (b: Read) => number, on: (b: Read) => boolean = () => true) =>
    bars
      .map((b, i) => {
        if (!b || !on(b)) return "";
        const [a, z] = [x(i * step), x(Math.min(count, (i + 1) * step)) + 0.3];
        return `M${a.toFixed(1)},${y(from(b)).toFixed(1)}V${y(to(b)).toFixed(1)}H${z.toFixed(1)}V${y(from(b)).toFixed(1)}Z`;
      })
      .join("");
  // Two appliances at once are the same color: a thin line keeps them apart.
  const gap = ((hi - lo) / H) * 1.5;

  // The ones that used the most choose their place first; a name without room is left to the list.
  const rows: [number, number][][] = Array.from({ length: ROWS }, () => []);
  const labels = list
    .map((p, i) => ({ p, i }))
    .sort((a, b) => b.p.use.kwh - a.p.use.kwh)
    .flatMap(({ p, i }) => {
      const text = few ? String(i + 1) : name(p.use);
      const w = few ? 20 : textWidth(text);
      const end = p.use.first + p.use.watts.length;
      const center = x((p.use.first + end) / 2);
      const left = Math.max(LEFT, Math.min(width - w - 2, center - w / 2));
      const space = few ? 1 : 8;
      const row = rows.findIndex((r) => r.every(([a, b]) => left > b + space || left + w < a - space));
      if (row < 0) return [];
      rows[row]!.push([left, left + w]);
      const peak = Math.max(0, ...bars.slice(Math.floor(p.use.first / step), Math.ceil(end / step)).map((b) => b?.total ?? 0));
      return { p, text, w, center, left, y: T - 10 - row * rowHeight, peak };
    });

  const price = (p: PowerDay["prices"][number]) => (taxes ? p.price : p.price_base);
  const most = Math.max(0.05, ...data.prices.map(price));
  const least = Math.min(0, ...data.prices.map(price));
  const py = (v: number) => priceTop + ((most - v) / (most - least)) * PRICES;
  const start = Date.parse(data.from);
  const time = (m: number) => fmt.hour(new Date(start + m * MINUTE).toISOString(), data.timezone);
  const hours = Array.from({ length: Math.ceil(count / 60) }, (_, h) => h * 60).filter(
    (_, h) => h % (width < 500 ? 6 : 3) === 0,
  );

  const watts = active === undefined ? undefined : data.watts[active];
  const now = active === undefined ? undefined : data.prices.find((p) => Date.parse(p.at) === start + Math.floor(active / 60) * 60 * MINUTE);
  const round = (w: number) => fmt.watts(Math.round(w));
  let on: [string, number][] = [];
  if (active !== undefined && typeof watts === "number") {
    on = placed
      .map((p): [string, number] => [name(p.use, t("Sin identificar")), p.at(active)])
      .filter(([, w]) => w >= 1)
      .sort((a, b) => b[1] - a[1]);
    on.push([t("Resto de la casa"), watts - on.reduce((n, [, w]) => n + w, 0)]);
  }
  const priceText =
    now && `${fmt.price(price(now))} €/kWh${now.band ? `, ${t("franja {0}", bandName(now.band).toLowerCase())}` : ""}`;
  const wattsText = typeof watts === "number" ? round(watts) : t("Sin lecturas");
  const move = (d: number) => setActive((a) => Math.min(count - 1, Math.max(0, (a ?? (d > 0 ? -d : count)) + d)));
  const point = (e: React.PointerEvent<HTMLDivElement>) => {
    const px = e.clientX - e.currentTarget.getBoundingClientRect().left;
    const m = Math.floor(((px - LEFT) / (width - LEFT - RIGHT)) * count);
    setActive(Math.min(count - 1, Math.max(0, m)));
  };

  return (
    <>
      <div className="readout">
        {active === undefined ? (
          <p className="muted small">{t("Toca la gráfica para ver qué estaba encendido y a qué precio.")}</p>
        ) : (
          <>
            <p>
              <strong>{wattsText}</strong> <span className="muted">{t("a las {0}", time(active))}</span>
              {priceText && (
                <span className="muted">
                  {" · "}
                  <i className={`swatch ${now!.band ?? "fixed-price"}`} /> {priceText}
                </span>
              )}
            </p>
            <p className="small">
              {on.map(([text, w], i) => (
                <span key={i}>
                  {i > 0 && " · "}
                  {text} <b>{round(w)}</b>
                </span>
              ))}
            </p>
          </>
        )}
      </div>
      <div
        ref={box}
        className="plot"
        style={{ minHeight: height }}
        tabIndex={0}
        {...slider(
          t("Potencia y aparatos"),
          active,
          count,
          active === undefined
            ? undefined
            : [`${time(active)}: ${wattsText}`, priceText, ...on.map(([text, w]) => `${text} ${round(w)}`)]
                .filter(Boolean)
                .join(". "),
        )}
        onPointerMove={point}
        onPointerDown={point}
        // After a touch, what was read stays.
        onPointerLeave={(e) => e.pointerType === "mouse" && setActive(undefined)}
        onBlur={() => setActive(undefined)}
        onKeyDown={(e) => {
          if (e.key === "ArrowRight") move(5);
          else if (e.key === "ArrowLeft") move(-5);
          else if (e.key === "Home") setActive(0);
          else if (e.key === "End") setActive(count - 1);
          else return;
          e.preventDefault();
        }}
      >
        {width > 0 && (
          <svg width={width} height={height} aria-hidden="true">
            <defs>
              <pattern id={hatch} width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
                <rect width="2.2" height="6" className="hatch" />
              </pattern>
            </defs>
            {ticks.map((w) => (
              <g key={w}>
                <line x1={LEFT} x2={width} y1={y(w)} y2={y(w)} className="grid" />
                <text x={LEFT - 8} y={y(w) + 4} textAnchor="end">
                  {w.toLocaleString(LOCALE)}
                </text>
              </g>
            ))}
            <text x={LEFT - 8} y={T - 12} textAnchor="end">
              W
            </text>
            <path d={area(() => 0, (b) => b.rest)} className="use-rest" />
            {big.map((p, i) => {
              const base = (b: Read) => b.rest + b.uses.slice(0, i).reduce((a, c) => a + c, 0);
              return (
                <path
                  key={i}
                  d={area(
                    (b) => base(b) + gap,
                    (b) => base(b) + Math.max(b.uses[i]!, gap * 2),
                    (b) => b.uses[i]! > 0,
                  )}
                  className={unsure(p.use) ? `use-${p.use.state}` : "use-sure"}
                  fill={p.use.state === "unknown" ? `url(#${hatch})` : undefined}
                />
              );
            })}
            {labels.map((l) => (
              <line key={l.p.use.first + l.text} x1={l.center} x2={l.center} y1={l.y + 4} y2={y(l.peak) - 3} className="cross" />
            ))}
            {labels.map((l) => {
              const id = unsure(l.p.use) ? l.p.use.activation : null;
              return (
                <g
                  key={l.p.use.first + l.text}
                  className={id ? "use-name ask-use" : "use-name"}
                  onClick={id ? () => props.onAsk(id) : undefined}
                >
                  {few && <circle cx={l.left + 10} cy={l.y - 4} r={9.5} />}
                  <text x={few ? l.left + 10 : l.left} y={l.y} textAnchor={few ? "middle" : "start"}>
                    {l.text}
                  </text>
                </g>
              );
            })}
            {priced && (
              <>
                <text x={LEFT} y={priceTop - 8}>
                  {t("Precio (€/kWh)")}
                </text>
                <text x={LEFT - 8} y={priceTop + 8} textAnchor="end">
                  {fmt.kwh(most)}
                </text>
                <text x={LEFT - 8} y={py(0)} textAnchor="end">
                  0
                </text>
                {data.prices.map((p) => {
                  const m = (Date.parse(p.at) - start) / MINUTE;
                  const v = price(p);
                  return (
                    <rect
                      key={p.at}
                      x={x(m) + 1}
                      y={py(Math.max(0, v))}
                      width={Math.max(1, x(m + 60) - x(m) - 2)}
                      height={Math.max(1, Math.abs(py(v) - py(0)))}
                      rx={2}
                      className={`bar ${p.band ?? "fixed-price"}`}
                    />
                  );
                })}
              </>
            )}
            {hours.map((m) => (
              <text key={m} x={x(m)} y={height - 6} textAnchor="middle">
                {time(m).slice(0, 2)}
              </text>
            ))}
            {active !== undefined && <line x1={x(active)} x2={x(active)} y1={T - 6} y2={bottom} className="cross now" />}
          </svg>
        )}
      </div>
    </>
  );
}
