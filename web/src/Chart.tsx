import { useEffect, useRef, useState } from "react";
import type { Band } from "./api";
import { LOCALE, t } from "./i18n";

export const BANDS: [Band, string][] = [
  ["low", t("Barata")],
  ["mid", t("Media")],
  ["high", t("Cara")],
];
export const bandName = (b: Band) => BANDS.find(([k]) => k === b)![1];

export interface Bar {
  key: string;
  label: string;
  /** Label for narrow screens. */
  narrow?: string;
  value: number;
  /** Second line of the detail and extra column of the table. */
  extra?: string;
  current?: boolean;
  band?: Band;
  /** A price that is always the same: neither a band nor the color of usage. */
  fixed?: boolean;
  /** Another measure of the same moment, with its own scale. Missing if there is no data. */
  also?: number;
  /** Vertical line before the bar. */
  divider?: boolean;
}

const H = 220;
const TOP = 22;
const BOTTOM = 24;
const LEFT = 44;
/** Height of the chart below and of its title. */
const ALSO = 56;
const ALSO_TITLE = 26;

/** "Round" step for about four reference lines. */
function step(range: number) {
  const raw = range / 4;
  const pow = 10 ** Math.floor(Math.log10(raw));
  return ([1, 2, 2.5, 5, 10].find((m) => m * pow >= raw) ?? 10) * pow;
}

/**
 * Scale that includes zero. `unit` is the maximum if every value is zero.
 * With `atLeast` the axis always reaches that far, to be able to compare days with each other.
 */
export function ticksFor(values: number[], unit = 1, atLeast = 0) {
  const max = Math.max(atLeast, ...values);
  const min = Math.min(0, ...values);
  const st = atLeast > 0 && max === atLeast ? atLeast / 5 : step(max - min || unit);
  const lo = Math.floor(min / st + 1e-9) * st;
  const hi = Math.max(Math.ceil(max / st - 1e-9) * st, lo + st);
  return { lo, hi, ticks: Array.from({ length: Math.round((hi - lo) / st) + 1 }, (_, i) => lo + i * st) };
}

/**
 * A chart is navigated with the arrow keys, like a slider: that way a screen reader says each value.
 * With `img` it would neither receive the arrow keys nor read what changes.
 */
export const slider = (title: string, active: number | undefined, count: number, text?: string, more?: string) =>
  ({
    role: "slider",
    "aria-label": title,
    "aria-valuemin": 1,
    "aria-valuemax": Math.max(1, count),
    "aria-valuenow": (active ?? 0) + 1,
    "aria-valuetext": text ?? t("Flechas para recorrer los {0} valores.{1}", count, more ? ` ${more}` : ""),
  }) as const;

