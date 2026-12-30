import { useState } from "react";
import {
  APPLIANCES,
  type Appliance,
  type FoundShelly,
  type Gateway,
  type Meter,
  type Reading,
  type Shelly,
  api,
  applianceNames,
  fmt,
} from "./api";
import { type Offer, offers, silent } from "./Gateways";
import { Field, Form, Note, Tabs, useAction } from "./ui";
import { t } from "./i18n";

const MAX = 10;
type Local = { address: string; user: string; password: string };
type Access = { server?: string; auth_key?: string; device_id?: string; local?: Local; gateway?: string };
type Way = "gateway" | "local" | "cloud";
const WAYS: [Way, string][] = [
  ["gateway", "Gateway"],
  ["local", t("Red local")],
  ["cloud", t("Nube de Shelly")],
];
const text = (d: FormData, k: string) => String(d.get(k) ?? "").trim();

export function Meters(props: { s: Shelly; gateways: Gateway[]; reload: () => Promise<void> }) {
  const { s, gateways, reload } = props;
  const { busy, note, run } = useAction();
  const [adding, setAdding] = useState(false);
  const [found, setFound] = useState<{ access: Access; readings: Reading[] }>();
  const open = adding || s.meters.length === 0;
  const hasMain = s.meters.some((m) => !m.excluded);
  const close = () => {
    setFound(undefined);
    setAdding(false);
  };

  return (
    <section className="panel">
      <h2>{t("Medidores")}</h2>
      {s.meters.length > 0 && (
        <ul className="people compact">
          {s.meters.map((m) => (
            <Row
              key={m.id}
              m={m}
              s={s}
              offers={offers(gateways, s.meters, m)}
              busy={busy}
              move={async (access) => {
                let moved = false;
                await run(async () => {
                  await api("PUT", `/shelly/meters/${m.id}/source`, access);
                  moved = true;
                  await reload();
                  return t("Origen cambiado. El histórico se conserva.");
                });
                return moved;
              }}
              others={s.meters.some((o) => o.id !== m.id && !o.excluded)}
              save={async (v) => {
                let saved = false;
                await run(async () => {
                  await api("PUT", `/shelly/meters/${m.id}`, v);
                  saved = true;
                  await reload();
                });
                return saved;
              }}
              remove={() => {
                const last = s.meters.length === 1 ? t(" También se borra su clave o contraseña.") : "";
                if (!confirm(t("¿Quitar {0}? Se conservan sus lecturas.{1}", m.name, last))) return;
                void run(async () => {
                  await api("DELETE", `/shelly/meters/${m.id}`);
                  await reload();
                });
              }}
            />
          ))}
        </ul>
      )}
      {s.meters.length > 0 && !hasMain && (
        <p className="note bad">⚠ {t("Todas las pinzas están excluidas: no hay total de la casa.")}</p>
      )}
      {!open && s.meters.length < MAX && <button onClick={() => setAdding(true)}>{t("Añadir medidor")}</button>}
      {open && !found && (
        <AccessForm
          s={s}
          offers={offers(gateways, s.meters)}
          busy={busy}
          submit={t("Comprobar")}
          cancel={s.meters.length > 0 ? close : undefined}
          onSubmit={(access) =>
            run(async () => {
              setFound({ access, readings: await api<Reading[]>("POST", "/shelly/meters/test", access) });
            })
          }
        />
      )}
      {open && found && (
        <NewMeter
          readings={found.readings}
          others={hasMain}
          busy={busy}
          back={() => setFound(undefined)}
          save={(body) =>
            run(async () => {
              await api("POST", "/shelly/meters", { ...found.access, ...body });
              close();
              await reload();
              return t("Medidor añadido.");
            })
          }
        />
      )}
      <Note note={note} />
    </section>
  );
}

