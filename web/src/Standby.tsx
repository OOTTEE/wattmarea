import { type Standby as Data, fmt } from "./api";
import { BarChart } from "./Chart";
import { useLoad } from "./ui";
import { t } from "./i18n";

/** Calculated from finished days: checking now and then is enough. */
const REFRESH = 10 * 60_000;

export function Standby({ taxes }: { taxes: boolean }) {
  const { data, error } = useLoad<Data>("/energy/standby", REFRESH);
  if (!data) return <section className="panel">{error ?? t("Cargando consumo fantasma…")}</section>;
  const year = data.year && (taxes ? data.year.cost : data.year.cost_base);
  return (
    <section className="panel">
      <h2>{t("Consumo fantasma")}</h2>
      {error && <p className="note bad">⚠ {error}</p>}
      {data.exports ? (
        <p className="empty-state">
          {t("La casa devuelve energía a la red, así que la pinza no mide todo lo que gasta y este dato no se puede calcular.")}
        </p>
      ) : data.watts === null ? (
        <p className="empty-state">
          {t("Es lo que gasta tu casa cuando no usas nada. El primer dato sale al terminar un día con más de 20 horas de lecturas.")}
        </p>
      ) : (
        <>
          {data.rise && (
            <p className="note bad">
              ⚠ {t("Lleva 3 días más alto: ahora {0}, antes {1}.", fmt.watts(data.rise.now), fmt.watts(data.rise.before))}
            </p>
          )}
          <dl className="facts">
            <div>
              <dt>{t("Siempre encendido")}</dt>
              <dd>{fmt.watts(data.watts)}</dd>
              {data.days_used < data.days_needed && (
                <dd className="muted">
                  {t("Provisional: {0} de {1} días", data.days_used, data.days_needed)}
                </dd>
              )}
            </div>
            <div>
              <dt>{t("Al mes")}</dt>
              <dd>{year === null ? "—" : fmt.eur(year / 12)}</dd>
              <dd className="muted">{fmt.kwh(data.kwh_year! / 12)} kWh</dd>
            </div>
            <div>
              <dt>{t("Al año")}</dt>
              <dd>{year === null ? "—" : fmt.eur(year)}</dd>
              <dd className="muted">{fmt.kwh(data.kwh_year!)} kWh</dd>
            </div>
          </dl>
          {data.days.length > 1 && (
            <details>
              <summary>{t("Ver cada día")}</summary>
              <BarChart
                title={t("Consumo fantasma de cada día (W)")}
                caption
                bars={data.days.map((d) => ({
                  key: fmt.day(d.date),
                  label: String(Number(d.date.slice(8))),
                  value: d.watts,
                }))}
                format={(n) => String(Math.round(n))}
                unit="W"
              />
            </details>
          )}
          <p className="muted small">
            {t("Incluye todo lo que está siempre encendido, como el router. Para saber cuánto gasta un aparato, desenchúfalo y mira cuánto baja la potencia. Coste estimado con el precio medio reciente, {0} impuestos.", taxes ? t("con") : t("sin"))}
          </p>
        </>
      )}
    </section>
  );
}
