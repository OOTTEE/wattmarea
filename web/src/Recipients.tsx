import { useState } from "react";
import { type Channels, type Invitation, type NewChannel, type Recipient, api } from "./api";
import { Field, Form, LanguageOptions, Note, useAction, useLoad } from "./ui";
import { language, t } from "./i18n";

const KIND = { email: t("Mail"), telegram: "Telegram" } as const;

export function Recipients() {
  const { data, error, reload } = useLoad<Channels>("/channels", 5000);
  const { busy, note, run } = useAction();
  const [adding, setAdding] = useState(false);
  const [kind, setKind] = useState<Recipient["kind"]>("telegram");
  // Links are only shown when created: the server doesn't store them.
  const [links, setLinks] = useState<Record<string, string>>({});
  if (!data) return <section className="panel">{error ?? t("Cargando avisos…")}</section>;

  const invited = (id: string, url: string | null) => {
    if (url) setLinks((l) => ({ ...l, [id]: url }));
    return url ? t("Invitación creada. Envía el enlace a esa persona.") : t("Invitación enviada por mail.");
  };
  const chosen = data.telegram_available ? kind : "email";

  return (
    <section className="panel">
      <h2>{t("Avisos")}</h2>
      <p className="muted">
        {t("Cada persona recibe lo que elijas: los precios del día siguiente, cada noche, y el gasto de la casa del día anterior, a partir de las 8:00. Con el gasto llega también un aviso si sube el consumo fantasma. Los días en que tu precio es el mismo a todas horas, los precios no se envían.")}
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
                const { name, receives_prices, receives_spending, language } = { ...r, ...change };
                await api("PUT", `/channels/${r.id}`, { name, receives_prices, receives_spending, language });
                await reload();
              })
            }
            test={() =>
              run(async () => {
                await api("POST", `/channels/${r.id}/test`);
                return t("Prueba enviada a {0}.", r.name);
              })
            }
            invite={() =>
              run(async () => invited(r.id, (await api<Invitation>("POST", `/channels/${r.id}/invite`)).url))
            }
            remove={() => {
              if (!confirm(t("¿Quitar a {0}? Para volver a añadirlo hará falta otra invitación.", r.name))) return;
              void run(async () => {
                await api("DELETE", `/channels/${r.id}`);
                await reload();
              });
            }}
          />
        ))}
      </ul>
      {data.recipients.length === 0 && <p className="empty-state">{t("Nadie recibe avisos.")}</p>}
      {adding ? (
        <Form
          onSubmit={(d) =>
            run(async () => {
              try {
                const res = await api<NewChannel>("POST", "/channels", {
                  kind: chosen,
                  name: d.get("name"),
                  email: d.get("email"),
                  receives_prices: d.has("prices"),
                  receives_spending: d.has("spending"),
                  language: d.get("language"),
                });
                setAdding(false);
                return res.url === undefined ? t("Añadido.") : invited(res.id, res.url);
              } finally {
                // If the email fails, the person stays in the list and it can be resent.
                await reload();
              }
            })
          }
        >
          <h3>{t("Añadir persona")}</h3>
          <div className="row">
            <Field label={t("Nombre")} name="name" required maxLength={60} autoFocus />
            <label className="field">
              <span>{t("Cómo avisar")}</span>
              <select value={chosen} onChange={(e) => setKind(e.target.value as Recipient["kind"])}>
                {data.telegram_available && <option value="telegram">Telegram</option>}
                <option value="email">{t("Mail")}</option>
              </select>
            </label>
            <label className="field">
              <span>{t("Idioma")}</span>
              <select name="language" defaultValue={language}>
                <LanguageOptions />
              </select>
            </label>
          </div>
          {chosen === "email" && (
            <Field label={t("Mail")} name="email" type="email" required hint={t("Recibirá un enlace para aceptar.")} />
          )}
          <span className="actions">
            <label>
              <input type="checkbox" name="prices" defaultChecked />{" "}{t("Precios de mañana")}
            </label>
            <label>
              <input type="checkbox" name="spending" />{" "}{t("Gasto de la casa")}
            </label>
          </span>
          <span className="actions">
            <button disabled={busy}>{t("Invitar")}</button>
            <button type="button" className="quiet" onClick={() => setAdding(false)}>
              {t("Cancelar")}
            </button>
          </span>
        </Form>
      ) : (
        data.recipients.length < data.max && <button onClick={() => setAdding(true)}>{t("Añadir persona")}</button>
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
            aria-label={t("Precios para {0}", r.name)}
            checked={r.receives_prices}
            disabled={busy}
            onChange={(e) => props.save({ receives_prices: e.target.checked })}
          />{" "}{t("Precios")}
        </label>
        <label>
          <input
            type="checkbox"
            aria-label={t("Gasto para {0}", r.name)}
            checked={r.receives_spending}
            disabled={busy}
            onChange={(e) => props.save({ receives_spending: e.target.checked })}
          />{" "}{t("Gasto")}
        </label>
        <select
          aria-label={t("Idioma de {0}", r.name)}
          value={r.language}
          disabled={busy}
          onChange={(e) => props.save({ language: e.target.value as Recipient["language"] })}
        >
          <LanguageOptions />
        </select>
      </span>
      <span className="actions">
        {r.verified ? (
          <button className="quiet" aria-label={t("Probar el aviso a {0}", r.name)} disabled={busy} onClick={props.test}>
            {t("Probar")}
          </button>
        ) : (
          <button className="quiet" aria-label={`${r.kind === "email" ? t("Reenviar") : t("Nuevo enlace")}: ${r.name}`} disabled={busy} onClick={props.invite}>
            {r.kind === "email" ? t("Reenviar") : t("Nuevo enlace")}
          </button>
        )}
        <button className="quiet" aria-label={t("Quitar a {0}", r.name)} disabled={busy} onClick={props.remove}>
          {t("Quitar")}
        </button>
      </span>
      {!r.verified && (
        <div className="pending">
          <p className="muted small">
            {r.kind === "email" ? t("Pendiente de que acepte el mail.") : t("Pendiente de que abra el enlace.")}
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
                {copied ? t("Copiado") : t("Copiar")}
              </button>
            </span>
          )}
        </div>
      )}
    </li>
  );
}
