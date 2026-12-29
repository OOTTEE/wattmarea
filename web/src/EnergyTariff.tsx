import { useState } from "react";
import { type CurrentTariff, type TariffKind, api } from "./api";
import { Field, Form, Note, useAction, useLoad } from "./ui";

export const KINDS: [TariffKind, string][] = [
  ["pvpc", "PVPC (mercado regulado)"],
  ["fixed", "Precio fijo a cualquier hora"],
  ["periods", "Tres periodos: punta, llano y valle"],
];

export const ENERGY_PRICES = {
  pvpc: [],
  fixed: [["price_kwh", "Precio de la energía (€/kWh)"]],
  periods: [
    ["peak_kwh", "Punta (€/kWh)"],
    ["flat_kwh", "Llano (€/kWh)"],
    ["valley_kwh", "Valle (€/kWh)"],
  ],
} as const;

function Edit({ tariff, reload }: { tariff: CurrentTariff; reload: () => Promise<void> }) {
  const { busy, note, run } = useAction();
  const [kind, setKind] = useState(tariff.kind);
  const [from, setFrom] = useState(tariff.valid_from ?? tariff.today);
  return (
    <Form
      onSubmit={(d) =>
        run(async () => {
          await api("PUT", "/tariff", {
            kind,
            valid_from: from,
            ...Object.fromEntries(ENERGY_PRICES[kind].map(([k]) => [k, Number(d.get(k))])),
          });
          await reload();
          return "Guardado.";
        })
      }
    >
      <label className="field">
        <span>Tipo de tarifa</span>
        <select value={kind} onChange={(e) => {
            const next = e.target.value as TariffKind;
            setKind(next);
            // Another tariff starts now; keeping the old date would erase the previous one.
            setFrom((next === tariff.kind && tariff.valid_from) || tariff.today);
          }}>
          {KINDS.map(([k, name]) => (
            <option key={k} value={k}>
              {name}
            </option>
          ))}
        </select>
      </label>
      {ENERGY_PRICES[kind].length > 0 && (
        <div className="row">
          {ENERGY_PRICES[kind].map(([k, label]) => (
            <Field key={k} label={label} name={k} type="number" step="any" min={0} max={2} required defaultValue={tariff[k] ?? undefined} />
          ))}
        </div>
      )}
      {kind !== "pvpc" && <p className="muted small">Pon los precios sin impuestos, como salen en tu contrato.</p>}
      <Field
        label="Válida desde"
        type="date"
        min={tariff.first}
        max={tariff.today}
        required
        value={from}
        onChange={(e) => setFrom(e.target.value)}
        hint="Si cambias de tarifa o de precio, pon el día del cambio: lo anterior no se toca. Si solo corriges un error, deja la fecha."
      />
      {from < tariff.today && (
        <p className="note">⚠ Al guardar se recalcula tu gasto desde ese día. Puede tardar unos minutos.</p>
      )}
      <button disabled={busy}>Guardar</button>
      <Note note={note} />
    </Form>
  );
}

/** What the account pays for energy, and since when. */
export function EnergyTariff() {
  const { data, error, reload } = useLoad<CurrentTariff>("/tariff");
  return (
    <section className="panel">
      <h2>Tu tarifa</h2>
      <p className="muted">Con ella se calcula lo que gastas. Si no la cambias, es el PVPC.</p>
      {data ? <Edit tariff={data} reload={reload} /> : <p className="muted">{error ?? "Cargando tu tarifa…"}</p>}
    </section>
  );
}
