import { Fragment, useState } from "react";
import { type BillLine, type BillPage, type BillTotals, api, fmt } from "./api";
import { Compare } from "./Compare";
import { shift } from "./Period";
import { Field, Form, Note, Tabs, useAction, useLoad } from "./ui";
import { LOCALE, t } from "./i18n";

type Names = Partial<Record<BillLine["kind"], string>>;

const MINUTE = 60_000;
const number = new Intl.NumberFormat(LOCALE, { maximumFractionDigits: 6 });
const pct = new Intl.NumberFormat(LOCALE, { maximumFractionDigits: 8 });
const plural = (n: number, one: string, many: string) => `${number.format(n)} ${n === 1 ? one : many}`;
export const long = (date: string) =>
  new Date(`${date}T12:00:00Z`).toLocaleDateString(LOCALE, {
    day: "numeric",
    month: "long",
    year: "numeric",
    timeZone: "UTC",
  });

const POWER: Names = { peak: t("Punta"), valley: t("Valle"), margin: t("Margen de comercialización") };
const ENERGY: Names = {
  peak: t("Peajes y cargos, punta"),
  flat: t("Peajes y cargos, llano"),
  valley: t("Peajes y cargos, valle"),
  market: t("Coste de la energía"),
  fixed: t("Energía a precio fijo"),
  peak_price: t("Energía en punta"),
  flat_price: t("Energía en llano"),
  valley_price: t("Energía en valle"),
};

