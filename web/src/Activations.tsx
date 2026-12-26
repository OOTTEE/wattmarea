import { useState } from "react";
import { APPLIANCES, type Activation, type Activations as Data, type Appliance, api, fmt } from "./api";
import { Note, useAction, useLoad } from "./ui";

const FEW = 6;
const pct = new Intl.NumberFormat("es-ES", { style: "percent", maximumFractionDigits: 0 });

/** Usos de aparatos encontrados por el asistente. No aparece si está desactivado. */
export function Activations() {
  const { data, error, reload } = useLoad<Data>("/assistant/activations", 60_000);
  const { busy, note, run } = useAction();
  const [all, setAll] = useState(false);
  if (!data?.enabled) return null;
  const list = all ? data.activations : data.activations.slice(0, FEW);
  const answer = (id: string, kind: string) =>
    run(async () => {
      await api("PUT", `/assistant/activations/${id}`, { kind: kind || null });
      await reload();
      return kind && kind !== "other" ? "Anotado. Servirá de ejemplo." : "Anotado.";
    });
  return (
    <section className="panel">
      <h2>Aparatos detectados (en pruebas)</h2>
      {error && <p className="note bad">⚠ {error}</p>}
      {list.length === 0 ? (
        <p className="empty-state">
          Todavía no hay usos de más de 300 W. Aparecen unos minutos después de encender un aparato.
        </p>
      ) : (
        <>
          <p className="muted small">
            El porcentaje es la confianza. Dile qué era cada uno: sin ejemplos no pasa del 60 %, y desde tres empieza a
            reconocerlo solo.
          </p>
          <ul className="uses">
            {list.map((a) => (
              <Use key={a.id} a={a} data={data} busy={busy} onAnswer={(kind) => answer(a.id, kind)} />
            ))}
          </ul>
        </>
      )}
      {data.activations.length > FEW && (
        <button type="button" className="quiet" aria-expanded={all} onClick={() => setAll(!all)}>
          {all ? "Ver menos" : `Ver los ${data.activations.length} de los últimos 14 días`}
        </button>
      )}
      {data.hits.length > 0 && (
        <p className="muted small">
          Aciertos: {data.hits.map((h) => `${APPLIANCES[h.kind]}, ${h.right} de ${h.total}`).join(" · ")}
        </p>
      )}
      <Note note={note} />
    </section>
  );
}

function Use(props: { a: Activation; data: Data; busy: boolean; onAnswer: (kind: string) => void }) {
  const { a, data } = props;
  const { name, state } = verdict(a, data);
  const day = new Date(a.started_at).toLocaleDateString("es-ES", {
    weekday: "short",
    day: "numeric",
    month: "short",
    timeZone: data.timezone,
  });
  const time = `${fmt.hour(a.started_at, data.timezone)}–${a.running ? "ahora" : fmt.hour(a.ended_at, data.timezone)}`;
  const others = a.label
    ? []
    : a.guesses.filter(([k, p]) => k !== "unknown" && p >= 0.1 && APPLIANCES[k] !== name);
  return (
    <li>
      <div>
        <strong>{name}</strong> <span className="muted">{state}</span>
        <p>
          {day}, {time} · {fmt.kwh(a.wh / 1000)} kWh
        </p>
        <p className="muted small">
          {shape(a)}
          {a.meter && ` · En «${a.meter}»`}
          {others.length > 0 &&
            ` · También podría ser ${others.map(([k, p]) => `${APPLIANCES[k as Appliance].toLowerCase()} (${pct.format(p)})`).join(", ")}`}
          {a.cut && " · Faltan lecturas"}
        </p>
      </div>
      <label className="field">
        <span>¿Qué era?</span>
        <select
          value={a.label ?? ""}
          disabled={props.busy}
          aria-label={`¿Qué era? ${day}, ${time}`}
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

function verdict(a: Activation, data: Data) {
  if (a.label) return { name: a.label === "other" ? "Otro aparato" : APPLIANCES[a.label], state: "confirmado" };
  const [kind, p] = a.guesses[0] ?? ["unknown", 1];
  if (kind === "unknown" || p < data.likely) return { name: "Sin identificar", state: "" };
  return { name: APPLIANCES[kind], state: p >= data.sure ? pct.format(p) : `probable, ${pct.format(p)}` };
}

function shape(a: Activation) {
  const secs = a.heats.reduce((n, h) => n + (Date.parse(h.to) - Date.parse(h.from)) / 1000, 0);
  const min = Math.round(secs / 60);
  const long = min < 1 ? "menos de 1 min" : min < 60 ? `${min} min` : `${Math.floor(min / 60)} h ${min % 60} min`;
  const watts = fmt.watts(Math.round((a.wh * 3600) / Math.max(1, secs) / 50) * 50);
  return a.heats.length === 1
    ? `Gastó ${long} a unos ${watts}`
    : `Gastó ${a.heats.length} veces, ${long} en total, a unos ${watts}`;
}
