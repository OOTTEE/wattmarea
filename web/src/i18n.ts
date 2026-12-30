import { en } from "./en";

/**
 * Every text is written in Spanish where it is used, and `en.ts` has its translation.
 * A text without one doesn't compile.
 */
export type Text = keyof typeof en;

export const LANGUAGES = [
  ["es", "Español"],
  ["en", "English"],
] as const;
export type Language = (typeof LANGUAGES)[number][0];

const KEY = "wattmarea-language";
const known = (l: string | null | undefined) => LANGUAGES.find(([id]) => id === l)?.[0];

/** The chosen one, or the first of the browser's that we have. */
function initial(): Language {
  const mine = navigator.languages.map((l) => known(l.slice(0, 2).toLowerCase())).find(Boolean);
  return known(localStorage.getItem(KEY)) ?? mine ?? "en";
}

export const language = initial();
export const LOCALE = { es: "es-ES", en: "en-GB" }[language];
document.documentElement.lang = language;

/** Reloads the page: fixed texts and formats are only calculated once. */
export function setLanguage(next: Language) {
  localStorage.setItem(KEY, next);
  location.reload();
}

type Value = string | number | false | null | undefined;

/** `{0}` is the first value; the ones that aren't there leave no trace. */
export function t(text: Text, ...values: Value[]) {
  return (language === "en" ? en[text] : text).replace(/\{(\d)\}/g, (_, i) => {
    const v = values[Number(i)];
    return v === false || v == null ? "" : String(v);
  });
}
