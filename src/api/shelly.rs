use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    AppState,
    account::User,
    energy,
    error::{AppError, AppResult},
    jobs,
    meters::Reading,
    shelly::{MAX_DEVICES, parse_auth_key, parse_server, parse_tariff_url},
};

/// Connection state. It never includes the key or the tariff URL.
#[derive(Default, Serialize, sqlx::FromRow, ToSchema)]
#[schema(as = Shelly)]
pub struct Status {
    tariff_configured: bool,
    last_tariff_slot: Option<DateTime<Utc>>,
    last_tariff_price: Option<Decimal>,
    last_tariff_error: Option<String>,
    /// Server of the stored key, if any.
    server: Option<String>,
    #[sqlx(skip)]
    meters: Vec<Meter>,
}

#[derive(Serialize, sqlx::FromRow, ToSchema)]
struct Meter {
    id: Uuid,
    name: String,
    /// Doesn't add to the home's total: it measures a line another clamp already counts.
    excluded: bool,
    appliances: Vec<String>,
    device_id: String,
    channel: i16,
    /// Last power read. Negative if the clamp is reversed or power is exported to the grid.
    power_w: Option<f64>,
    last_poll_at: Option<DateTime<Utc>>,
    last_poll_error: Option<String>,
}

/// State of the connection with Shelly and its meters.
#[utoipa::path(
    get,
    path = "/shelly",
    operation_id = "get_shelly",
    tag = "Shelly",
    responses((status = 200, body = Status)),
)]
pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<Status>> {
    let status: Status = sqlx::query_as(
        "SELECT a.tariff_url_enc IS NOT NULL AS tariff_configured, a.last_tariff_slot, a.last_tariff_price,
                a.last_tariff_error, c.server
         FROM users u LEFT JOIN shelly_accounts a ON a.user_id = u.id
         LEFT JOIN sources c ON c.user_id = u.id AND c.kind = 'shelly_cloud' WHERE u.id = $1",
    )
    .bind(user.id)
    .fetch_one(&s.db)
    .await?;
    let meters = sqlx::query_as(
        "SELECT id, name, role = 'sub' AS excluded, appliances, external_id AS device_id, channel,
                last_poll_at, last_poll_error,
                (SELECT power_w FROM energy_samples WHERE device_id = d.id ORDER BY taken_at DESC LIMIT 1) AS power_w
         FROM devices d WHERE user_id = $1 AND retired_at IS NULL ORDER BY role, name, id",
    )
    .bind(user.id)
    .fetch_all(&s.db)
    .await?;
    Ok(Json(Status { meters, ..status }))
}

#[derive(Deserialize, ToSchema)]
#[schema(as = ShellyTariff)]
pub struct Tariff {
    url: String,
}

/// Stores the address the price is sent to.
#[utoipa::path(
    put,
    path = "/shelly/tariff",
    operation_id = "update_shelly_tariff",
    tag = "Shelly",
    responses((status = 204)),
)]
pub async fn put_tariff(
    user: User,
    State(s): State<AppState>,
    Json(r): Json<Tariff>,
) -> AppResult<StatusCode> {
    let url = parse_tariff_url(&r.url).map_err(|e| AppError::bad(e.to_string()))?;
    let enc = s.cipher.encrypt(user.id, "tariff_url", url.as_str())?;
    // Keeps last_tariff_attempt_at to respect the limit of one push per minute.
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

/// Stops sending the price and deletes the address.
#[utoipa::path(
    delete,
    path = "/shelly/tariff",
    operation_id = "delete_shelly_tariff",
    tag = "Shelly",
    responses((status = 204)),
)]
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

/// Without a server or key, the account's existing ones are used.
#[derive(Deserialize, ToSchema)]
pub struct MeterAccess {
    #[serde(default)]
    server: String,
    #[serde(default)]
    auth_key: String,
    device_id: String,
}

struct Access {
    server: String,
    key: String,
    device: String,
    readings: Vec<Reading>,
}

