import { useState } from "react";
import { type Gateway, type Meter, type NewGateway, api, fmt } from "./api";
import { Field, Form, Note, useAction } from "./ui";
import { t } from "./i18n";

const MAX = 5;
const GUIDE = "https://github.com/OOTTEE/wattmarea-gateway#install";
/** A gateway sends at least every 5 minutes, also after a failure. */
const SILENT_MS = 15 * 60_000;
export const silent = (last: string | null) => last !== null && Date.now() - Date.parse(last) > SILENT_MS;

/** As in the server: some first-generation Shelly are known by the end of their MAC. */
export function sameDevice(a: string, b: string) {
  const [x, y] = [a.toLowerCase(), b.toLowerCase()];
  const mac = (v: string) => /^[0-9a-f]{6,}$/.test(v);
  return x === y || (mac(x) && mac(y) && (x.endsWith(y) || y.endsWith(x)));
}

/** What a gateway sends that no meter reads yet, whichever source the meter has. */
const pending = (g: Gateway, meters: Meter[]) =>
  g.seen.filter((d) => !meters.some((m) => m.channel === d.channel && sameDevice(m.device_id, d.device_id)));

export type Offer = { gateway: string; name: string; device_id: string; watts: number };

/** Devices to choose from: the ones to add or, with `device`, the ones that are that meter. */
export function offers(gateways: Gateway[], meters: Meter[], device?: Meter): Offer[] {
  return gateways.flatMap((g) => {
    const seen = device ? g.seen.filter((d) => sameDevice(d.device_id, device.device_id)) : pending(g, meters);
    return [...new Set(seen.map((d) => d.device_id))].map((id) => ({
      gateway: g.id,
      name: g.name,
      device_id: id,
      watts: seen.filter((d) => d.device_id === id).reduce((sum, d) => sum + d.power_w, 0),
    }));
  });
}

export function Gateways(props: { list: Gateway[]; meters: Meter[]; reload: () => Promise<void> }) {
  const { list, meters, reload } = props;
  const { busy, note, run } = useAction();
  const [adding, setAdding] = useState(false);
  const [created, setCreated] = useState<{ name: string; token: string }>();

  const create = (d: FormData) =>
    run(async () => {
      const name = String(d.get("name") ?? "").trim();
      const { token } = await api<NewGateway>("POST", "/gateways", { name });
      setCreated({ name, token });
      setAdding(false);
      await reload();
    });
  const revoke = (g: Gateway) => {
    const text = t("¿Anular {0}? Deja de poder enviar al momento. Sus medidores conservan el histórico, pero no tendrán lecturas nuevas hasta que cambies de dónde se leen.", g.name);
    if (!confirm(text)) return;
    void run(async () => {
      await api("DELETE", `/gateways/${g.id}`);
      await reload();
      return t("Gateway anulado.");
    });
  };

  return (
    <section className="panel">
      <h2>Gateways</h2>
      <p className="muted">
        {t("Un gateway es un programa que instalas en casa: lee los medidores por tu red y envía aquí las lecturas. Las contraseñas de los aparatos no salen de tu casa.")}{" "}
        <a href={GUIDE} target="_blank" rel="noreferrer">
          {t("Cómo instalarlo")}
        </a>
      </p>
      {created && <Token {...created} close={() => setCreated(undefined)} />}
      {list.length > 0 && (
        <ul className="people compact">
          {list.map((g) => (
            <Row key={g.id} g={g} waiting={pending(g, meters).length} busy={busy} revoke={() => revoke(g)} />
          ))}
        </ul>
      )}
      {adding ? (
        <Form onSubmit={create}>
          <Field label={t("Nombre")} name="name" required maxLength={60} defaultValue={list.length ? "" : t("Casa")} />
          <span className="actions">
            <button disabled={busy}>{t("Crear")}</button>
            <button type="button" className="quiet" onClick={() => setAdding(false)}>
              {t("Cancelar")}
            </button>
          </span>
        </Form>
      ) : (
        !created && list.length < MAX && <button onClick={() => setAdding(true)}>{t("Crear gateway")}</button>
      )}
      <Note note={note} />
    </section>
  );
}

function Row({ g, waiting, busy, revoke }: { g: Gateway; waiting: number; busy: boolean; revoke: () => void }) {
  return (
    <li>
      <div>
        <strong>{g.name}</strong>
        <span className="muted small">
          {g.last_seen_at ? t("Último envío: {0}", fmt.when(g.last_seen_at)) : t("Todavía no ha enviado nada")}
        </span>
        {waiting > 0 && (
          <span className="muted small">
            {waiting === 1
              ? t("Envía un canal sin medidor. Añádelo en «Medidores».")
              : t("Envía {0} canales sin medidor. Añádelos en «Medidores».", waiting)}
          </span>
        )}
        {silent(g.last_seen_at) && (
          <span className="note bad small">⚠ {t("Ha dejado de enviar. Comprueba que está encendido y tiene conexión.")}</span>
        )}
      </div>
      <span className="actions">
        <button className="quiet danger" aria-label={t("Anular {0}", g.name)} disabled={busy} onClick={revoke}>
          {t("Anular")}
        </button>
      </span>
    </li>
  );
}

function Token({ name, token, close }: { name: string; token: string; close: () => void }) {
  const { note, run } = useAction();
  return (
    <div className="token">
      <Field
        label={t("Token de {0}", name)}
        readOnly
        value={token}
        autoComplete="off"
        onFocus={(e) => e.currentTarget.select()}
        hint={t("Cópialo ahora en gateway.toml: no se vuelve a mostrar. Solo permite enviar lecturas.")}
      />
      <span className="actions">
        {/* Browsers only allow it with https; without it, the field selects itself. */}
        {navigator.clipboard && (
          <button
            type="button"
            onClick={() =>
              run(async () => {
                await navigator.clipboard.writeText(token);
                return t("Copiado.");
              })
            }
          >
            {t("Copiar")}
          </button>
        )}
        <button type="button" className="quiet" onClick={close}>
          {t("Ya lo he guardado")}
        </button>
      </span>
      <Note note={note} />
    </div>
  );
}
