//! The account's energy tariff.

use axum::{Json, extract::State, http::StatusCode};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    AppState,
    account::User,
    error::{AppError, AppResult},
    jobs,
    prices::{FIRST_DAY, day_bounds},
    tariff::{self, Kind, Tariff},
};

#[derive(Serialize, ToSchema)]
pub struct CurrentTariff {
    kind: Kind,
    /// Missing if it has always been the PVPC, like the prices.
    #[serde(skip_serializing_if = "Option::is_none")]
    starts_at: Option<DateTime<Utc>>,
    /// Prices in €/kWh before taxes. Only the ones its kind uses have a value.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Decimal>)]
    price_kwh: Option<Option<Decimal>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Decimal>)]
    peak_kwh: Option<Option<Decimal>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Decimal>)]
    flat_kwh: Option<Option<Decimal>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Decimal>)]
    valley_kwh: Option<Option<Decimal>>,
    /// Empty if it has always been the PVPC.
    valid_from: Option<NaiveDate>,
    today: NaiveDate,
    /// First day it can start.
    first: NaiveDate,
}

/// What the account pays for energy now.
#[utoipa::path(
    get,
    path = "/tariff",
    operation_id = "get_tariff",
    tag = "Tariff",
    responses((status = 200, body = CurrentTariff)),
)]
pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<CurrentTariff>> {
    let zone = user.zone();
    let current = tariff::list(&s.db, user.id).await?.into_iter().next();
    let current = current.as_ref();
    Ok(Json(CurrentTariff {
        kind: current.map_or(Kind::Pvpc, |t| t.kind),
        starts_at: current.map(|t| t.starts_at),
        price_kwh: current.map(|t| t.price_kwh),
        peak_kwh: current.map(|t| t.peak_kwh),
        flat_kwh: current.map(|t| t.flat_kwh),
        valley_kwh: current.map(|t| t.valley_kwh),
        valid_from: current.map(|t| zone.today(t.starts_at)),
        today: zone.today(Utc::now()),
        first: FIRST_DAY,
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct NewTariff {
    valid_from: NaiveDate,
    #[serde(flatten)]
    prices: EnergyPrices,
}

/// Prices in €/kWh before taxes. Only the ones its kind uses are needed.
#[derive(Deserialize, ToSchema)]
pub struct EnergyPrices {
    kind: Kind,
    price_kwh: Option<Decimal>,
    peak_kwh: Option<Decimal>,
    flat_kwh: Option<Decimal>,
    valley_kwh: Option<Decimal>,
}

impl EnergyPrices {
    /// Checks the prices and leaves out the ones its kind doesn't use.
    pub fn tariff(&self, starts_at: DateTime<Utc>) -> AppResult<Tariff> {
        // More than 2 € is a price written in cents.
        let price = |v: Option<Decimal>| {
            v.filter(|v| (Decimal::ZERO..=Decimal::TWO).contains(v))
                .map(Some)
                .ok_or_else(|| AppError::bad("Pon los precios en €/kWh, entre 0 y 2. Por ejemplo, 0,12."))
        };
        let mut t = Tariff { starts_at, ..Tariff::pvpc() };
        t.kind = self.kind;
        match self.kind {
            Kind::Pvpc => {}
            Kind::Fixed => t.price_kwh = price(self.price_kwh)?,
            Kind::Periods => {
                t.peak_kwh = price(self.peak_kwh)?;
                t.flat_kwh = price(self.flat_kwh)?;
                t.valley_kwh = price(self.valley_kwh)?;
            }
        }
        Ok(t)
    }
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
    let t = r.prices.tariff(day_bounds(r.valid_from, zone.tz).0)?;
    tariff::store(&s.db, &user, &t).await?;
    jobs::invalidate_tariff(&s.db, user.id).await?;
    Ok(StatusCode::NO_CONTENT)
}
