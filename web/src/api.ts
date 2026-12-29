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
  /** Server version. */
  version: string;
  zone: string;
  electricity_tax_pct: number;
  vat_pct: number;
  zones: { id: string; name: string }[];
}
export interface Price {
  starts_at: string;
  duration_secs: number;
  /** With taxes. */
  price_kwh: number;
  /** Before taxes, as published by Red Eléctrica. */
  base_kwh: number;
}
export type Band = "low" | "mid" | "high";
/** Without a band if the price is fixed: there are no cheap or expensive hours. */
export type DayPrice = Price & { band: Band | null };
export type TariffKind = "pvpc" | "fixed" | "periods";
/** Prices in €/kWh before taxes. Only the ones its kind uses. */
export interface Tariff {
  kind: TariffKind;
  /** Missing if it has always been the PVPC. */
  valid_from: string | null;
  price_kwh?: number | null;
  peak_kwh?: number | null;
  flat_kwh?: number | null;
  valley_kwh?: number | null;
  today: string;
  /** First day it can start. */
  first: string;
}
export interface Prices {
  tariff: TariffKind;
  timezone: string;
  electricity_tax_pct: number;
  vat_pct: number;
  current: Price | null;
  today: { date: string; prices: DayPrice[] };
}
export type Zoom = "day" | "week" | "month";
type Both = { price_kwh: number; base_kwh: number };
/** Prices for a day, a week or a month. For the month, `prices` comes empty. */
export interface PriceHistory {
  view: Zoom;
  from: string;
  to: string;
  first: string;
  timezone: string;
  /** Days that could not be downloaded. */
  missing: number;
  /** `kwh`: what the home used, on that day (month only) or in that hour. */
  days: {
    date: string;
    mean: Both;
    min: Both;
    max: Both;
    band: Band | null;
    kwh: number | null;
    prices: (DayPrice & { kwh: number | null })[];
  }[];
}
export interface Total {
  kwh: number;
  cost: number;
  cost_base: number;
  /** Contracted power, social discount and meter, with taxes. Not in `cost`. Zero for hours and devices. */
  fixed: number;
  estimated: boolean;
  kwh_without_price: number;
  hours: number;
}
export interface Energy {
  power: { at: string; watts: number } | null;
  today: Total;
  month: Total;
  /** The contract data is there: the fixed part is known. */
  contract: boolean;
}
export interface BillLine {
  kind: "peak" | "flat" | "valley" | "margin" | "market" | "fixed" | "peak_price" | "flat_price" | "valley_price";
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
  /** Part of `kwh` that wasn't measured. */
  estimated_kwh: number;
  kwh_without_price: number;
  kwh_without_toll: number;
  /** Not on the PVPC and without its own price for power: the regulated one is used. */
  guessed_power: boolean;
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
/** Regulated prices, before taxes. */
interface BillPrices<T> {
  peak_kw_year: T;
  valley_kw_year: T;
  margin_kw_year: T;
  social_day: T;
  meter_day: T;
}
export interface BillPage {
  today: string;
  /** First day with usage. */
  first: string | null;
  /** A price with no value uses the reference one. */
  terms: (BillPrices<number | null> & { valid_from: string; power_peak_kw: number; power_valley_kw: number }) | null;
  last_cut: string | null;
  reference: BillPrices<number>;
  /** Today's. */
  tariff: TariffKind;
  /** The year's regulated prices are missing. */
  outdated: boolean;
  bill: {
    from: string;
    to: string;
    closed: boolean;
    now: BillTotals;
    forecast: BillTotals | null;
    missing_hours: number;
    /** The hours without readings were estimated. */
    filled: boolean;
  } | null;
}
export type View = "day" | "month" | "year";
interface HistoryBase {
  view: View;
  date: string;
  today: string;
  /** First day with usage. */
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
  /** Only if it started measuring once the period had begun. */
  since: string | null;
  /** Times it was used. Only for those recognized by the assistant: their usage is an estimate. Zero: always running. */
  uses: number | null;
  /** Appliances recognized inside this clamp. They are already in its total. */
  parts: { kind: Appliance; uses: number; total: Total }[];
  power: { at: string; watts: number } | null;
  total: Total;
  /** Usage of each bar. Those without any are missing. */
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
  /** Less than the duration if the mark groups several hours. */
  on_secs: number;
  kwh: number;
  /** Missing if there is no price. */
  cost: number | null;
  cost_base: number | null;
  /** Missing if there is no price or if it is fixed. */
  band: Band | null;
}
export interface UsageTimeline {
  range: Range;
  from: string;
  to: string;
  first: string | null;
  timezone: string;
  /** Hours grouped by each mark. With no value, the stretches are exact. */
  step_hours: number | null;
  min_watts: number;
  ticks: string[];
  devices: {
    id: string;
    name: string;
    /** Recognized by the assistant, not measured by its own clamp. */
    detected: boolean;
    on_secs: number;
    kwh: number;
    cost: number;
    cost_base: number;
    /** Periods with readings. */
    measured: [string, string][];
    segments: UsageSegment[];
  }[];
}
export interface Standby {
  /** Finished days with enough readings. */
  days: { date: string; watts: number }[];
  watts: number | null;
  days_used: number;
  days_needed: number;
  rise: { before: number; now: number } | null;
  /** Exports to the grid: it can't be calculated. */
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
  /** Server of the stored key, if any. */
  server: string | null;
  meters: Meter[];
}
export interface Meter {
  id: string;
  name: string;
  /** Doesn't add to the total: it measures a line another clamp already counts. */
  excluded: boolean;
  appliances: Appliance[];
  device_id: string;
  channel: number;
  /** Negative if the clamp is reversed or power is exported to the grid. */
  power_w: number | null;
  last_poll_at: string | null;
  last_poll_error: string | null;
}
export interface Activation {
  id: string;
  /** Clamp where it was seen, if it isn't the main one. */
  meter: string | null;
  started_at: string;
  ended_at: string;
  running: boolean;
  cut: boolean;
  wh: number;
  /** `motor`: what kept running after heating. */
  heats: { from: string; to: string; watts: number; motor?: boolean }[];
  /** From most to least likely. They add up to 1 with "unknown". */
  guesses: [Appliance | "unknown", number][];
  /** What a person said. */
  label: Appliance | null;
}
export interface Activations {
  enabled: boolean;
  known: Appliance[];
  timezone: string;
  /** From here on it is assigned automatically. */
  sure: number;
  likely: number;
  activations: Activation[];
  /** Accuracy on what already has an answer. */
  hits: { kind: Appliance; right: number; total: number }[];
  /** What is left before it stops being in testing. */
  progress: {
    answered: number;
    answered_needed: number;
    /** Of the answered ones, those that would have been assigned automatically. */
    sure: number;
    sure_right: number;
    sure_needed: number;
    ready: boolean;
  };
  /** Usage with a name since there are fast readings. */
  identified: { from: string; kwh: number; total_kwh: number } | null;
}
export interface AssistantStatus {
  enabled: boolean;
  /** No longer in testing. */
  ready: boolean;
  /** Appliances in the home. Empty: all the known ones. */
  appliances: Appliance[];
  known: Appliance[];
  /** Who is asked on Telegram. */
  channel: string | null;
  people: { id: string; name: string }[];
  /** Last 24 hours. */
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
  /** YYYY-MM-DD date, without shifting it by the browser's zone. */
  day: (date: string) =>
    new Date(`${date}T12:00:00Z`).toLocaleDateString("es-ES", {
      day: "numeric",
      month: "short",
      timeZone: "UTC",
    }),
  when: (iso: string) =>
    new Date(iso).toLocaleString("es-ES", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }),
};
