//! Simulation of the PVPC bill (2.0TD tariff), with the same lines and rounding.
//!
//! The hourly PVPC already includes the energy tolls and charges: here they are only split out to show them.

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

/// Regulated prices before taxes, from the day they apply. They are in `regulated_prices`.
#[derive(Debug, Clone, sqlx::FromRow)]
struct Reference {
    valid_from: NaiveDate,
    /// Tolls and charges for contracted power, €/kW per year.
    peak_kw_year: Decimal,
    valley_kw_year: Decimal,
    /// Fixed retail margin, €/kW per year on the peak power.
    margin_kw_year: Decimal,
    /// Funding of the social discount, €/day.
    social_day: Decimal,
    /// Rental of the single-phase meter, €/day.
    meter_day: Decimal,
}

/// Constant decimal: `num(2_66, 2)` is 2.66.
const fn num(digits: u32, scale: u32) -> Decimal {
    Decimal::from_parts(digits, 0, 0, false, scale)
}

const fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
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

/// Prices for one day, already resolved.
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
    fn rates(&self, r: &Reference) -> Rates {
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

    /// Uses some regulated price that changes every year.
    fn uses_reference(&self) -> bool {
        self.peak_kw_year.is_none() || self.valley_kw_year.is_none() || self.social_day.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Taxes {
    pub electricity_pct: Decimal,
    pub vat_pct: Decimal,
}

/// An account's contract, taxes and bill cut-offs, with their changes.
pub struct Contract {
    /// From oldest to newest.
    terms: Vec<Terms>,
    taxes: Vec<(NaiveDate, Taxes)>,
    current: Taxes,
    cuts: Vec<NaiveDate>,
    /// From oldest to newest, never empty.
    references: Vec<Reference>,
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
        let references: Vec<Reference> = sqlx::query_as(
            "SELECT valid_from, peak_kw_year, valley_kw_year, margin_kw_year, social_day, meter_day
             FROM regulated_prices
             WHERE country = (SELECT split_part(zone, '-', 1) FROM users WHERE id = $1) ORDER BY valid_from",
        )
        .bind(user)
        .fetch_all(db)
        .await?;
        anyhow::ensure!(!references.is_empty(), "there are no regulated prices for the account's country");
        let of = |electricity_pct, vat_pct| Taxes { electricity_pct, vat_pct };
        Ok(Self {
            terms,
            taxes: taxes.into_iter().map(|(d, e, v)| (d, of(e, v))).collect(),
            current: of(current.0, current.1),
            cuts,
            references,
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

    /// The oldest data also applies to the days before it.
    fn terms(&self, day: NaiveDate) -> Option<&Terms> {
        self.terms.iter().rev().find(|t| t.valid_from <= day).or(self.terms.first())
    }

    /// The one in force that day. Before the first, the first; after the last, the last.
    fn reference(&self, day: NaiveDate) -> &Reference {
        self.references.iter().rev().find(|r| r.valid_from <= day).unwrap_or(&self.references[0])
    }

    /// Reference prices for a day, to show them next to the manual ones.
    pub fn reference_rates(&self, day: NaiveDate) -> Rates {
        let r = self.reference(day);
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

    fn rates(&self, day: NaiveDate) -> Option<Rates> {
        Some(self.terms(day)?.rates(self.reference(day)))
    }

    fn taxes(&self, day: NaiveDate) -> Taxes {
        self.taxes.iter().rev().find(|(d, _)| *d <= day).map_or(self.current, |(_, t)| *t)
    }

    /// What is paid that day even if nothing is used, with taxes.
    pub fn fixed_day(&self, day: NaiveDate) -> Option<Decimal> {
        let r = self.rates(day)?;
        let t = self.taxes(day);
        let year = days_in_year(day.year());
        let power = r.power_peak_kw * (r.peak_kw_year + r.margin_kw_year) / year
            + r.power_valley_kw * r.valley_kw_year / year;
        let taxed = (power + r.social_day) * (Decimal::ONE + t.electricity_pct / Decimal::ONE_HUNDRED);
        Some(((taxed + r.meter_day) * (Decimal::ONE + t.vat_pct / Decimal::ONE_HUNDRED)).round_dp(6))
    }

    /// Adds the fixed part to the days with stored usage.
    pub fn add_fixed(&self, days: &mut BTreeMap<NaiveDate, Total>) {
        for (day, total) in days.iter_mut().filter(|(_, t)| t.hours > 0) {
            total.fixed = self.fixed_day(*day).unwrap_or_default();
        }
    }

    /// There are days after the last year with reference prices, and those are used.
    pub fn outdated(&self, to: NaiveDate) -> bool {
        self.references.last().is_some_and(|r| to.year() > r.valid_from.year())
            && self.terms(to).is_some_and(Terms::uses_reference)
    }

    /// First and last day of the bill that contains `day`.
    pub fn period(&self, day: NaiveDate) -> (NaiveDate, NaiveDate) {
        period(&self.cuts, day)
    }
}

/// Two known cut-offs closer than this are the same bill.
pub const SAME_CUT: u32 = 20;

/// Between known cut-offs, count in months. With none, they are calendar months.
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
    // Adding months to the 31st always gives the last day of each month.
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

/// One hour's usage with its price, in €/MWh.
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub hour: DateTime<Utc>,
    pub kwh: Decimal,
    pub price: Option<Decimal>,
    pub toll: Option<Decimal>,
    pub estimated: bool,
}

/// One line of the breakdown: quantity × price (× days).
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
    /// Part of `kwh` that wasn't measured.
    pub estimated_kwh: Decimal,
    /// Usage without a price: it isn't in the amount.
    pub kwh_without_price: Decimal,
    /// Usage whose tolls can't be split out: they are inside the energy cost.
    pub kwh_without_toll: Decimal,
    pub power: Decimal,
    pub power_lines: Vec<Line>,
    pub energy: Decimal,
    pub energy_lines: Vec<Line>,
    pub social: Decimal,
    /// Without solar panels there is no surplus; it is shown because the bill has the line.
    pub surplus: Decimal,
    pub electricity_tax: Tax,
    pub meter: Decimal,
    pub vat: Tax,
    pub total: Decimal,
}

/// 2.0TD period according to its tolls and charges, in €/MWh. Red Eléctrica already accounts for
/// holidays and zones, so no calendar is needed. In 2026 they are 97.55, 29.27 and 3.29.
fn toll_period(toll: Decimal) -> usize {
    if toll >= num(60, 0) {
        0
    } else if toll >= num(12, 0) {
        1
    } else {
        2
    }
}

/// `None` if there is no contract data.
pub fn bill(c: &Contract, from: NaiveDate, to: NaiveDate, slots: &[Slot]) -> Option<Bill> {
    // Runs of days with the same prices: a change halfway through the period goes on another line.
    let mut runs: Vec<(Rates, i32, i64)> = Vec::new();
    for day in from.iter_days().take_while(|d| *d <= to) {
        let rates = c.rates(day)?;
        match runs.last_mut() {
            Some((r, year, n)) if *r == rates && *year == day.year() => *n += 1,
            _ => runs.push((rates, day.year(), 1)),
        }
    }
    // With the same prices and the same days per year, a new year doesn't split the line.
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

/// Days before the period that are looked at to learn the usual consumption.
const USUAL_DAYS: u64 = 30;
/// Measured hours needed to estimate the missing ones.
const MIN_HOURS: usize = 24;

#[derive(Debug, Clone, Copy)]
struct HourPrice {
    price: Decimal,
    toll: Option<Decimal>,
}

/// Everything needed to fill in a period.
struct Known {
    usage: BTreeMap<DateTime<Utc>, Slot>,
    prices: BTreeMap<DateTime<Utc>, HourPrice>,
    /// First hour with usage in the whole account: it may be incomplete.
    first: Option<DateTime<Utc>>,
}

#[derive(Debug)]
struct Filled {
    /// Hours already past: measured, or estimated if there are no readings.
    past: Vec<Slot>,
    /// Hours to come. Empty if too little is known to estimate them.
    future: Vec<Slot>,
    missing_hours: usize,
    can_estimate: bool,
}

impl Known {
    /// Average usage for each hour of the day.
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

    /// Price of an unpublished hour: the average energy price at that hour, plus its toll.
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
                // The highest: a weekday holiday is off-peak all day and isn't the usual case.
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
            // Between two readings nothing is missing: an hour without a row means nothing was used.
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

/// First day whose prices are needed to simulate the period starting at `from`.
pub fn prices_from(from: NaiveDate) -> NaiveDate {
    from - Days::new(14)
}

#[derive(Debug, Serialize)]
pub struct Simulation {
    pub from: NaiveDate,
    pub to: NaiveDate,
    /// The period has ended.
    pub closed: bool,
    /// Until today, or complete if it has ended.
    pub now: Bill,
    /// At closing. Missing if it has ended or if there is no usage to start from yet.
    pub forecast: Option<Bill>,
    /// Past hours without readings.
    pub missing_hours: usize,
    /// They were filled in with the average usage.
    pub filled: bool,
}

/// Hour, Wh, whether it is estimated, price and toll.
type UsageRow = (DateTime<Utc>, f64, bool, Option<Decimal>, Option<Decimal>);

/// Simulates the bill that contains `day`. `None` if the contract data is missing.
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
        let reference = |valid_from, social_day| Reference {
            valid_from,
            peak_kw_year: dec!(27.704413),
            valley_kw_year: dec!(0.725423),
            margin_kw_year: dec!(3.113),
            social_day,
            meter_day: dec!(0.02663),
        };
        let references =
            vec![reference(d(2026, 1, 1), dec!(0.019121)), reference(d(2026, 7, 1), dec!(0.024688))];
        Contract { terms, taxes: Vec::new(), current, cuts: Vec::new(), references }
    }
    fn slot(kwh: Decimal, price: Decimal, toll: Decimal) -> Slot {
        let hour = Utc.with_ymd_and_hms(2026, 10, 5, 10, 0, 0).unwrap();
        Slot { hour, kwh, price: Some(price), toll: Some(toll), estimated: false }
    }

    /// Made-up usage; 2026 prices.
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
        // The tolls are already in the PVPC: the variable term is usage × price, with nothing added.
        // The one-cent difference comes from rounding each line, as on the bill.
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
        // The social discount changes on 1 July and the contract on the 11th.
        assert_eq!(peak, [(kw(3), Some(5)), (kw(3), Some(10)), (kw(5), Some(5))]);
        assert_eq!(b.social, dec!(0.10) + dec!(0.25) + dec!(0.12));
        // Before the first stored contract, the first one applies.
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
        // Calendar months.
        assert_eq!(period(&[], d(2026, 2, 28)), (d(2026, 2, 1), d(2026, 2, 28)));
        assert_eq!(period(&[], d(2026, 3, 1)), (d(2026, 3, 1), d(2026, 3, 31)));
        let cuts = [d(2026, 3, 10), d(2026, 6, 12)];
        for (day, from, to) in [
            (d(2026, 3, 10), d(2026, 2, 11), d(2026, 3, 10)),
            (d(2026, 1, 5), d(2025, 12, 11), d(2026, 1, 10)),
            (d(2026, 3, 11), d(2026, 3, 11), d(2026, 4, 10)),
            // The real cut-off fell two days later.
            (d(2026, 6, 11), d(2026, 5, 11), d(2026, 6, 12)),
            (d(2026, 6, 13), d(2026, 6, 13), d(2026, 7, 12)),
            (d(2026, 9, 1), d(2026, 8, 13), d(2026, 9, 12)),
        ] {
            assert_eq!(period(&cuts, day), (from, to), "{day}");
        }
        // Each period starts where the previous one ends, also at the end of the month.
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
        // The whole first day is missing; the single hour without a row is zero usage.
        assert_eq!((f.missing_hours, f.past.len(), f.future.len()), (24, 24 + 48, 7 * 24 - 73));
        assert!(f.past[..24].iter().all(|s| s.estimated && s.kwh == dec!(0.5)));
        let peak = f.future.iter().find(|s| s.hour == from + TimeDelta::hours(3 * 24 + 11)).unwrap();
        assert_eq!((peak.price, peak.toll), (Some(dec!(197)), Some(dec!(97))));

        // With less than a day of readings, nothing is made up.
        let few = Known { usage: known.usage.into_iter().take(10).collect(), ..known };
        let f = few.fill(zone, from, to, now);
        assert!(!f.can_estimate && f.future.is_empty() && f.past.len() == 10);
    }
}
