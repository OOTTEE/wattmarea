//! The account's energy tariff.

use axum::{Json, extract::State, http::StatusCode};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    AppState,
    account::User,
    error::{AppError, AppResult},
    jobs,
    prices::{FIRST_DAY, day_bounds},
    tariff::{self, Kind, Tariff},
};

/// What the account pays for energy now.
#[utoipa::path(
    get,
    path = "/tariff",
    operation_id = "get_tariff",
    tag = "Tariff",
    responses((status = 200, body = Value)),
)]
pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let current = tariff::list(&s.db, user.id).await?.into_iter().next();
    let mut out = match &current {
        Some(t) => json!(t),
        None => json!({ "kind": Kind::Pvpc }),
    };
    out["valid_from"] = json!(current.map(|t| zone.today(t.starts_at)));
    out["today"] = json!(zone.today(Utc::now()));
    out["first"] = json!(FIRST_DAY);
    Ok(Json(out))
}

#[derive(Deserialize, ToSchema)]
pub struct NewTariff {
    kind: Kind,
    valid_from: NaiveDate,
    price_kwh: Option<Decimal>,
    peak_kwh: Option<Decimal>,
    flat_kwh: Option<Decimal>,
    valley_kwh: Option<Decimal>,
}

/// Changes the tariff from a day on.
#[utoipa::path(
    put,
    path = "/tariff",
    operation_id = "update_tariff",
    tag = "Tariff",
    responses((status = 204)),
)]
pub async fn update(
    user: User,
    State(s): State<AppState>,
    Json(r): Json<NewTariff>,
) -> AppResult<StatusCode> {
    let zone = user.zone();
    if r.valid_from < FIRST_DAY || r.valid_from > zone.today(Utc::now()) {
        return Err(AppError::bad("La fecha no puede ser futura ni anterior al 1 de junio de 2021."));
    }
    // More than 2 € is a price written in cents.
    let price = |v: Option<Decimal>| {
        v.filter(|v| (Decimal::ZERO..=Decimal::TWO).contains(v))
            .map(Some)
            .ok_or_else(|| AppError::bad("Pon los precios en €/kWh, entre 0 y 2. Por ejemplo, 0,12."))
    };
    let mut t = Tariff {
        starts_at: day_bounds(r.valid_from, zone.tz).0,
        kind: r.kind,
        price_kwh: None,
        peak_kwh: None,
        flat_kwh: None,
        valley_kwh: None,
    };
    match r.kind {
        Kind::Pvpc => {}
        Kind::Fixed => t.price_kwh = price(r.price_kwh)?,
        Kind::Periods => {
            t.peak_kwh = price(r.peak_kwh)?;
            t.flat_kwh = price(r.flat_kwh)?;
            t.valley_kwh = price(r.valley_kwh)?;
        }
    }
    tariff::store(&s.db, &user, &t).await?;
    jobs::invalidate_tariff(&s.db, user.id).await?;
    Ok(StatusCode::NO_CONTENT)
}
