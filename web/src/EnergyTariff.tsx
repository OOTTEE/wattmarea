import { useState } from "react";
import { type CurrentTariff, type TariffKind, api } from "./api";
import { Field, Form, Note, useAction, useLoad } from "./ui";
import { t } from "./i18n";

export const KINDS: [TariffKind, string][] = [
  ["pvpc", t("PVPC (mercado regulado)")],
  ["fixed", t("Precio fijo a cualquier hora")],
  ["periods", t("Tres periodos: punta, llano y valle")],
];

export const ENERGY_PRICES = {
  pvpc: [],
  fixed: [["price_kwh", t("Precio de la energía (€/kWh)")]],
  periods: [
    ["peak_kwh", t("Punta (€/kWh)")],
    ["flat_kwh", t("Llano (€/kWh)")],
    ["valley_kwh", t("Valle (€/kWh)")],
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
          return t("Guardado.");
        })
      }
    >
      <label className="field">
        <span>{t("Tipo de tarifa")}</span>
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
      {kind !== "pvpc" && <p className="muted small">{t("Pon los precios sin impuestos, como salen en tu contrato.")}</p>}
      <Field
        label={t("Válida desde")}
        type="date"
        min={tariff.first}
        max={tariff.today}
        required
        value={from}
        onChange={(e) => setFrom(e.target.value)}
        hint={t("Si cambias de tarifa o de precio, pon el día del cambio: lo anterior no se toca. Si solo corriges un error, deja la fecha.")}
      />
      {from < tariff.today && (
        <p className="note">⚠ {t("Al guardar se recalcula tu gasto desde ese día. Puede tardar unos minutos.")}</p>
      )}
      <button disabled={busy}>{t("Guardar")}</button>
      <Note note={note} />
    </Form>
  );
}

/** What the account pays for energy, and since when. */
export function EnergyTariff() {
  const { data, error, reload } = useLoad<CurrentTariff>("/tariff");
  return (
    <section className="panel">
      <h2>{t("Tu tarifa")}</h2>
      <p className="muted">{t("Con ella se calcula lo que gastas. Si no la cambias, es el PVPC.")}</p>
      {data ? <Edit tariff={data} reload={reload} /> : <p className="muted">{error ?? t("Cargando tu tarifa…")}</p>}
    </section>
  );
}
