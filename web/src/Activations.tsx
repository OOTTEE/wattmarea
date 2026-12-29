import { useState } from "react";
import { APPLIANCES, type Activation, type Activations as Data, type Appliance, api, fmt } from "./api";
import { Note, useAction, useLoad } from "./ui";

const FEW = 6;
const pct = new Intl.NumberFormat("es-ES", { style: "percent", maximumFractionDigits: 0 });

/** Appliance uses found by the assistant. It doesn't appear if it is turned off. */
export function Activations() {
  const { data, error, reload } = useLoad<Data>("/assistant/activations", 60_000);
  const { busy, note, run } = useAction();
  const [all, setAll] = useState(false);
  if (!data?.enabled) return null;
  const pending = waiting(data);
  const done = data.activations.filter((a) => a.label || sure(a, data));
  const list = all ? pending : pending.slice(0, FEW);
  const answer = (id: string, kind: string) =>
    run(async () => {
      await api("PUT", `/assistant/activations/${id}`, { kind: kind || null });
      await reload();
      return kind && kind !== "other" ? "Anotado. Servirá de ejemplo." : "Anotado.";
    });
  const row = (a: Activation) => (
    <Use key={a.id} a={a} data={data} busy={busy} onAnswer={(kind) => answer(a.id, kind)} />
  );
  const { identified: known, progress } = data;
  return (
    <section className="panel">
      <h2>Aparatos detectados{!progress.ready && " (en pruebas)"}</h2>
      {error && <p className="note bad">⚠ {error}</p>}
      {known && (
        <p>
          <strong>{pct.format(known.kwh / known.total_kwh)}</strong> del consumo tiene nombre: {fmt.kwh(known.kwh)} de{" "}
          {fmt.kwh(known.total_kwh)} kWh <span className="muted">desde el {fmt.when(known.from)}</span>
        </p>
      )}
      {data.activations.length === 0 ? (
        <p className="empty-state">
          Todavía no hay usos de aparatos. Aparecen unos minutos después de encender un aparato.
        </p>
      ) : pending.length === 0 ? (
        <p className="muted">No hay nada pendiente de responder.</p>
      ) : (
        <>
          <h3>Pendientes de responder</h3>
          <p className="muted small">
            El porcentaje es la confianza. Dile qué era cada uno: sin ejemplos no pasa del 60 %, y desde tres empieza a
            reconocerlo solo.
          </p>
          <ul className="uses">{list.map(row)}</ul>
        </>
      )}
      {pending.length > FEW && (
        <button type="button" className="quiet" aria-expanded={all} onClick={() => setAll(!all)}>
          {all ? "Ver menos" : `Ver los ${pending.length} pendientes`}
        </button>
      )}
      <Note note={note} />
      {done.length > 0 && (
        <details>
          <summary>
            {done.length === 1 ? "1 uso identificado" : `${done.length} usos identificados`} en los últimos 14 días
          </summary>
          <ul className="uses">{done.map(row)}</ul>
        </details>
      )}
      {(!progress.ready || data.hits.length > 0) && (
        <details>
          <summary>Cuánto acierta</summary>
          {data.hits.length > 0 && (
            <p>
              Primera opción acertada: {data.hits.map((h) => `${APPLIANCES[h.kind]}, ${h.right} de ${h.total}`).join(" · ")}
            </p>
          )}
          {!progress.ready && (
            <p className="muted">
              Deja de estar en pruebas con {progress.answered_needed} respuestas (llevas {progress.answered}) y{" "}
              {progress.sure_needed} usos reconocidos con seguridad y comprobados, con un 90 % de aciertos (llevas{" "}
              {progress.sure_right} de {progress.sure}).
            </p>
          )}
        </details>
      )}
    </section>
  );
}

/** Without an answer. What is assigned automatically doesn't need one, but can be corrected. */
const waiting = (data: Data) => data.activations.filter((a) => !a.label && !sure(a, data));
const LA: Appliance[] = ["washer", "dryer", "fridge", "hob"];

/** The latest question, to answer with one tap. It doesn't appear if there is none. */
export function Question() {
  const { data, reload } = useLoad<Data>("/assistant/activations", 60_000);
  const { busy, note, run } = useAction();
  if (!data?.enabled) return null;
  const pending = waiting(data);
  // While it is running, its shape still changes.
  const a = pending.find((x) => !x.running);
  if (!a) return note ? <Note note={note} /> : null;
  const [kind, p] = a.guesses[0] ?? ["unknown", 1];
  const guess = kind !== "unknown" && p >= data.likely ? kind : undefined;
  const name = guess && `${LA.includes(guess) ? "la" : "el"} ${APPLIANCES[guess].toLowerCase()}`;
  return (
    <section className="panel ask">
      <div>
        <h2>¿Qué era?</h2>
        <p>
          {when(a, data)} · {fmt.kwh(a.wh / 1000)} kWh{name && `. Parece ${name}.`}
        </p>
        <p className="muted small">{shape(a)}</p>
      </div>
      <span className="actions">
        {guess && (
          <button
            disabled={busy}
            onClick={() =>
              run(async () => {
                await api("PUT", `/assistant/activations/${a.id}`, { kind: guess });
                await reload();
                return "Anotado. Servirá de ejemplo.";
              })
            }
          >
            Sí, {name}
          </button>
        )}
        <a className="button quiet" href="#/aparatos">
          {guess ? "Era otra cosa" : "Responder"}
        </a>
      </span>
      {pending.length > 1 && <p className="muted small">Hay {pending.length} usos sin responder en Aparatos.</p>}
      <Note note={note} />
    </section>
  );
}

