import { type BandedPrice, fmt } from "./api";
import { t } from "./i18n";

/** A smaller discount isn't worth waiting for. */
const WORTH = 0.9;

type Value = (p: BandedPrice) => number;
const end = (p: BandedPrice) => new Date(Date.parse(p.starts_at) + p.duration_secs * 1000).toISOString();

/**
 * What to do now depending on the price. `next` is tomorrow's prices, if known.
 * The band compares each hour with its own day: that is why the price must also really drop.
 */
export function advice(today: BandedPrice[], next: BandedPrice[] | undefined, at: string, value: Value, tz: string) {
  const all = [...today, ...(next ?? [])];
  const i = all.findIndex((p) => p.starts_at === at);
  const now = all[i];
  if (!now) return undefined;
  const hour = (iso: string) => fmt.hour(iso, tz);
  const the = (iso: string) => (hour(iso).startsWith("01") ? t("la {0}", hour(iso)) : t("las {0}", hour(iso)));
  /** From a position, consecutive hours that meet a condition. */
  const run = (from: number, ok: (p: BandedPrice) => boolean) => {
    let to = from;
    while (to < all.length && ok(all[to]!)) to++;
    return all.slice(from, to);
  };

  if (now.band === "low") {
    const last = run(i, (p) => p.band === "low").at(-1)!;
    const after = all[all.indexOf(last) + 1];
    const later = after && value(after) > value(now) ? t(" Después sube a {0} €/kWh.", fmt.price(value(after))) : "";
    return { title: t("Buen momento: ahora es barato"), detail: t("Hasta {0}.{1}", the(end(last)), later) };
  }

  const state = now.band === "high" ? t("Ahora es caro") : t("Ahora el precio es medio");
  const better = (band: (p: BandedPrice) => boolean) => {
    for (let k = i + 1; k < all.length; k++) {
      if (!band(all[k]!)) continue;
      const slots = run(k, band);
      const mean = slots.reduce((n, p) => n + value(p), 0) / slots.length;
      if (mean <= value(now) * WORTH) return { slots, mean, tomorrow: k >= today.length };
      k += slots.length;
    }
  };
  const low = better((p) => p.band === "low");
  const found = low ?? (now.band === "high" ? better((p) => p.band !== "high") : undefined);
  if (!found) {
    return {
      title: state,
      detail: next ? t("No baja de forma clara de aquí a mañana.") : t("Hoy ya no baja de forma clara. Los precios de mañana salen sobre las 20:15."),
    };
  }
  const first = found.slots[0]!;
  const when = `${found.tomorrow ? t("mañana a ") : ""}${the(first.starts_at)}`;
  const less = Math.round((1 - found.mean / value(now)) * 100);
  return {
    title: low ? t("{0}. Espera a {1}", state, when) : t("{0}. Baja algo {1}{2}", state, found.tomorrow ? "" : t("a "), when),
    detail: t("De {0} a {1} la media es {2} €/kWh, un {3} % menos.", hour(first.starts_at), hour(end(found.slots.at(-1)!)), fmt.price(found.mean), less),
  };
}
