//! Simulación de la factura del PVPC (tarifa 2.0TD), con sus mismas líneas y redondeos.
//!
//! El PVPC horario ya incluye los peajes y cargos de la energía: aquí solo se separan para enseñarlos.

use std::collections::BTreeMap;

use chrono::{DateTime, Datelike, Days, DurationRound, Months, NaiveDate, TimeDelta, Timelike, Utc, Weekday};
use rust_decimal::{Decimal, RoundingStrategy::MidpointAwayFromZero};
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    energy::Total,
    prices::{Zone, day_bounds},
};

/// Precios regulados sin impuestos, desde el día en que se aplican.
struct Reference {
    from: NaiveDate,
    /// Peajes y cargos de potencia, €/kW y año.
    peak_kw_year: Decimal,
    valley_kw_year: Decimal,
    /// Margen de comercialización fijo, €/kW y año sobre la potencia punta.
    margin_kw_year: Decimal,
    /// Financiación del bono social, €/día.
    social_day: Decimal,
    /// Alquiler del contador monofásico, €/día.
    meter_day: Decimal,
}

/// Decimal constante: `num(2_66, 2)` es 2,66.
const fn num(digits: u32, scale: u32) -> Decimal {
    Decimal::from_parts(digits, 0, 0, false, scale)
}

const fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

/// Para un año nuevo, añadir una entrada al final con los valores del BOE:
/// peajes (resolución de la CNMC), cargos y bono social (órdenes del ministerio).
const REFERENCES: &[Reference] = &[
    // BOE-A-2025-26348 y Orden TED/1524/2025.
    Reference {
        from: date(2026, 1, 1),
        peak_kw_year: num(27_704413, 6),
        valley_kw_year: num(725423, 6),
        margin_kw_year: num(3_113, 3),
        social_day: num(19121, 6),
        meter_day: num(2663, 5),
    },
    // Nuevo bono social: Orden TED/634/2026.
    Reference {
        from: date(2026, 7, 1),
        peak_kw_year: num(27_704413, 6),
        valley_kw_year: num(725423, 6),
        margin_kw_year: num(3_113, 3),
        social_day: num(24688, 6),
        meter_day: num(2663, 5),
    },
];

/// La que vale ese día. Antes de la primera, la primera; después de la última, la última.
fn reference(day: NaiveDate) -> &'static Reference {
    REFERENCES.iter().rev().find(|r| r.from <= day).unwrap_or(&REFERENCES[0])
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Terms {
    pub valid_from: NaiveDate,
    pub power_peak_kw: Decimal,
    pub power_valley_kw: Decimal,
    pub peak_kw_year: Option<Decimal>,
    pub valley_kw_year: Option<Decimal>,
    pub margin_kw_year: Option<Decimal>,
    pub social_day: Option<Decimal>,
    pub meter_day: Option<Decimal>,
}

/// Precios de un día, ya resueltos.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Rates {
    pub power_peak_kw: Decimal,
    pub power_valley_kw: Decimal,
    pub peak_kw_year: Decimal,
    pub valley_kw_year: Decimal,
    pub margin_kw_year: Decimal,
    pub social_day: Decimal,
    pub meter_day: Decimal,
}

impl Terms {
    fn rates(&self, day: NaiveDate) -> Rates {
        let r = reference(day);
        Rates {
            power_peak_kw: self.power_peak_kw,
            power_valley_kw: self.power_valley_kw,
            peak_kw_year: self.peak_kw_year.unwrap_or(r.peak_kw_year),
            valley_kw_year: self.valley_kw_year.unwrap_or(r.valley_kw_year),
            margin_kw_year: self.margin_kw_year.unwrap_or(r.margin_kw_year),
            social_day: self.social_day.unwrap_or(r.social_day),
            meter_day: self.meter_day.unwrap_or(r.meter_day),
        }
    }

    /// Usa algún precio regulado que cambia cada año.
    fn uses_reference(&self) -> bool {
        self.peak_kw_year.is_none() || self.valley_kw_year.is_none() || self.social_day.is_none()
    }
}

