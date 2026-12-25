import { useState } from "react";
import { type Price, type Prices, fmt } from "./api";
import { BANDS, type Bar, BarChart } from "./Chart";
import { Consumption } from "./Consumption";
import { Tabs, useLoad } from "./ui";

const MINUTE = 60_000;
const TAX_KEY = "wattmarea-taxes";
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
  const [day, setDay] = useState<"today" | "tomorrow">("today");
  if (!data) return <section className="panel">{error ?? "Cargando precios…"}</section>;

  const { timezone: tz, current } = data;
  const list = data[day].prices;
  const value = (p: Price) => (taxes ? p.price_kwh : p.base_kwh);
  const band = data.today.prices.find((p) => p.starts_at === current?.starts_at)?.band;
  const label = taxes ? "con impuestos" : "sin impuestos";
  const range = (p: Price) => {
    const end = new Date(+new Date(p.starts_at) + p.duration_secs * 1000).toISOString();
    return `${fmt.hour(p.starts_at, tz)}–${fmt.hour(end, tz)}`;
  };
  const sorted = [...list].sort((a, b) => value(a) - value(b));
  const mean = list.reduce((s, p) => s + value(p), 0) / list.length;
  // El 25 de octubre la hora de las 02 aparece dos veces: se distingue en la clave.
  const seen = new Map<string, number>();
  const bars: Bar[] = list.map((p) => {
    const r = range(p);
    const n = (seen.get(r) ?? 0) + 1;
    seen.set(r, n);
    return {
      key: n > 1 ? `${r} (repetida)` : r,
      label: fmt.hour(p.starts_at, tz).slice(0, 2),
      value: value(p),
      extra: `${fmt.price(p.price_kwh - p.base_kwh)} de impuestos`,
      band: p.band,
      current: p.starts_at === current?.starts_at,
    };
  });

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
              <i className={`swatch ${band}`} /> Franja {BANDS.find(([b]) => b === band)![1].toLowerCase()} de hoy
            </p>
          )}
          <p className="muted">{current ? `${range(current)}, ${label}` : "Todavía no hay precio para esta hora."}</p>
        </div>
        {current && (
          <Taxes price={current} etax={data.electricity_tax_pct} vat={data.vat_pct} included={taxes} />
        )}
      </div>
      <div>
        <Tabs
          label="Día"
          value={day}
          onChange={setDay}
          options={[
            ["today", "Hoy"],
            ["tomorrow", "Mañana"],
          ]}
        />
      </div>
      {error && <p className="note bad">⚠ {error}</p>}
      {list.length === 0 ? (
        <p className="empty-state">
          {day === "tomorrow"
            ? "Los precios de mañana se publican sobre las 20:15 (hora de Madrid)."
            : "Todavía no hay precios de hoy. Se reintenta cada 10 minutos."}
        </p>
      ) : (
        <>
          <BarChart
            title={`Precio por hora, ${fmt.day(data[day].date)} (€/kWh, ${label})`}
            bars={bars}
            format={fmt.price}
            unit="€/kWh"
            extraName="Impuestos"
            labelEvery={3 * (3600 / list[0]!.duration_secs)}
          />
          <dl className="facts">
            <div>
              <dt>Más barata</dt>
              <dd>{range(sorted[0]!)}</dd>
              <dd className="muted">{fmt.price(value(sorted[0]!))} €/kWh</dd>
            </div>
            <div>
              <dt>Más cara</dt>
              <dd>{range(sorted.at(-1)!)}</dd>
              <dd className="muted">{fmt.price(value(sorted.at(-1)!))} €/kWh</dd>
            </div>
            <div>
              <dt>Media del día</dt>
              <dd>{fmt.price(mean)}</dd>
              <dd className="muted">€/kWh</dd>
            </div>
          </dl>
        </>
      )}
    </section>
  );
}

export function Dashboard() {
  const [taxes, setTaxes] = useState(() => localStorage.getItem(TAX_KEY) !== "no");
  return (
    <>
      <label className="taxes-switch">
        <input
          type="checkbox"
          checked={taxes}
          onChange={(e) => {
            localStorage.setItem(TAX_KEY, e.target.checked ? "yes" : "no");
            setTaxes(e.target.checked);
          }}
        />
        Con impuestos
      </label>
      <PricePanel taxes={taxes} />
      <Consumption taxes={taxes} />
    </>
  );
}
