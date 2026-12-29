import { useEffect, useState } from "react";
import { Question } from "./Activations";
import { advice } from "./advice";
import { useAmounts } from "./Amounts";
import { type BandedPrice, type Energy, type Price, type PriceHistory, type Prices, api, fmt } from "./api";
import { bandName } from "./Chart";
import { MeterWarnings, amounts } from "./Consumption";
import { shift } from "./Period";
import { PriceExplorer, hours } from "./PriceExplorer";
import { useLoad } from "./ui";

const MINUTE = 60_000;
const pct = new Intl.NumberFormat("es-ES", { maximumFractionDigits: 2 });

/** Breakdown of an hour. VAT also applies to the electricity tax. */
function Taxes({ price, etax, vat, included }: { price: Price; etax: number; vat: number; included: boolean }) {
  const total = price.price_kwh - price.base_kwh;
  const electricity = (price.base_kwh * etax) / 100;
  return (
    <details className="taxes">
      <summary>Ver impuestos</summary>
      <dl>
        <div className="total">
          <dt>{included ? "Incluye impuestos" : "Faltan impuestos"}</dt>
          <dd>{fmt.price(total)}</dd>
        </div>
        <div>
          <dt>Impuesto eléctrico ({pct.format(etax)} %)</dt>
          <dd>{fmt.price(electricity)}</dd>
        </div>
        <div>
          <dt>IVA ({pct.format(vat)} %)</dt>
          <dd>{fmt.price(total - electricity)}</dd>
        </div>
        <div>
          <dt>{included ? "Precio sin impuestos" : "Precio con impuestos"}</dt>
          <dd>{fmt.price(included ? price.base_kwh : price.price_kwh)}</dd>
        </div>
      </dl>
    </details>
  );
}

/** Tomorrow's prices, only when needed for the advice: there are no cheap hours left today. */
function useTomorrow(data: Prices | undefined) {
  const [found, setFound] = useState<{ date: string; prices: BandedPrice[] }>();
  const at = data?.current?.starts_at;
  const date = data && shift(data.today.date, "day", 1);
  const needed = !!at && data.tariff !== "fixed" && !data.today.prices.some((p) => p.starts_at >= at && p.band === "low");
  useEffect(() => {
    if (!needed || !date || found?.date === date) return;
    let live = true;
    api<PriceHistory>("GET", `/prices/history?view=day&date=${date}`).then(
      (r) => live && r.days[0] && setFound({ date, prices: r.days[0].prices }),
      // Without them, the advice only looks at today.
      () => {},
    );
    return () => void (live = false);
    // Checked again every hour: they are published in the evening.
  }, [needed, date, at, found?.date]);
  return found?.date === date ? found?.prices : undefined;
}

export function Today() {
  const { taxes, full, select } = useAmounts();
  const { data, error } = useLoad<Prices>("/prices", MINUTE);
  const { data: energy, error: energyError } = useLoad<Energy>("/energy", MINUTE);
  const tomorrow = useTomorrow(data);
  if (!data) return <section className="panel">{error ?? "Cargando precios…"}</section>;

  const { timezone: tz, current } = data;
  const value = (p: Price) => (taxes ? p.price_kwh : p.base_kwh);
  const band = data.today.prices.find((p) => p.starts_at === current?.starts_at)?.band;
  const fixed = data.tariff === "fixed";
  const tip = current && !fixed && advice(data.today.prices, tomorrow, current.starts_at, value, tz);
  const show = amounts(taxes, full);
  const month = new Date(`${data.today.date}T12:00:00Z`).toLocaleDateString("es-ES", { month: "long", timeZone: "UTC" });
  return (
    <>
      <section className="panel answer">
        <div>
          <h2>{tip ? tip.title : "Precio de la luz ahora"}</h2>
          {current ? (
            <p className="price">
              {band && <i className={`swatch ${band}`} />} <strong>{fmt.price(value(current))}</strong> €/kWh, de{" "}
              {hours(current, tz).replace("–", " a ")}
              {band && <span className="sr-only">, franja {bandName(band).toLowerCase()}</span>}
            </p>
          ) : (
            <p className="muted">Todavía no hay precio para esta hora.</p>
          )}
          {tip && <p className="muted">{tip.detail}</p>}
          {current && fixed && <p className="muted">Tu tarifa es de precio fijo: cuesta lo mismo a cualquier hora.</p>}
          {current && <Taxes price={current} etax={data.electricity_tax_pct} vat={data.vat_pct} included={taxes} />}
          {error && <p className="note bad">⚠ {error}</p>}
        </div>
        <div className="spent">
          {energy ? (
            <dl>
              <div>
                <dt>Hoy</dt>
                <dd>
                  {fmt.eur(show.net(energy.today))} <small>{fmt.kwh(energy.today.kwh)} kWh</small>
                </dd>
              </div>
              <div>
                <dt className="capital">{month}</dt>
                <dd>
                  {fmt.eur(show.net(energy.month))} <small>{fmt.kwh(energy.month.kwh)} kWh</small>
                </dd>
              </div>
              <div>
                <dt>Potencia</dt>
                <dd>
                  {energy.power ? fmt.watts(energy.power.watts) : "—"}{" "}
                  {energy.power && <small>a las {fmt.hour(energy.power.at, tz)}</small>}
                </dd>
              </div>
            </dl>
          ) : (
            <p className="muted">{energyError ?? "Cargando consumo…"}</p>
          )}
          <MeterWarnings />
          {select}
          {full && energy && !energy.contract && (
            <p className="muted small">
              Para sumar la parte fija faltan los datos de tu contrato. <a href="#/factura">Ponerlos en Factura</a>
            </p>
          )}
        </div>
      </section>
      <section className="panel">
        <PriceExplorer taxes={taxes} today={data.today.date} current={current?.starts_at} />
      </section>
      <Question />
    </>
  );
}
