export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

export async function api<T = void>(method: string, path: string, body?: unknown): Promise<T> {
  let res: Response;
  try {
    res = await fetch(`/api${path}`, {
      method,
      headers: body === undefined ? undefined : { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, "No hay conexión con el servidor.");
  }
  if (!res.ok) {
    const data = await res.json().catch(() => null);
    throw new ApiError(res.status, data?.error ?? "Algo ha fallado. Inténtalo de nuevo.");
  }
  const text = await res.text();
  return (text ? JSON.parse(text) : undefined) as T;
}

export const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

export interface Me {
  email: string;
  zone: string;
  electricity_tax_pct: number;
  vat_pct: number;
  zones: { id: string; name: string }[];
}
export interface Price {
  starts_at: string;
  duration_secs: number;
  /** Con impuestos. */
  price_kwh: number;
  /** Sin impuestos, como lo publica Red Eléctrica. */
  base_kwh: number;
}
export interface Prices {
  timezone: string;
  electricity_tax_pct: number;
  vat_pct: number;
  current: Price | null;
  today: { date: string; prices: Price[] };
  tomorrow: { date: string; prices: Price[] };
}
export interface Total {
  kwh: number;
  cost: number;
  cost_base: number;
  estimated: boolean;
  kwh_without_price: number;
}
export interface Energy {
  power: { at: string; watts: number } | null;
  today: Total;
  month: Total;
  hours: { hour: string; kwh: number; cost: number | null; cost_base: number | null; estimated: boolean }[];
  days: { date: string; total: Total }[];
}
export interface Shelly {
  tariff_configured: boolean;
  last_tariff_slot: string | null;
  last_tariff_price: number | null;
  last_tariff_error: string | null;
  server: string | null;
  device_id: string | null;
  channel: number | null;
  last_poll_at: string | null;
  last_poll_error: string | null;
}
export interface Reading {
  channel: number;
  power_w: number;
  total_wh: number;
}
export interface Channel {
  available: boolean;
  linked: boolean;
  enabled: boolean;
}
export type Channels = Record<"email" | "telegram", Channel> & { daily_summary: boolean };

const nf = (min: number, max = min) =>
  new Intl.NumberFormat("es-ES", { minimumFractionDigits: min, maximumFractionDigits: max });
export const fmt = {
  price: (n: number) => nf(4).format(n),
  kwh: (n: number) => nf(2).format(n),
  eur: (n: number) => `${nf(2).format(n)} €`,
  watts: (n: number) => `${nf(0).format(n)} W`,
  hour: (iso: string, tz: string) =>
    new Date(iso).toLocaleTimeString("es-ES", { hour: "2-digit", minute: "2-digit", timeZone: tz }),
  /** Fecha AAAA-MM-DD, sin desplazarla por la zona del navegador. */
  day: (date: string) =>
    new Date(`${date}T12:00:00Z`).toLocaleDateString("es-ES", {
      day: "numeric",
      month: "short",
      timeZone: "UTC",
    }),
  when: (iso: string) =>
    new Date(iso).toLocaleString("es-ES", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }),
};
