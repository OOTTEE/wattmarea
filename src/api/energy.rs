use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Json,
    extract::{Query, State},
};
use chrono::{DateTime, Datelike, Days, Months, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};

use crate::{
    AppState,
    account::User,
    assistant::{self, estimates::estimates},
    bill::Contract,
    energy::{self, Total},
    error::{AppError, AppResult},
    prices::{Zone, day_bounds},
    standby, tariff,
    usage::{self, Range},
};

/// Current power, and usage and cost for today and this month.
#[utoipa::path(
    get,
    path = "/energy",
    operation_id = "get_energy",
    tag = "Energy",
    responses((status = 200, body = Value)),
)]
pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let today = zone.today(Utc::now());
    let month = today.with_day(1).expect("day 1 exists");
    let mut days = energy::days(&s.db, user.id, zone, month, today + Days::new(1)).await?;
    let contract = Contract::load(&s.db, user.id).await?;
    contract.add_fixed(&mut days);
    let last = energy::last_power(&s.db, user.id).await?;
    Ok(Json(json!({
        "power": last.map(|(at, w)| json!({ "at": at, "watts": w })),
        "today": days.get(&today).cloned().unwrap_or_default(),
        "month": Total::sum(days.values()),
        // Without it the fixed part isn't known.
        "contract": contract.configured(),
    })))
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = EnergyView)]
enum View {
    Day,
    Month,
    Year,
}

#[derive(Deserialize, IntoParams)]
pub struct HistoryQuery {
    #[param(inline)]
    view: View,
    date: Option<NaiveDate>,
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

    /// Data shared by the responses.
    async fn describe(&self, s: &AppState, user: &User, out: &mut Value) -> AppResult<()> {
        let zone = user.zone();
        let first = energy::first_hour(&s.db, user.id).await?;
        out["view"] = json!(self.view);
        out["date"] = json!(self.date);
        out["today"] = json!(self.today);
        out["first"] = json!(first.map(|h| h.with_timezone(&zone.tz).date_naive()));
        out["timezone"] = json!(zone.tz.name());
        Ok(())
    }
}

/// Usage and cost for a day, a month or a year.
#[utoipa::path(
    get,
    path = "/energy/history",
    operation_id = "get_energy_history",
    tag = "Energy",
    params(HistoryQuery),
    responses((status = 200, body = Value)),
)]
pub async fn history(
    user: User,
    State(s): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let p = Period::new(&q, zone)?;
    let contract = Contract::load(&s.db, user.id).await?;
    let mut out = match p.view {
        View::Day => {
            let (from, to) = p.bounds(zone);
            let hours = energy::hours(&s.db, user.id, from, to).await?;
            let mut total = Total::of(&hours);
            if !hours.is_empty() {
                total.fixed = contract.fixed_day(p.from).unwrap_or_default();
            }
            let samples: Vec<(DateTime<Utc>, f64)> = energy::samples(&s.db, user.id, from, to).await?;
            json!({
                "from": from,
                "to": to,
                "hours": hours.iter().map(|h| json!({
                    "at": h.hour, "total": Total::of(std::slice::from_ref(h)),
                })).collect::<Vec<_>>(),
                "samples": samples,
                "total": total,
            })
        }
        View::Month => {
            let mut days = energy::days(&s.db, user.id, zone, p.from, p.to).await?;
            contract.add_fixed(&mut days);
            json!({
                "days": days.iter().map(|(d, t)| json!({ "date": d, "total": t })).collect::<Vec<_>>(),
                "total": Total::sum(days.values()),
            })
        }
        View::Year => {
            let mut days = energy::days(&s.db, user.id, zone, p.from, p.to).await?;
            contract.add_fixed(&mut days);
            let months: Vec<_> = (0..12)
                .map(|m| p.from + Months::new(m))
                .filter_map(|m| {
                    let mut of_month =
                        days.iter().filter(|(d, _)| d.month() == m.month()).map(|(_, t)| t).peekable();
                    of_month.peek()?;
                    Some(json!({ "date": m, "total": Total::sum(of_month) }))
                })
                .collect();
            json!({ "months": months, "total": Total::sum(days.values()) })
        }
    };
    p.describe(&s, &user, &mut out).await?;
    Ok(Json(out))
}

