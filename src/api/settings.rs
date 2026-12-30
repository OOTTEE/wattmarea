use axum::{Json, extract::State, http::StatusCode};
use chrono::Utc;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    AppState,
    account::User,
    error::{AppError, AppResult},
    jobs,
    lang::Lang,
    prices::{ZONES, Zone},
};

#[derive(Serialize, ToSchema)]
pub struct Me {
    email: String,
    /// Server version.
    version: &'static str,
    zone: String,
    electricity_tax_pct: Decimal,
    vat_pct: Decimal,
    zones: Vec<ZoneName>,
}

#[derive(Serialize, ToSchema)]
pub struct ZoneName {
    id: &'static str,
    name: String,
}

/// The account, its zone and its taxes.
#[utoipa::path(
    get,
    path = "/me",
    operation_id = "get_me",
    tag = "Account",
    responses((status = 200, body = Me)),
)]
pub async fn me(user: User, lang: Lang) -> Json<Me> {
    Json(Me {
        email: user.email,
        version: crate::VERSION,
        zone: user.zone,
        electricity_tax_pct: user.electricity_tax_pct,
        vat_pct: user.vat_pct,
        zones: ZONES.iter().map(|z| ZoneName { id: z.id, name: lang.text(z.name).into_owned() }).collect(),
    })
}

#[derive(Deserialize, ToSchema)]
pub struct Settings {
    zone: String,
    electricity_tax_pct: Decimal,
    vat_pct: Decimal,
}

/// Changes the zone and the taxes. The old taxes apply until yesterday.
#[utoipa::path(
    put,
    path = "/me",
    operation_id = "update_me",
    tag = "Account",
    responses((status = 204)),
)]
pub async fn update(user: User, State(s): State<AppState>, Json(r): Json<Settings>) -> AppResult<StatusCode> {
    if Zone::find(&r.zone).is_none() {
        return Err(AppError::bad("La zona no existe."));
    }
    let range = Decimal::ZERO..=Decimal::ONE_HUNDRED;
    if !range.contains(&r.electricity_tax_pct) || !range.contains(&r.vat_pct) {
        return Err(AppError::bad("Los impuestos deben estar entre 0 y 100 %."));
    }
    let mut tx = s.db.begin().await?;
    if (r.electricity_tax_pct, r.vat_pct) != (user.electricity_tax_pct, user.vat_pct) {
        // The old ones apply until yesterday: earlier bills don't change.
        sqlx::query(
            "INSERT INTO tax_rates (user_id, valid_from, electricity_tax_pct, vat_pct)
             VALUES ($1, '2000-01-01', $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(user.id)
        .bind(user.electricity_tax_pct)
        .bind(user.vat_pct)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO tax_rates (user_id, valid_from, electricity_tax_pct, vat_pct) VALUES ($1, $2, $3, $4)
             ON CONFLICT (user_id, valid_from) DO UPDATE
             SET electricity_tax_pct = excluded.electricity_tax_pct, vat_pct = excluded.vat_pct",
        )
        .bind(user.id)
        .bind(user.zone().today(Utc::now()))
        .bind(r.electricity_tax_pct)
        .bind(r.vat_pct)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE users SET zone = $2, electricity_tax_pct = $3, vat_pct = $4 WHERE id = $1")
        .bind(user.id)
        .bind(&r.zone)
        .bind(r.electricity_tax_pct)
        .bind(r.vat_pct)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    jobs::invalidate_tariff(&s.db, user.id).await?;
    Ok(StatusCode::NO_CONTENT)
}
