use std::{collections::BTreeMap, time::Duration};

use axum::{
    Json,
    extract::{Query, State},
};
use chrono::{Datelike, Days, DurationRound, Months, NaiveDate, TimeDelta, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};

use crate::{
    AppState,
    account::User,
    energy,
    error::{AppError, AppResult},
    prices::{FIRST_DAY, PricePoint, bands_of, day_bounds, final_kwh},
    tariff::{self, Kind},
};

/// How long to wait for downloads before responding with what there is.
const PATIENCE: Duration = Duration::from_secs(15);
const TEN_MINUTES: Duration = Duration::from_secs(600);

fn view(p: &PricePoint, factor: Decimal) -> Value {
    json!({
        "starts_at": p.starts_at,
        "duration_secs": p.duration_secs,
        "price_kwh": final_kwh(p.price_mwh, factor),
        "base_kwh": final_kwh(p.price_mwh, Decimal::ONE),
    })
}

/// A day's prices, each with its band.
fn list(day: &[PricePoint], factor: Decimal) -> Vec<Value> {
    day.iter()
        .zip(tariff::bands(day))
        .map(|(p, band)| {
            let mut row = view(p, factor);
            row["band"] = json!(band);
            row
        })
        .collect()
}

/// Today's prices and the current one.
#[utoipa::path(
    get,
    path = "/prices",
    operation_id = "get_prices",
    tag = "Prices",
    responses((status = 200, body = Value)),
)]
pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let now = Utc::now();
    let today = zone.today(now);
    let factor = user.factor();
    let (from, to) = day_bounds(today, zone.tz);
    let day = tariff::prices(&s.db, &s.prices, &user, from, to, now).await?;
    let current = day.iter().rfind(|p| p.starts_at <= now);
    let current = current.filter(|p| now < p.starts_at + TimeDelta::seconds(p.duration_secs.into()));
    let kind = tariff::list(&s.db, user.id).await?.first().map_or(Kind::Pvpc, |t| t.kind);
    Ok(Json(json!({
        "tariff": kind,
        "timezone": zone.tz.name(),
        "electricity_tax_pct": user.electricity_tax_pct,
        "vat_pct": user.vat_pct,
        "current": current.map(|p| view(p, factor)),
        "today": { "date": today, "prices": list(&day, factor) },
    })))
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = PriceView)]
enum Span {
    Day,
    Week,
    Month,
}

#[derive(Deserialize, IntoParams)]
pub struct HistoryQuery {
    #[param(inline)]
    view: Span,
    date: Option<NaiveDate>,
}

/// Average weighted by duration, in case a day comes in quarter hours.
fn mean(day: &[PricePoint]) -> Decimal {
    let secs: i64 = day.iter().map(|p| i64::from(p.duration_secs)).sum();
    let sum: Decimal = day.iter().map(|p| p.price_mwh * Decimal::from(p.duration_secs)).sum();
    sum / Decimal::from(secs.max(1))
}

