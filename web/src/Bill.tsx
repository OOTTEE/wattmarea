import { Fragment, useState } from "react";
import { type BillLine, type BillPage, type BillTotals, api, fmt } from "./api";
import { Compare } from "./Compare";
import { shift } from "./Period";
import { Field, Form, Note, Tabs, useAction, useLoad } from "./ui";

type Names = Partial<Record<BillLine["kind"], string>>;

const MINUTE = 60_000;
const number = new Intl.NumberFormat("es-ES", { maximumFractionDigits: 6 });
const pct = new Intl.NumberFormat("es-ES", { maximumFractionDigits: 8 });
const plural = (n: number, one: string, many: string) => `${number.format(n)} ${n === 1 ? one : many}`;
export const long = (date: string) =>
  new Date(`${date}T12:00:00Z`).toLocaleDateString("es-ES", {
    day: "numeric",
    month: "long",
    year: "numeric",
    timeZone: "UTC",
  });

const POWER: Names = { peak: "Punta", valley: "Valle", margin: "Margen de comercialización" };
const ENERGY: Names = {
  peak: "Peajes y cargos, punta",
  flat: "Peajes y cargos, llano",
  valley: "Peajes y cargos, valle",
  market: "Coste de la energía",
  fixed: "Energía a precio fijo",
  peak_price: "Energía en punta",
  flat_price: "Energía en llano",
  valley_price: "Energía en valle",
};

export function Bill() {
  // Any day of the period. Without it, the current one.
  const [date, setDate] = useState<string>();
  const { data, error, reload } = useLoad<BillPage>(`/bill${date ? `?date=${date}` : ""}`, MINUTE);
  if (!data) return <section className="panel">{error ?? "Calculando la factura…"}</section>;
  return (
    <>
      {data.bill ? (
        <>
          <Simulated data={data} bill={data.bill} error={error} go={setDate} />
          <Compare from={data.bill.from} reference={data.reference} />
        </>
      ) : (
        <section className="panel">
          <h2>Tu factura simulada</h2>
          <p>
            Indica tu potencia contratada y verás cuánto llevas este mes y cuánto pagarás al cierre
            {data.tariff === "pvpc" && ", con las mismas líneas que tu factura del PVPC"}.
          </p>
        </section>
      )}
      <Terms key={JSON.stringify([data.terms, data.last_cut])} data={data} reload={reload} />
    </>
  );
}

function Simulated(props: {
  data: BillPage;
  bill: NonNullable<BillPage["bill"]>;
  error?: string;
  go: (date?: string) => void;
}) {
  const { data, bill, go } = props;
  const [which, setWhich] = useState<"now" | "forecast">("now");
  const shown = (which === "forecast" && bill.forecast) || bill.now;
  const next = shift(bill.to, "day", 1);
  return (
    <section className="panel">
      <h2>Tu factura simulada</h2>
      <div className="pager">
        <button
          className="quiet"
          aria-label="Factura anterior"
          disabled={!data.first || bill.from <= data.first}
          onClick={() => go(shift(bill.from, "day", -1))}
        >
          ‹
        </button>
        <strong aria-live="polite">
          {long(bill.from)} – {long(bill.to)}
        </strong>
        <button
          className="quiet"
          aria-label="Factura siguiente"
          disabled={next > data.today}
          onClick={() => go(next)}
        >
          ›
        </button>
      </div>
      {props.error && <p className="note bad">⚠ {props.error}</p>}
      <dl className="facts bill-totals">
        <div>
          <dt>{bill.closed ? "Total" : "Hasta hoy"}</dt>
          <dd>{fmt.eur(bill.now.total)}</dd>
          <dd className="muted">
            {fmt.kwh(bill.now.kwh)} kWh en {plural(bill.now.days, "día", "días")}
          </dd>
        </div>
        {!bill.closed && (
          <div>
            <dt>Previsión al cierre</dt>
            <dd>{bill.forecast ? fmt.eur(bill.forecast.total) : "—"}</dd>
            <dd className="muted">
              {bill.forecast
                ? `${fmt.kwh(bill.forecast.kwh)} kWh en ${plural(bill.forecast.days, "día", "días")}`
                : "Hace falta un día de lecturas"}
            </dd>
          </div>
        )}
      </dl>
      <Warnings data={data} bill={bill} />
      {bill.forecast && (
        <Tabs
          label="Desglose"
          value={which}
          onChange={setWhich}
          options={[
            ["now", "Hasta hoy"],
            ["forecast", "Previsión"],
          ]}
        />
      )}
      <Breakdown b={shown} />
      <p className="muted small">
        Es una simulación: tu contador y la pinza no miden exactamente igual. No incluye el descuento del bono social,
        excedentes de placas ni otros servicios.
      </p>
    </section>
  );
}