/** How to reach a device: through a gateway, on the home network or through the cloud. `device`: the one already added. */
function AccessForm(props: {
  s: Shelly;
  offers: Offer[];
  busy: boolean;
  submit: string;
  device?: Meter;
  cancel?: () => void;
  onSubmit: (access: Access) => void;
}) {
  const { s, busy, device } = props;
  // A meter that a gateway already sends isn't offered again by it.
  const ways = WAYS.filter(([w]) => (w === "gateway" ? props.offers.length > 0 : w === "cloud" || s.local_network));
  const [chosen, setWay] = useState<Way>();
  const way = ways.some(([w]) => w === chosen) ? chosen : ways[0]?.[0];
  const submit = (d: FormData) => {
    if (way === "gateway") {
      const offer = props.offers[Number(d.get("offer"))];
      if (offer) props.onSubmit({ gateway: offer.gateway, device_id: offer.device_id });
      return;
    }
    if (way === "local") {
      const local = { address: text(d, "address"), user: text(d, "user"), password: String(d.get("password") ?? "") };
      return props.onSubmit({ local });
    }
    const access: Access = { device_id: device?.device_id ?? text(d, "device_id") };
    if (!s.server) Object.assign(access, { server: text(d, "server"), auth_key: text(d, "auth_key") });
    props.onSubmit(access);
  };
  return (
    <Form onSubmit={submit}>
      {way && ways.length > 1 && <Tabs label={t("De dónde se lee")} value={way} options={ways} onChange={setWay} />}
      {way === "gateway" && <GatewayFields offers={props.offers} />}
      {way === "local" && <LocalFields address={device?.address} />}
      {way === "cloud" && <CloudFields s={s} device={device} />}
      <span className="actions">
        <button disabled={busy}>{busy ? t("Comprobando…") : props.submit}</button>
        {props.cancel && (
          <button type="button" className="quiet" onClick={props.cancel}>
            {t("Cancelar")}
          </button>
        )}
      </span>
    </Form>
  );
}

function GatewayFields({ offers }: { offers: Offer[] }) {
  return (
    <label className="field">
      <span>{t("Dispositivo")}</span>
      <select name="offer">
        {offers.map((o, i) => (
          <option key={`${o.gateway} ${o.device_id}`} value={i}>
            {o.device_id}: {fmt.watts(o.watts)} ({o.name})
          </option>
        ))}
      </select>
    </label>
  );
}

function CloudFields({ s, device }: { s: Shelly; device?: Meter }) {
  return (
    <>
      {s.server ? (
        <p className="muted">{t("Se usa la clave de Shelly que ya está guardada.")}</p>
      ) : (
        <>
          <p className="muted">
            {t("En la app de Shelly: ajustes de usuario, «Clave de autorización en la nube». Ahí están el servidor y la clave.")}
          </p>
          <Field label={t("Servidor")} name="server" required placeholder="shelly-21-eu.shelly.cloud" />
          <Field
            label={t("Clave de autorización")}
            name="auth_key"
            type="password"
            autoComplete="off"
            required
            hint={t("Esta clave también permite controlar tus dispositivos. Se guarda cifrada y aquí solo se usa para leer.")}
          />
        </>
      )}
      {!device && (
        <Field
          label={t("Identificador del dispositivo")}
          name="device_id"
          required
          placeholder="b48a0a1cd978"
          hint={t("Está en la app de Shelly, en la información del dispositivo.")}
        />
      )}
    </>
  );
}

