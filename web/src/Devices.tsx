import { type DeviceUsage, type DevicesUsage, type Total, applianceNames, fmt } from "./api";
import { type Bar, BarChart } from "./Chart";
import { amounts } from "./Consumption";
import { PeriodHeader, title, usePeriod } from "./Period";
import { useLoad } from "./ui";

const MINUTE = 60_000;
const EMPTY: Total = { kwh: 0, cost: 0, cost_base: 0, estimated: false, kwh_without_price: 0, hours: 0 };
const pct = new Intl.NumberFormat("es-ES", { style: "percent", maximumFractionDigits: 0 });

export function Devices({ taxes }: { taxes: boolean }) {
  const period = usePeriod();
  const { data, error } = useLoad<DevicesUsage>(`/energy/devices?${period.query}`, MINUTE);
  if (!data) return <section className="panel">{error ?? "Cargando dispositivos…"}</section>;
  const show = amounts(taxes);
  return (
    <section className="panel">
      <PeriodHeader heading="Por dispositivos" period={period} today={data.today} first={data.first} />
      {error && <p className="note bad">⚠ {error}</p>}
      {data.devices.length === 0 ? (
        <p className="empty-state">
          Ningún medidor muestra su consumo por separado en este periodo. En <a href="#/ajustes">Ajustes</a>, marca como
          «Excluida de la suma total» la pinza que mida una línea o un aparato.
        </p>
      ) : (
        <ul className="devices">
          {data.devices.map((d) => (
            <li key={d.id}>
              <details>
                <summary>
                  <Usage name={d.name || d.id} t={d.total} house={data.total} show={show} />
                  <Notes d={d} />
                </summary>
                <BarChart
                  title={`${d.name || d.id}: consumo por ${{ day: "horas", month: "días", year: "meses" }[data.view]} (kWh)`}
                  caption
                  bars={bars(d, data, show)}
                  format={fmt.kwh}
                  unit="kWh"
                  extraName="Coste"
                />
              </details>
            </li>
          ))}
          <li className="rest">
            <Usage name="Resto de la casa" t={data.rest} house={data.total} show={show} />
          </li>
        </ul>
      )}
      {data.devices.length > 0 && data.total.kwh_without_price > 0 && (
        <p className="muted small">Faltan precios para parte de este consumo.</p>
      )}
    </section>
  );
}

function Usage(props: { name: string; t: Total; house: Total; show: ReturnType<typeof amounts> }) {
  const { t, house } = props;
  const share = house.kwh > 0 ? Math.min(1, t.kwh / house.kwh) : 0;
  return (
    <>
      <span className="usage">
        <strong>{props.name}</strong>
        <span>{fmt.kwh(t.kwh)} kWh</span>
        <span>{t.kwh > 0 && t.kwh_without_price >= t.kwh ? "sin precio" : fmt.eur(props.show.net(t))}</span>
        <span className="muted">{pct.format(share)}</span>
      </span>
      <span className="track" aria-hidden="true">
        <span style={{ width: `${share * 100}%` }} />
      </span>
    </>
  );
}

function Notes({ d }: { d: DeviceUsage }) {
  const list = [
    d.power && `Ahora: ${fmt.watts(d.power.watts)}`,
    applianceNames(d.appliances),
    d.since && `Medido desde el ${fmt.when(d.since)}`,
    !d.active && "Ya no se mide por separado",
  ].filter(Boolean);
  return <span className="muted small">{list.join(" · ")}</span>;
}

function bars(d: DeviceUsage, data: DevicesUsage, show: ReturnType<typeof amounts>): Bar[] {
  const seen = new Set<string>();
  return data.slots.map((slot) => {
    const t = d.series[slot] ?? EMPTY;
    let [key, label] = [fmt.day(slot.slice(0, 10)), String(Number(slot.slice(8, 10)))];
    if (data.view === "year") [key, label] = [title(slot, "month"), title(slot, "month").slice(0, 3)];
    if (data.view === "day") {
      key = fmt.hour(slot, data.timezone);
      label = key.slice(0, 2);
      if (seen.has(key)) key += " (repetida)";
      seen.add(key);
    }
    return { key, label, value: t.kwh, extra: show.detail(t) };
  });
}
