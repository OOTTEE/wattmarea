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

const MAX = 10;
type Local = { address: string; user: string; password: string };
type Access = { server?: string; auth_key?: string; device_id?: string; local?: Local; gateway?: string };
type Way = "gateway" | "local" | "cloud";
const WAYS: [Way, string][] = [
  ["gateway", "Gateway"],
  ["local", "Red local"],
  ["cloud", "Nube de Shelly"],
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
      <h2>Medidores</h2>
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
                  return "Origen cambiado. El histórico se conserva.";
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
                const last = s.meters.length === 1 ? " También se borra su clave o contraseña." : "";
                if (!confirm(`¿Quitar ${m.name}? Se conservan sus lecturas.${last}`)) return;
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
        <p className="note bad">⚠ Todas las pinzas están excluidas: no hay total de la casa.</p>
      )}
      {!open && s.meters.length < MAX && <button onClick={() => setAdding(true)}>Añadir medidor</button>}
      {open && !found && (
        <AccessForm
          s={s}
          offers={offers(gateways, s.meters)}
          busy={busy}
          submit="Comprobar"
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
              return "Medidor añadido.";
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
      {way && ways.length > 1 && <Tabs label="De dónde se lee" value={way} options={ways} onChange={setWay} />}
      {way === "gateway" && <GatewayFields offers={props.offers} />}
      {way === "local" && <LocalFields address={device?.address} />}
      {way === "cloud" && <CloudFields s={s} device={device} />}
      <span className="actions">
        <button disabled={busy}>{busy ? "Comprobando…" : props.submit}</button>
        {props.cancel && (
          <button type="button" className="quiet" onClick={props.cancel}>
            Cancelar
          </button>
        )}
      </span>
    </Form>
  );
}

function GatewayFields({ offers }: { offers: Offer[] }) {
  return (
    <label className="field">
      <span>Dispositivo</span>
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
        <p className="muted">Se usa la clave de Shelly que ya está guardada.</p>
      ) : (
        <>
          <p className="muted">
            En la app de Shelly: ajustes de usuario, «Clave de autorización en la nube». Ahí están el servidor y la
            clave.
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
        </>
      )}
      {!device && (
        <Field
          label="Identificador del dispositivo"
          name="device_id"
          required
          placeholder="b48a0a1cd978"
          hint="Está en la app de Shelly, en la información del dispositivo."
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
      if (list.length === 0) throw new Error("No se ha encontrado ningún Shelly en la red.");
    });
  return (
    <>
      <p className="muted">
        Wattmarea lee el Shelly directamente, sin su nube. Solo los de primera generación, como el Shelly EM.
      </p>
      <span className="actions">
        <button type="button" className="quiet" disabled={busy} onClick={search}>
          {busy ? "Buscando…" : "Buscar en mi red"}
        </button>
      </span>
      <Note note={note} />
      {found && found.length > 0 && (
        <fieldset className="stacked">
          <legend>Encontrados</legend>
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
              {!f.supported ? " · solo por la nube" : f.needs_password && " · pide contraseña"}
            </label>
          ))}
        </fieldset>
      )}
      <Field
        label="Dirección en la red"
        name="address"
        required
        inputMode="decimal"
        placeholder="192.168.1.50"
        value={address}
        onChange={(e) => setAddress(e.target.value)}
        hint="Resérvala en el router: si cambia, el medidor deja de leerse."
      />
      <Field label="Usuario" name="user" autoComplete="off" autoCapitalize="none" defaultValue="admin" />
      <Field
        label="Contraseña"
        name="password"
        type="password"
        autoComplete="off"
        hint="La del propio aparato, no la de tu cuenta de Shelly. Vacía si no pide. Se guarda cifrada."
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
          <strong>De dónde se lee {m.name}</strong>
        </p>
        <p className="muted small">
          Cambian todas las pinzas de este aparato. El histórico se conserva y no se cuenta nada dos veces.
        </p>
        <AccessForm
          s={props.s}
          offers={props.offers}
          busy={busy}
          submit="Cambiar"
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
            Dispositivo {m.device_id}, canal {m.channel + 1}
            {m.gateway
              ? `, por el gateway ${m.gateway}`
              : m.address
                ? `, en la red local (${m.address})`
                : ", por la nube de Shelly"}
            {m.last_poll_at && `. Última lectura: ${fmt.when(m.last_poll_at)}`}
          </p>
          <span className="actions">
            <button disabled={busy}>Guardar</button>
            <button type="button" className="quiet" onClick={() => setEditing(false)}>
              Cancelar
            </button>
            {(props.s.local_network || m.address || m.gateway || props.offers.length > 0) && (
              <button type="button" className="quiet" disabled={busy} onClick={() => setMoving(true)}>
                Cambiar de dónde se lee
              </button>
            )}
            <button
              type="button"
              className="quiet danger"
              aria-label={`Quitar medidor ${m.name}`}
              disabled={busy}
              onClick={props.remove}
            >
              Quitar medidor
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
            m.excluded && "excluida del total",
            m.address && "red local",
            m.gateway && `gateway ${m.gateway}`,
            // A bare «Otro» says nothing.
            m.appliances.some((a) => a !== "other") && applianceNames(m.appliances),
            !m.last_poll_at && !m.last_poll_error && "primera lectura en menos de 5 minutos",
          ]
            .filter(Boolean)
            .join(" · ")}
        </span>
        {m.last_poll_error && <span className="note bad small">⚠ {m.last_poll_error}</span>}
        {m.gateway && silent(m.last_poll_at) && m.last_poll_at && (
          <span className="note bad small">
            ⚠ El gateway no envía este medidor desde el {fmt.when(m.last_poll_at)}.
          </span>
        )}
        {/* A few negative watts are measurement noise. */}
        {m.power_w !== null && m.power_w < -10 && (
          <span className="note bad small">
            ⚠ Potencia negativa: la pinza puede estar al revés. Es normal si tienes placas solares.
          </span>
        )}
      </div>
      <span className="actions">
        <button className="quiet" aria-label={`Editar ${m.name}`} disabled={busy} onClick={() => setEditing(true)}>
          Editar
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
      <Field label="Nombre" name="name" required maxLength={60} defaultValue={m?.name ?? (others ? "" : "General")} />
      <label className="check">
        <input
          type="checkbox"
          name="excluded"
          checked={excluded}
          onChange={(e) => setExcluded(e.target.checked)}
        />
        <span>
          Excluida de la suma total
          <small>Márcala si mide una línea que otra pinza ya cuenta. Su consumo se verá en «En qué se va».</small>
        </span>
      </label>
      {!excluded && others && (
        <p className="muted small">Se sumará a las demás pinzas que no están excluidas.</p>
      )}
      {m && excluded !== m.excluded && (
        <p className="muted small">El cambio cuenta desde ahora. El histórico anterior no se modifica.</p>
      )}
      {excluded && (
        <fieldset>
          <legend>Qué aparatos hay en esa línea</legend>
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
        <span>Canal</span>
        <select name="channel">
          {props.readings.map((r) => (
            <option key={r.channel} value={r.channel}>
              Canal {r.channel + 1}: {fmt.watts(r.power_w)} ahora
            </option>
          ))}
        </select>
      </label>
      <Options others={props.others} />
      <span className="actions">
        <button disabled={props.busy}>Añadir</button>
        <button type="button" className="quiet" onClick={props.back}>
          Volver
        </button>
      </span>
    </Form>
  );
}
