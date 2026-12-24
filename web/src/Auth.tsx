import { useState } from "react";
import { api } from "./api";
import { Field, Form, Note, useAction } from "./ui";

type Mode = "login" | "register" | "forgot";
const TITLE = { login: "Entrar", register: "Crear cuenta", forgot: "Recuperar contraseña" };

export function Auth({ onLogin }: { onLogin: () => void }) {
  const [mode, setMode] = useState<Mode>("login");
  return (
    <section className="panel narrow">
      <h2>{TITLE[mode]}</h2>
      <AuthForm key={mode} mode={mode} onLogin={onLogin} />
      <p className="links">
        {(["login", "register", "forgot"] as const)
          .filter((m) => m !== mode)
          .map((m) => (
            <button key={m} type="button" className="link" onClick={() => setMode(m)}>
              {TITLE[m]}
            </button>
          ))}
      </p>
    </section>
  );
}

function AuthForm({ mode, onLogin }: { mode: Mode; onLogin: () => void }) {
  const { busy, note, run } = useAction();
  return (
    <Form
      onSubmit={(d) =>
        run(async () => {
          const body = { email: d.get("email"), password: d.get("password") ?? undefined };
          await api("POST", `/auth/${mode}`, body);
          if (mode === "login") return onLogin();
          return mode === "register"
            ? "Te hemos enviado un mail. Abre el enlace para terminar."
            : "Si hay una cuenta con ese mail, recibirás un enlace.";
        })
      }
    >
      <Field label="Mail" name="email" type="email" autoComplete="email" required />
      {mode !== "forgot" && (
        <Field
          label="Contraseña"
          name="password"
          type="password"
          required
          minLength={mode === "register" ? 10 : undefined}
          autoComplete={mode === "register" ? "new-password" : "current-password"}
          hint={mode === "register" && "Al menos 10 caracteres."}
        />
      )}
      <button disabled={busy}>{TITLE[mode]}</button>
      <Note note={note} />
    </Form>
  );
}

/** Páginas a las que llevan los enlaces de los mails. */
export function TokenPage({ page, token }: { page: "verificar" | "restablecer"; token: string }) {
  const { busy, note, run } = useAction();
  const verify = page === "verificar";
  return (
    <section className="panel narrow">
      <h2>{verify ? "Confirmar cuenta" : "Nueva contraseña"}</h2>
      {note?.ok ? null : (
        <Form
          onSubmit={(d) =>
            run(async () => {
              if (verify) await api("POST", "/auth/verify", { token });
              else await api("POST", "/auth/reset", { token, password: d.get("password") });
              return verify ? "Cuenta creada." : "Contraseña cambiada.";
            })
          }
        >
          {!verify && (
            <Field label="Contraseña" name="password" type="password" autoComplete="new-password" minLength={10} required hint="Al menos 10 caracteres." />
          )}
          <button disabled={busy}>{verify ? "Confirmar" : "Cambiar contraseña"}</button>
        </Form>
      )}
      <Note note={note} />
      <p className="links">
        <a href="#/">Ir a la entrada</a>
      </p>
    </section>
  );
}
