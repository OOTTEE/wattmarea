import { type Standby as Data, fmt } from "./api";
import { BarChart } from "./Chart";
import { useLoad } from "./ui";

/** Se calcula con días terminados: basta con mirar de vez en cuando. */
const REFRESH = 10 * 60_000;

export function Standby({ taxes }: { taxes: boolean }) {
  const { data, error } = useLoad<Data>("/energy/standby", REFRESH);
  if (!data) return <section className="panel">{error ?? "Cargando consumo fantasma…"}</section>;
  const year = data.year && (taxes ? data.year.cost : data.year.cost_base);
  return (
    <section className="panel">
      <h2>Consumo fantasma</h2>
      {error && <p className="note bad">⚠ {error}</p>}
      {data.exports ? (
        <p className="empty-state">
          La casa devuelve energía a la red, así que la pinza no mide todo lo que gasta y este dato no se puede calcular.
        </p>
      ) : data.watts === null ? (
        <p className="empty-state">
          Es lo que gasta tu casa cuando no usas nada. El primer dato sale al terminar un día con más de 20 horas de
          lecturas.
        </p>
      ) : (
        <>
          {data.rise && (
            <p className="note bad">
              ⚠ Lleva 3 días más alto: ahora {fmt.watts(data.rise.now)}, antes {fmt.watts(data.rise.before)}.
            </p>
          )}
          <dl className="facts">
            <div>
              <dt>Siempre encendido</dt>
              <dd>{fmt.watts(data.watts)}</dd>
              {data.days_used < data.days_needed && (
                <dd className="muted">
                  Provisional: {data.days_used} de {data.days_needed} días
                </dd>
              )}
            </div>
            <div>
              <dt>Al mes</dt>
              <dd>{year === null ? "—" : fmt.eur(year / 12)}</dd>
              <dd className="muted">{fmt.kwh(data.kwh_year! / 12)} kWh</dd>
            </div>
            <div>
              <dt>Al año</dt>
              <dd>{year === null ? "—" : fmt.eur(year)}</dd>
              <dd className="muted">{fmt.kwh(data.kwh_year!)} kWh</dd>
            </div>
          </dl>
          {data.days.length > 1 && (
            <details>
              <summary>Ver cada día</summary>
              <BarChart
                title="Consumo fantasma de cada día (W)"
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
            Incluye todo lo que está siempre encendido, como el router. Para saber cuánto gasta un aparato, desenchúfalo y
            mira cuánto baja la potencia. Coste estimado con el precio medio reciente, {taxes ? "con" : "sin"} impuestos.
          </p>
        </>
      )}
    </section>
  );
}