function LocalFields(props: { address?: string | null }) {
  const { busy, note, run } = useAction();
  const [address, setAddress] = useState(props.address ?? "");
  const [found, setFound] = useState<FoundShelly[]>();
  const search = () =>
    run(async () => {
      const list = await api<FoundShelly[]>("POST", "/shelly/local/discover");
      setFound(list);
      if (list.length === 0) throw new Error(t("No se ha encontrado ningún Shelly en la red."));
    });
  return (
    <>
      <p className="muted">
        {t("Wattmarea lee el Shelly directamente, sin su nube. Solo los de primera generación, como el Shelly EM.")}
      </p>
      <span className="actions">
        <button type="button" className="quiet" disabled={busy} onClick={search}>
          {busy ? t("Buscando…") : t("Buscar en mi red")}
        </button>
      </span>
      <Note note={note} />
      {found && found.length > 0 && (
        <fieldset className="stacked">
          <legend>{t("Encontrados")}</legend>
          {found.map((f) => (
            <label key={f.address}>
              <input
                type="radio"
                name="found"
                disabled={!f.supported}
                checked={address === f.address}
                onChange={() => setAddress(f.address)}
              />{" "}
              {f.model} · {f.address}
              {!f.supported ? t(" · solo por la nube") : f.needs_password && t(" · pide contraseña")}
            </label>
          ))}
        </fieldset>
      )}
      <Field
        label={t("Dirección en la red")}
        name="address"
        required
        inputMode="decimal"
        placeholder="192.168.1.50"
        value={address}
        onChange={(e) => setAddress(e.target.value)}
        hint={t("Resérvala en el router: si cambia, el medidor deja de leerse.")}
      />
      <Field label={t("Usuario")} name="user" autoComplete="off" autoCapitalize="none" defaultValue="admin" />
      <Field
        label={t("Contraseña")}
        name="password"
        type="password"
        autoComplete="off"
        hint={t("La del propio aparato, no la de tu cuenta de Shelly. Vacía si no pide. Se guarda cifrada.")}
      />
    </>
  );
}

type Values = { name: string; excluded: boolean; appliances: Appliance[] };

function Row(props: {
  m: Meter;
  s: Shelly;
  offers: Offer[];
  others: boolean;
  busy: boolean;
  move: (access: Access) => Promise<boolean>;
  save: (v: Values) => Promise<boolean>;
  remove: () => void;
}) {
  const { m, busy } = props;
  const [editing, setEditing] = useState(false);
  const [moving, setMoving] = useState(false);
  if (moving) {
    return (
      <li className="editing">
        <p>
          <strong>{t("De dónde se lee {0}", m.name)}</strong>
        </p>
        <p className="muted small">
          {t("Cambian todas las pinzas de este aparato. El histórico se conserva y no se cuenta nada dos veces.")}
        </p>
        <AccessForm
          s={props.s}
          offers={props.offers}
          busy={busy}
          submit={t("Cambiar")}
          device={m}
          cancel={() => setMoving(false)}
          onSubmit={async (access) => {
            if (await props.move(access)) {
              setMoving(false);
              setEditing(false);
            }
          }}
        />
      </li>
    );
  }
  if (editing) {
    return (
      <li className="editing">
        <Form
          onSubmit={async (d) => {
            if (await props.save(values(d))) setEditing(false);
          }}
        >
          <Options m={m} others={props.others} />
          <p className="muted small">
            {t("Dispositivo {0}, canal {1}{2}{3}", m.device_id, m.channel + 1, m.gateway
              ? t(", por el gateway {0}", m.gateway)
              : m.address
                ? t(", en la red local ({0})", m.address)
                : t(", por la nube de Shelly"), m.last_poll_at && t(". Última lectura: {0}", fmt.when(m.last_poll_at)))}
          </p>
          <span className="actions">
            <button disabled={busy}>{t("Guardar")}</button>
            <button type="button" className="quiet" onClick={() => setEditing(false)}>
              {t("Cancelar")}
            </button>
            {(props.s.local_network || m.address || m.gateway || props.offers.length > 0) && (
              <button type="button" className="quiet" disabled={busy} onClick={() => setMoving(true)}>
                {t("Cambiar de dónde se lee")}
              </button>
            )}
            <button
              type="button"
              className="quiet danger"
              aria-label={t("Quitar medidor {0}", m.name)}
              disabled={busy}
              onClick={props.remove}
            >
              {t("Quitar medidor")}
            </button>
          </span>
        </Form>
      </li>
    );
  }
  return (
    <li>
      <div>
        <strong>{m.name}</strong>
        <span className="muted small">
          {[
            m.power_w !== null && fmt.watts(m.power_w),
            m.excluded && t("excluida del total"),
            m.address && t("red local"),
            m.gateway && t("gateway {0}", m.gateway),
            // A bare «Otro» says nothing.
            m.appliances.some((a) => a !== "other") && applianceNames(m.appliances),
            !m.last_poll_at && !m.last_poll_error && t("primera lectura en menos de 5 minutos"),
          ]
            .filter(Boolean)
            .join(" · ")}
        </span>
        {m.last_poll_error && <span className="note bad small">⚠ {m.last_poll_error}</span>}
        {m.gateway && silent(m.last_poll_at) && m.last_poll_at && (
          <span className="note bad small">
            ⚠ {t("El gateway no envía este medidor desde el {0}.", fmt.when(m.last_poll_at))}
          </span>
        )}
        {/* A few negative watts are measurement noise. */}
        {m.power_w !== null && m.power_w < -10 && (
          <span className="note bad small">
            ⚠ {t("Potencia negativa: la pinza puede estar al revés. Es normal si tienes placas solares.")}
          </span>
        )}
      </div>
      <span className="actions">
        <button className="quiet" aria-label={t("Editar {0}", m.name)} disabled={busy} onClick={() => setEditing(true)}>
          {t("Editar")}
        </button>
      </span>
    </li>
  );
}

