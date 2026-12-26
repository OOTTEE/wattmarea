import { useState } from "react";
import { type Price, type Prices, fmt } from "./api";
import { bandName } from "./Chart";
import { Consumption } from "./Consumption";
import { PriceExplorer, hours } from "./PriceExplorer";
import { Tabs, useLoad } from "./ui";

const MINUTE = 60_000;
const TAX_KEY = "wattmarea-taxes";
/** `no` y `yes` son los valores de cuando era un interruptor. */
type Mode = "no" | "yes" | "full";
const savedMode = (): Mode => {
  const v = localStorage.getItem(TAX_KEY);
  return v === "no" || v === "full" ? v : "yes";
};
const pct = new Intl.NumberFormat("es-ES", { maximumFractionDigits: 2 });

/** Desglose de una hora. El IVA se aplica también sobre el impuesto eléctrico. */
function Taxes({ price, etax, vat, included }: { price: Price; etax: number; vat: number; included: boolean }) {
  const total = price.price_kwh - price.base_kwh;
  const electricity = (price.base_kwh * etax) / 100;
  return (
    <dl className="taxes">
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
  );
}

function PricePanel({ taxes }: { taxes: boolean }) {
  const { data, error } = useLoad<Prices>("/prices", MINUTE);
  if (!data) return <section className="panel">{error ?? "Cargando precios…"}</section>;

  const { timezone: tz, current } = data;
  const value = (p: Price) => (taxes ? p.price_kwh : p.base_kwh);
  const band = data.today.prices.find((p) => p.starts_at === current?.starts_at)?.band;
  const label = taxes ? "con impuestos" : "sin impuestos";
  return (
    <section className="panel">
      <div className="now">
        <div>
          <h2>Precio ahora</h2>
          <p className="hero">
            {current ? fmt.price(value(current)) : "—"} <small>€/kWh</small>
          </p>
          {band && (
            <p>
              <i className={`swatch ${band}`} /> Franja {bandName(band).toLowerCase()} de hoy
            </p>
          )}
          <p className="muted">{current ? `${hours(current, tz)}, ${label}` : "Todavía no hay precio para esta hora."}</p>
        </div>
        {current && (
          <Taxes price={current} etax={data.electricity_tax_pct} vat={data.vat_pct} included={taxes} />
        )}
      </div>
      {error && <p className="note bad">⚠ {error}</p>}
      <PriceExplorer taxes={taxes} today={data.today.date} current={current?.starts_at} />
    </section>
  );
}

export function Dashboard() {
  const [mode, setMode] = useState(savedMode);
  const taxes = mode !== "no";
  return (
    <>
      <div className="taxes-switch">
        <Tabs
          label="Importes"
          value={mode}
          onChange={(m) => {
            localStorage.setItem(TAX_KEY, m);
            setMode(m);
          }}
          options={[
            ["no", "Sin impuestos"],
            ["yes", "Con impuestos"],
            ["full", "Coste completo"],
          ]}
        />
      </div>
      <PricePanel taxes={taxes} />
      <Consumption taxes={taxes} full={mode === "full"} />
    </>
  );
}