/// Prices for a day, a week or a month. Missing past days are downloaded and stored.
#[utoipa::path(
    get,
    path = "/prices/history",
    operation_id = "get_price_history",
    tag = "Prices",
    params(HistoryQuery),
    responses((status = 200, body = Value)),
)]
pub async fn history(
    user: User,
    State(s): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let now = Utc::now();
    let today = zone.today(now);
    let last = today + Days::new(1);
    let date = q.date.unwrap_or(today);
    if date < FIRST_DAY || date > last {
        return Err(AppError::bad("No hay precios de esa fecha."));
    }
    // First day and the one after the last.
    let (from, to) = match q.view {
        Span::Day => (date, date + Days::new(1)),
        Span::Week => {
            let monday = date - Days::new(date.weekday().num_days_from_monday().into());
            (monday, monday + Days::new(7))
        }
        Span::Month => {
            let first = date.with_day(1).expect("day 1 exists");
            (first, first + Months::new(1))
        }
    };
    let load = async || -> AppResult<BTreeMap<NaiveDate, Vec<PricePoint>>> {
        let (a, b) = (day_bounds(from, zone.tz).0, day_bounds(to, zone.tz).0);
        let mut days: BTreeMap<NaiveDate, Vec<PricePoint>> = BTreeMap::new();
        for p in tariff::prices(&s.db, &s.prices, &user, a, b, now).await? {
            days.entry(zone.today(p.starts_at)).or_default().push(p);
        }
        Ok(days)
    };
    // Tomorrow's are fetched by the periodic job when they are published.
    let missing = |days: &BTreeMap<NaiveDate, Vec<PricePoint>>| -> Vec<NaiveDate> {
        let covered = |d: &NaiveDate| {
            let (a, b) = day_bounds(*d, zone.tz);
            let secs = days.get(d).into_iter().flatten().map(|p| i64::from(p.duration_secs)).sum::<i64>();
            secs == (b - a).num_seconds()
        };
        from.iter_days()
            .take_while(|d| *d < to && *d <= today)
            .filter(|d| *d >= FIRST_DAY && !covered(d))
            .collect()
    };
    let mut days = load().await?;
    let mut absent = missing(&days);
    // A day that fails isn't requested endlessly, nor can an account request years at once.
    let wanted: Vec<NaiveDate> =
        absent.iter().copied().filter(|d| s.limiter.hit(format!("prices:{d}"), 3, TEN_MINUTES)).collect();
    if !wanted.is_empty() && s.limiter.hit(format!("prices-user:{}", user.id), 40, TEN_MINUTES) {
        if tokio::time::timeout(PATIENCE, s.prices.ensure_days(&wanted)).await.is_err() {
            tracing::warn!(%from, %to, "the price download is taking too long");
        }
        days = load().await?;
        absent = missing(&days);
    }

    // What the home has used, to see it next to the price. There is nothing for the future.
    let (a, b) = (day_bounds(from, zone.tz).0, day_bounds(to, zone.tz).0);
    let mut by_hour = BTreeMap::new();
    let mut by_day = BTreeMap::new();
    if q.view == Span::Month {
        by_day
            .extend(energy::days(&s.db, user.id, zone, from, to).await?.into_iter().map(|(d, t)| (d, t.kwh)));
    } else {
        by_hour
            .extend(energy::hours(&s.db, user.id, a, b).await?.into_iter().map(|h| (h.hour, h.wh / 1000.0)));
    }
    let priced = |day: &[PricePoint], factor| {
        let mut rows = list(day, factor);
        for (row, p) in rows.iter_mut().zip(day) {
            let hour = p.starts_at.duration_trunc(TimeDelta::hours(1)).unwrap_or(p.starts_at);
            row["kwh"] = json!(by_hour.get(&hour));
        }
        rows
    };

    let factor = user.factor();
    let means: Vec<Decimal> = days.values().map(|d| mean(d)).collect();
    let rows: Vec<Value> = days
        .iter()
        .zip(means.iter().zip(bands_of(&means)))
        .map(|((date, day), (mean, band))| {
            let both = |v: Decimal| json!({ "price_kwh": final_kwh(v, factor), "base_kwh": final_kwh(v, Decimal::ONE) });
            let values = || day.iter().map(|p| p.price_mwh);
            json!({
                "date": date,
                "mean": both(*mean),
                "min": both(values().min().unwrap_or_default()),
                "max": both(values().max().unwrap_or_default()),
                // Compared with the other days in the period.
                "band": (!day.iter().all(tariff::is_fixed)).then_some(band),
                "kwh": by_day.get(date),
                "prices": if q.view == Span::Month { Vec::new() } else { priced(day, factor) },
            })
        })
        .collect();
    Ok(Json(json!({
        "view": q.view,
        "from": from,
        "to": to - Days::new(1),
        "first": FIRST_DAY,
        "timezone": zone.tz.name(),
        "missing": absent.len(),
        "days": rows,
    })))
}
