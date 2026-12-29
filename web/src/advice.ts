import { type BandedPrice, fmt } from "./api";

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
  const the = (iso: string) => `${hour(iso).startsWith("01") ? "la" : "las"} ${hour(iso)}`;
  /** From a position, consecutive hours that meet a condition. */
  const run = (from: number, ok: (p: BandedPrice) => boolean) => {
    let to = from;
    while (to < all.length && ok(all[to]!)) to++;
    return all.slice(from, to);
  };

  if (now.band === "low") {
    const last = run(i, (p) => p.band === "low").at(-1)!;
    const after = all[all.indexOf(last) + 1];
    const later = after && value(after) > value(now) ? ` Después sube a ${fmt.price(value(after))} €/kWh.` : "";
    return { title: "Buen momento: ahora es barato", detail: `Hasta ${the(end(last))}.${later}` };
  }

  const state = now.band === "high" ? "Ahora es caro" : "Ahora el precio es medio";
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
      detail: next ? "No baja de forma clara de aquí a mañana." : "Hoy ya no baja de forma clara. Los precios de mañana salen sobre las 20:15.",
    };
  }
  const first = found.slots[0]!;
  const when = `${found.tomorrow ? "mañana a " : ""}${the(first.starts_at)}`;
  const less = Math.round((1 - found.mean / value(now)) * 100);
  return {
    title: low ? `${state}. Espera a ${when}` : `${state}. Baja algo ${found.tomorrow ? "" : "a "}${when}`,
    detail: `De ${hour(first.starts_at)} a ${hour(end(found.slots.at(-1)!))} la media es ${fmt.price(found.mean)} €/kWh, un ${less} % menos.`,
  };
}
