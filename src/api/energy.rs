use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Json,
    extract::{Query, State},
};
use chrono::{DateTime, Datelike, Days, Months, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::{
    AppState,
    account::User,
    assistant,
    bill::Contract,
    energy::{self, Total},
    error::{AppError, AppResult},
    lang::Lang,
    prices::{Band, Zone, day_bounds},
    schema::Appliance,
    standby, tariff,
    usage::{self, PowerUse, Range},
};

#[derive(Serialize, ToSchema)]
pub struct Energy {
    power: Option<Power>,
    today: Total,
    month: Total,
    /// The contract data is there: the fixed part is known.
    contract: bool,
}

#[derive(Serialize, ToSchema)]
pub struct Power {
    at: DateTime<Utc>,
    watts: f64,
}

/// Current power, and usage and cost for today and this month.
#[utoipa::path(
    get,
    path = "/energy",
    operation_id = "get_energy",
    tag = "Energy",
    responses((status = 200, body = Energy)),
)]
pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<Energy>> {
    let zone = user.zone();
    let today = zone.today(Utc::now());
    let month = today.with_day(1).expect("day 1 exists");
    let mut days = energy::days(&s.db, user.id, zone, month, today + Days::new(1)).await?;
    let contract = Contract::load(&s.db, user.id).await?;
    contract.add_fixed(&mut days);
    let last = energy::last_power(&s.db, user.id).await?;
    Ok(Json(Energy {
        power: last.map(|(at, watts)| Power { at, watts }),
        today: days.get(&today).cloned().unwrap_or_default(),
        month: Total::sum(days.values()),
        contract: contract.configured(),
    }))
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = EnergyView)]
pub enum View {
    Day,
    Month,
    Year,
}

#[derive(Deserialize, IntoParams)]
pub struct HistoryQuery {
    view: View,
    date: Option<NaiveDate>,
}

/// Data shared by the responses about a period.
#[derive(Serialize, ToSchema)]
pub struct PeriodInfo {
    view: View,
    date: NaiveDate,
    today: NaiveDate,
    /// First day with usage.
    first: Option<NaiveDate>,
    timezone: &'static str,
    total: Total,
}

/// Requested period: days `[from, to)` in the account's zone.
struct Period {
    view: View,
    date: NaiveDate,
    today: NaiveDate,
    from: NaiveDate,
    to: NaiveDate,
}

impl Period {
    fn new(q: &HistoryQuery, zone: &Zone) -> AppResult<Self> {
        let today = zone.today(Utc::now());
        let date = q.date.unwrap_or(today);
        if date > today || date.year() < 2000 {
            return Err(AppError::bad("Esa fecha no está en el histórico."));
        }
        let month = date.with_day(1).expect("day 1 exists");
        let year = month.with_month(1).expect("January exists");
        let (from, to) = match q.view {
            View::Day => (date, date + Days::new(1)),
            View::Month => (month, month + Months::new(1)),
            View::Year => (year, year + Months::new(12)),
        };
        Ok(Self { view: q.view, date, today, from, to })
    }

    fn bounds(&self, zone: &Zone) -> (DateTime<Utc>, DateTime<Utc>) {
        (day_bounds(self.from, zone.tz).0, day_bounds(self.to, zone.tz).0)
    }

    /// Chart bar an hour falls in: the hour, the day or the first day of the month.
    fn bucket(&self, hour: DateTime<Utc>, zone: &Zone) -> String {
        let day = hour.with_timezone(&zone.tz).date_naive();
        match self.view {
            View::Day => hour.to_rfc3339(),
            View::Month => day.to_string(),
            View::Year => day.with_day(1).expect("day 1 exists").to_string(),
        }
    }

    async fn info(&self, s: &AppState, user: &User, total: Total) -> AppResult<PeriodInfo> {
        let zone = user.zone();
        let first = energy::first_hour(&s.db, user.id).await?;
        Ok(PeriodInfo {
            view: self.view,
            date: self.date,
            today: self.today,
            first: first.map(|h| h.with_timezone(&zone.tz).date_naive()),
            timezone: zone.tz.name(),
            total,
        })
    }
}

#[derive(Serialize, ToSchema)]
pub struct EnergyHistory {
    #[serde(flatten)]
    period: PeriodInfo,
    #[serde(flatten)]
    bars: Bars,
}

/// What the chart draws in each view.
#[derive(Serialize, ToSchema)]
#[serde(untagged)]
#[schema(as = EnergyBars)]
pub enum Bars {
    Day { from: DateTime<Utc>, to: DateTime<Utc>, hours: Vec<HourTotal>, samples: Vec<(DateTime<Utc>, f64)> },
    Month { days: Vec<DateTotal> },
    Year { months: Vec<DateTotal> },
}

