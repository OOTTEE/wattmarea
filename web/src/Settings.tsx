import { type Gateway, type Me, type Shelly, api, fmt } from "./api";
import { EnergyTariff } from "./EnergyTariff";
import { Assistant } from "./Assistant";
import { Gateways } from "./Gateways";
import { Meters } from "./Meters";
import { Recipients } from "./Recipients";
import { Field, Form, Note, useAction, useLoad } from "./ui";

const text = (d: FormData, k: string) => String(d.get(k) ?? "").trim();

function Tariff({ me, reload }: { me: Me; reload: () => void }) {
  const { busy, note, run } = useAction();
  return (
    <section className="panel">
      <h2>Zona e impuestos</h2>
      <p className="muted">
        Los precios se guardan sin impuestos. Pon los porcentajes de tu última factura: se usan en la web, en los avisos y
        en Shelly.
      </p>
      <Form
        onSubmit={(d) =>
          run(async () => {
            await api("PUT", "/me", {
              zone: text(d, "zone"),
              electricity_tax_pct: Number(d.get("etax")),
              vat_pct: Number(d.get("vat")),
            });
            reload();
            return "Guardado.";
          })
        }
      >
        <label className="field">
          <span>Zona</span>
          <select name="zone" defaultValue={me.zone}>
            {me.zones.map((z) => (
              <option key={z.id} value={z.id}>
                {z.name}
              </option>
            ))}
          </select>
        </label>
        <div className="row">
          <Field label="Impuesto eléctrico (%)" name="etax" type="number" step="any" min={0} max={100} required defaultValue={me.electricity_tax_pct} />
          <Field label="IVA, IGIC o IPSI (%)" name="vat" type="number" step="any" min={0} max={100} required defaultValue={me.vat_pct} />
        </div>
        <button disabled={busy}>Guardar</button>
        <Note note={note} />
      </Form>
    </section>
  );
}

function ShellyTariff({ s, reload }: { s: Shelly; reload: () => Promise<void> }) {
  const { busy, note, run } = useAction();
  return (
    <section className="panel">
      <h2>Enviar el precio a Shelly</h2>
      {s.tariff_configured ? (
        <>
          {s.last_tariff_error ? (
            <p className="note bad">⚠ {s.last_tariff_error}. Se reintenta solo.</p>
          ) : s.last_tariff_slot && s.last_tariff_price !== null ? (
            <p className="note ok">
              ✓ Shelly tiene {fmt.price(s.last_tariff_price)} €/kWh, desde el {fmt.when(s.last_tariff_slot)}
            </p>
          ) : (
            <p className="muted">Enviando el precio; puede tardar un minuto.</p>
          )}
          <button
            className="quiet"
            disabled={busy}
            onClick={() =>
              run(async () => {
                await api("DELETE", "/shelly/tariff");
                await reload();
              })
            }
          >
            Dejar de enviar
          </button>
        </>
      ) : (
        <Form
          onSubmit={(d) =>
            run(async () => {
              await api("PUT", "/shelly/tariff", { url: text(d, "url") });
              await reload();
            })
          }
        >
          <p className="muted">
            En la app de Shelly, abre los precios de la energía, activa la tarifa en vivo (API) y copia la dirección del
            apartado «Pedido».
          </p>
          <Field
            label="Dirección de la tarifa en vivo"
            name="url"
            type="password"
            autoComplete="off"
            required
            placeholder="https://shelly-…shelly.cloud/v2/users/pp-ltu/…"
            hint="Se guarda cifrada y no se vuelve a mostrar."
          />
          <button disabled={busy}>Activar envío</button>
        </Form>
      )}
      <Note note={note} />
    </section>
  );
}

export function Settings({ me, reloadMe, logout }: { me: Me; reloadMe: () => void; logout: () => Promise<void> }) {
  const { busy, note, run } = useAction();
  const { data, error, reload } = useLoad<Shelly>("/shelly", 10_000);
  const gateways = useLoad<Gateway[]>("/gateways", 10_000);
  // Adding a meter or revoking a gateway changes both lists.
  const reloadBoth = async () => {
    await Promise.all([reload(), gateways.reload()]);
  };
  return (
    <>
      <Recipients />
      {data ? (
        <>
          <ShellyTariff s={data} reload={reload} />
          <Meters s={data} gateways={gateways.data ?? []} reload={reloadBoth} />
          {gateways.data ? (
            <Gateways list={gateways.data} meters={data.meters} reload={reloadBoth} />
          ) : (
            <section className="panel">{gateways.error ?? "Cargando gateways…"}</section>
          )}
          <Assistant hasMain={data.meters.some((m) => !m.excluded)} />
        </>
      ) : (
        <section className="panel">{error ?? "Cargando Shelly…"}</section>
      )}
      <EnergyTariff />
      <Tariff me={me} reload={reloadMe} />
      <section className="panel">
        <h2>Tu cuenta</h2>
        <p className="muted">{me.email}</p>
        <button className="quiet" disabled={busy} onClick={() => run(logout)}>
          Salir
        </button>
        <Note note={note} />
      </section>
    </>
  );
}