/// Precios de referencia de un día, para enseñarlos junto a los manuales.
pub fn reference_rates(day: NaiveDate) -> Rates {
    let r = reference(day);
    Rates {
        power_peak_kw: Decimal::ZERO,
        power_valley_kw: Decimal::ZERO,
        peak_kw_year: r.peak_kw_year,
        valley_kw_year: r.valley_kw_year,
        margin_kw_year: r.margin_kw_year,
        social_day: r.social_day,
        meter_day: r.meter_day,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Taxes {
    pub electricity_pct: Decimal,
    pub vat_pct: Decimal,
}

/// Contrato, impuestos y cortes de una cuenta, con sus cambios.
pub struct Contract {
    /// De más antiguo a más nuevo.
    terms: Vec<Terms>,
    taxes: Vec<(NaiveDate, Taxes)>,
    current: Taxes,
    cuts: Vec<NaiveDate>,
}

impl Contract {
    pub async fn load(db: &PgPool, user: Uuid) -> anyhow::Result<Self> {
        let terms = sqlx::query_as("SELECT * FROM bill_terms WHERE user_id = $1 ORDER BY valid_from")
            .bind(user)
            .fetch_all(db)
            .await?;
        let taxes: Vec<(NaiveDate, Decimal, Decimal)> = sqlx::query_as(
            "SELECT valid_from, electricity_tax_pct, vat_pct FROM tax_rates WHERE user_id = $1 ORDER BY valid_from",
        )
        .bind(user)
        .fetch_all(db)
        .await?;
        let current: (Decimal, Decimal) =
            sqlx::query_as("SELECT electricity_tax_pct, vat_pct FROM users WHERE id = $1")
                .bind(user)
                .fetch_one(db)
                .await?;
        let cuts = sqlx::query_scalar("SELECT day FROM bill_cuts WHERE user_id = $1 ORDER BY day")
            .bind(user)
            .fetch_all(db)
            .await?;
        let of = |electricity_pct, vat_pct| Taxes { electricity_pct, vat_pct };
        Ok(Self {
            terms,
            taxes: taxes.into_iter().map(|(d, e, v)| (d, of(e, v))).collect(),
            current: of(current.0, current.1),
            cuts,
        })
    }

    pub fn configured(&self) -> bool {
        !self.terms.is_empty()
    }

    pub fn latest(&self) -> Option<&Terms> {
        self.terms.last()
    }

    pub fn last_cut(&self) -> Option<NaiveDate> {
        self.cuts.last().copied()
    }

    /// Los datos más antiguos valen también para los días anteriores a ellos.
    fn terms(&self, day: NaiveDate) -> Option<&Terms> {
        self.terms.iter().rev().find(|t| t.valid_from <= day).or(self.terms.first())
    }

    fn taxes(&self, day: NaiveDate) -> Taxes {
        self.taxes.iter().rev().find(|(d, _)| *d <= day).map_or(self.current, |(_, t)| *t)
    }

    /// Lo que se paga ese día aunque no se gaste nada, con impuestos.
    pub fn fixed_day(&self, day: NaiveDate) -> Option<Decimal> {
        let r = self.terms(day)?.rates(day);
        let t = self.taxes(day);
        let year = days_in_year(day.year());
        let power = r.power_peak_kw * (r.peak_kw_year + r.margin_kw_year) / year
            + r.power_valley_kw * r.valley_kw_year / year;
        let taxed = (power + r.social_day) * (Decimal::ONE + t.electricity_pct / Decimal::ONE_HUNDRED);
        Some(((taxed + r.meter_day) * (Decimal::ONE + t.vat_pct / Decimal::ONE_HUNDRED)).round_dp(6))
    }

    /// Añade la parte fija a los días con consumo guardado.
    pub fn add_fixed(&self, days: &mut BTreeMap<NaiveDate, Total>) {
        for (day, total) in days.iter_mut().filter(|(_, t)| t.hours > 0) {
            total.fixed = self.fixed_day(*day).unwrap_or_default();
        }
    }

    /// Hay días posteriores al último año con precios de referencia, y se usan.
    pub fn outdated(&self, to: NaiveDate) -> bool {
        let last = REFERENCES[REFERENCES.len() - 1].from.year();
        to.year() > last && self.terms(to).is_some_and(Terms::uses_reference)
    }

    /// Primer y último día de la factura que contiene `day`.
    pub fn period(&self, day: NaiveDate) -> (NaiveDate, NaiveDate) {
        period(&self.cuts, day)
    }
}

/// Dos cortes conocidos más cercanos que esto son la misma factura.
pub const SAME_CUT: u32 = 20;

/// Entre cortes conocidos se cuenta por meses. Sin ninguno, son meses naturales.
fn period(cuts: &[NaiveDate], day: NaiveDate) -> (NaiveDate, NaiveDate) {
    let next = cuts.iter().find(|c| **c >= day).copied();
    let previous = cuts.iter().rev().find(|c| **c < day).copied();
    if previous.is_none()
        && let Some(cut) = next
    {
        let mut n = 1;
        while day <= cut - Months::new(n) {
            n += 1;
        }
        return (cut - Months::new(n) + Days::new(1), cut - Months::new(n - 1));
    }
    // Sumar meses al día 31 da siempre el último de cada mes.
    let base = previous.unwrap_or(date(2000, 1, 31));
    let mut n = 1;
    loop {
        let mut end = base + Months::new(n);
        if let Some(cut) = next.filter(|c| end + Days::new(SAME_CUT.into()) > *c) {
            end = cut;
        }
        if day <= end {
            return (base + Months::new(n - 1) + Days::new(1), end);
        }
        n += 1;
    }
}

fn days_in_year(year: i32) -> Decimal {
    Decimal::from(if date(year, 12, 31).ordinal() == 366 { 366 } else { 365 })
}

fn cents(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, MidpointAwayFromZero)
}

/// Consumo de una hora con su precio, en €/MWh.
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub hour: DateTime<Utc>,
    pub kwh: Decimal,
    pub price: Option<Decimal>,
    pub toll: Option<Decimal>,
    pub estimated: bool,
}

