import { useAmounts } from "./Amounts";
import { type History, type Shelly, type Total, fmt } from "./api";
import { FixedSplit } from "./Bill";
import { type Bar, BarChart } from "./Chart";
import { Devices } from "./Devices";
import { PeriodHeader, title, usePeriod } from "./Period";
import { PowerChart } from "./PowerChart";
import { Standby } from "./Standby";
import { useLoad } from "./ui";

const MINUTE = 60_000;

/** Con `full` se suma la parte fija, que solo llevan los totales de días. */
export const amounts = (taxes: boolean, full = false) => {
  const net = (t: Total) => (taxes ? t.cost : t.cost_base) + (full ? t.fixed : 0);
  return {
    net,
    taxes: (t: Total) => `${taxes ? "Incluye" : "Más"} ${fmt.eur(t.cost - t.cost_base)} de impuestos`,
    detail: (t: Total) =>
      `${t.kwh_without_price > 0 ? "sin precio" : fmt.eur(net(t))}${t.estimated ? " (estimado)" : ""}`,
  };
};

/** Lo que impide medir la casa: ningún medidor en el total, o la última lectura fallida. */
export function MeterWarnings() {
  const { data: shelly } = useLoad<Shelly>("/shelly", MINUTE);
  if (!shelly) return null;
  const mains = shelly.meters.filter((m) => !m.excluded);
  const failed = mains.find((m) => m.last_poll_error);
  return (
    <>
      {mains.length === 0 && (
        <p className="muted small">
          No hay ningún medidor que sume al total de la casa. <a href="#/ajustes">Revisar los medidores</a>
        </p>
      )}
      {failed && <p className="note bad">⚠ Última lectura fallida: {failed.last_poll_error}</p>}
    </>
  );
}

/** Todo el consumo, con un solo periodo para la página. */
export function Consumption() {
  const { taxes, full, select } = useAmounts();
  const period = usePeriod();
  return (
    <>
      <div className="head">
        <h2>Consumo</h2>
        {select}
      </div>
      <MeterWarnings />
      <HistoryPanel taxes={taxes} full={full} period={period} />
      <Devices taxes={taxes} period={period} />
      <Standby taxes={taxes} />
    </>
  );
}

function HistoryPanel({ taxes, full, period }: { taxes: boolean; full: boolean; period: ReturnType<typeof usePeriod> }) {
  const { data, error } = useLoad<History>(`/energy/history?${period.query}`, MINUTE);
  // Al cambiar de vista o fecha, los datos anteriores siguen un momento en pantalla.
  const kind = data && ("hours" in data ? "day" : "days" in data ? "month" : "year");
  if (!data || !kind) return <section className="panel">{error ?? "Cargando histórico…"}</section>;

  const show = amounts(taxes, full);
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
      <PeriodHeader period={period} today={data.today} first={data.first} />
      {error && <p className="note bad">⚠ {error}</p>}
      {bars.length > 0 ? (
        <>
          <div>
            <p className="big">
              {fmt.eur(show.net(data.total))} <small>{fmt.kwh(data.total.kwh)} kWh</small>
            </p>
            <p className="muted small">
              {!full ? (
                <>
                  {show.taxes(data.total)}. Es la energía con sus peajes y cargos, sin potencia contratada, bono social ni
                  contador.
                </>
              ) : data.total.fixed > 0 ? (
                <>
                  Con impuestos y parte fija: potencia, bono social y contador, que se pagan cada día aunque no gastes. No
                  se reparte por horas ni aparatos. <a href="#/factura">Ver la factura</a>
                </>
              ) : (
                <>
                  Para sumar la parte fija faltan los datos de tu contrato. <a href="#/factura">Ponerlos en Factura</a>
                </>
              )}
            </p>
          </div>
          {full && data.total.fixed > 0 && <FixedSplit energy={data.total.cost} fixed={data.total.fixed} />}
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
