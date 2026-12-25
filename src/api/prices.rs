use axum::{Json, extract::State};
use chrono::{Days, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::User;
use crate::{
    AppState,
    error::AppResult,
    prices::{PricePoint, bands, final_kwh},
};

pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let now = Utc::now();
    let today = zone.today(now);
    let tomorrow = today + Days::new(1);
    let factor = user.factor();
    let view = |p: &PricePoint| {
        json!({
            "starts_at": p.starts_at,
            "duration_secs": p.duration_secs,
            "price_kwh": final_kwh(p.price_mwh, factor),
            "base_kwh": final_kwh(p.price_mwh, Decimal::ONE),
        })
    };
    let list = |v: Vec<PricePoint>| {
        v.iter()
            .zip(bands(&v))
            .map(|(p, band)| {
                let mut row = view(p);
                row["band"] = json!(band);
                row
            })
            .collect::<Vec<_>>()
    };
    Ok(Json(json!({
        "timezone": zone.tz.name(),
        "electricity_tax_pct": user.electricity_tax_pct,
        "vat_pct": user.vat_pct,
        "current": s.prices.at(zone.id, now).await?.as_ref().map(view),
        "today": { "date": today, "prices": list(s.prices.day(zone, today).await?) },
        "tomorrow": { "date": tomorrow, "prices": list(s.prices.day(zone, tomorrow).await?) },
    })))
}
