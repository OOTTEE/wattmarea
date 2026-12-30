import { useAmounts } from "./Amounts";
import { type EnergyHistory, type Shelly, type Total, fmt } from "./api";
import { FixedSplit } from "./Bill";
import { type Bar, BarChart } from "./Chart";
import { Devices } from "./Devices";
import { PeriodHeader, title, usePeriod } from "./Period";
import { PowerChart } from "./PowerChart";
import { Standby } from "./Standby";
import { useLoad } from "./ui";
import { t } from "./i18n";

const MINUTE = 60_000;

/** With `full` the fixed part is added, which only day totals carry. */
export const amounts = (taxes: boolean, full = false) => {
  const net = (t: Total) => (taxes ? t.cost : t.cost_base) + (full ? t.fixed : 0);
  return {
    net,
    taxes: ({ cost, cost_base }: Total) => {
      const amount = fmt.eur(cost - cost_base);
      return taxes ? t("Incluye {0} de impuestos", amount) : t("Más {0} de impuestos", amount);
    },
    detail: (total: Total) =>
      `${total.kwh_without_price > 0 ? t("sin precio") : fmt.eur(net(total))}${total.estimated ? t(" (estimado)") : ""}`,
  };
};

/** What prevents measuring the home: no meter in the total, or a failed last reading. */
export function MeterWarnings() {
  const { data: shelly } = useLoad<Shelly>("/shelly", MINUTE);
  if (!shelly) return null;
  const mains = shelly.meters.filter((m) => !m.excluded);
  const failed = mains.find((m) => m.last_poll_error);
  return (
    <>
      {mains.length === 0 && (
        <p className="muted small">
          {t("No hay ningún medidor que sume al total de la casa.")}{" "}<a href="#/ajustes">{t("Revisar los medidores")}</a>
        </p>
      )}
      {failed && <p className="note bad">⚠ {t("Última lectura fallida: {0}", failed.last_poll_error)}</p>}
    </>
  );
}

/** All the usage, with a single period for the page. */
export function Consumption() {
  const { taxes, full, select } = useAmounts();
  const period = usePeriod();
  return (
    <>
      <div className="head">
        <h2>{t("Consumo")}</h2>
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
  const { data, error } = useLoad<EnergyHistory>(`/energy/history?${period.query}`, MINUTE);
  // When the view or date changes, the previous data stays on screen for a moment.
  const kind = data && ("hours" in data ? "day" : "days" in data ? "month" : "year");
  if (!data || !kind) return <section className="panel">{error ?? t("Cargando histórico…")}</section>;

  const show = amounts(taxes, full);
  const bar = (key: string, label: string, t: Total): Bar => ({ key, label, value: t.kwh, extra: show.detail(t) });
  let bars: Bar[];
  if ("hours" in data) {
    const seen = new Set<string>();
    bars = data.hours.map((h) => {
      const label = fmt.hour(h.at, data.timezone);
      const key = seen.has(label) ? t("{0} (repetida)", label) : label;
      seen.add(label);
      return bar(key, label.slice(0, 2), h.total);
    });
  } else if ("days" in data) {
    bars = data.days.map((d) => bar(fmt.day(d.date), String(Number(d.date.slice(8))), d.total));
  } else {
    bars = data.months.map((m) => bar(title(m.date, "month"), title(m.date, "month").slice(0, 3), m.total));
  }
  const unit = { day: t("por horas"), month: t("por días"), year: t("por meses") }[kind];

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
                  {t("{0}. Es la energía con sus peajes y cargos, sin potencia contratada, bono social ni contador.", show.taxes(data.total))}
                </>
              ) : data.total.fixed > 0 ? (
                <>
                  {t("Con impuestos y parte fija: potencia, bono social y contador, que se pagan cada día aunque no gastes. No se reparte por horas ni aparatos.")}{" "}<a href="#/factura">{t("Ver la factura")}</a>
                </>
              ) : (
                <>
                  {t("Para sumar la parte fija faltan los datos de tu contrato.")}{" "}<a href="#/factura">{t("Ponerlos en Factura")}</a>
                </>
              )}
            </p>
          </div>
          {full && data.total.fixed > 0 && <FixedSplit energy={data.total.cost} fixed={data.total.fixed} />}
          <BarChart
            title={t("Consumo {0} (kWh)", unit)}
            caption
            bars={bars}
            format={fmt.kwh}
            unit="kWh"
            extraName={t("Coste")}
          />
          {data.total.kwh_without_price > 0 && (
            <p className="muted small">{t("Faltan precios para {0} kWh.", fmt.kwh(data.total.kwh_without_price))}</p>
          )}
        </>
      ) : (
        <p className="empty-state">
          {"samples" in data && data.samples.length > 0
            ? t("El primer consumo aparece tras dos lecturas, en unos 5 o 10 minutos.")
            : t("No hay consumo guardado en este periodo.")}
        </p>
      )}
      {"samples" in data && data.samples.length > 0 && (
        <PowerChart samples={data.samples} from={data.from} to={data.to} timezone={data.timezone} />
      )}
    </section>
  );
}