/// Una línea del desglose: cantidad × precio (× días).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Line {
    pub kind: &'static str,
    pub quantity: Option<Decimal>,
    pub price: Option<Decimal>,
    pub days: Option<i64>,
    pub amount: Decimal,
}

#[derive(Debug, Clone, Serialize)]
pub struct Tax {
    pub pct: Decimal,
    pub base: Decimal,
    pub amount: Decimal,
}

#[derive(Debug, Clone, Serialize)]
pub struct Bill {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub days: i64,
    pub kwh: Decimal,
    /// Parte de `kwh` que no se ha medido.
    pub estimated_kwh: Decimal,
    /// Consumo sin precio: no está en el importe.
    pub kwh_without_price: Decimal,
    /// Consumo cuyos peajes no se pueden separar: van dentro del coste de la energía.
    pub kwh_without_toll: Decimal,
    pub power: Decimal,
    pub power_lines: Vec<Line>,
    pub energy: Decimal,
    pub energy_lines: Vec<Line>,
    pub social: Decimal,
    /// Sin placas no hay excedentes; se enseña porque la factura lleva la línea.
    pub surplus: Decimal,
    pub electricity_tax: Tax,
    pub meter: Decimal,
    pub vat: Tax,
    pub total: Decimal,
}

/// Periodo de la 2.0TD según sus peajes y cargos, en €/MWh. Red Eléctrica ya tiene en cuenta
/// festivos y zonas, así que no hace falta un calendario. En 2026 son 97,55, 29,27 y 3,29.
fn toll_period(toll: Decimal) -> usize {
    if toll >= num(60, 0) {
        0
    } else if toll >= num(12, 0) {
        1
    } else {
        2
    }
}