impl MeterAccess {
    async fn read(&self, s: &AppState, user: Uuid) -> AppResult<Access> {
        let (server, key) = if self.server.trim().is_empty() && self.auth_key.trim().is_empty() {
            let saved: Option<(String, Vec<u8>)> = sqlx::query_as(
                "SELECT server, auth_key_enc FROM sources
                 WHERE user_id = $1 AND kind = 'shelly_cloud' AND auth_key_enc IS NOT NULL",
            )
            .bind(user)
            .fetch_optional(&s.db)
            .await?;
            let (server, enc) =
                saved.ok_or_else(|| AppError::bad("Faltan el servidor y la clave de Shelly."))?;
            (server, s.cipher.decrypt(user, "auth_key", &enc)?)
        } else {
            (
                parse_server(&self.server).map_err(|e| AppError::bad(e.to_string()))?,
                parse_auth_key(&self.auth_key).map_err(|e| AppError::bad(e.to_string()))?,
            )
        };
        let device = self.device_id.trim().to_owned();
        if device.is_empty() || device.len() > 64 {
            return Err(AppError::bad("Falta el identificador del dispositivo."));
        }
        let readings =
            s.shelly.read(&server, &key, &device).await.map_err(|e| AppError::bad(format!("{e:#}")))?;
        Ok(Access { server, key, device, readings })
    }
}

/// Reads every channel of a device without storing anything.
#[utoipa::path(
    post,
    path = "/shelly/meters/test",
    operation_id = "test_meter",
    tag = "Shelly",
    responses((status = 200, body = Vec<Reading>)),
)]
pub async fn test_meter(
    user: User,
    State(s): State<AppState>,
    Json(r): Json<MeterAccess>,
) -> AppResult<Json<Vec<Reading>>> {
    Ok(Json(r.read(&s, user.id).await?.readings))
}

const APPLIANCES: &[&str] = &[
    "washer",
    "dryer",
    "dishwasher",
    "oven",
    "hob",
    "microwave",
    "hair_dryer",
    "fridge",
    "water_heater",
    "air",
    "other",
];

#[derive(Deserialize, ToSchema)]
pub struct MeterSettings {
    name: String,
    /// If not given, the clamp adds to the installation's total.
    #[serde(default)]
    excluded: bool,
    #[serde(default)]
    appliances: Vec<String>,
}

impl MeterSettings {
    fn role(&self) -> &'static str {
        if self.excluded { "sub" } else { "main" }
    }

    /// Name and appliances already checked. A clamp that adds to the total carries no appliances.
    fn check(&self) -> AppResult<(&str, Vec<&str>)> {
        let mut list: Vec<&str> = self.appliances.iter().map(String::as_str).collect();
        if list.iter().any(|a| !APPLIANCES.contains(a)) {
            return Err(AppError::bad("Ese aparato no existe."));
        }
        list.sort_unstable();
        list.dedup();
        if !self.excluded {
            list.clear();
        }
        Ok((meter_name(&self.name)?, list))
    }
}

#[derive(Deserialize, ToSchema)]
pub struct MeterNew {
    #[serde(flatten)]
    access: MeterAccess,
    #[serde(flatten)]
    settings: MeterSettings,
    channel: i16,
}

fn meter_name(raw: &str) -> AppResult<&str> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(AppError::bad("El nombre debe tener entre 1 y 60 caracteres."));
    }
    Ok(name)
}

