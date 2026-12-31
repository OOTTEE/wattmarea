import { type FormEvent, type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { ApiError, api, message } from "./api";
import { LANGUAGES, type Language, language, setLanguage, t } from "./i18n";

/** Loads a route and repeats it every `everyMs`. If the session expires, it goes back to the login. */
export function useLoad<T>(path: string, everyMs?: number) {
  const [data, setData] = useState<T>();
  const [error, setError] = useState<string>();
  const current = useRef(path);
  current.current = path;
  const reload = useCallback(async () => {
    try {
      const next = await api<T>("GET", path);
      // When switching views quickly, a late response doesn't replace the current one.
      if (current.current !== path) return;
      setData(next);
      setError(undefined);
    } catch (e) {
      if (current.current !== path) return;
      if (e instanceof ApiError && e.status === 401) location.reload();
      else setError(message(e));
    }
  }, [path]);
  useEffect(() => {
    void reload();
    if (!everyMs) return;
    const id = setInterval(() => void reload(), everyMs);
    return () => clearInterval(id);
  }, [reload, everyMs]);
  return { data, error, reload };
}

/** Runs an action and shows whether it is in progress and its result. */
export function useAction() {
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<{ ok: boolean; text: string }>();
  const running = useRef(false);
  const run = async (fn: () => Promise<string | void>) => {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setNote(undefined);
    try {
      const text = await fn();
      if (text) setNote({ ok: true, text });
    } catch (e) {
      setNote({ ok: false, text: message(e) });
    } finally {
      running.current = false;
      setBusy(false);
    }
  };
  return { busy, note, run };
}

export const LanguageOptions = () =>
  LANGUAGES.map(([id, name]) => (
    <option key={id} value={id} lang={id}>
      {name}
    </option>
  ));

export function LanguageSelect() {
  return (
    <label className="field">
      <span>{t("Idioma")}</span>
      <select value={language} onChange={(e) => setLanguage(e.target.value as Language)}>
        <LanguageOptions />
      </select>
    </label>
  );
}

export function Note({ note }: { note?: { ok: boolean; text: string } }) {
  return (
    <p role="status" className={note ? `note ${note.ok ? "ok" : "bad"}` : "note empty"}>
      {note && `${note.ok ? "✓" : "⚠"} ${note.text}`}
    </p>
  );
}

export function Form(props: { onSubmit: (data: FormData) => void; children: ReactNode }) {
  const submit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    props.onSubmit(new FormData(e.currentTarget));
  };
  return <form onSubmit={submit}>{props.children}</form>;
}

type FieldProps = { label: string; hint?: ReactNode } & React.InputHTMLAttributes<HTMLInputElement>;
export function Field({ label, hint, ...input }: FieldProps) {
  return (
    <label className="field">
      <span>{label}</span>
      <input {...input} />
      {hint && <small>{hint}</small>}
    </label>
  );
}

export function Tabs<T extends string>(props: {
  label: string;
  value: T;
  options: [T, string][];
  onChange: (v: T) => void;
}) {
  return (
    <div className="tabs" role="group" aria-label={props.label}>
      {props.options.map(([v, text]) => (
        <button key={v} type="button" aria-pressed={v === props.value} onClick={() => props.onChange(v)}>
          {text}
        </button>
      ))}
    </div>
  );
}