const values = (d: FormData): Values => ({
  name: text(d, "name"),
  excluded: d.has("excluded"),
  appliances: d.getAll("appliances") as Appliance[],
});

/** Name, exclusion and appliances. `others`: there are more clamps that add up. */
function Options({ m, others }: { m?: Meter; others: boolean }) {
  const [excluded, setExcluded] = useState(m?.excluded ?? false);
  return (
    <>
      <Field label={t("Nombre")} name="name" required maxLength={60} defaultValue={m?.name ?? (others ? "" : t("General"))} />
      <label className="check">
        <input
          type="checkbox"
          name="excluded"
          checked={excluded}
          onChange={(e) => setExcluded(e.target.checked)}
        />
        <span>
          {t("Excluida de la suma total")}
          <small>{t("Márcala si mide una línea que otra pinza ya cuenta. Su consumo se verá en «En qué se va».")}</small>
        </span>
      </label>
      {!excluded && others && (
        <p className="muted small">{t("Se sumará a las demás pinzas que no están excluidas.")}</p>
      )}
      {m && excluded !== m.excluded && (
        <p className="muted small">{t("El cambio cuenta desde ahora. El histórico anterior no se modifica.")}</p>
      )}
      {excluded && (
        <fieldset>
          <legend>{t("Qué aparatos hay en esa línea")}</legend>
          {Object.entries(APPLIANCES).map(([id, name]) => (
            <label key={id}>
              <input
                type="checkbox"
                name="appliances"
                value={id}
                defaultChecked={m?.appliances.includes(id as Appliance)}
              />{" "}
              {name}
            </label>
          ))}
        </fieldset>
      )}
    </>
  );
}

function NewMeter(props: {
  readings: Reading[];
  others: boolean;
  busy: boolean;
  back: () => void;
  save: (body: Values & { channel: number }) => void;
}) {
  return (
    <Form onSubmit={(d) => props.save({ channel: Number(d.get("channel")), ...values(d) })}>
      <label className="field">
        <span>{t("Canal")}</span>
        <select name="channel">
          {props.readings.map((r) => (
            <option key={r.channel} value={r.channel}>
              {t("Canal {0}: {1} ahora", r.channel + 1, fmt.watts(r.power_w))}
            </option>
          ))}
        </select>
      </label>
      <Options others={props.others} />
      <span className="actions">
        <button disabled={props.busy}>{t("Añadir")}</button>
        <button type="button" className="quiet" onClick={props.back}>
          {t("Volver")}
        </button>
      </span>
    </Form>
  );
}