const sure = (a: Activation, data: Data) => {
  const [kind, p] = a.guesses[0] ?? ["unknown", 1];
  return kind !== "unknown" && p >= data.sure;
};

function Use(props: { a: Activation; data: Data; busy: boolean; onAnswer: (kind: string) => void }) {
  const { a, data } = props;
  const { name, state } = verdict(a, data);
  const others = a.label
    ? []
    : a.guesses.filter(([k, p]) => k !== "unknown" && p >= 0.1 && APPLIANCES[k] !== name);
  // On the same clamp and at the same time as another that used more: it is another appliance, not a piece of it.
  const during = data.activations.find(
    (b) =>
      b.id !== a.id &&
      b.meter === a.meter &&
      b.wh > a.wh &&
      Date.parse(b.started_at) < Date.parse(a.ended_at) &&
      Date.parse(b.ended_at) > Date.parse(a.started_at),
  );
  return (
    <li>
      <div>
        <strong>{name}</strong> <span className="muted">{state}</span>
        <p>
          {when(a, data)} · {fmt.kwh(a.wh / 1000)} kWh
        </p>
        <p className="muted small">
          {shape(a)}
          {a.meter && ` · En «${a.meter}»`}
          {others.length > 0 &&
            ` · También podría ser ${others.map(([k, p]) => `${APPLIANCES[k as Appliance].toLowerCase()} (${pct.format(p)})`).join(", ")}`}
          {a.cut && " · Faltan lecturas"}
        </p>
        {during && (
          <p className="small">
            Otro aparato, a la vez que el de las {fmt.hour(during.started_at, data.timezone)} (
            {verdict(during, data).name.toLowerCase()}).
          </p>
        )}
      </div>
      <label className="field">
        <span>¿Qué era?</span>
        <select
          value={a.label ?? ""}
          disabled={props.busy}
          aria-label={`¿Qué era? ${when(a, data)}`}
          onChange={(e) => props.onAnswer(e.target.value)}
        >
          <option value="">Sin responder</option>
          {[...data.known, "other" as const].map((k) => (
            <option key={k} value={k}>
              {APPLIANCES[k]}
            </option>
          ))}
        </select>
      </label>
    </li>
  );
}

/** «sáb, 26 dic, 14:06–14:09» */
function when(a: Activation, data: Data) {
  const day = new Date(a.started_at).toLocaleDateString("es-ES", {
    weekday: "short",
    day: "numeric",
    month: "short",
    timeZone: data.timezone,
  });
  return `${day}, ${fmt.hour(a.started_at, data.timezone)}–${a.running ? "ahora" : fmt.hour(a.ended_at, data.timezone)}`;
}

function verdict(a: Activation, data: Data) {
  if (a.label) return { name: a.label === "other" ? "Otro aparato" : APPLIANCES[a.label], state: "confirmado" };
  const [kind, p] = a.guesses[0] ?? ["unknown", 1];
  if (kind === "unknown" || p < data.likely) return { name: "Sin identificar", state: "" };
  return { name: APPLIANCES[kind], state: p >= data.sure ? pct.format(p) : `probable, ${pct.format(p)}` };
}

function shape(a: Activation) {
  const secs = (h: Activation["heats"][number]) => (Date.parse(h.to) - Date.parse(h.from)) / 1000;
  const minutes = (s: number) => {
    const min = Math.round(s / 60);
    return min < 1 ? "menos de 1 min" : min < 60 ? `${min} min` : `${Math.floor(min / 60)} h ${min % 60} min`;
  };
  const heats = a.heats.filter((h) => !h.motor);
  const motor = a.heats.find((h) => h.motor);
  const total = heats.reduce((n, h) => n + secs(h), 0);
  const mean = heats.reduce((n, h) => n + h.watts * secs(h), 0) / Math.max(1, total);
  const watts = fmt.watts(Math.round(mean / 50) * 50);
  const text =
    heats.length === 1
      ? `Gastó ${minutes(total)} a unos ${watts}`
      : `Gastó ${heats.length} veces, ${minutes(total)} en total, a unos ${watts}`;
  return motor ? `${text}, y ${minutes(secs(motor))} más de motor` : text;
}
