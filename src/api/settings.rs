use axum::{Json, extract::State, http::StatusCode};
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use super::User;
use crate::{
    AppState,
    error::{AppError, AppResult},
    jobs,
    prices::{ZONES, Zone},
};

pub async fn me(user: User) -> Json<Value> {
    Json(json!({
        "email": user.email,
        "version": crate::VERSION,
        "zone": user.zone,
        "electricity_tax_pct": user.electricity_tax_pct,
        "vat_pct": user.vat_pct,
        "zones": ZONES.iter().map(|z| json!({ "id": z.id, "name": z.name })).collect::<Vec<_>>(),
    }))
}

#[derive(Deserialize)]
pub struct Settings {
    zone: String,
    electricity_tax_pct: Decimal,
    vat_pct: Decimal,
}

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
        // Hasta ayer valen los de antes: las facturas anteriores no cambian.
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
