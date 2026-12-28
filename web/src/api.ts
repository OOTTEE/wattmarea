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
  /** Versión del servidor. */
  version: string;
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
export type Band = "low" | "mid" | "high";
export type DayPrice = Price & { band: Band };
export interface Prices {
  timezone: string;
  electricity_tax_pct: number;
  vat_pct: number;
  current: Price | null;
  today: { date: string; prices: DayPrice[] };
}
export type Zoom = "day" | "week" | "month";
type Both = { price_kwh: number; base_kwh: number };
/** Precios de un día, una semana o un mes. En el mes, `prices` viene vacío. */
export interface PriceHistory {
  view: Zoom;
  from: string;
  to: string;
  first: string;
  timezone: string;
  /** Días que no se han podido descargar. */
  missing: number;
  /** `kwh`: lo que ha gastado la casa, en el día (solo en el mes) o en esa hora. */
  days: {
    date: string;
    mean: Both;
    min: Both;
    max: Both;
    band: Band;
    kwh: number | null;
    prices: (DayPrice & { kwh: number | null })[];
  }[];
}
export interface Total {
  kwh: number;
  cost: number;
  cost_base: number;
  /** Potencia, bono social y contador, con impuestos. No está en `cost`. Cero en horas y dispositivos. */
  fixed: number;
  estimated: boolean;
  kwh_without_price: number;
  hours: number;
}
export interface Energy {
  power: { at: string; watts: number } | null;
  today: Total;
  month: Total;
  /** Están los datos del contrato: se conoce la parte fija. */
  contract: boolean;
}
export interface BillLine {
  kind: "peak" | "flat" | "valley" | "margin" | "market";
  quantity: number | null;
  price: number | null;
  days: number | null;
  amount: number;
}
interface BillTax {
  pct: number;
  base: number;
  amount: number;
}
export interface BillTotals {
  days: number;
  kwh: number;
  /** Parte de `kwh` que no se ha medido. */
  estimated_kwh: number;
  kwh_without_price: number;
  kwh_without_toll: number;
  power: number;
  power_lines: BillLine[];
  energy: number;
  energy_lines: BillLine[];
  social: number;
  surplus: number;
  electricity_tax: BillTax;
  meter: number;
  vat: BillTax;
  total: number;
}
/** Precios regulados, sin impuestos. */
interface BillPrices<T> {
  peak_kw_year: T;
  valley_kw_year: T;
  margin_kw_year: T;
  social_day: T;
  meter_day: T;
}
export interface BillPage {
  today: string;
  /** Primer día con consumo. */
  first: string | null;
  /** Sin valor en un precio: se usa el de referencia. */
  terms: (BillPrices<number | null> & { valid_from: string; power_peak_kw: number; power_valley_kw: number }) | null;
  last_cut: string | null;
  reference: BillPrices<number>;
  /** Faltan los precios regulados del año. */
  outdated: boolean;
  bill: {
    from: string;
    to: string;
    closed: boolean;
    now: BillTotals;
    forecast: BillTotals | null;
    missing_hours: number;
    /** Las horas sin lecturas se han estimado. */
    filled: boolean;
  } | null;
}
export type View = "day" | "month" | "year";
interface HistoryBase {
  view: View;
  date: string;
  today: string;
  /** Primer día con consumo. */
  first: string | null;
  timezone: string;
  total: Total;
}
export type History = HistoryBase &
  (
    | { from: string; to: string; hours: { at: string; total: Total }[]; samples: [string, number][] }
    | { days: { date: string; total: Total }[] }
    | { months: { date: string; total: Total }[] }
  );
export interface DeviceUsage {
  id: string;
  name: string;
  appliances: Appliance[];
  active: boolean;
  /** Solo si empezó a medirse con el periodo ya empezado. */
  since: string | null;
  /** Veces que se ha usado. Solo en los reconocidos por el asistente: su consumo es una estimación. Cero: siempre en marcha. */
  uses: number | null;
  /** Aparatos reconocidos dentro de esta pinza. Ya están en su total. */
  parts: { kind: Appliance; uses: number; total: Total }[];
  power: { at: string; watts: number } | null;
  total: Total;
  /** Consumo de cada barra. Faltan las que no tienen. */
  series: Record<string, Total>;
}
export type DevicesUsage = HistoryBase & { devices: DeviceUsage[]; rest: Total; slots: string[] };

