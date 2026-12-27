import { useEffect, useRef, useState } from "react";
import type { Band } from "./api";

export const BANDS: [Band, string][] = [
  ["low", "Barata"],
  ["mid", "Media"],
  ["high", "Cara"],
];
export const bandName = (b: Band) => BANDS.find(([k]) => k === b)![1];

export interface Bar {
  key: string;
  label: string;
  /** Etiqueta para pantallas estrechas. */
  narrow?: string;
  value: number;
  /** Segunda línea del detalle y columna extra de la tabla. */
  extra?: string;
  current?: boolean;
  band?: Band;
  /** Otra medida del mismo momento, con su propia escala. Falta si no hay datos. */
  also?: number;
  /** Raya vertical antes de la barra. */
  divider?: boolean;
}

const H = 220;
const TOP = 22;
const BOTTOM = 24;
const LEFT = 44;
/** Alto de la gráfica de debajo y de su título. */
const ALSO = 56;
const ALSO_TITLE = 26;

/** Paso "redondo" para unas cuatro líneas de referencia. */
function step(range: number) {
  const raw = range / 4;
  const pow = 10 ** Math.floor(Math.log10(raw));
  return ([1, 2, 2.5, 5, 10].find((m) => m * pow >= raw) ?? 10) * pow;
}

/**
 * Escala que incluye el cero. `unit` es el máximo si todos los valores son cero.
 * Con `atLeast` el eje llega siempre hasta ahí, para poder comparar unos días con otros.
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
 * Una gráfica se recorre con las flechas, como un control deslizante: así un lector de pantalla dice cada valor.
 * Con `img` ni recibiría las flechas ni leería lo que cambia.
 */
export const slider = (title: string, active: number | undefined, count: number, text?: string, more?: string) =>
  ({
    role: "slider",
    "aria-label": title,
    "aria-valuemin": 1,
    "aria-valuemax": Math.max(1, count),
    "aria-valuenow": (active ?? 0) + 1,
    "aria-valuetext": text ?? `Flechas para recorrer los ${count} valores.${more ? ` ${more}` : ""}`,
  }) as const;

export function BarChart(props: {
  title: string;
  bars: Bar[];
  format: (n: number) => string;
  unit: string;
  extraName?: string;
  /** Una etiqueta cada tantas barras, o `given` para poner las que no estén vacías. */
  labelEvery?: number | "given";
  /** Muestra el título encima. */
  caption?: boolean;
  /** Alto mínimo del eje vertical. */
  atLeast?: number;
  /** Línea de puntos a esta altura. */
  reference?: number;
  /** Otra gráfica pequeña debajo, con las mismas horas y su propia escala, con los valores de `also`. */
  also?: { name: string; unit: string; format: (n: number) => string; atLeast?: number };
  /** Nombre de la marca de la barra actual. */
  here?: string;
  /** Con `false`, la leyenda no lleva el intervalo de valores. */
  legendRange?: boolean;
  /** Abre el día de una barra: clic, Intro o segundo toque. */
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
  const tick = new Intl.NumberFormat("es-ES", { maximumFractionDigits: 3 });

  const path = (i: number, y0: number, y1: number) => {
    const r = Math.min(4, bw / 2, Math.abs(y0 - y1));
    const s = y1 <= y0 ? 1 : -1;
    const l = x(i);
    return `M${l},${y0}V${y1 + s * r}Q${l},${y1} ${l + r},${y1}H${l + bw - r}Q${l + bw},${y1} ${l + bw},${y1 + s * r}V${y0}Z`;
  };
  /** Barra bajo el puntero. */
  const at = (e: React.MouseEvent<HTMLElement>) => {
    const i = Math.floor((e.clientX - e.currentTarget.getBoundingClientRect().left - LEFT) / band);
    return i >= 0 && i < bars.length ? i : undefined;
  };
  // Con el dedo, el primer toque enseña el detalle y el segundo abre.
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
      b.band && `franja ${bandName(b.band).toLowerCase()}`,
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
        {...slider(props.title, active, bars.length, shown && spoken(shown), props.onPick && "Intro abre el día.")}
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
                  className={`bar ${b.band ?? ""} ${active !== undefined && i !== active ? "dim" : ""}`}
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
                  {props.also!.name}, máx. {props.also!.format(most)} {props.also!.unit}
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
                  {props.here ?? "Ahora"}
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
            {shown.band && <span>Franja {bandName(shown.band).toLowerCase()}</span>}
            {shown.extra && <span>{shown.extra}</span>}
            {most > 0 && shown.also !== undefined && (
              <span>
                {props.also!.name}: {alsoText(shown)}
                {shown.current && " hasta ahora"}
              </span>
            )}
            {props.onPick && <span>Pulsa para abrir el día</span>}
          </div>
        )}
      </div>
      <details>
        <summary>Ver tabla</summary>
        <table>
          <caption>{props.title}</caption>
          <thead>
            <tr>
              <th scope="col">Cuándo</th>
              <th scope="col">{unit}</th>
              {legend.length > 0 && <th scope="col">Franja</th>}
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