function Warnings({ data, bill }: { data: BillPage; bill: NonNullable<BillPage["bill"]> }) {
  const days = bill.missing_hours / 24;
  const time = days >= 1 ? plural(Math.round(days), "día", "días") : plural(bill.missing_hours, "hora", "horas");
  const { kwh_without_price: unpriced, kwh_without_toll: joined } = bill.now;
  return (
    <>
      {bill.missing_hours > 0 && (
        <p className="note">
          ⚠ Sin lecturas durante {time}.{" "}
          {bill.filled
            ? `Se han estimado ${fmt.kwh(bill.now.estimated_kwh)} kWh con tu consumo medio.`
            : "Ese consumo no está incluido."}
        </p>
      )}
      {data.outdated && (
        <p className="note">
          ⚠ Faltan los precios regulados de {bill.to.slice(0, 4)}: para sus días se usan los últimos conocidos. Cuando
          los sepas, puedes ponerlos abajo.
        </p>
      )}
      {bill.now.guessed_power && (
        <p className="note">
          ⚠ Falta el precio de la potencia de tu contrato: se usa el oficial. Ponlo abajo, en «Precios», con la fecha en que
          empezó.
        </p>
      )}
      {unpriced > 0 && <p className="note">⚠ Faltan precios para {fmt.kwh(unpriced)} kWh: no están en el importe.</p>}
      {joined > 0 && (
        <p className="muted small">
          De {fmt.kwh(joined)} kWh no se conocen los peajes por separado: van dentro del coste de la energía.
        </p>
      )}
    </>
  );
}

function Breakdown({ b }: { b: BillTotals }) {
  const line = (names: Names, unit: string, each: string) => (l: BillLine, i: number) => (
    <tr key={i} className="sub">
      <td>
        {names[l.kind]}
        {l.quantity !== null && (
          <small>
            {number.format(l.quantity)} {unit}
            {l.price !== null && ` × ${number.format(l.price)} ${each}`}
            {l.days !== null && ` × ${plural(l.days, "día", "días")}`}
          </small>
        )}
      </td>
      <td>{fmt.eur(l.amount)}</td>
    </tr>
  );
  const row = (name: string, amount: number, detail?: string) => (
    <tr>
      <th scope="row">
        {name}
        {detail && <small>{detail}</small>}
      </th>
      <td>{fmt.eur(amount)}</td>
    </tr>
  );
  return (
    <table className="bill">
      <caption>Desglose</caption>
      <tbody>
        {row("Potencia contratada (término fijo)", b.power)}
        {b.power_lines.map(line(POWER, "kW", "€/kW y año"))}
        {row("Energía consumida (término variable)", b.energy, `${fmt.kwh(b.kwh)} kWh`)}
        {b.energy_lines.map(line(ENERGY, "kWh", "€/kWh"))}
        {row("Financiación del bono social", b.social)}
        {row("Excedentes de autoconsumo", b.surplus)}
        {row(
          "Impuesto de electricidad",
          b.electricity_tax.amount,
          `${pct.format(b.electricity_tax.pct)} % de ${fmt.eur(b.electricity_tax.base)}`,
        )}
        {row("Alquiler del contador", b.meter)}
        {row("IVA, IGIC o IPSI", b.vat.amount, `${pct.format(b.vat.pct)} % de ${fmt.eur(b.vat.base)}`)}
      </tbody>
      <tfoot>
        <tr>
          <th scope="row">Total</th>
          <td>{fmt.eur(b.total)}</td>
        </tr>
      </tfoot>
    </table>
  );
}