export const RANGES = {
  "24h": "24 h",
  "1w": "1 sem",
  "1m": "1 mes",
  "3m": "3 mes",
  "6m": "6 mes",
  "1y": "1 año",
} as const;
export type Range = keyof typeof RANGES;
export interface UsageSegment {
  from: string;
  to: string;
  /** Menor que la duración si la marca agrupa varias horas. */
  on_secs: number;
  kwh: number;
  /** Falta si no hay precio. */
  cost: number | null;
  cost_base: number | null;
  band: Band | null;
}
export interface UsageTimeline {
  range: Range;
  from: string;
  to: string;
  first: string | null;
  timezone: string;
  /** Horas que agrupa cada marca. Sin valor, los tramos son exactos. */
  step_hours: number | null;
  min_watts: number;
  ticks: string[];
  devices: {
    id: string;
    name: string;
    /** Reconocido por el asistente, no medido por una pinza propia. */
    detected: boolean;
    on_secs: number;
    kwh: number;
    cost: number;
    cost_base: number;
    /** Periodos con lecturas. */
    measured: [string, string][];
    segments: UsageSegment[];
  }[];
}
export interface Standby {
  /** Días terminados con lecturas suficientes. */
  days: { date: string; watts: number }[];
  watts: number | null;
  days_used: number;
  days_needed: number;
  rise: { before: number; now: number } | null;
  /** Vierte a la red: no se puede calcular. */
  exports: boolean;
  kwh_year: number | null;
  year: { cost: number; cost_base: number } | null;
}

export const APPLIANCES = {
  washer: "Lavadora",
  dryer: "Secadora",
  dishwasher: "Lavavajillas",
  oven: "Horno",
  hob: "Vitro o inducción",
  microwave: "Microondas",
  hair_dryer: "Secador de pelo",
  fridge: "Nevera",
  water_heater: "Termo",
  air: "Aire o calefacción",
  other: "Otro",
} as const;
export type Appliance = keyof typeof APPLIANCES;
/** «Secadora, horno, microondas» */
export const applianceNames = (list: Appliance[]) =>
  list.map((a, i) => (i ? APPLIANCES[a].toLowerCase() : APPLIANCES[a])).join(", ");

export interface Shelly {
  tariff_configured: boolean;
  last_tariff_slot: string | null;
  last_tariff_price: number | null;
  last_tariff_error: string | null;
  /** Servidor de la clave guardada, si la hay. */
  server: string | null;
  meters: Meter[];
}
export interface Meter {
  id: string;
  name: string;
  /** No suma al total: mide una línea que otra pinza ya cuenta. */
  excluded: boolean;
  appliances: Appliance[];
  device_id: string;
  channel: number;
  /** Negativa si la pinza está al revés o se vierte a la red. */
  power_w: number | null;
  last_poll_at: string | null;
  last_poll_error: string | null;
}
export interface Activation {
  id: string;
  /** Pinza en la que se ha visto, si no es la general. */
  meter: string | null;
  started_at: string;
  ended_at: string;
  running: boolean;
  cut: boolean;
  wh: number;
  /** `motor`: lo que siguió en marcha después de calentar. */
  heats: { from: string; to: string; watts: number; motor?: boolean }[];
  /** De más a menos probable. Suman 1 con «unknown». */
  guesses: [Appliance | "unknown", number][];
  /** Lo que ha dicho una persona. */
  label: Appliance | null;
}
export interface Activations {
  enabled: boolean;
  known: Appliance[];
  timezone: string;
  /** Desde aquí se asigna solo. */
  sure: number;
  likely: number;
  activations: Activation[];
  /** Aciertos en lo que ya tiene respuesta. */
  hits: { kind: Appliance; right: number; total: number }[];
  /** Lo que falta para dejar de estar en pruebas. */
  progress: {
    answered: number;
    answered_needed: number;
    /** De los respondidos, los que se habrían asignado solos. */
    sure: number;
    sure_right: number;
    sure_needed: number;
    ready: boolean;
  };
  /** Consumo con nombre desde que hay lecturas rápidas. */
  identified: { from: string; kwh: number; total_kwh: number } | null;
}
export interface AssistantStatus {
  enabled: boolean;
  /** Ya no está en pruebas. */
  ready: boolean;
  /** Aparatos que hay en casa. Vacío: todos los conocidos. */
  appliances: Appliance[];
  known: Appliance[];
  /** A quién se pregunta por Telegram. */
  channel: string | null;
  people: { id: string; name: string }[];
  /** Últimas 24 horas. */
  readings: {
    count: number;
    first: string | null;
    last: string | null;
    refresh_median: number | null;
    refresh_p90: number | null;
    changes: number;
    has_apparent: boolean;
    has_voltage: boolean;
  };
}
export interface Reading {
  channel: number;
  power_w: number;
  total_wh: number;
}
export interface Recipient {
  id: string;
  kind: "email" | "telegram";
  name: string;
  email: string | null;
  receives_prices: boolean;
  receives_spending: boolean;
  verified: boolean;
}
export interface Channels {
  telegram_available: boolean;
  max: number;
  recipients: Recipient[];
}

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
