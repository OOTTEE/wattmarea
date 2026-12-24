import { useEffect, useRef, useState } from "react";

export interface Bar {
  key: string;
  label: string;
  value: number;
  /** Segunda línea del detalle y columna extra de la tabla. */
  extra?: string;
  current?: boolean;
}

const H = 220;
const TOP = 22;
const BOTTOM = 24;
const LEFT = 44;

/** Paso "redondo" para unas cuatro líneas de referencia. */
function step(range: number) {
  const raw = range / 4;
  const pow = 10 ** Math.floor(Math.log10(raw));
  return ([1, 2, 2.5, 5, 10].find((m) => m * pow >= raw) ?? 10) * pow;
}

export function BarChart(props: {
  title: string;
  bars: Bar[];
  format: (n: number) => string;
  unit: string;
  extraName?: string;
  labelEvery?: number;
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

  const max = Math.max(0, ...bars.map((b) => b.value));
  const min = Math.min(0, ...bars.map((b) => b.value));
  const st = step(max - min || 1);
  const hi = Math.ceil(max / st - 1e-9) * st || st;
  const lo = Math.floor(min / st + 1e-9) * st;
  const ticks = Array.from({ length: Math.round((hi - lo) / st) + 1 }, (_, i) => lo + i * st);
  const y = (v: number) => TOP + ((hi - v) / (hi - lo)) * (H - TOP - BOTTOM);
  const band = Math.max(0, width - LEFT) / Math.max(1, bars.length);
  const bw = Math.max(1, Math.min(24, band - 2));
  const x = (i: number) => LEFT + band * i + (band - bw) / 2;
  const every = (props.labelEvery ?? 1) * (band * (props.labelEvery ?? 1) < 34 ? 2 : 1);
  const tick = new Intl.NumberFormat("es-ES", { maximumFractionDigits: 3 });

  const path = (i: number, v: number) => {
    const [y0, y1] = [y(0), y(v)];
    const r = Math.min(4, bw / 2, Math.abs(y0 - y1));
    const s = y1 <= y0 ? 1 : -1;
    const l = x(i);
    return `M${l},${y0}V${y1 + s * r}Q${l},${y1} ${l + r},${y1}H${l + bw - r}Q${l + bw},${y1} ${l + bw},${y1 + s * r}V${y0}Z`;
  };
  const move = (d: number) => setActive((a) => Math.min(bars.length - 1, Math.max(0, (a ?? (d > 0 ? -1 : bars.length)) + d)));
  const shown = active === undefined ? undefined : bars[active];
  const now = bars.findIndex((b) => b.current);

  return (
    <figure className="chart">
      <div
        ref={box}
        className="plot"
        tabIndex={0}
        role="img"
        aria-label={`${props.title}. Los valores están en la tabla.`}
        onPointerMove={(e) => {
          const px = e.clientX - e.currentTarget.getBoundingClientRect().left - LEFT;
          const i = Math.floor(px / band);
          setActive(i >= 0 && i < bars.length ? i : undefined);
        }}
        onPointerLeave={() => setActive(undefined)}
        onBlur={() => setActive(undefined)}
        onKeyDown={(e) => {
          if (e.key === "ArrowRight") move(1);
          else if (e.key === "ArrowLeft") move(-1);
          else return;
          e.preventDefault();
        }}
      >
        {width > 0 && (
          <svg width={width} height={H} aria-hidden="true">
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
                <path
                  d={path(i, b.value)}
                  className={`bar ${now >= 0 && i !== now ? "soft" : ""} ${i === active ? "active" : ""}`}
                />
                {i % every === 0 && (
                  <text x={x(i) + bw / 2} y={H - 6} textAnchor="middle">
                    {b.label}
                  </text>
                )}
              </g>
            ))}
          </svg>
        )}
        {shown && active !== undefined && (
          <div
            className="tip"
            style={{
              left: Math.min(Math.max(x(active) + bw / 2, 70), Math.max(70, width - 70)),
              top: Math.max(0, y(Math.max(0, shown.value)) - 62),
            }}
          >
            <strong>
              {format(shown.value)} {unit}
            </strong>
            <span>{shown.key}</span>
            {shown.extra && <span>{shown.extra}</span>}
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
              {props.extraName && <th scope="col">{props.extraName}</th>}
            </tr>
          </thead>
          <tbody>
            {bars.map((b) => (
              <tr key={b.key}>
                <th scope="row">{b.key}</th>
                <td>{format(b.value)}</td>
                {props.extraName && <td>{b.extra}</td>}
              </tr>
            ))}
          </tbody>
        </table>
      </details>
    </figure>
  );
}
