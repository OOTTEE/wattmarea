import { type AssistantStatus, api, fmt } from "./api";
import { Note, useAction, useLoad } from "./ui";

/** Con menos cambios, la mediana todavía no dice nada fiable. */
const ENOUGH = 50;
const secs = (n: number) => `${Math.round(n)} s`;

export function Assistant({ hasMain }: { hasMain: boolean }) {
  const { data, error, reload } = useLoad<AssistantStatus>("/assistant", 10_000);
  const { busy, note, run } = useAction();
  if (!data) return <section className="panel">{error ?? "Cargando asistente…"}</section>;
  const { enabled, readings: r } = data;
  return (
    <section className="panel">
      <h2>Asistente de aparatos (en pruebas)</h2>
      <p className="muted">
        Lee la potencia cada 10 segundos para reconocer aparatos más adelante. De momento solo recoge lecturas. Se
        guardan 14 días en este servidor y revelan cuándo hay actividad en casa.
      </p>
      {!hasMain && <p className="muted">Antes necesitas un medidor que sume al total de la casa.</p>}
      <span className="actions">
        <button
          className={enabled ? "quiet" : undefined}
          disabled={busy || (!enabled && !hasMain)}
          onClick={() =>
            run(async () => {
              await api("PUT", "/assistant", { enabled: !enabled });
              await reload();
            })
          }
        >
          {enabled ? "Desactivar" : "Activar"}
        </button>
        {r.count > 0 && (
          <button
            className="quiet"
            disabled={busy}
            onClick={() => {
              if (!confirm("¿Borrar las lecturas del asistente? El histórico de consumo no cambia.")) return;
              void run(async () => {
                await api("DELETE", "/assistant");
                await reload();
                return "Lecturas borradas.";
              });
            }}
          >
            Borrar sus datos
          </button>
        )}
      </span>
      {r.count > 0 && r.first && r.last && (
        <dl className="facts">
          <div>
            <dt>Lecturas en 24 h</dt>
            <dd>{r.count.toLocaleString("es-ES")}</dd>
            <dd className="muted">
              {fmt.when(r.first)} – {fmt.when(r.last)}
            </dd>
          </div>
          <div>
            <dt>Shelly renueva el dato cada</dt>
            <dd>{r.changes >= ENOUGH && r.refresh_median !== null ? secs(r.refresh_median) : "Midiendo…"}</dd>
            <dd className="muted">
              {r.changes >= ENOUGH && r.refresh_p90 !== null
                ? `9 de cada 10 veces, en ${secs(r.refresh_p90)} o menos`
                : "Solo cuenta con la casa por encima de 300 W"}
            </dd>
          </div>
          <div>
            <dt>Potencia aparente</dt>
            <dd>{r.has_apparent ? "Sí" : "No"}</dd>
            <dd className="muted">Tensión: {r.has_voltage ? "sí" : "no"}</dd>
          </div>
        </dl>
      )}
      <Note note={note} />
    </section>
  );
}