#[derive(Serialize, ToSchema)]
pub struct HourTotal {
    at: DateTime<Utc>,
    total: Total,
}

#[derive(Serialize, ToSchema)]
pub struct DateTotal {
    /// The day, or the first one of the month.
    date: NaiveDate,
    total: Total,
}

/// Usage and cost for a day, a month or a year.
#[utoipa::path(
    get,
    path = "/energy/history",
    operation_id = "get_energy_history",
    tag = "Energy",
    params(HistoryQuery),
    responses((status = 200, body = EnergyHistory)),
)]
pub async fn history(
    user: User,
    State(s): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> AppResult<Json<EnergyHistory>> {
    let zone = user.zone();
    let p = Period::new(&q, zone)?;
    let contract = Contract::load(&s.db, user.id).await?;
    let (bars, total) = match p.view {
        View::Day => {
            let (from, to) = p.bounds(zone);
            let hours = energy::hours(&s.db, user.id, from, to).await?;
            let mut total = Total::of(&hours);
            if !hours.is_empty() {
                total.fixed = contract.fixed_day(p.from).unwrap_or_default();
            }
            let samples = energy::samples(&s.db, user.id, from, to).await?;
            let hours = hours
                .iter()
                .map(|h| HourTotal { at: h.hour, total: Total::of(std::slice::from_ref(h)) })
                .collect();
            (Bars::Day { from, to, hours, samples }, total)
        }
        View::Month => {
            let mut days = energy::days(&s.db, user.id, zone, p.from, p.to).await?;
            contract.add_fixed(&mut days);
            let total = Total::sum(days.values());
            (
                Bars::Month {
                    days: days.into_iter().map(|(date, total)| DateTotal { date, total }).collect(),
                },
                total,
            )
        }
        View::Year => {
            let mut days = energy::days(&s.db, user.id, zone, p.from, p.to).await?;
            contract.add_fixed(&mut days);
            let months = (0..12)
                .map(|m| p.from + Months::new(m))
                .filter_map(|m| {
                    let mut of_month =
                        days.iter().filter(|(d, _)| d.month() == m.month()).map(|(_, t)| t).peekable();
                    of_month.peek()?;
                    Some(DateTotal { date: m, total: Total::sum(of_month) })
                })
                .collect();
            (Bars::Year { months }, Total::sum(days.values()))
        }
    };
    Ok(Json(EnergyHistory { period: p.info(&s, &user, total).await?, bars }))
}

#[derive(Serialize, ToSchema)]
pub struct DevicesUsage {
    #[serde(flatten)]
    period: PeriodInfo,
    /// From most to least usage.
    devices: Vec<DeviceUsage>,
    rest: Total,
    /// Every bar in the period.
    slots: BTreeSet<String>,
}

#[derive(Serialize, ToSchema)]
pub struct DeviceUsage {
    id: String,
    name: String,
    #[schema(value_type = Vec<Appliance>)]
    appliances: Vec<String>,
    active: bool,
    /// Only if it started measuring once the period had begun.
    since: Option<DateTime<Utc>>,
    /// Times it was used. Only in those recognized by the assistant: their usage is an estimate.
    /// Zero: always running.
    uses: Option<usize>,
    /// Appliances recognized inside this clamp. They are already in its total.
    parts: Vec<Part>,
    power: Option<Power>,
    total: Total,
    /// Usage of each bar. Those without any are missing.
    series: BTreeMap<String, Total>,
}

#[derive(Serialize, ToSchema)]
#[schema(as = DevicePart)]
pub struct Part {
    #[schema(value_type = Appliance)]
    kind: String,
    uses: usize,
    total: Total,
}

/// Usage of each clamp excluded from the total, each recognized appliance and the rest of the home.
#[utoipa::path(
    get,
    path = "/energy/devices",
    operation_id = "get_energy_devices",
    tag = "Energy",
    params(HistoryQuery),
    responses((status = 200, body = DevicesUsage)),
)]
pub async fn devices(
    user: User,
    lang: Lang,
    State(s): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> AppResult<Json<DevicesUsage>> {
    let zone = user.zone();
    let p = Period::new(&q, zone)?;
    let (from, to) = p.bounds(zone);
    // Every bar in the period, including those where a device used nothing.
    let (total, slots): (Total, BTreeSet<String>) = match p.view {
        View::Day => {
            let hours = energy::hours(&s.db, user.id, from, to).await?;
            (Total::of(&hours), hours.iter().map(|h| p.bucket(h.hour, zone)).collect())
        }
        _ => {
            let days = energy::days(&s.db, user.id, zone, p.from, p.to).await?;
            let slots = days.keys().map(|d| p.bucket(day_bounds(*d, zone.tz).0, zone)).collect();
            (Total::sum(days.values()), slots)
        }
    };
    let hours = energy::device_hours(&s.db, user.id, from, to).await?;
    let estimates = assistant::estimates(&s.db, user.id, (from, to), &hours).await?;
    let mut measured = Total::default();
    let mut list = Vec::new();
    for (k, hours) in estimates.iter().filter(|(k, h)| k.meter.is_none() && !h.is_empty()) {
        let total = Total::of(hours);
        let mut series: BTreeMap<String, Total> = BTreeMap::new();
        hours.iter().for_each(|h| series.entry(p.bucket(h.hour, zone)).or_default().add(h));
        measured = Total::sum([&measured, &total]);
        list.push(DeviceUsage {
            id: k.id(),
            name: lang.text(assistant::name(&k.kind)).into_owned(),
            appliances: Vec::new(),
            active: true,
            since: None,
            uses: Some(k.uses),
            parts: Vec::new(),
            power: None,
            total,
            series,
        });
    }
    for d in energy::devices(&s.db, user.id).await? {
        let mut of_device = Total::default();
        let mut series: BTreeMap<String, Total> = BTreeMap::new();
        for h in hours.iter().filter(|h| h.external_id == d.external_id && h.channel == d.channel) {
            of_device.add(&h.hour);
            series.entry(p.bucket(h.hour.hour, zone)).or_default().add(&h.hour);
        }
        // It neither measured in this period nor could have.
        if of_device.hours == 0 && (!d.active || d.since.is_some_and(|t| t >= to)) {
            continue;
        }
        measured = Total::sum([&measured, &of_device]);
        let id = format!("{}:{}", d.external_id, d.channel);
        // They are already inside this clamp: shown, but not added.
        let parts = estimates
            .iter()
            .filter(|(k, h)| !h.is_empty() && k.meter.as_ref().is_some_and(|m| m.0 == id))
            .map(|(k, h)| Part { kind: k.kind.clone(), uses: k.uses, total: Total::of(h) })
            .collect();
        list.push(DeviceUsage {
            id,
            name: d.name,
            appliances: d.appliances,
            active: d.active,
            since: d.since.filter(|t| *t > from),
            uses: None,
            parts,
            power: d.power_at.zip(d.power_w).map(|(at, watts)| Power { at, watts }),
            total: of_device,
            series,
        });
    }
    list.sort_by(|a, b| b.total.kwh.total_cmp(&a.total.kwh));
    let rest = total.minus(&measured);
    Ok(Json(DevicesUsage { period: p.info(&s, &user, total).await?, devices: list, rest, slots }))
}

#[derive(Serialize, ToSchema)]
#[schema(as = Standby)]
pub struct StandbyCost {
    #[serde(flatten)]
    power: standby::Standby,
    kwh_year: Option<f64>,
    year: Option<YearCost>,
    /// Days with enough readings it takes to calculate it.
    days_needed: usize,
}

#[derive(Serialize, ToSchema)]
pub struct YearCost {
    /// With taxes.
    cost: f64,
    cost_base: f64,
}

/// Standby power, with its cost at the recent average price.
#[utoipa::path(
    get,
    path = "/energy/standby",
    operation_id = "get_standby",
    tag = "Energy",
    responses((status = 200, body = StandbyCost)),
)]
pub async fn standby(user: User, State(s): State<AppState>) -> AppResult<Json<StandbyCost>> {
    let zone = user.zone();
    let now = Utc::now();
    let data = standby::of(&s.db, user.id, zone, now).await?;
    let price = standby::mean_price(&s.db, user.id, zone, now).await?;
    let year = data.watts.zip(price).map(|(w, p)| {
        let base = f64::try_from(p).unwrap_or_default() * standby::kwh_year(w);
        YearCost { cost: base * f64::try_from(user.factor()).unwrap_or(1.0), cost_base: base }
    });
    Ok(Json(StandbyCost {
        kwh_year: data.watts.map(standby::kwh_year),
        year,
        days_needed: standby::TYPICAL_DAYS,
        power: data,
    }))
}

