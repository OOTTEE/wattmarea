import { useState } from "react";
import { type Channels, type Me, type Reading, type Shelly, api, fmt } from "./api";
import { Field, Form, Note, useAction, useLoad } from "./ui";

const text = (d: FormData, k: string) => String(d.get(k) ?? "").trim();

function Tariff({ me, reload }: { me: Me; reload: () => void }) {
  const { busy, note, run } = useAction();
  return (
    <section className="panel">
      <h2>Zona e impuestos</h2>
      <p className="muted">
        El PVPC se publica sin impuestos. Pon los porcentajes de tu última factura: se usan en la web, en los avisos y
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

function Notifications() {
  const { data, error, reload } = useLoad<Channels>("/channels", 5000);
  const { busy, note, run } = useAction();
  const [link, setLink] = useState<string>();
  if (!data) return <section className="panel">{error ?? "Cargando avisos…"}</section>;
  const names = { email: "Mail", telegram: "Telegram" } as const;
  return (
    <section className="panel">
      <h2>Avisos</h2>
      <p className="muted">Cada noche, los precios del día siguiente con su gráfica, en cuanto se publican.</p>
      <ul className="channels">
        {(["telegram", "email"] as const).map((k) => {
          const c = data[k];
          return (
            <li key={k}>
              <strong>{names[k]}</strong>
              {c.linked ? (
                <span className="actions">
                  <label>
                    <input
                      type="checkbox"
                      checked={c.enabled}
                      disabled={busy}
                      onChange={(e) => {
                        const enabled = e.target.checked;
                        void run(async () => {
                          await api("PUT", `/channels/${k}`, { enabled });
                          await reload();
                        });
                      }}
                    />{" "}
                    Activo
                  </label>
                  <button
                    className="quiet"
                    disabled={busy || !c.available}
                    onClick={() => run(async () => (await api("POST", `/channels/${k}/test`), `Prueba enviada por ${names[k]}.`))}
                  >
                    Probar
                  </button>
                  {k === "telegram" && (
                    <button
                      className="quiet"
                      disabled={busy}
                      onClick={() =>
                        run(async () => {
                          await api("DELETE", "/channels/telegram");
                          setLink(undefined);
                          await reload();
                        })
                      }
                    >
                      Desvincular
                    </button>
                  )}
                </span>
              ) : !c.available ? (
                <span className="muted">No configurado en este servidor</span>
              ) : link ? (
                <a href={link} target="_blank" rel="noreferrer">
                  Abrir Telegram y pulsar Iniciar
                </a>
              ) : (
                <button
                  className="quiet"
                  disabled={busy}
                  onClick={() => run(async () => setLink((await api<{ url: string }>("POST", "/channels/telegram/link")).url))}
                >
                  Vincular
                </button>
              )}
            </li>
          );
        })}
      </ul>
      <label className="check">
        <input
          type="checkbox"
          checked={data.daily_summary}
          disabled={busy}
          onChange={(e) => {
            const enabled = e.target.checked;
            void run(async () => {
              await api("PUT", "/me/summary", { enabled });
              await reload();
            });
          }}
        />
        <span>
          Resumen del gasto del día anterior
          <small>Cada mañana a partir de las 8:00, por los canales activos. Necesita el medidor conectado.</small>
        </span>
      </label>
      {data.telegram.linked && (
        <p className="muted small">Al bot de Telegram le puedes preguntar /ahora, /hoy, /manana o /gasto.</p>
      )}
      <Note note={note} />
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

function ShellyMeter({ s, reload }: { s: Shelly; reload: () => Promise<void> }) {
  const { busy, note, run } = useAction();
  const [found, setFound] = useState<{ access: object; readings: Reading[] }>();
  if (s.device_id) {
    return (
      <section className="panel">
        <h2>Medidor</h2>
        <p>
          Dispositivo {s.device_id}, canal {(s.channel ?? 0) + 1}
        </p>
        {s.last_poll_error ? (
          <p className="note bad">⚠ {s.last_poll_error}</p>
        ) : (
          <p className="muted">
            {s.last_poll_at ? `Última lectura: ${fmt.when(s.last_poll_at)}` : "Primera lectura en menos de 5 minutos."}
          </p>
        )}
        <button
          className="quiet"
          disabled={busy}
          onClick={() =>
            run(async () => {
              await api("DELETE", "/shelly/meter");
              setFound(undefined);
              await reload();
            })
          }
        >
          Desconectar
        </button>
        <Note note={note} />
      </section>
    );
  }
  return (
    <section className="panel">
      <h2>Medidor</h2>
      {found ? (
        <>
          <p>¿Qué canal mide el consumo total de la casa?</p>
          <div className="row">
            {found.readings.map((r) => (
              <button
                key={r.channel}
                disabled={busy}
                onClick={() =>
                  run(async () => {
                    await api("PUT", "/shelly/meter", { ...found.access, channel: r.channel });
                    await reload();
                  })
                }
              >
                Canal {r.channel + 1}: {fmt.watts(r.power_w)}
              </button>
            ))}
            <button className="quiet" onClick={() => setFound(undefined)}>
              Volver
            </button>
          </div>
        </>
      ) : (
        <Form
          onSubmit={(d) =>
            run(async () => {
              const access = { server: text(d, "server"), auth_key: text(d, "auth_key"), device_id: text(d, "device_id") };
              setFound({ access, readings: await api<Reading[]>("POST", "/shelly/meter/test", access) });
            })
          }
        >
          <p className="muted">
            En la app de Shelly: ajustes de usuario, «Clave de autorización en la nube». Ahí están el servidor y la
            clave. El identificador está en la información del dispositivo.
          </p>
          <Field label="Servidor" name="server" required placeholder="shelly-21-eu.shelly.cloud" />
          <Field
            label="Clave de autorización"
            name="auth_key"
            type="password"
            autoComplete="off"
            required
            hint="Esta clave también permite controlar tus dispositivos. Se guarda cifrada y aquí solo se usa para leer."
          />
          <Field label="Identificador del dispositivo" name="device_id" required placeholder="b48a0a1cd978" />
          <button disabled={busy}>{busy ? "Comprobando…" : "Comprobar"}</button>
        </Form>
      )}
      <Note note={note} />
    </section>
  );
}

export function Settings({ me, reloadMe }: { me: Me; reloadMe: () => void }) {
  const { data, error, reload } = useLoad<Shelly>("/shelly", 10_000);
  return (
    <>
      <Notifications />
      {data ? (
        <>
          <ShellyTariff s={data} reload={reload} />
          <ShellyMeter s={data} reload={reload} />
        </>
      ) : (
        <section className="panel">{error ?? "Cargando Shelly…"}</section>
      )}
      <Tariff me={me} reload={reloadMe} />
    </>
  );
}