export function BarChart(props: {
  title: string;
  bars: Bar[];
  format: (n: number) => string;
  unit: string;
  extraName?: string;
  /** One label every so many bars, or `given` to show the ones that aren't empty. */
  labelEvery?: number | "given";
  /** Shows the title above. */
  caption?: boolean;
  /** Minimum height of the vertical axis. */
  atLeast?: number;
  /** Dotted line at this height. */
  reference?: number;
  /** Another small chart below, with the same hours and its own scale, with the values of `also`. */
  also?: { name: string; unit: string; format: (n: number) => string; atLeast?: number };
  /** Name of the current bar's mark. */
  here?: string;
  /** With `false`, the legend doesn't show the range of values. */
  legendRange?: boolean;
  /** Opens a bar's day: click, Enter or second tap. */
  onPick?: (i: number) => void;
}) {
  const { bars, format, unit } = props;
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [active, setActive] = useState<number>();
  useEffect(() => {
    const ro = new ResizeObserver(([e]) => e && setWidth(e.contentRect.width));
    if (box.current) ro.observe(box.current);
    return () => ro.disconnect();
  }, []);
  useEffect(() => setActive(undefined), [bars.length]);

  const { ticks, lo, hi } = ticksFor([...bars.map((b) => b.value), props.reference ?? 0], 1, props.atLeast);
  const y = (v: number) => TOP + ((hi - v) / (hi - lo)) * (H - TOP - BOTTOM);
  const band = Math.max(0, width - LEFT) / Math.max(1, bars.length);
  const bw = Math.max(1, Math.min(24, band - 2));
  const x = (i: number) => LEFT + band * i + (band - bw) / 2;
  const asked = props.labelEvery === "given" ? 1 : (props.labelEvery ?? 1);
  const every = props.labelEvery === "given" ? 1 : asked * (band * asked < 34 ? 2 : 1);
  const tick = new Intl.NumberFormat(LOCALE, { maximumFractionDigits: 3 });

  const path = (i: number, y0: number, y1: number) => {
    const r = Math.min(4, bw / 2, Math.abs(y0 - y1));
    const s = y1 <= y0 ? 1 : -1;
    const l = x(i);
    return `M${l},${y0}V${y1 + s * r}Q${l},${y1} ${l + r},${y1}H${l + bw - r}Q${l + bw},${y1} ${l + bw},${y1 + s * r}V${y0}Z`;
  };
  /** Bar under the pointer. */
  const at = (e: React.MouseEvent<HTMLElement>) => {
    const i = Math.floor((e.clientX - e.currentTarget.getBoundingClientRect().left - LEFT) / band);
    return i >= 0 && i < bars.length ? i : undefined;
  };
  // With a finger, the first tap shows the detail and the second one opens it.
  const tap = useRef({ touch: false, again: false });
  const most = props.also ? Math.max(0, ...bars.map((b) => b.also ?? 0)) : 0;
  const total = H + (most > 0 ? ALSO_TITLE + ALSO : 0);
  const top = Math.max(most, props.also?.atLeast ?? 0);
  const alsoText = (b: Bar) => (b.also === undefined ? "—" : `${props.also!.format(b.also)} ${props.also!.unit}`);
  const move = (d: number) => setActive((a) => Math.min(bars.length - 1, Math.max(0, (a ?? (d > 0 ? -1 : bars.length)) + d)));
  const shown = active === undefined ? undefined : bars[active];
  const now = bars.findIndex((b) => b.current);
  const spoken = (b: Bar) =>
    [
      `${b.key}: ${format(b.value)} ${unit}`,
      b.band && t("franja {0}", bandName(b.band).toLowerCase()),
      b.extra,
      most > 0 && b.also !== undefined && `${props.also!.name.toLowerCase()} ${alsoText(b)}`,
    ]
      .filter(Boolean)
      .join(", ");

  const legend = BANDS.map(([band, name]) => ({
    band,
    name,
    values: bars.filter((b) => b.band === band).map((b) => b.value),
  })).filter((l) => l.values.length > 0);

  return (
    <figure className="chart">
      {props.caption && <figcaption className="muted small">{props.title}</figcaption>}
      {legend.length > 0 && (
        <ul className="legend">
          {legend.map((l) => (
            <li key={l.band}>
              <i className={`swatch ${l.band}`} /> {l.name}{" "}
              {props.legendRange !== false && (
                <span className="muted">
                  {format(Math.min(...l.values))}–{format(Math.max(...l.values))}
                </span>
              )}
            </li>
          ))}
        </ul>
      )}
      <div
        ref={box}
        className={`plot ${props.onPick ? "pickable" : ""}`}
        tabIndex={0}
        style={{ minHeight: total }}
        {...slider(props.title, active, bars.length, shown && spoken(shown), props.onPick && t("Intro abre el día."))}
        onPointerDown={(e) => {
          const i = at(e);
          tap.current = { touch: e.pointerType === "touch", again: i !== undefined && i === active };
          setActive(i);
        }}
        onPointerMove={(e) => setActive(at(e))}
        onPointerLeave={(e) => e.pointerType !== "touch" && setActive(undefined)}
        onClick={(e) => {
          const i = at(e);
          if (i !== undefined && (!tap.current.touch || tap.current.again)) props.onPick?.(i);
        }}
        onBlur={() => setActive(undefined)}
        onKeyDown={(e) => {
          if (e.key === "ArrowRight") move(1);
          else if (e.key === "ArrowLeft") move(-1);
          else if (e.key === "Home") setActive(0);
          else if (e.key === "End") setActive(bars.length - 1);
          else if (e.key === "Enter" && props.onPick && active !== undefined) props.onPick(active);
          else return;
          e.preventDefault();
        }}
      >
        {width > 0 && (
          <svg width={width} height={total} aria-hidden="true">
            {ticks.map((t) => (
              <g key={t}>
                <line x1={LEFT} x2={width} y1={y(t)} y2={y(t)} className="grid" />
                <text x={LEFT - 8} y={y(t) + 4} textAnchor="end">
                  {tick.format(t)}
                </text>
              </g>
            ))}
            {bars.map((b, i) => (
              <g key={b.key}>
                {b.divider && i > 0 && (
                  <line x1={LEFT + band * i} x2={LEFT + band * i} y1={TOP} y2={H - BOTTOM} className="grid" />
                )}
                <path
                  d={path(i, y(0), y(b.value))}
                  className={`bar ${b.band ?? (b.fixed ? "fixed-price" : "")} ${active !== undefined && i !== active ? "dim" : ""}`}
                />
                {i % every === 0 && b.label && (
                  <text x={x(i) + bw / 2} y={H - 6} textAnchor="middle">
                    {width < 420 ? (b.narrow || b.label) : b.label}
                  </text>
                )}
              </g>
            ))}
            {most > 0 && (
              <g>
                <text x={LEFT} y={H + 16} className="also-title">
                  {t("{0}, máx. {1} {2}", props.also!.name, props.also!.format(most), props.also!.unit)}
                </text>
                {bars.map(
                  (b, i) =>
                    b.also !== undefined && (
                      <path
                        key={b.key}
                        d={path(i, total, total - (Math.max(0, b.also) / top) * ALSO)}
                        className={`bar ${active !== undefined && i !== active ? "dim" : ""}`}
                      />
                    ),
                )}
                <line x1={LEFT} x2={width} y1={total - 0.5} y2={total - 0.5} className="grid" />
              </g>
            )}
            {props.reference !== undefined && (
              <line x1={LEFT} x2={width} y1={y(props.reference)} y2={y(props.reference)} className="reference" />
            )}
            {now >= 0 && (
              <g className="here">
                <line x1={x(now) + bw / 2} x2={x(now) + bw / 2} y1={TOP - 4} y2={y(Math.max(0, bars[now]!.value)) - 3} />
                <text x={Math.min(width - 22, Math.max(LEFT + 22, x(now) + bw / 2))} y={TOP - 9} textAnchor="middle">
                  {props.here ?? t("Ahora")}
                </text>
              </g>
            )}
          </svg>
        )}
        {shown && active !== undefined && (
          <div
            className="tip"
            style={{
              left: Math.min(Math.max(x(active) + bw / 2, 70), Math.max(70, width - 70)),
              top: y(Math.max(0, shown.value)) - 8,
            }}
          >
            <strong>
              {format(shown.value)} {unit}
            </strong>
            <span>{shown.key}</span>
            {shown.band && <span>{t("Franja {0}", bandName(shown.band).toLowerCase())}</span>}
            {shown.extra && <span>{shown.extra}</span>}
            {most > 0 && shown.also !== undefined && (
              <span>
                {props.also!.name}: {alsoText(shown)}
                {shown.current && t(" hasta ahora")}
              </span>
            )}
            {props.onPick && <span>{t("Pulsa para abrir el día")}</span>}
          </div>
        )}
      </div>
      <details>
        <summary>{t("Ver tabla")}</summary>
        <table>
          <caption>{props.title}</caption>
          <thead>
            <tr>
              <th scope="col">{t("Cuándo")}</th>
              <th scope="col">{unit}</th>
              {legend.length > 0 && <th scope="col">{t("Franja")}</th>}
              {props.extraName && <th scope="col">{props.extraName}</th>}
              {most > 0 && <th scope="col">{props.also!.name}</th>}
            </tr>
          </thead>
          <tbody>
            {bars.map((b) => (
              <tr key={b.key}>
                <th scope="row">{b.key}</th>
                <td>{format(b.value)}</td>
                {legend.length > 0 && <td>{b.band && bandName(b.band)}</td>}
                {props.extraName && <td>{b.extra}</td>}
                {most > 0 && <td>{alsoText(b)}</td>}
              </tr>
            ))}
          </tbody>
        </table>
      </details>
    </figure>
  );
}