/// Adds a meter after reading it.
#[utoipa::path(
    post,
    path = "/shelly/meters",
    operation_id = "add_meter",
    tag = "Shelly",
    responses((status = 200, body = Value)),
)]
pub async fn add_meter(
    user: User,
    State(s): State<AppState>,
    Json(r): Json<MeterNew>,
) -> AppResult<Json<Value>> {
    let (name, appliances) = r.settings.check()?;
    let a = r.access.read(&s, user.id).await?;
    let reading = a
        .readings
        .iter()
        .find(|x| x.channel == r.channel)
        .ok_or_else(|| AppError::bad("El canal no existe."))?;
    let enc = s.cipher.encrypt(user.id, "auth_key", &a.key)?;
    let now = Utc::now();
    let mut tx = s.db.begin().await?;
    // Locks the account: two simultaneous additions can't exceed the maximum.
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE").bind(user.id).execute(&mut *tx).await?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM devices WHERE user_id = $1 AND retired_at IS NULL")
            .bind(user.id)
            .fetch_one(&mut *tx)
            .await?;
    if count >= MAX_DEVICES as i64 {
        return Err(AppError::bad(format!("Hay un máximo de {MAX_DEVICES} medidores.")));
    }
    let source: Uuid = sqlx::query_scalar(
        "INSERT INTO sources (user_id, kind, server, auth_key_enc) VALUES ($1, 'shelly_cloud', $2, $3)
         ON CONFLICT (user_id, kind) DO UPDATE SET server = excluded.server,
           auth_key_enc = excluded.auth_key_enc, failures = 0, retry_at = NULL RETURNING id",
    )
    .bind(user.id)
    .bind(&a.server)
    .bind(enc)
    .fetch_one(&mut *tx)
    .await?;
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO devices (user_id, source_id, external_id, channel, name, role, appliances,
                              created_at, last_poll_at)
         VALUES ($1, $8, $2, $3, $4, $5, $6, $7, $7)
         ON CONFLICT (user_id, lower(external_id), channel) WHERE retired_at IS NULL DO NOTHING RETURNING id",
    )
    .bind(user.id)
    .bind(&a.device)
    .bind(r.channel)
    .bind(name)
    .bind(r.settings.role())
    .bind(appliances)
    .bind(now)
    .bind(source)
    .fetch_optional(&mut *tx)
    .await?;
    let id = id.ok_or_else(|| AppError::bad("Ese canal ya está añadido."))?;
    tx.commit().await?;
    // The check has already read the counter: it serves as the first baseline.
    energy::record(&s.db, user.id, id, now, reading).await?;
    Ok(Json(json!({ "id": id })))
}

/// Changes a meter's name, appliances and whether it adds to the total.
#[utoipa::path(
    put,
    path = "/shelly/meters/{id}",
    operation_id = "update_meter",
    tag = "Shelly",
    params(("id" = Uuid, Path, description = "Meter")),
    responses((status = 204), (status = 404)),
)]
pub async fn update_meter(
    user: User,
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
    Json(r): Json<MeterSettings>,
) -> AppResult<StatusCode> {
    let (name, appliances) = r.check()?;
    let mut tx = s.db.begin().await?;
    let done = sqlx::query(
        "UPDATE devices SET name = $3, appliances = $4
         WHERE id = $1 AND user_id = $2 AND retired_at IS NULL",
    )
    .bind(id)
    .bind(user.id)
    .bind(name)
    .bind(appliances)
    .execute(&mut *tx)
    .await?;
    // Starting or ceasing to add to the total applies from now: the previous stage is retired, with
    // its readings, and another one starts. That way the history doesn't change.
    let previous: Option<Uuid> = sqlx::query_scalar(
        "UPDATE devices SET retired_at = now()
         WHERE id = $1 AND user_id = $2 AND retired_at IS NULL AND role <> $3 RETURNING id",
    )
    .bind(id)
    .bind(user.id)
    .bind(r.role())
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(previous) = previous {
        sqlx::query(
            "INSERT INTO devices (user_id, source_id, external_id, channel, name, role, appliances,
                                  created_at, last_poll_at, last_poll_error)
             SELECT user_id, source_id, external_id, channel, name, $2, appliances, now(), last_poll_at, last_poll_error
             FROM devices WHERE id = $1",
        )
        .bind(previous)
        .bind(r.role())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    found(done.rows_affected())
}

fn found(rows: u64) -> AppResult<StatusCode> {
    if rows == 0 {
        return Err(AppError::User(StatusCode::NOT_FOUND, "Ese medidor no existe.".into()));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Retires the meter and keeps its readings. With the last one, the key is deleted too.
#[utoipa::path(
    delete,
    path = "/shelly/meters/{id}",
    operation_id = "remove_meter",
    tag = "Shelly",
    params(("id" = Uuid, Path, description = "Meter")),
    responses((status = 204), (status = 404)),
)]
pub async fn remove_meter(
    user: User,
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
) -> AppResult<StatusCode> {
    let mut tx = s.db.begin().await?;
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE").bind(user.id).execute(&mut *tx).await?;
    let done = sqlx::query(
        "UPDATE devices SET retired_at = now() WHERE id = $1 AND user_id = $2 AND retired_at IS NULL",
    )
    .bind(id)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE sources c SET server = NULL, auth_key_enc = NULL WHERE user_id = $1
           AND NOT EXISTS (SELECT 1 FROM devices d WHERE d.source_id = c.id AND d.retired_at IS NULL)",
    )
    .bind(user.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    found(done.rows_affected())
}
