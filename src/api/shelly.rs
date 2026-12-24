use axum::{Json, extract::State, http::StatusCode};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::User;
use crate::{
    AppState, energy,
    error::{AppError, AppResult},
    jobs,
    shelly::{Reading, parse_auth_key, parse_server, parse_tariff_url},
};

/// Estado de la conexión. Nunca incluye la clave ni la URL de tarifa.
#[derive(Default, Serialize, sqlx::FromRow)]
pub struct Status {
    tariff_configured: bool,
    last_tariff_slot: Option<DateTime<Utc>>,
    last_tariff_price: Option<Decimal>,
    last_tariff_error: Option<String>,
    server: Option<String>,
    device_id: Option<String>,
    channel: Option<i16>,
    last_poll_at: Option<DateTime<Utc>>,
    last_poll_error: Option<String>,
}

pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<Status>> {
    let status: Option<Status> = sqlx::query_as(
        "SELECT a.tariff_url_enc IS NOT NULL AS tariff_configured, a.last_tariff_slot, a.last_tariff_price,
                a.last_tariff_error, a.server, d.shelly_id AS device_id, d.channel,
                a.last_poll_at, a.last_poll_error
         FROM shelly_accounts a LEFT JOIN devices d ON d.user_id = a.user_id WHERE a.user_id = $1",
    )
    .bind(user.id)
    .fetch_optional(&s.db)
    .await?;
    Ok(Json(status.unwrap_or_default()))
}

#[derive(Deserialize)]
pub struct Tariff {
    url: String,
}

pub async fn put_tariff(
    user: User,
    State(s): State<AppState>,
    Json(r): Json<Tariff>,
) -> AppResult<StatusCode> {
    let url = parse_tariff_url(&r.url).map_err(|e| AppError::bad(e.to_string()))?;
    let enc = s.cipher.encrypt(user.id, "tariff_url", url.as_str())?;
    // Conserva last_tariff_attempt_at para respetar el límite de un envío por minuto.
    sqlx::query(
        "INSERT INTO shelly_accounts (user_id, tariff_url_enc) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET tariff_url_enc = excluded.tariff_url_enc",
    )
    .bind(user.id)
    .bind(enc)
    .execute(&s.db)
    .await?;
    jobs::invalidate_tariff(&s.db, user.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_tariff(user: User, State(s): State<AppState>) -> AppResult<StatusCode> {
    sqlx::query(
        "UPDATE shelly_accounts SET tariff_url_enc = NULL, last_tariff_slot = NULL,
           last_tariff_price = NULL, last_tariff_error = NULL WHERE user_id = $1",
    )
    .bind(user.id)
    .execute(&s.db)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct MeterAccess {
    server: String,
    auth_key: String,
    device_id: String,
}

impl MeterAccess {
    async fn read(&self, s: &AppState) -> AppResult<(String, Vec<Reading>)> {
        let server = parse_server(&self.server).map_err(|e| AppError::bad(e.to_string()))?;
        let key = parse_auth_key(&self.auth_key).map_err(|e| AppError::bad(e.to_string()))?;
        let device = self.device_id.trim();
        if device.is_empty() || device.len() > 64 {
            return Err(AppError::bad("Falta el identificador del dispositivo."));
        }
        let readings =
            s.shelly.read(&server, &key, device).await.map_err(|e| AppError::bad(format!("{e:#}")))?;
        Ok((server, readings))
    }
}

pub async fn test_meter(
    _: User,
    State(s): State<AppState>,
    Json(r): Json<MeterAccess>,
) -> AppResult<Json<Vec<Reading>>> {
    Ok(Json(r.read(&s).await?.1))
}

#[derive(Deserialize)]
pub struct MeterSave {
    #[serde(flatten)]
    access: MeterAccess,
    channel: i16,
}

pub async fn put_meter(
    user: User,
    State(s): State<AppState>,
    Json(r): Json<MeterSave>,
) -> AppResult<StatusCode> {
    let (server, readings) = r.access.read(&s).await?;
    let reading = readings
        .iter()
        .find(|x| x.channel == r.channel)
        .ok_or_else(|| AppError::bad("El canal no existe."))?;
    let enc = s.cipher.encrypt(user.id, "auth_key", &parse_auth_key(&r.access.auth_key)?)?;
    let device = r.access.device_id.trim();
    let mut tx = s.db.begin().await?;
    sqlx::query(
        "INSERT INTO shelly_accounts (user_id, server, auth_key_enc, last_poll_at) VALUES ($1, $2, $3, now())
         ON CONFLICT (user_id) DO UPDATE SET server = excluded.server, auth_key_enc = excluded.auth_key_enc,
           last_poll_error = NULL, last_poll_at = now()",
    )
    .bind(user.id)
    .bind(server)
    .bind(enc)
    .execute(&mut *tx)
    .await?;
    // Otro medidor o canal es otro contador: se borra la base anterior, no el consumo por horas.
    sqlx::query("DELETE FROM devices WHERE user_id = $1 AND (shelly_id, channel) <> ($2, $3)")
        .bind(user.id)
        .bind(device)
        .bind(r.channel)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO devices (user_id, shelly_id, channel) VALUES ($1, $2, $3) ON CONFLICT (user_id) DO NOTHING")
        .bind(user.id)
        .bind(device)
        .bind(r.channel)
        .execute(&mut *tx)
        .await?;
    let id: Uuid = sqlx::query_scalar("SELECT id FROM devices WHERE user_id = $1")
        .bind(user.id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    // La comprobación ya ha leído el contador: sirve como primera base.
    energy::record(&s.db, user.id, id, Utc::now(), reading).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_meter(user: User, State(s): State<AppState>) -> AppResult<StatusCode> {
    let mut tx = s.db.begin().await?;
    sqlx::query("DELETE FROM devices WHERE user_id = $1").bind(user.id).execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE shelly_accounts SET server = NULL, auth_key_enc = NULL, last_poll_at = NULL,
           last_poll_error = NULL WHERE user_id = $1",
    )
    .bind(user.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