/// Usage of each clamp excluded from the total, each recognized appliance and the rest of the home.
#[utoipa::path(
    get,
    path = "/energy/devices",
    operation_id = "get_energy_devices",
    tag = "Energy",
    params(HistoryQuery),
    responses((status = 200, body = Value)),
)]
pub async fn devices(
    user: User,
    State(s): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> AppResult<Json<Value>> {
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
    let estimates = estimates(&s.db, user.id, (from, to), &hours).await?;
    let mut measured = Total::default();
    let mut list = Vec::new();
    for (k, hours) in estimates.iter().filter(|(k, h)| k.meter.is_none() && !h.is_empty()) {
        let total = Total::of(hours);
        let mut series: BTreeMap<String, Total> = BTreeMap::new();
        hours.iter().for_each(|h| series.entry(p.bucket(h.hour, zone)).or_default().add(h));
        measured = Total::sum([&measured, &total]);
        let value = json!({
            "id": k.id(), "name": assistant::name(&k.kind), "appliances": [], "active": true,
            "since": null, "power": null, "uses": k.uses, "parts": [], "total": total, "series": series,
        });
        list.push((total.kwh, value));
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
        let parts: Vec<Value> = estimates
            .iter()
            .filter(|(k, h)| !h.is_empty() && k.meter.as_ref().is_some_and(|m| m.0 == id))
            .map(|(k, h)| json!({ "kind": k.kind, "uses": k.uses, "total": Total::of(h) }))
            .collect();
        let value = json!({
            "id": id,
            // Only in those recognized by the assistant.
            "uses": null,
            "parts": parts,
            "name": d.name,
            "appliances": d.appliances,
            "active": d.active,
            // Only if it started measuring once the period had begun.
            "since": d.since.filter(|t| *t > from),
            "power": d.power_at.zip(d.power_w).map(|(at, w)| json!({ "at": at, "watts": w })),
            "total": of_device,
            "series": series,
        });
        list.push((of_device.kwh, value));
    }
    list.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out = json!({
        "devices": list.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
        "rest": total.minus(&measured),
        "total": total,
        "slots": slots,
    });
    p.describe(&s, &user, &mut out).await?;
    Ok(Json(out))
}

/// Standby power, with its cost at the recent average price.
#[utoipa::path(
    get,
    path = "/energy/standby",
    operation_id = "get_standby",
    tag = "Energy",
    responses((status = 200, body = Value)),
)]
pub async fn standby(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let now = Utc::now();
    let data = standby::of(&s.db, user.id, zone, now).await?;
    let price = standby::mean_price(&s.db, user.id, zone, now).await?;
    let year = data.watts.zip(price).map(|(w, p)| {
        let base = f64::try_from(p).unwrap_or_default() * standby::kwh_year(w);
        json!({ "cost": base * f64::try_from(user.factor()).unwrap_or(1.0), "cost_base": base })
    });
    let mut out = json!(data);
    out["kwh_year"] = json!(data.watts.map(standby::kwh_year));
    out["year"] = json!(year);
    out["days_needed"] = json!(standby::TYPICAL_DAYS);
    Ok(Json(out))
}

#[derive(Deserialize, IntoParams)]
pub struct UsageQuery {
    #[param(inline)]
    range: Range,
    /// End of the period. Without it, now.
    to: Option<DateTime<Utc>>,
}

/// When each excluded clamp was used, for the timeline.
#[utoipa::path(
    get,
    path = "/energy/usage",
    operation_id = "get_usage",
    tag = "Energy",
    params(UsageQuery),
    responses((status = 200, body = Value)),
)]
pub async fn usage(
    user: User,
    State(s): State<AppState>,
    Query(q): Query<UsageQuery>,
) -> AppResult<Json<Value>> {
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
    Ok(Json(json!({
        "range": q.range,
        "from": from,
        "to": to,
        "first": energy::first_hour(&s.db, user.id).await?,
        "timezone": zone.tz.name(),
        "step_hours": q.range.step_hours(),
        "min_watts": usage::MIN_WATTS,
        "ticks": q.range.ticks(from, to, zone),
        "devices": usage::of(&s.db, &prices, user.id, zone, q.range, from, to).await?,
    })))
}
