import type { Appliance, Range } from "./api.gen";
import { LOCALE, language, t } from "./i18n";

// The types of the responses come from the server: see docs/development.md.
export type {
  Activation,
  Activations,
  Appliance,
  AssistantStatus,
  Band,
  BandedPrice,
  BillLine,
  BillPage,
  BillTotals,
  Channels,
  Comparison,
  CurrentTariff,
  DeviceUsage,
  DevicesUsage,
  Energy,
  EnergyHistory,
  EnergyView,
  FoundShelly,
  ClosedSessions,
  Gateway,
  Invitation,
  Me,
  Meter,
  NewChannel,
  NewGateway,
  PowerDay,
  PowerUse,
  Price,
  PriceHistory,
  PriceView,
  Prices,
  Range,
  Reading,
  Recipient,
  Shelly,
  Standby,
  TariffKind,
  Total,
  UsageSegment,
  UsageTimeline,
} from "./api.gen";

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
      headers: { "Accept-Language": language, ...(body !== undefined && { "Content-Type": "application/json" }) },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, t("No hay conexión con el servidor."));
  }
  if (!res.ok) {
    const data = await res.json().catch(() => null);
    throw new ApiError(res.status, data?.error ?? t("Algo ha fallado. Inténtalo de nuevo."));
  }
  const text = await res.text();
  return (text ? JSON.parse(text) : undefined) as T;
}

export const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

export const RANGES = {
  "24h": "24 h",
  "1w": t("1 sem"),
  "1m": t("1 mes"),
  "3m": t("3 mes"),
  "6m": t("6 mes"),
  "1y": t("1 año"),
} as const satisfies Record<Range, string>;

export const APPLIANCES = {
  washer: t("Lavadora"),
  dryer: t("Secadora"),
  dishwasher: t("Lavavajillas"),
  oven: t("Horno"),
  hob: t("Vitro o inducción"),
  microwave: t("Microondas"),
  hair_dryer: t("Secador de pelo"),
  fridge: t("Nevera"),
  water_heater: t("Termo"),
  air: t("Aire o calefacción"),
  computer: t("Ordenador"),
  other: t("Otro"),
} as const satisfies Record<Appliance, string>;
/** «Secadora, horno, microondas» */
export const applianceNames = (list: Appliance[]) =>
  list.map((a, i) => (i ? APPLIANCES[a].toLowerCase() : APPLIANCES[a])).join(", ");

const nf = (min: number, max = min) =>
  new Intl.NumberFormat(LOCALE, { minimumFractionDigits: min, maximumFractionDigits: max });
export const fmt = {
  price: (n: number) => nf(4).format(n),
  kwh: (n: number) => nf(2).format(n),
  eur: (n: number) => new Intl.NumberFormat(LOCALE, { style: "currency", currency: "EUR" }).format(n),
  watts: (n: number) => `${nf(0).format(n)} W`,
  hour: (iso: string, tz: string) =>
    new Date(iso).toLocaleTimeString(LOCALE, { hour: "2-digit", minute: "2-digit", timeZone: tz }),
  /** YYYY-MM-DD date, without shifting it by the browser's zone. */
  day: (date: string) =>
    new Date(`${date}T12:00:00Z`).toLocaleDateString(LOCALE, {
      day: "numeric",
      month: "short",
      timeZone: "UTC",
    }),
  when: (iso: string) =>
    new Date(iso).toLocaleString(LOCALE, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }),
};