const PRICES = [
  ["peak_kw_year", "Potencia punta (€/kW y año)"],
  ["valley_kw_year", "Potencia valle (€/kW y año)"],
  ["margin_kw_year", "Margen de comercialización (€/kW y año)"],
  ["social_day", "Bono social (€/día)"],
  ["meter_day", "Alquiler del contador (€/día)"],
] as const;

function Terms({ data, reload }: { data: BillPage; reload: () => Promise<void> }) {
  const { busy, note, run } = useAction();
  const { terms, reference } = data;
  const market = data.tariff !== "pvpc";
  const prices = PRICES.filter(([k]) => !market || k !== "margin_kw_year");
  const optional = (d: FormData, k: string) => (d.get(k) ? Number(d.get(k)) : null);
  return (
    <section className="panel">
      <h2>Datos de tu contrato</h2>
      <p className="muted">Los tienes en tu factura. Los impuestos y la zona se cambian en <a href="#/ajustes">Ajustes</a>.</p>
      <Form
        onSubmit={(d) =>
          run(async () => {
            await api("PUT", "/bill", {
              power_peak_kw: Number(d.get("power_peak_kw")),
              power_valley_kw: Number(d.get("power_valley_kw")),
              ...Object.fromEntries(PRICES.map(([k]) => [k, optional(d, k)])),
              // Hidden, but the days on the PVPC still need it.
              ...(market && { margin_kw_year: terms?.margin_kw_year ?? null }),
              valid_from: d.get("valid_from") || data.today,
              last_cut: d.get("last_cut") || null,
            });
            await reload();
            return "Guardado.";
          })
        }
      >
        <div className="row">
          {(["peak", "valley"] as const).map((k) => (
            <Field
              key={k}
              label={`Potencia contratada en ${k === "peak" ? "punta" : "valle"} (kW)`}
              name={`power_${k}_kw`}
              type="number"
              step="any"
              min={0.1}
              max={15}
              required
              defaultValue={terms?.[`power_${k}_kw`]}
            />
          ))}
        </div>
        <Field
          label="Último día de tu última factura"
          name="last_cut"
          type="date"
          max={data.today}
          defaultValue={data.last_cut ?? undefined}
          hint="El día final del «periodo de consumo». Los siguientes cortes se calculan cada mes. Vacío: meses naturales."
        />
        <details open={market || PRICES.some(([k]) => terms?.[k] != null)}>
          <summary>Precios: de referencia o propios</summary>
          <p className="muted">
            Vacío usa el valor oficial, que ves en gris. Todos van sin impuestos.{" "}
            {market ? (
              <>
                El precio de la energía es el de <a href="#/ajustes">tu tarifa</a>.
              </>
            ) : (
              "El precio de la energía y sus peajes vienen cada día de Red Eléctrica."
            )}
          </p>
          <div className="row">
            {prices.map(([k, label]) => (
              <Field
                key={k}
                label={label}
                name={k}
                type="number"
                step="any"
                min={0}
                placeholder={number.format(reference[k])}
                defaultValue={terms?.[k] ?? undefined}
              />
            ))}
          </div>
        </details>
        {terms ? (
          <Field
            label="Potencia y precios válidos desde"
            name="valid_from"
            type="date"
            max={data.today}
            required
            defaultValue={terms.valid_from}
            hint="Si cambias de potencia o de precio, pon el día del cambio: lo anterior no se toca. Si solo corriges un error, deja la fecha."
          />
        ) : null}
        <button disabled={busy}>Guardar</button>
        <Note note={note} />
      </Form>
    </section>
  );
}

/** Total with the fixed part: what is paid for using power and what is always paid. */
export function FixedSplit({ energy, fixed }: { energy: number; fixed: number }) {
  const total = energy + fixed;
  const parts = [
    ["energy", "Energía", energy],
    ["fixed", "Parte fija", fixed],
  ] as const;
  return (
    <div className="split">
      <span className="track" aria-hidden="true">
        {total > 0 &&
          parts.map(([k, , v]) => <span key={k} className={k} style={{ width: `${(Math.max(0, v) / total) * 100}%` }} />)}
      </span>
      <span className="small">
        {parts.map(([k, name, v]) => (
          <Fragment key={k}>
            <i className={`swatch ${k}`} /> {name}: {fmt.eur(v)}{" "}
          </Fragment>
        ))}
      </span>
    </div>
  );
}
