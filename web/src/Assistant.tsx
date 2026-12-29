import { APPLIANCES, type Appliance, type AssistantStatus, api, fmt } from "./api";
import { Form, Note, useAction, useLoad } from "./ui";

/** With fewer changes, the median doesn't say anything reliable yet. */
const ENOUGH = 50;
const secs = (n: number) => `${Math.round(n)} s`;

export function Assistant({ hasMain }: { hasMain: boolean }) {
  const { data, error, reload } = useLoad<AssistantStatus>("/assistant", 10_000);
  const { busy, note, run } = useAction();
  if (!data) return <section className="panel">{error ?? "Cargando asistente…"}</section>;
  const { enabled, readings: r } = data;
  return (
    <section className="panel">
      <h2>Asistente de aparatos{!data.ready && " (en pruebas)"}</h2>
      <p className="muted">
        Reconoce aparatos que gastan más de 300 W por la forma de su consumo, y aprende cuando le dices qué eran. Lee
        la potencia cada 10 segundos. También estima la nevera por su ritmo de madrugada. Las lecturas se
        guardan 14 días y los usos encontrados, hasta que los borres: revelan cuándo hay actividad en casa. No salen de
        este servidor, salvo lo que pregunta por Telegram.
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
              if (!confirm("¿Borrar las lecturas, los usos encontrados y lo aprendido? El histórico de consumo no cambia.")) return;
              void run(async () => {
                await api("DELETE", "/assistant");
                await reload();
                return "Datos borrados.";
              });
            }}
          >
            Borrar sus datos
          </button>
        )}
      </span>
      {enabled && <Options data={data} busy={busy} run={run} reload={reload} />}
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

function Options(props: { data: AssistantStatus; reload: () => Promise<void> } & Pick<ReturnType<typeof useAction>, "busy" | "run">) {
  const { appliances, known, people, channel } = props.data;
  return (
    <Form
      onSubmit={(d) =>
        props.run(async () => {
          const list = d.getAll("appliances") as Appliance[];
          await api("PUT", "/assistant", { enabled: true, appliances: list, channel: d.get("channel") });
          await props.reload();
          return "Guardado.";
        })
      }
    >
      <fieldset>
        <legend>Aparatos que hay en casa</legend>
        {known.map((k) => (
          <label key={k} className="check">
            <input type="checkbox" name="appliances" value={k} defaultChecked={appliances.includes(k)} />
            {APPLIANCES[k]}
          </label>
        ))}
      </fieldset>
      <p className="muted small">
        Acierta más si solo marcas los que tienes. Sin marcar ninguno, los considera todos. Los que mide otra pinza se
        buscan solo en ella.
      </p>
      <label className="field">
        <span>Preguntar por Telegram a</span>
        <select name="channel" defaultValue={channel ?? ""}>
          <option value="">Nadie</option>
          {people.map((p) => (
            <option key={p.id} value={p.id}>
              {p.name}
            </option>
          ))}
        </select>
        <small>
          {people.length > 0
            ? "Como mucho 3 preguntas al día, de 9:00 a 22:00. Verá a qué hora se usan los aparatos."
            : "Añade antes una persona con Telegram en Avisos."}
        </small>
      </label>
      <button disabled={props.busy}>Guardar</button>
    </Form>
  );
}