export function Bill() {
  // Any day of the period. Without it, the current one.
  const [date, setDate] = useState<string>();
  const { data, error, reload } = useLoad<BillPage>(`/bill${date ? `?date=${date}` : ""}`, MINUTE);
  if (!data) return <section className="panel">{error ?? t("Calculando la factura…")}</section>;
  return (
    <>
      {data.bill ? (
        <>
          <Simulated data={data} bill={data.bill} error={error} go={setDate} />
          <Compare from={data.bill.from} reference={data.reference} />
        </>
      ) : (
        <section className="panel">
          <h2>{t("Tu factura simulada")}</h2>
          <p>
            {t("Indica tu potencia contratada y verás cuánto llevas este mes y cuánto pagarás al cierre{0}.", data.tariff === "pvpc" && t(", con las mismas líneas que tu factura del PVPC"))}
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
      <h2>{t("Tu factura simulada")}</h2>
      <div className="pager">
        <button
          className="quiet"
          aria-label={t("Factura anterior")}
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
          aria-label={t("Factura siguiente")}
          disabled={next > data.today}
          onClick={() => go(next)}
        >
          ›
        </button>
      </div>
      {props.error && <p className="note bad">⚠ {props.error}</p>}
      <dl className="facts bill-totals">
        <div>
          <dt>{bill.closed ? t("Total") : t("Hasta hoy")}</dt>
          <dd>{fmt.eur(bill.now.total)}</dd>
          <dd className="muted">
            {t("{0} kWh en {1}", fmt.kwh(bill.now.kwh), plural(bill.now.days, t("día"), t("días")))}
          </dd>
        </div>
        {!bill.closed && (
          <div>
            <dt>{t("Previsión al cierre")}</dt>
            <dd>{bill.forecast ? fmt.eur(bill.forecast.total) : "—"}</dd>
            <dd className="muted">
              {bill.forecast
                ? t("{0} kWh en {1}", fmt.kwh(bill.forecast.kwh), plural(bill.forecast.days, t("día"), t("días")))
                : t("Hace falta un día de lecturas")}
            </dd>
          </div>
        )}
      </dl>
      <Warnings data={data} bill={bill} />
      {bill.forecast && (
        <Tabs
          label={t("Desglose")}
          value={which}
          onChange={setWhich}
          options={[
            ["now", t("Hasta hoy")],
            ["forecast", t("Previsión")],
          ]}
        />
      )}
      <Breakdown b={shown} />
      <p className="muted small">
        {t("Es una simulación: tu contador y la pinza no miden exactamente igual. No incluye el descuento del bono social, excedentes de placas ni otros servicios.")}
      </p>
    </section>
  );
}

function Warnings({ data, bill }: { data: BillPage; bill: NonNullable<BillPage["bill"]> }) {
  const days = bill.missing_hours / 24;
  const time = days >= 1 ? plural(Math.round(days), t("día"), t("días")) : plural(bill.missing_hours, t("hora"), t("horas"));
  const { kwh_without_price: unpriced, kwh_without_toll: joined } = bill.now;
  return (
    <>
      {bill.missing_hours > 0 && (
        <p className="note">
          ⚠ {t("Sin lecturas durante {0}. {1}", time, bill.filled
            ? t("Se han estimado {0} kWh con tu consumo medio.", fmt.kwh(bill.now.estimated_kwh))
            : t("Ese consumo no está incluido."))}
        </p>
      )}
      {data.outdated && (
        <p className="note">
          ⚠ {t("Faltan los precios regulados de {0}: para sus días se usan los últimos conocidos. Cuando los sepas, puedes ponerlos abajo.", bill.to.slice(0, 4))}
        </p>
      )}
      {bill.now.guessed_power && (
        <p className="note">
          ⚠ {t("Falta el precio de la potencia de tu contrato: se usa el oficial. Ponlo abajo, en «Precios», con la fecha en que empezó.")}
        </p>
      )}
      {unpriced > 0 && <p className="note">⚠ {t("Faltan precios para {0} kWh: no están en el importe.", fmt.kwh(unpriced))}</p>}
      {joined > 0 && (
        <p className="muted small">
          {t("De {0} kWh no se conocen los peajes por separado: van dentro del coste de la energía.", fmt.kwh(joined))}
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
            {l.days !== null && ` × ${plural(l.days, t("día"), t("días"))}`}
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
      <caption>{t("Desglose")}</caption>
      <tbody>
        {row(t("Potencia contratada (término fijo)"), b.power)}
        {b.power_lines.map(line(POWER, "kW", t("€/kW y año")))}
        {row(t("Energía consumida (término variable)"), b.energy, `${fmt.kwh(b.kwh)} kWh`)}
        {b.energy_lines.map(line(ENERGY, "kWh", "€/kWh"))}
        {row(t("Financiación del bono social"), b.social)}
        {row(t("Excedentes de autoconsumo"), b.surplus)}
        {row(
          t("Impuesto de electricidad"),
          b.electricity_tax.amount,
          t("{0} % de {1}", pct.format(b.electricity_tax.pct), fmt.eur(b.electricity_tax.base)),
        )}
        {row(t("Alquiler del contador"), b.meter)}
        {row(t("IVA, IGIC o IPSI"), b.vat.amount, t("{0} % de {1}", pct.format(b.vat.pct), fmt.eur(b.vat.base)))}
      </tbody>
      <tfoot>
        <tr>
          <th scope="row">{t("Total")}</th>
          <td>{fmt.eur(b.total)}</td>
        </tr>
      </tfoot>
    </table>
  );
}

const PRICES = [
  ["peak_kw_year", t("Potencia punta (€/kW y año)")],
  ["valley_kw_year", t("Potencia valle (€/kW y año)")],
  ["margin_kw_year", t("Margen de comercialización (€/kW y año)")],
  ["social_day", t("Bono social (€/día)")],
  ["meter_day", t("Alquiler del contador (€/día)")],
] as const;

function Terms({ data, reload }: { data: BillPage; reload: () => Promise<void> }) {
  const { busy, note, run } = useAction();
  const { terms, reference } = data;
  const market = data.tariff !== "pvpc";
  const prices = PRICES.filter(([k]) => !market || k !== "margin_kw_year");
  const optional = (d: FormData, k: string) => (d.get(k) ? Number(d.get(k)) : null);
  return (
    <section className="panel">
      <h2>{t("Datos de tu contrato")}</h2>
      <p className="muted">{t("Los tienes en tu factura. Los impuestos y la zona se cambian en")}{" "}<a href="#/ajustes">{t("Ajustes")}</a>.</p>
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
            return t("Guardado.");
          })
        }
      >
        <div className="row">
          {(["peak", "valley"] as const).map((k) => (
            <Field
              key={k}
              label={t("Potencia contratada en {0} (kW)", k === "peak" ? t("punta") : t("valle"))}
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
          label={t("Último día de tu última factura")}
          name="last_cut"
          type="date"
          max={data.today}
          defaultValue={data.last_cut ?? undefined}
          hint={t("El día final del «periodo de consumo». Los siguientes cortes se calculan cada mes. Vacío: meses naturales.")}
        />
        <details open={market || PRICES.some(([k]) => terms?.[k] != null)}>
          <summary>{t("Precios: de referencia o propios")}</summary>
          <p className="muted">
            {t("Vacío usa el valor oficial, que ves en gris. Todos van sin impuestos.")}{" "}
            {market ? (
              <>
                {t("El precio de la energía es el de")}{" "}<a href="#/ajustes">{t("tu tarifa")}</a>.
              </>
            ) : (
              t("El precio de la energía y sus peajes vienen cada día de Red Eléctrica.")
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
            label={t("Potencia y precios válidos desde")}
            name="valid_from"
            type="date"
            max={data.today}
            required
            defaultValue={terms.valid_from}
            hint={t("Si cambias de potencia o de precio, pon el día del cambio: lo anterior no se toca. Si solo corriges un error, deja la fecha.")}
          />
        ) : null}
        <button disabled={busy}>{t("Guardar")}</button>
        <Note note={note} />
      </Form>
    </section>
  );
}

/** Total with the fixed part: what is paid for using power and what is always paid. */
export function FixedSplit({ energy, fixed }: { energy: number; fixed: number }) {
  const total = energy + fixed;
  const parts = [
    ["energy", t("Energía"), energy],
    ["fixed", t("Parte fija"), fixed],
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
