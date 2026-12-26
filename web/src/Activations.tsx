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
          Todavía no hay usos de aparatos. Aparecen unos minutos después de encender un aparato.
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
  // En la misma pinza y a la vez que otro que gastó más: es otro aparato, no un trozo de aquel.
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
          {day}, {time} · {fmt.kwh(a.wh / 1000)} kWh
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
