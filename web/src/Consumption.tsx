import { type Energy, type History, type Shelly, type Total, fmt } from "./api";
import { Activations } from "./Activations";
import { type Bar, BarChart } from "./Chart";
import { Devices } from "./Devices";
import { PeriodHeader, title, usePeriod } from "./Period";
import { PowerChart } from "./PowerChart";
import { Standby } from "./Standby";
import { useLoad } from "./ui";

const MINUTE = 60_000;

export const amounts = (taxes: boolean) => {
  const net = (t: Total) => (taxes ? t.cost : t.cost_base);
  return {
    net,
    taxes: (t: Total) => `${taxes ? "incluye" : "más"} ${fmt.eur(t.cost - t.cost_base)} de impuestos`,
    detail: (t: Total) =>
      `${t.kwh_without_price > 0 ? "sin precio" : fmt.eur(net(t))}${t.estimated ? " (estimado)" : ""}`,
  };
};

export function Consumption({ taxes }: { taxes: boolean }) {
  const { data, error } = useLoad<Energy>("/energy", MINUTE);
  const { data: shelly } = useLoad<Shelly>("/shelly", MINUTE);
  if (!data || !shelly) return <section className="panel">{error ?? "Cargando consumo…"}</section>;
  const show = amounts(taxes);
  const mains = shelly.meters.filter((m) => !m.excluded);
  const failed = mains.find((m) => m.last_poll_error);
  return (
    <>
      <section className="panel">
        <h2>Tu consumo</h2>
        {mains.length === 0 && (
          <p className="muted">
            No hay ningún medidor que sume al total de la casa. <a href="#/ajustes">Revisar los medidores</a>
          </p>
        )}
        {failed && <p className="note bad">⚠ Última lectura fallida: {failed.last_poll_error}</p>}
        <dl className="facts">
          <div>
            <dt>Potencia</dt>
            <dd>{data.power ? fmt.watts(data.power.watts) : "—"}</dd>
            <dd className="muted">{data.power && fmt.when(data.power.at)}</dd>
          </div>
          {(["today", "month"] as const).map((k) => (
            <div key={k}>
              <dt>{k === "today" ? "Hoy" : "Este mes"}</dt>
              <dd>{fmt.eur(show.net(data[k]))}</dd>
              <dd className="muted">{fmt.kwh(data[k].kwh)} kWh</dd>
              <dd className="muted">{show.taxes(data[k])}</dd>
            </div>
          ))}
        </dl>
        <p className="muted small">
          Solo energía, {taxes ? "con" : "sin"} impuestos. No incluye potencia contratada ni alquiler del contador.
        </p>
      </section>
      <Devices taxes={taxes} />
      <Activations />
      {mains.length > 0 && <Standby taxes={taxes} />}
      <HistoryPanel taxes={taxes} />
    </>
  );
}

function HistoryPanel({ taxes }: { taxes: boolean }) {
  const period = usePeriod();
  const { data, error } = useLoad<History>(`/energy/history?${period.query}`, MINUTE);
  // Al cambiar de vista o fecha, los datos anteriores siguen un momento en pantalla.
  const kind = data && ("hours" in data ? "day" : "days" in data ? "month" : "year");
  if (!data || !kind) return <section className="panel">{error ?? "Cargando histórico…"}</section>;

  const show = amounts(taxes);
  const bar = (key: string, label: string, t: Total): Bar => ({ key, label, value: t.kwh, extra: show.detail(t) });
  let bars: Bar[];
  if ("hours" in data) {
    const seen = new Set<string>();
    bars = data.hours.map((h) => {
      const label = fmt.hour(h.at, data.timezone);
      const key = seen.has(label) ? `${label} (repetida)` : label;
      seen.add(label);
      return bar(key, label.slice(0, 2), h.total);
    });
  } else if ("days" in data) {
    bars = data.days.map((d) => bar(fmt.day(d.date), String(Number(d.date.slice(8))), d.total));
  } else {
    bars = data.months.map((m) => bar(title(m.date, "month"), title(m.date, "month").slice(0, 3), m.total));
  }
  const unit = { day: "horas", month: "días", year: "meses" }[kind];

  return (
    <section className="panel">
      <PeriodHeader heading="Histórico" period={period} today={data.today} first={data.first} />
      {error && <p className="note bad">⚠ {error}</p>}
      {bars.length > 0 ? (
        <>
          <p>
            <strong>{fmt.eur(show.net(data.total))}</strong> · {fmt.kwh(data.total.kwh)} kWh ·{" "}
            <span className="muted">{show.taxes(data.total)}</span>
          </p>
          <BarChart
            title={`Consumo por ${unit} (kWh)`}
            caption
            bars={bars}
            format={fmt.kwh}
            unit="kWh"
            extraName="Coste"
          />
          {data.total.kwh_without_price > 0 && (
            <p className="muted small">Faltan precios para {fmt.kwh(data.total.kwh_without_price)} kWh.</p>
          )}
        </>
      ) : (
        <p className="empty-state">
          {"samples" in data && data.samples.length > 0
            ? "El primer consumo aparece tras dos lecturas, en unos 5 o 10 minutos."
            : "No hay consumo guardado en este periodo."}
        </p>
      )}
      {"samples" in data && data.samples.length > 0 && (
        <PowerChart samples={data.samples} from={data.from} to={data.to} timezone={data.timezone} />
      )}
    </section>
  );
}