#[derive(Deserialize, IntoParams)]
pub struct PowerQuery {
    /// Without it, today.
    date: Option<NaiveDate>,
}

#[derive(Serialize, ToSchema)]
pub struct PowerDay {
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    timezone: &'static str,
    /// The home's average power in each minute from `from`. Missing where there are no readings.
    watts: Vec<Option<f64>>,
    /// What was on. Added up they never exceed `watts`: what is left is the rest of the home.
    uses: Vec<PowerUse>,
    prices: Vec<PowerPrice>,
    /// What can be answered about a use.
    #[schema(value_type = Vec<Appliance>)]
    known: Vec<&'static str>,
}

/// Price of an hour, in €/kWh.
#[derive(Serialize, ToSchema)]
pub struct PowerPrice {
    at: DateTime<Utc>,
    /// With taxes.
    price: Decimal,
    price_base: Decimal,
    /// Missing with a fixed price.
    band: Option<Band>,
}

/// A day's power, with what was on at each moment and the price it had.
#[utoipa::path(
    get,
    path = "/energy/power",
    operation_id = "get_power",
    tag = "Energy",
    params(PowerQuery),
    responses((status = 200, body = PowerDay)),
)]
pub async fn power(
    user: User,
    State(s): State<AppState>,
    Query(q): Query<PowerQuery>,
) -> AppResult<Json<PowerDay>> {
    let zone = user.zone();
    let (from, to) = Period::new(&HistoryQuery { view: View::Day, date: q.date }, zone)?.bounds(zone);
    let price_of = usage::hour_prices(&s.db, user.id, from, to).await?;
    let (watts, uses) = usage::power(&s.db, user.id, &price_of, (from, to)).await?;
    let day = tariff::prices(&s.db, &s.prices, &user, from, to, Utc::now()).await?;
    let bands = usage::hour_bands(&day, zone);
    let mut prices: Vec<_> = price_of
        .into_iter()
        .map(|(at, (price, base))| PowerPrice {
            at,
            price: price / Decimal::ONE_THOUSAND,
            price_base: base / Decimal::ONE_THOUSAND,
            band: bands.get(&at).copied().flatten(),
        })
        .collect();
    prices.sort_by_key(|p| p.at);
    let known = assistant::classify::kinds().chain(["other"]).collect();
    Ok(Json(PowerDay { from, to, timezone: zone.tz.name(), watts, uses, prices, known }))
}