/// `None` si no hay datos del contrato.
pub fn bill(c: &Contract, from: NaiveDate, to: NaiveDate, slots: &[Slot]) -> Option<Bill> {
    // Tramos de días con los mismos precios: un cambio a mitad de periodo va en otra línea.
    let mut runs: Vec<(Rates, i32, i64)> = Vec::new();
    for day in from.iter_days().take_while(|d| *d <= to) {
        let rates = c.terms(day)?.rates(day);
        match runs.last_mut() {
            Some((r, year, n)) if *r == rates && *year == day.year() => *n += 1,
            _ => runs.push((rates, day.year(), 1)),
        }
    }
    // Con los mismos precios y los mismos días al año, el cambio de año no parte la línea.
    runs.dedup_by(|b, a| {
        let same = a.0 == b.0 && days_in_year(a.1) == days_in_year(b.1);
        if same {
            a.2 += b.2;
        }
        same
    });

    let mut power_lines = Vec::new();
    let (mut social, mut meter) = (Decimal::ZERO, Decimal::ZERO);
    for (r, year, days) in &runs {
        let share = Decimal::from(*days) / days_in_year(*year);
        for (kind, kw, price) in [
            ("peak", r.power_peak_kw, r.peak_kw_year),
            ("valley", r.power_valley_kw, r.valley_kw_year),
            ("margin", r.power_peak_kw, r.margin_kw_year),
        ] {
            power_lines.push(Line {
                kind,
                quantity: Some(kw),
                price: Some(price),
                days: Some(*days),
                amount: cents(kw * price * share),
            });
        }
        social += cents(r.social_day * Decimal::from(*days));
        meter += cents(r.meter_day * Decimal::from(*days));
    }
    let power: Decimal = power_lines.iter().map(|l| l.amount).sum();

    let mut tolls = [(Decimal::ZERO, Decimal::ZERO); 3];
    let (mut market, mut kwh, mut estimated) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    let (mut no_price, mut no_toll) = (Decimal::ZERO, Decimal::ZERO);
    for s in slots {
        kwh += s.kwh;
        if s.estimated {
            estimated += s.kwh;
        }
        let Some(price) = s.price else {
            no_price += s.kwh;
            continue;
        };
        if let Some(toll) = s.toll {
            let t = &mut tolls[toll_period(toll)];
            t.0 += s.kwh;
            t.1 += s.kwh * toll / Decimal::ONE_THOUSAND;
        } else {
            no_toll += s.kwh;
        }
        market += s.kwh * (price - s.toll.unwrap_or_default()) / Decimal::ONE_THOUSAND;
    }
    let mut energy_lines: Vec<Line> = ["peak", "flat", "valley"]
        .into_iter()
        .zip(tolls)
        .map(|(kind, (kwh, amount))| Line {
            kind,
            quantity: Some(kwh.round_dp(3)),
            price: (!kwh.is_zero()).then(|| (amount / kwh).round_dp(6)),
            days: None,
            amount: cents(amount),
        })
        .collect();
    energy_lines.push(Line {
        kind: "market",
        quantity: None,
        price: None,
        days: None,
        amount: cents(market),
    });
    let energy: Decimal = energy_lines.iter().map(|l| l.amount).sum();

    let surplus = Decimal::ZERO;
    let taxes = c.taxes(to);
    let tax =
        |base: Decimal, pct: Decimal| Tax { pct, base, amount: cents(base * pct / Decimal::ONE_HUNDRED) };
    let electricity_tax = tax(power + energy + social + surplus, taxes.electricity_pct);
    let vat = tax(electricity_tax.base + electricity_tax.amount + meter, taxes.vat_pct);
    Some(Bill {
        from,
        to,
        days: (to - from).num_days() + 1,
        kwh: kwh.round_dp(3),
        estimated_kwh: estimated.round_dp(3),
        kwh_without_price: no_price.round_dp(3),
        kwh_without_toll: no_toll.round_dp(3),
        power,
        power_lines,
        energy,
        energy_lines,
        social,
        surplus,
        total: vat.base + vat.amount,
        electricity_tax,
        meter,
        vat,
    })
}

/// Días anteriores al periodo que se miran para conocer el consumo habitual.
const USUAL_DAYS: u64 = 30;
/// Horas medidas que hacen falta para estimar las que faltan.
const MIN_HOURS: usize = 24;

