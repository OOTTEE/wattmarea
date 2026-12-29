import { useState } from "react";
import { type Channels, type Recipient, api } from "./api";
import { Field, Form, Note, useAction, useLoad } from "./ui";

const KIND = { email: "Mail", telegram: "Telegram" } as const;

export function Recipients() {
  const { data, error, reload } = useLoad<Channels>("/channels", 5000);
  const { busy, note, run } = useAction();
  const [adding, setAdding] = useState(false);
  const [kind, setKind] = useState<Recipient["kind"]>("telegram");
  // Links are only shown when created: the server doesn't store them.
  const [links, setLinks] = useState<Record<string, string>>({});
  if (!data) return <section className="panel">{error ?? "Cargando avisos…"}</section>;

  const invited = (id: string, url: string | null) => {
    if (url) setLinks((l) => ({ ...l, [id]: url }));
    return url ? "Invitación creada. Envía el enlace a esa persona." : "Invitación enviada por mail.";
  };
  const chosen = data.telegram_available ? kind : "email";

  return (
    <section className="panel">
      <h2>Avisos</h2>
      <p className="muted">
        Cada persona recibe lo que elijas: los precios del día siguiente, cada noche, y el gasto de la casa del día
        anterior, a partir de las 8:00. Con el gasto llega también un aviso si sube el consumo fantasma.
        Los días en que tu precio es el mismo a todas horas, los precios no se envían.
      </p>
      <ul className="people">
        {data.recipients.map((r) => (
          <Person
            key={r.id}
            r={r}
            busy={busy}
            link={links[r.id]}
            save={(change) =>
              run(async () => {
                const { name, receives_prices, receives_spending } = { ...r, ...change };
                await api("PUT", `/channels/${r.id}`, { name, receives_prices, receives_spending });
                await reload();
              })
            }
            test={() =>
              run(async () => {
                await api("POST", `/channels/${r.id}/test`);
                return `Prueba enviada a ${r.name}.`;
              })
            }
            invite={() =>
              run(async () => invited(r.id, (await api<{ url: string | null }>("POST", `/channels/${r.id}/invite`)).url))
            }
            remove={() => {
              if (!confirm(`¿Quitar a ${r.name}? Para volver a añadirlo hará falta otra invitación.`)) return;
              void run(async () => {
                await api("DELETE", `/channels/${r.id}`);
                await reload();
              });
            }}
          />
        ))}
      </ul>
      {data.recipients.length === 0 && <p className="empty-state">Nadie recibe avisos.</p>}
      {adding ? (
        <Form
          onSubmit={(d) =>
            run(async () => {
              try {
                const res = await api<{ id: string; url?: string | null }>("POST", "/channels", {
                  kind: chosen,
                  name: d.get("name"),
                  email: d.get("email"),
                  receives_prices: d.has("prices"),
                  receives_spending: d.has("spending"),
                });
                setAdding(false);
                return res.url === undefined ? "Añadido." : invited(res.id, res.url);
              } finally {
                // If the email fails, the person stays in the list and it can be resent.
                await reload();
              }
            })
          }
        >
          <h3>Añadir persona</h3>
          <div className="row">
            <Field label="Nombre" name="name" required maxLength={60} autoFocus />
            <label className="field">
              <span>Cómo avisar</span>
              <select value={chosen} onChange={(e) => setKind(e.target.value as Recipient["kind"])}>
                {data.telegram_available && <option value="telegram">Telegram</option>}
                <option value="email">Mail</option>
              </select>
            </label>
          </div>
          {chosen === "email" && (
            <Field label="Mail" name="email" type="email" required hint="Recibirá un enlace para aceptar." />
          )}
          <span className="actions">
            <label>
              <input type="checkbox" name="prices" defaultChecked /> Precios de mañana
            </label>
            <label>
              <input type="checkbox" name="spending" /> Gasto de la casa
            </label>
          </span>
          <span className="actions">
            <button disabled={busy}>Invitar</button>
            <button type="button" className="quiet" onClick={() => setAdding(false)}>
              Cancelar
            </button>
          </span>
        </Form>
      ) : (
        data.recipients.length < data.max && <button onClick={() => setAdding(true)}>Añadir persona</button>
      )}
      <Note note={note} />
    </section>
  );
}

function Person(props: {
  r: Recipient;
  busy: boolean;
  link?: string;
  save: (change: Partial<Recipient>) => void;
  test: () => void;
  invite: () => void;
  remove: () => void;
}) {
  const { r, busy } = props;
  const [copied, setCopied] = useState(false);
  return (
    <li>
      <div>
        <strong>{r.name}</strong>
        <span className="muted small">{r.email ?? KIND[r.kind]}</span>
      </div>
      <span className="actions">
        <label>
          <input
            type="checkbox"
            aria-label={`Precios para ${r.name}`}
            checked={r.receives_prices}
            disabled={busy}
            onChange={(e) => props.save({ receives_prices: e.target.checked })}
          />{" "}
          Precios
        </label>
        <label>
          <input
            type="checkbox"
            aria-label={`Gasto para ${r.name}`}
            checked={r.receives_spending}
            disabled={busy}
            onChange={(e) => props.save({ receives_spending: e.target.checked })}
          />{" "}
          Gasto
        </label>
      </span>
      <span className="actions">
        {r.verified ? (
          <button className="quiet" aria-label={`Probar el aviso a ${r.name}`} disabled={busy} onClick={props.test}>
            Probar
          </button>
        ) : (
          <button className="quiet" aria-label={`${r.kind === "email" ? "Reenviar" : "Nuevo enlace"}: ${r.name}`} disabled={busy} onClick={props.invite}>
            {r.kind === "email" ? "Reenviar" : "Nuevo enlace"}
          </button>
        )}
        <button className="quiet" aria-label={`Quitar a ${r.name}`} disabled={busy} onClick={props.remove}>
          Quitar
        </button>
      </span>
      {!r.verified && (
        <div className="pending">
          <p className="muted small">
            {r.kind === "email" ? "Pendiente de que acepte el mail." : "Pendiente de que abra el enlace."}
          </p>
          {props.link && (
            <span className="actions">
              <a href={props.link} target="_blank" rel="noreferrer">
                {props.link}
              </a>
              <button
                className="quiet"
                onClick={async () => {
                  await navigator.clipboard.writeText(props.link!);
                  setCopied(true);
                }}
              >
                {copied ? "Copiado" : "Copiar"}
              </button>
            </span>
          )}
        </div>
      )}
    </li>
  );
}