#[derive(Deserialize, IntoParams)]
pub struct UsageQuery {
    range: Range,
    /// End of the period. Without it, now.
    to: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
pub struct UsageTimeline {
    range: Range,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    first: Option<DateTime<Utc>>,
    timezone: &'static str,
    /// Hours grouped by each mark. With no value, the stretches are exact.
    step_hours: Option<u32>,
    /// Power from which it counts as in use.
    min_watts: f64,
    ticks: Vec<DateTime<Utc>>,
    devices: Vec<usage::DeviceUsage>,
}

/// When each excluded clamp was used, for the timeline.
#[utoipa::path(
    get,
    path = "/energy/usage",
    operation_id = "get_usage",
    tag = "Energy",
    params(UsageQuery),
    responses((status = 200, body = UsageTimeline)),
)]
pub async fn usage(
    user: User,
    lang: Lang,
    State(s): State<AppState>,
    Query(q): Query<UsageQuery>,
) -> AppResult<Json<UsageTimeline>> {
    let zone = user.zone();
    let now = Utc::now();
    let to = q.to.unwrap_or(now).min(now);
    if to.year() < 2000 {
        return Err(AppError::bad("Esa fecha no está en el histórico."));
    }
    let mut from = to - q.range.length();
    if q.range.step_hours().is_some() {
        // Complete marks at the left edge too.
        from = day_bounds(zone.today(from), zone.tz).0;
    }
    // An hour's band depends on the prices of its whole day.
    let days = (day_bounds(zone.today(from), zone.tz).0, day_bounds(zone.today(to), zone.tz).1);
    let prices = tariff::prices(&s.db, &s.prices, &user, days.0, days.1, now).await?;
    let mut devices = usage::of(&s.db, &prices, user.id, zone, q.range, from, to).await?;
    for d in devices.iter_mut().filter(|d| d.detected) {
        d.name = lang.detected(&d.name);
    }
    Ok(Json(UsageTimeline {
        range: q.range,
        from,
        to,
        first: energy::first_hour(&s.db, user.id).await?,
        timezone: zone.tz.name(),
        step_hours: q.range.step_hours(),
        min_watts: usage::MIN_WATTS,
        ticks: q.range.ticks(from, to, zone),
        devices,
    }))
}