#[derive(Debug, Clone, Copy)]
struct HourPrice {
    price: Decimal,
    toll: Option<Decimal>,
}

/// Todo lo que hace falta para rellenar un periodo.
struct Known {
    usage: BTreeMap<DateTime<Utc>, Slot>,
    prices: BTreeMap<DateTime<Utc>, HourPrice>,
    /// Primera hora con consumo de toda la cuenta: puede estar a medias.
    first: Option<DateTime<Utc>>,
}

#[derive(Debug)]
struct Filled {
    /// Horas ya pasadas: medidas, o estimadas si no hay lecturas.
    past: Vec<Slot>,
    /// Horas por venir. Vacío si no se sabe lo bastante para estimarlas.
    future: Vec<Slot>,
    missing_hours: usize,
    can_estimate: bool,
}

impl Known {
    /// Consumo medio de cada hora del día.
    fn usual(&self, zone: &Zone, now: DateTime<Utc>) -> Option<[Decimal; 24]> {
        let mut sums = [(Decimal::ZERO, 0u32); 24];
        let complete =
            self.usage.values().filter(|s| Some(s.hour) != self.first && s.hour + TimeDelta::hours(1) <= now);
        for s in complete {
            let h = &mut sums[s.hour.with_timezone(&zone.tz).hour() as usize];
            h.0 += s.kwh;
            h.1 += 1;
        }
        let (total, n) = sums.iter().fold((Decimal::ZERO, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        if (n as usize) < MIN_HOURS {
            return None;
        }
        Some(sums.map(|(sum, k)| if k == 0 { total / Decimal::from(n) } else { sum / Decimal::from(k) }))
    }

    /// Precio de una hora sin publicar: la media de la energía a esa hora, y el peaje que le toca.
    fn guess(&self, zone: &Zone) -> impl Fn(DateTime<Utc>) -> Option<HourPrice> {
        let key = |t: DateTime<Utc>| {
            let local = t.with_timezone(&zone.tz);
            (matches!(local.weekday(), Weekday::Sat | Weekday::Sun), local.hour() as usize)
        };
        let mut energy = [(Decimal::ZERO, 0u32); 24];
        let mut tolls: BTreeMap<(bool, usize), Decimal> = BTreeMap::new();
        for (t, p) in &self.prices {
            let k = key(*t);
            let e = &mut energy[k.1];
            e.0 += p.price - p.toll.unwrap_or_default();
            e.1 += 1;
            if let Some(toll) = p.toll {
                // El mayor: un festivo entre semana es valle todo el día y no es lo habitual.
                let max = tolls.entry(k).or_insert(toll);
                *max = toll.max(*max);
            }
        }
        move |t| {
            let k = key(t);
            let (sum, n) = energy[k.1];
            let toll = tolls.get(&k).copied();
            (n > 0).then(|| HourPrice { price: sum / Decimal::from(n) + toll.unwrap_or_default(), toll })
        }
    }

    fn fill(&self, zone: &Zone, from: DateTime<Utc>, to: DateTime<Utc>, now: DateTime<Utc>) -> Filled {
        let usual = self.usual(zone, now);
        let guess = self.guess(zone);
        let last = self.usage.keys().next_back().copied();
        let this_hour = now.duration_trunc(TimeDelta::hours(1)).unwrap_or(now);
        let mut out =
            Filled { past: Vec::new(), future: Vec::new(), missing_hours: 0, can_estimate: usual.is_some() };
        let mut hour = from;
        while hour < to {
            let t = hour;
            hour += TimeDelta::hours(1);
            if let Some(s) = self.usage.get(&t) {
                out.past.push(s.clone());
                continue;
            }
            let future = t > this_hour;
            // Entre dos lecturas no falta nada: una hora sin fila es que no se gastó.
            let missing = self.first.is_none_or(|f| t < f) || last.is_none_or(|l| t > l);
            if !future && (!missing || t == this_hour) {
                continue;
            }
            out.missing_hours += usize::from(!future);
            let Some(usual) = usual else { continue };
            let price = self.prices.get(&t).copied().or_else(|| if future { guess(t) } else { None });
            let slot = Slot {
                hour: t,
                kwh: usual[t.with_timezone(&zone.tz).hour() as usize],
                price: price.map(|p| p.price),
                toll: price.and_then(|p| p.toll),
                estimated: true,
            };
            if future { out.future.push(slot) } else { out.past.push(slot) }
        }
        out
    }
}

/// Primer día del que hacen falta precios para simular el periodo que empieza en `from`.
pub fn prices_from(from: NaiveDate) -> NaiveDate {
    from - Days::new(14)
}

#[derive(Debug, Serialize)]
pub struct Simulation {
    pub from: NaiveDate,
    pub to: NaiveDate,
    /// El periodo ha terminado.
    pub closed: bool,
    /// Hasta hoy, o entera si ha terminado.
    pub now: Bill,
    /// Al cierre. Falta si ha terminado o si aún no hay consumo del que partir.
    pub forecast: Option<Bill>,
    /// Horas pasadas sin lecturas.
    pub missing_hours: usize,
    /// Se han rellenado con el consumo medio.
    pub filled: bool,
}

/// Hora, Wh, si es estimado, precio y peaje.
type UsageRow = (DateTime<Utc>, f64, bool, Option<Decimal>, Option<Decimal>);

/// Simula la factura que contiene `day`. `None` si faltan los datos del contrato.
pub async fn simulate(
    db: &PgPool,
    user: Uuid,
    zone: &Zone,
    c: &Contract,
    day: NaiveDate,
    now: DateTime<Utc>,
) -> anyhow::Result<Option<Simulation>> {
    let (from, to) = c.period(day);
    let (start, end) = (day_bounds(from, zone.tz).0, day_bounds(to, zone.tz).1);
    let rows: Vec<UsageRow> = sqlx::query_as(
        "SELECT e.hour, e.wh, e.estimated, p.price, p.toll FROM energy_hourly e
         LEFT JOIN LATERAL (
             SELECT avg(price_mwh) AS price, avg(toll_mwh) AS toll FROM prices
             WHERE zone = e.zone AND starts_at >= e.hour AND starts_at < e.hour + interval '1 hour'
         ) p ON true
         WHERE e.user_id = $1 AND e.hour >= $2 AND e.hour < $3",
    )
    .bind(user)
    .bind(start - Days::new(USUAL_DAYS))
    .bind(end)
    .fetch_all(db)
    .await?;
    let prices: Vec<(DateTime<Utc>, Decimal, Option<Decimal>)> = sqlx::query_as(
        "SELECT date_trunc('hour', starts_at), avg(price_mwh), avg(toll_mwh) FROM prices
         WHERE zone = $1 AND starts_at >= $2 AND starts_at < $3 GROUP BY 1",
    )
    .bind(zone.id)
    .bind(day_bounds(prices_from(from), zone.tz).0)
    .bind(end)
    .fetch_all(db)
    .await?;
    let slot = |(hour, wh, estimated, price, toll): UsageRow| {
        let kwh = Decimal::from_f64_retain(wh).unwrap_or_default().round_dp(3) / Decimal::ONE_THOUSAND;
        (hour, Slot { hour, kwh, price, toll, estimated })
    };
    let known = Known {
        usage: rows.into_iter().map(slot).collect(),
        prices: prices.into_iter().map(|(t, price, toll)| (t, HourPrice { price, toll })).collect(),
        first: crate::energy::first_hour(db, user).await?,
    };
    let Filled { past, future, missing_hours, can_estimate } = known.fill(zone, start, end, now);
    let today = zone.today(now);
    let closed = to < today;
    let Some(current) = bill(c, from, to.min(today).max(from), &past) else { return Ok(None) };
    let forecast = if closed || !can_estimate {
        None
    } else {
        bill(c, from, to, &past.into_iter().chain(future).collect::<Vec<_>>())
    };
    Ok(Some(Simulation {
        from,
        to,
        closed,
        now: current,
        forecast,
        missing_hours,
        filled: missing_hours > 0 && can_estimate,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    macro_rules! dec {
        ($v:literal) => {
            stringify!($v).parse::<Decimal>().unwrap()
        };
    }
    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        date(y, m, day)
    }
    fn terms(from: NaiveDate, kw: Decimal) -> Terms {
        Terms {
            valid_from: from,
            power_peak_kw: kw,
            power_valley_kw: kw,
            peak_kw_year: None,
            valley_kw_year: None,
            margin_kw_year: None,
            social_day: None,
            meter_day: None,
        }
    }
    fn contract(terms: Vec<Terms>) -> Contract {
        let current = Taxes { electricity_pct: dec!(5.11269632), vat_pct: dec!(21) };
        Contract { terms, taxes: Vec::new(), current, cuts: Vec::new() }
    }
    fn slot(kwh: Decimal, price: Decimal, toll: Decimal) -> Slot {
        let hour = Utc.with_ymd_and_hms(2026, 10, 5, 10, 0, 0).unwrap();
        Slot { hour, kwh, price: Some(price), toll: Some(toll), estimated: false }
    }

    /// Consumo inventado; precios de 2026.
    #[test]
    fn lines_and_rounding_match_a_real_layout() {
        let c = contract(vec![terms(d(2026, 1, 1), dec!(4.6))]);
        let slots = [
            slot(dec!(50), dec!(250), dec!(97.553)),
            slot(dec!(60), dec!(150), dec!(29.267)),
            slot(dec!(70), dec!(100), dec!(3.292)),
        ];
        let b = bill(&c, d(2026, 10, 1), d(2026, 10, 30), &slots).unwrap();
        let amounts = |l: &[Line]| l.iter().map(|l| l.amount).collect::<Vec<_>>();
        assert_eq!(b.days, 30);
        assert_eq!(amounts(&b.power_lines), [dec!(10.47), dec!(0.27), dec!(1.18)]);
        assert_eq!(amounts(&b.energy_lines), [dec!(4.88), dec!(1.76), dec!(0.23), dec!(21.64)]);
        assert_eq!(
            (b.power, b.energy, b.social, b.meter),
            (dec!(11.92), dec!(28.51), dec!(0.74), dec!(0.80))
        );
        // Los peajes ya están en el PVPC: el término variable es consumo × precio, sin añadir nada.
        // La diferencia de un céntimo es el redondeo de cada línea, como en la factura.
        assert!((b.energy - (dec!(12.5) + dec!(9) + dec!(7))).abs() <= dec!(0.01));
        assert_eq!((b.electricity_tax.base, b.electricity_tax.amount), (dec!(41.17), dec!(2.10)));
        assert_eq!((b.vat.base, b.vat.amount, b.total), (dec!(44.07), dec!(9.25), dec!(53.32)));
    }

    #[test]
    fn a_change_of_terms_or_reference_splits_the_line() {
        let mut second = terms(d(2026, 7, 11), dec!(5));
        second.meter_day = Some(dec!(0.05));
        let c = contract(vec![terms(d(2026, 3, 1), dec!(3)), second]);
        let b = bill(&c, d(2026, 6, 26), d(2026, 7, 15), &[]).unwrap();
        let peak: Vec<_> =
            b.power_lines.iter().filter(|l| l.kind == "peak").map(|l| (l.quantity, l.days)).collect();
        let kw = |k: i64| Some(Decimal::from(k));
        // El bono social cambia el 1 de julio y el contrato, el 11.
        assert_eq!(peak, [(kw(3), Some(5)), (kw(3), Some(10)), (kw(5), Some(5))]);
        assert_eq!(b.social, dec!(0.10) + dec!(0.25) + dec!(0.12));
        // Antes del primer contrato guardado vale el primero.
        assert_eq!(c.terms(d(2026, 1, 1)).unwrap().power_peak_kw, dec!(3));
        assert!(!c.outdated(d(2026, 12, 31)) && c.outdated(d(2027, 1, 1)));
    }

    #[test]
    fn fixed_days_add_up_to_the_bill_without_consumption() {
        let c = contract(vec![terms(d(2026, 1, 1), dec!(4.6))]);
        let b = bill(&c, d(2026, 10, 1), d(2026, 10, 31), &[]).unwrap();
        let days = c.fixed_day(d(2026, 10, 1)).unwrap() * dec!(31);
        assert!((b.total - days).abs() < dec!(0.03), "{} {days}", b.total);
    }

    #[test]
    fn periods_follow_the_known_cuts() {
        // Meses naturales.
        assert_eq!(period(&[], d(2026, 2, 28)), (d(2026, 2, 1), d(2026, 2, 28)));
        assert_eq!(period(&[], d(2026, 3, 1)), (d(2026, 3, 1), d(2026, 3, 31)));
        let cuts = [d(2026, 3, 10), d(2026, 6, 12)];
        for (day, from, to) in [
            (d(2026, 3, 10), d(2026, 2, 11), d(2026, 3, 10)),
            (d(2026, 1, 5), d(2025, 12, 11), d(2026, 1, 10)),
            (d(2026, 3, 11), d(2026, 3, 11), d(2026, 4, 10)),
            // El corte real cayó dos días después.
            (d(2026, 6, 11), d(2026, 5, 11), d(2026, 6, 12)),
            (d(2026, 6, 13), d(2026, 6, 13), d(2026, 7, 12)),
            (d(2026, 9, 1), d(2026, 8, 13), d(2026, 9, 12)),
        ] {
            assert_eq!(period(&cuts, day), (from, to), "{day}");
        }
        // Cada periodo empieza donde acaba el anterior, también a fin de mes.
        let mut day = d(2026, 1, 31);
        for _ in 0..14 {
            let (_, end) = period(&[d(2026, 1, 31)], day);
            assert_eq!(period(&[d(2026, 1, 31)], end + Days::new(1)).0, end + Days::new(1));
            day = end + Days::new(1);
        }
    }

    #[test]
    fn missing_hours_use_the_usual_consumption_and_their_price() {
        let zone = Zone::find("ES-PCB").unwrap();
        let bounds = |a, b| (day_bounds(a, zone.tz).0, day_bounds(b, zone.tz).1);
        let (from, to) = bounds(d(2026, 10, 5), d(2026, 10, 11));
        let first = day_bounds(d(2026, 10, 6), zone.tz).0;
        let now = day_bounds(d(2026, 10, 8), zone.tz).0 + TimeDelta::minutes(30);
        let hours = |a: DateTime<Utc>, n: i64| (0..n).map(move |h| a + TimeDelta::hours(h));
        let mut usage: BTreeMap<_, _> =
            hours(first, 49).map(|t| (t, Slot { hour: t, ..slot(dec!(0.5), dec!(100), dec!(3)) })).collect();
        usage.remove(&(first + TimeDelta::hours(30)));
        let toll = |t: DateTime<Utc>| match t.with_timezone(&zone.tz).hour() {
            10..14 | 18..22 => dec!(97),
            0..8 => dec!(3),
            _ => dec!(29),
        };
        let prices = hours(from, 72)
            .map(|t| (t, HourPrice { price: dec!(100) + toll(t), toll: Some(toll(t)) }))
            .collect();
        let known = Known { usage, prices, first: Some(first) };
        let f = known.fill(zone, from, to, now);
        // Falta el primer día entero; la hora suelta sin fila es consumo cero.
        assert_eq!((f.missing_hours, f.past.len(), f.future.len()), (24, 24 + 48, 7 * 24 - 73));
        assert!(f.past[..24].iter().all(|s| s.estimated && s.kwh == dec!(0.5)));
        let peak = f.future.iter().find(|s| s.hour == from + TimeDelta::hours(3 * 24 + 11)).unwrap();
        assert_eq!((peak.price, peak.toll), (Some(dec!(197)), Some(dec!(97))));

        // Con menos de un día de lecturas no se inventa nada.
        let few = Known { usage: known.usage.into_iter().take(10).collect(), ..known };
        let f = few.fill(zone, from, to, now);
        assert!(!f.can_estimate && f.future.is_empty() && f.past.len() == 10);
    }
}
