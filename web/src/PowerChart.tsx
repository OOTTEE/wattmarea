import { useEffect, useRef, useState } from "react";
import { fmt } from "./api";
import { slider, ticksFor } from "./Chart";
import { LOCALE, t } from "./i18n";

const H = 200;
const TOP = 12;
const BOTTOM = 24;
const LEFT = 52;
/** More time without readings is drawn as a gap. */
const GAP = 15 * 60_000;

/** A day's power. `from` and `to` are the limits of the day, 23 to 25 hours long. */
export function PowerChart(props: { samples: [string, number][]; from: string; to: string; timezone: string }) {
  const { timezone: tz } = props;
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [active, setActive] = useState<number>();
  useEffect(() => {
    const ro = new ResizeObserver(([e]) => e && setWidth(e.contentRect.width));
    if (box.current) ro.observe(box.current);
    return () => ro.disconnect();
  }, []);
  useEffect(() => setActive(undefined), [props.from]);

  const points = props.samples.map(([at, w]) => ({ at, t: +new Date(at), w }));
  const [t0, t1] = [+new Date(props.from), +new Date(props.to)];
  const { ticks, lo, hi } = ticksFor(
    points.map((p) => p.w),
    100,
  );
  const x = (t: number) => LEFT + ((t - t0) / (t1 - t0)) * (width - LEFT - 6);
  const y = (w: number) => TOP + ((hi - w) / (hi - lo)) * (H - TOP - BOTTOM);
  const line = points
    .map((p, i) => `${i === 0 || p.t - points[i - 1]!.t > GAP ? "M" : "L"}${x(p.t).toFixed(1)},${y(p.w).toFixed(1)}`)
    .join("");
  // An isolated reading between two gaps doesn't form a line: it is marked with a dot.
  const alone = points.filter(
    (p, i) => (i === 0 || p.t - points[i - 1]!.t > GAP) && (i === points.length - 1 || points[i + 1]!.t - p.t > GAP),
  );
  const hours = Array.from({ length: Math.ceil((t1 - t0) / 3_600_000) }, (_, h) => t0 + h * 3_600_000).filter(
    (_, h) => h % (width < 500 ? 6 : 3) === 0,
  );
  const shown = active === undefined ? undefined : points[active];
  const move = (d: number) =>
    setActive((a) => Math.min(points.length - 1, Math.max(0, (a ?? (d > 0 ? -1 : points.length)) + d)));

  return (
    <figure className="chart">
      <figcaption className="muted small">{t("Potencia en cada lectura (W)")}</figcaption>
      <div
        ref={box}
        className="plot"
        style={{ minHeight: H }}
        tabIndex={0}
        {...slider(
          t("Potencia en cada lectura"),
          active,
          points.length,
          shown && `${fmt.hour(shown.at, tz)}: ${fmt.watts(shown.w)}`,
        )}
        onPointerMove={(e) => {
          const px = e.clientX - e.currentTarget.getBoundingClientRect().left;
          let best: number | undefined;
          points.forEach((p, i) => {
            if (best === undefined || Math.abs(x(p.t) - px) < Math.abs(x(points[best]!.t) - px)) best = i;
          });
          setActive(best);
        }}
        onPointerLeave={() => setActive(undefined)}
        onBlur={() => setActive(undefined)}
        onKeyDown={(e) => {
          if (e.key === "ArrowRight") move(1);
          else if (e.key === "ArrowLeft") move(-1);
          else if (e.key === "Home") setActive(0);
          else if (e.key === "End") setActive(points.length - 1);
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
                  {t.toLocaleString(LOCALE)}
                </text>
              </g>
            ))}
            {hours.map((t) => (
              <text key={t} x={x(t)} y={H - 6} textAnchor="middle">
                {fmt.hour(new Date(t).toISOString(), tz).slice(0, 2)}
              </text>
            ))}
            <path d={line} className="line" />
            {alone.map((p) => (
              <circle key={p.at} cx={x(p.t)} cy={y(p.w)} r={3} className="dot" />
            ))}
            {shown && (
              <>
                <line x1={x(shown.t)} x2={x(shown.t)} y1={TOP} y2={H - BOTTOM} className="cross" />
                <circle cx={x(shown.t)} cy={y(shown.w)} r={5} className="dot ring" />
              </>
            )}
          </svg>
        )}
        {shown && (
          <div
            className="tip"
            style={{ left: Math.min(Math.max(x(shown.t), 60), Math.max(60, width - 60)), top: y(shown.w) - 12 }}
          >
            <strong>{fmt.watts(shown.w)}</strong>
            <span>{fmt.hour(shown.at, tz)}</span>
          </div>
        )}
      </div>
      <details>
        <summary>{t("Ver tabla")}</summary>
        <table>
          <caption>{t("Potencia en cada lectura")}</caption>
          <thead>
            <tr>
              <th scope="col">{t("Hora")}</th>
              <th scope="col">{t("Potencia")}</th>
            </tr>
          </thead>
          <tbody>
            {points.map((p) => (
              <tr key={p.at}>
                <th scope="row">{fmt.hour(p.at, tz)}</th>
                <td>{fmt.watts(p.w)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </details>
    </figure>
  );
}
