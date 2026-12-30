import { APPLIANCES, type DeviceUsage, type DevicesUsage, type Total, applianceNames, fmt } from "./api";
import { type Bar, BarChart } from "./Chart";
import { amounts } from "./Consumption";
import { title, type usePeriod } from "./Period";
import { useLoad } from "./ui";
import { LOCALE, t } from "./i18n";

const MINUTE = 60_000;
const EMPTY: Total = { kwh: 0, cost: 0, cost_base: 0, fixed: 0, estimated: false, kwh_without_price: 0, hours: 0 };
/** Below this share of the total, or 10 Wh, it is grouped with the others that barely use anything. */
const LITTLE = 0.01;
const pct = new Intl.NumberFormat(LOCALE, { style: "percent", maximumFractionDigits: 0 });

/** Where the usage goes in the period chosen above. */
export function Devices({ taxes, period }: { taxes: boolean; period: ReturnType<typeof usePeriod> }) {
  const { data, error } = useLoad<DevicesUsage>(`/energy/devices?${period.query}`, MINUTE);
  if (!data) return <section className="panel">{error ?? t("Cargando dispositivos…")}</section>;
  const show = amounts(taxes);
  const little = data.devices.filter((d) => d.total.kwh < Math.max(0.01, data.total.kwh * LITTLE));
  // Grouping a single one saves nothing.
  const grouped = little.length > 1 ? little : [];
  const row = (d: DeviceUsage) => <Row key={d.id} d={d} data={data} show={show} />;
  return (
    <section className="panel">
      <h2>{t("En qué se va")}</h2>
      {error && <p className="note bad">⚠ {error}</p>}
      {data.devices.length === 0 ? (
        <p className="empty-state">
          {t("Ningún medidor muestra su consumo por separado en este periodo. En")}{" "}<a href="#/ajustes">{t("Ajustes")}</a>{t(", marca como «Excluida de la suma total» la pinza que mida una línea o un aparato.")}
        </p>
      ) : (
        <ul className="devices">
          {data.devices.filter((d) => !grouped.includes(d)).map(row)}
          {grouped.length > 0 && (
            <li>
              <details>
                <summary>
                  <Usage
                    name={t("{0} con poco o ningún consumo", grouped.length)}
                    total={sum(grouped.map((d) => d.total))}
                    house={data.total}
                    show={show}
                  />
                  <span className="muted small">{grouped.map((d) => d.name || d.id).join(", ")}</span>
                </summary>
                <ul className="devices">{grouped.map(row)}</ul>
              </details>
            </li>
          )}
          <li className="rest">
            <Usage name={t("Resto de la casa")} total={data.rest} house={data.total} show={show} />
          </li>
        </ul>
      )}
      {data.devices.length > 0 && data.total.kwh_without_price > 0 && (
        <p className="muted small">{t("Faltan precios para parte de este consumo.")}</p>
      )}
      {data.devices.some((d) => d.uses) && (
        <p className="muted small">
          {t("Los detectados cuentan solo lo que confirmas o se reconoce con seguridad, y sus momentos de más de 300 W: su gasto real es algo mayor. Lo demás queda en «Resto de la casa».")}
        </p>
      )}
    </section>
  );
}

const sum = (list: Total[]) =>
  list.reduce(
    (a, t) => ({
      kwh: a.kwh + t.kwh,
      cost: a.cost + t.cost,
      cost_base: a.cost_base + t.cost_base,
      fixed: a.fixed + t.fixed,
      estimated: a.estimated || t.estimated,
      kwh_without_price: a.kwh_without_price + t.kwh_without_price,
      hours: Math.max(a.hours, t.hours),
    }),
    EMPTY,
  );

function Row({ d, data, show }: { d: DeviceUsage; data: DevicesUsage; show: ReturnType<typeof amounts> }) {
  return (
    <li>
      <details>
        <summary>
          <Usage name={d.name || d.id} total={d.total} house={data.total} show={show} />
          <Notes d={d} show={show} />
        </summary>
        <BarChart
          title={t("{0}: consumo {1} (kWh)", d.name || d.id, { day: t("por horas"), month: t("por días"), year: t("por meses") }[data.view])}
          caption
          bars={bars(d, data, show)}
          format={fmt.kwh}
          unit="kWh"
          extraName={t("Coste")}
        />
      </details>
    </li>
  );
}

function Usage(props: { name: string; total: Total; house: Total; show: ReturnType<typeof amounts> }) {
  const { total, house } = props;
  const share = house.kwh > 0 ? Math.min(1, total.kwh / house.kwh) : 0;
  return (
    <>
      <span className="usage">
        <strong>{props.name}</strong>
        <span>{fmt.kwh(total.kwh)} kWh</span>
        <span>{total.kwh > 0 && total.kwh_without_price >= total.kwh ? t("sin precio") : fmt.eur(props.show.net(total))}</span>
        <span className="muted">{pct.format(share)}</span>
      </span>
      <span className="track" aria-hidden="true">
        <span style={{ width: `${share * 100}%` }} />
      </span>
    </>
  );
}

const times = (n: number) => (n === 1 ? t("1 uso") : t("{0} usos", n));

function Notes({ d, show }: { d: DeviceUsage; show: ReturnType<typeof amounts> }) {
  const list = [
    d.uses === 0 && t("Estimado por su ritmo de madrugada"),
    !!d.uses && t("Detectado, consumo estimado · {0}", times(d.uses)),
    d.power && t("Ahora: {0}", fmt.watts(d.power.watts)),
    applianceNames(d.appliances),
    d.since && t("Medido desde el {0}", fmt.when(d.since)),
    !d.active && t("Ya no se mide por separado"),
  ].filter(Boolean);
  return (
    <>
      <span className="muted small">{list.join(" · ")}</span>
      {d.parts.length > 0 && (
        <span className="muted small">
          {t("Dentro, estimado: {0}", d.parts
            .map((p) => `${APPLIANCES[p.kind].toLowerCase()} ${fmt.kwh(p.total.kwh)} kWh, ${fmt.eur(show.net(p.total))} (${times(p.uses)})`)
            .join(" · "))}
        </span>
      )}
    </>
  );
}

function bars(d: DeviceUsage, data: DevicesUsage, show: ReturnType<typeof amounts>): Bar[] {
  const seen = new Set<string>();
  return data.slots.map((slot) => {
    const total = d.series[slot] ?? EMPTY;
    let [key, label] = [fmt.day(slot.slice(0, 10)), String(Number(slot.slice(8, 10)))];
    if (data.view === "year") [key, label] = [title(slot, "month"), title(slot, "month").slice(0, 3)];
    if (data.view === "day") {
      key = fmt.hour(slot, data.timezone);
      label = key.slice(0, 2);
      if (seen.has(key)) key += t(" (repetida)");
      seen.add(key);
    }
    return { key, label, value: total.kwh, extra: show.detail(total) };
  });
}
