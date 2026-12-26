use std::{collections::BTreeMap, time::Duration};

use axum::{
    Json,
    extract::{Query, State},
};
use chrono::{Datelike, Days, DurationRound, Months, NaiveDate, TimeDelta, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::User;
use crate::{
    AppState, energy,
    error::{AppError, AppResult},
    prices::{FIRST_DAY, PricePoint, bands, bands_of, day_bounds, final_kwh},
};

/// Lo que se espera a las descargas antes de responder con lo que haya.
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

/// Precios de un día, cada uno con su franja.
fn list(day: &[PricePoint], factor: Decimal) -> Vec<Value> {
    day.iter()
        .zip(bands(day))
        .map(|(p, band)| {
            let mut row = view(p, factor);
            row["band"] = json!(band);
            row
        })
        .collect()
}

pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let now = Utc::now();
    let today = zone.today(now);
    let factor = user.factor();
    Ok(Json(json!({
        "timezone": zone.tz.name(),
        "electricity_tax_pct": user.electricity_tax_pct,
        "vat_pct": user.vat_pct,
        "current": s.prices.at(zone.id, now).await?.map(|p| view(&p, factor)),
        "today": { "date": today, "prices": list(&s.prices.day(zone, today).await?, factor) },
    })))
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Span {
    Day,
    Week,
    Month,
}

#[derive(Deserialize)]
pub struct HistoryQuery {
    view: Span,
    date: Option<NaiveDate>,
}

/// Media ponderada por duración, por si un día viene en cuartos de hora.
fn mean(day: &[PricePoint]) -> Decimal {
    let secs: i64 = day.iter().map(|p| i64::from(p.duration_secs)).sum();
    let sum: Decimal = day.iter().map(|p| p.price_mwh * Decimal::from(p.duration_secs)).sum();
    sum / Decimal::from(secs.max(1))
}

/// Precios de un día, una semana o un mes. Los días pasados que faltan se descargan y se guardan.
pub async fn history(
    user: User,
    State(s): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let today = zone.today(Utc::now());
    let last = today + Days::new(1);
    let date = q.date.unwrap_or(today);
    if date < FIRST_DAY || date > last {
        return Err(AppError::bad("No hay precios de esa fecha."));
    }
    // Primer día y siguiente al último.
    let (from, to) = match q.view {
        Span::Day => (date, date + Days::new(1)),
        Span::Week => {
            let monday = date - Days::new(date.weekday().num_days_from_monday().into());
            (monday, monday + Days::new(7))
        }
        Span::Month => {
            let first = date.with_day(1).expect("el día 1 existe");
            (first, first + Months::new(1))
        }
    };
    let load = async || -> AppResult<BTreeMap<NaiveDate, Vec<PricePoint>>> {
        let (a, b) = (day_bounds(from, zone.tz).0, day_bounds(to, zone.tz).0);
        let mut days: BTreeMap<NaiveDate, Vec<PricePoint>> = BTreeMap::new();
        for p in s.prices.between(zone, a, b).await? {
            days.entry(zone.today(p.starts_at)).or_default().push(p);
        }
        Ok(days)
    };
    // Los de mañana los trae la tarea periódica cuando se publican.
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
    // Un día que falla no se pide sin parar, ni una cuenta puede pedir años de golpe.
    let wanted: Vec<NaiveDate> =
        absent.iter().copied().filter(|d| s.limiter.hit(format!("prices:{d}"), 3, TEN_MINUTES)).collect();
    if !wanted.is_empty() && s.limiter.hit(format!("prices-user:{}", user.id), 40, TEN_MINUTES) {
        if tokio::time::timeout(PATIENCE, s.prices.ensure_days(&wanted)).await.is_err() {
            tracing::warn!(%from, %to, "la descarga de precios tarda demasiado");
        }
        days = load().await?;
        absent = missing(&days);
    }

    // Lo que ha gastado la casa, para verlo junto al precio. De lo futuro no hay nada.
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
                // Comparado con los demás días del periodo.
                "band": band,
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
