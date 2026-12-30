import { useState } from "react";
import { type BillPage, type BillTotals, type Comparison, type TariffKind, api, fmt } from "./api";
import { long } from "./Bill";
import { ENERGY_PRICES, KINDS } from "./EnergyTariff";
import { Field, Form, Note, useAction } from "./ui";
import { LOCALE, t } from "./i18n";

const POWER = [
  ["peak_kw_year", t("Potencia punta (€/kW y año)")],
  ["valley_kw_year", t("Potencia valle (€/kW y año)")],
] as const;

/** What the bill on screen would have been with an offer. */
export function Compare({ from, reference }: { from: string; reference: BillPage["reference"] }) {
  const { busy, note, run } = useAction();
  const [kind, setKind] = useState<TariffKind>("fixed");
  const [found, setFound] = useState<Comparison>();
  return (
    <section className="panel">
      <h2>{t("Comparar con otra tarifa")}</h2>
      <p className="muted">
        {t("Pon los precios de una oferta, sin impuestos, y verás qué habrías pagado con ella en el periodo de arriba. No se guarda ni cambia tu tarifa.")}
      </p>
      <Form
        onSubmit={(d) =>
          run(async () => {
            const number = (k: string) => (d.get(k) ? Number(d.get(k)) : null);
            const keys = [...ENERGY_PRICES[kind], ...POWER].map(([k]) => k);
            setFound(undefined);
            setFound(
              await api<Comparison>("POST", "/bill/compare", {
                date: from,
                kind,
                ...Object.fromEntries(keys.map((k) => [k, number(k)])),
              }),
            );
          })
        }
      >
        <label className="field">
          <span>{t("Tipo de oferta")}</span>
          <select value={kind} onChange={(e) => setKind(e.target.value as TariffKind)}>
            {KINDS.filter(([k]) => k !== "pvpc").map(([k, name]) => (
              <option key={k} value={k}>
                {name}
              </option>
            ))}
          </select>
        </label>
        <div className="row">
          {ENERGY_PRICES[kind].map(([k, label]) => (
            <Field key={k} label={label} name={k} type="number" step="any" min={0} max={2} required />
          ))}
        </div>
        <div className="row">
          {POWER.map(([k, label]) => (
            <Field
              key={k}
              label={label}
              name={k}
              type="number"
              step="any"
              min={0}
              max={1000}
              placeholder={reference[k].toLocaleString(LOCALE, { maximumFractionDigits: 6 })}
            />
          ))}
        </div>
        <p className="muted small">
          {t("Si la oferta da la potencia por día, multiplícala por 365. Vacía usa el precio oficial, que ves en gris.")}
        </p>
        <button disabled={busy}>{t("Comparar")}</button>
        <Note note={note} />
      </Form>
      {/* Another period's result would be next to the wrong bill. */}
      {found?.from === from && <Result c={found} />}
    </section>
  );
}

function Result({ c }: { c: Comparison }) {
  const options: [string, BillTotals][] = [
    [t("Tu tarifa"), c.current],
    [t("La oferta"), c.offer],
  ];
  if (c.pvpc) options.push(["PVPC", c.pvpc]);
  options.sort((a, b) => a[1].total - b[1].total);
  const unpriced = Math.max(...options.map(([, b]) => b.kwh_without_price));
  const difference = (b: BillTotals) => {
    if (b === c.current) return "—";
    const n = b.total - c.current.total;
    return Math.abs(n) < 0.005 ? t("Lo mismo") : `${fmt.eur(Math.abs(n))} ${n < 0 ? t("menos") : t("más")}`;
  };
  return (
    <div className="compared" aria-live="polite">
      <table className="compare">
        <caption>
          {t("Del {0} al {1}, con {2} kWh", long(c.from), long(c.to), fmt.kwh(c.current.kwh))}
        </caption>
        <thead>
          <tr>
            <th scope="col">{t("Tarifa")}</th>
            <th scope="col">{t("Total")}</th>
            {unpriced === 0 && <th scope="col">{t("Diferencia")}</th>}
          </tr>
        </thead>
        <tbody>
          {options.map(([name, b]) => (
            <tr key={name}>
              <th scope="row">
                {name}
                <small>
                  {t("Energía {0} · potencia {1}", fmt.eur(b.energy), fmt.eur(b.power))}
                </small>
              </th>
              <td>{fmt.eur(b.total)}</td>
              {unpriced === 0 && <td>{difference(b)}</td>}
            </tr>
          ))}
        </tbody>
      </table>
      {unpriced > 0 && (
        <p className="note">
          ⚠ {t("No se pueden comparar bien: faltan precios para {0} kWh, que no están en todos los importes.", fmt.kwh(unpriced))}
        </p>
      )}
      {c.missing_hours > 0 && (
        <p className="note">
          ⚠ {t("Faltan lecturas de {0} {1}. {2}", c.missing_hours, c.missing_hours === 1 ? t("hora") : t("horas"), c.filled
            ? t("{0} kWh son una estimación con tu consumo medio.", fmt.kwh(c.current.estimated_kwh))
            : t("Ese consumo no está incluido."))}
        </p>
      )}
      {c.offer.guessed_power && (
        <p className="note">⚠ {t("La oferta usa el precio oficial de la potencia, porque falta alguno de los suyos.")}</p>
      )}
      <p className="muted small">
        {t("Los totales llevan la parte fija y los impuestos. Es lo que habrías pagado en estos días, no un ahorro futuro: tu consumo y el PVPC cambian cada mes. No incluye descuentos ni servicios de la oferta.")}
      </p>
    </div>
  );
}
