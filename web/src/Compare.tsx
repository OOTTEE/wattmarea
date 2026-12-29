import { useState } from "react";
import { type BillPage, type BillTotals, type Comparison, type TariffKind, api, fmt } from "./api";
import { long } from "./Bill";
import { ENERGY_PRICES, KINDS } from "./EnergyTariff";
import { Field, Form, Note, useAction } from "./ui";

const POWER = [
  ["peak_kw_year", "Potencia punta (€/kW y año)"],
  ["valley_kw_year", "Potencia valle (€/kW y año)"],
] as const;

/** What the bill on screen would have been with an offer. */
export function Compare({ from, reference }: { from: string; reference: BillPage["reference"] }) {
  const { busy, note, run } = useAction();
  const [kind, setKind] = useState<TariffKind>("fixed");
  const [found, setFound] = useState<Comparison>();
  return (
    <section className="panel">
      <h2>Comparar con otra tarifa</h2>
      <p className="muted">
        Pon los precios de una oferta, sin impuestos, y verás qué habrías pagado con ella en el periodo de arriba. No se
        guarda ni cambia tu tarifa.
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
          <span>Tipo de oferta</span>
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
              placeholder={reference[k].toLocaleString("es-ES", { maximumFractionDigits: 6 })}
            />
          ))}
        </div>
        <p className="muted small">
          Si la oferta da la potencia por día, multiplícala por 365. Vacía usa el precio oficial, que ves en gris.
        </p>
        <button disabled={busy}>Comparar</button>
        <Note note={note} />
      </Form>
      {/* Another period's result would be next to the wrong bill. */}
      {found?.from === from && <Result c={found} />}
    </section>
  );
}

function Result({ c }: { c: Comparison }) {
  const options: [string, BillTotals][] = [
    ["Tu tarifa", c.current],
    ["La oferta", c.offer],
  ];
  if (c.pvpc) options.push(["PVPC", c.pvpc]);
  options.sort((a, b) => a[1].total - b[1].total);
  const unpriced = Math.max(...options.map(([, b]) => b.kwh_without_price));
  const difference = (b: BillTotals) => {
    if (b === c.current) return "—";
    const n = b.total - c.current.total;
    return Math.abs(n) < 0.005 ? "Lo mismo" : `${fmt.eur(Math.abs(n))} ${n < 0 ? "menos" : "más"}`;
  };
  return (
    <div className="compared" aria-live="polite">
      <table className="compare">
        <caption>
          Del {long(c.from)} al {long(c.to)}, con {fmt.kwh(c.current.kwh)} kWh
        </caption>
        <thead>
          <tr>
            <th scope="col">Tarifa</th>
            <th scope="col">Total</th>
            {unpriced === 0 && <th scope="col">Diferencia</th>}
          </tr>
        </thead>
        <tbody>
          {options.map(([name, b]) => (
            <tr key={name}>
              <th scope="row">
                {name}
                <small>
                  Energía {fmt.eur(b.energy)} · potencia {fmt.eur(b.power)}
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
          ⚠ No se pueden comparar bien: faltan precios para {fmt.kwh(unpriced)} kWh, que no están en todos los importes.
        </p>
      )}
      {c.missing_hours > 0 && (
        <p className="note">
          ⚠ Faltan lecturas de {c.missing_hours} {c.missing_hours === 1 ? "hora" : "horas"}.{" "}
          {c.filled
            ? `${fmt.kwh(c.current.estimated_kwh)} kWh son una estimación con tu consumo medio.`
            : "Ese consumo no está incluido."}
        </p>
      )}
      {c.offer.guessed_power && (
        <p className="note">⚠ La oferta usa el precio oficial de la potencia, porque falta alguno de los suyos.</p>
      )}
      <p className="muted small">
        Los totales llevan la parte fija y los impuestos. Es lo que habrías pagado en estos días, no un ahorro futuro: tu
        consumo y el PVPC cambian cada mes. No incluye descuentos ni servicios de la oferta.
      </p>
    </div>
  );
}
