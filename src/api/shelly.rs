use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{Created, limit};
use crate::{
    AppState,
    account::User,
    energy,
    error::{AppError, AppResult},
    jobs,
    lang::Lang,
    meters::{APPLIANCES, Reading, same_device},
    schema::Appliance,
    shelly::{
        local::{FoundShelly, LocalNetwork, parse_login},
        parse_auth_key, parse_server, parse_tariff_url,
        sources::{CLOUD, LOCAL},
    },
    sources::GATEWAY,
};

/// Per account every ten minutes: meters tested, added or moved, and searches of the home network.
const MAX_READS: usize = 20;
const MAX_SEARCHES: usize = 5;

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
    /// The home network can be searched, and its meters read without the cloud.
    #[sqlx(skip)]
    local_network: bool,
    #[sqlx(skip)]
    meters: Vec<Meter>,
}

#[derive(Serialize, sqlx::FromRow, ToSchema)]
struct Meter {
    id: Uuid,
    name: String,
    /// Doesn't add to the home's total: it measures a line another clamp already counts.
    excluded: bool,
    #[schema(value_type = Vec<Appliance>)]
    appliances: Vec<String>,
    device_id: String,
    channel: i16,
    /// Address on the home network. Empty if it is read through the cloud.
    address: Option<String>,
    /// Name of the gateway that sends its readings, if any.
    gateway: Option<String>,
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
pub async fn get(user: User, State(s): State<AppState>, lang: Lang) -> AppResult<Json<Status>> {
    let mut status: Status = sqlx::query_as(
        "SELECT a.tariff_url_enc IS NOT NULL AS tariff_configured, a.last_tariff_slot, a.last_tariff_price,
                a.last_tariff_error, c.server
         FROM users u LEFT JOIN shelly_accounts a ON a.user_id = u.id
         LEFT JOIN sources c ON c.user_id = u.id AND c.kind = 'shelly_cloud' WHERE u.id = $1",
    )
    .bind(user.id)
    .fetch_one(&s.db)
    .await?;
    let mut meters: Vec<Meter> = sqlx::query_as(
        "SELECT d.id, d.name, d.role = 'sub' AS excluded, d.appliances, d.external_id AS device_id, d.channel,
                CASE WHEN c.kind = 'shelly_local' THEN c.server END AS address, c.name AS gateway,
                last_poll_at, last_poll_error,
                (SELECT power_w FROM energy_samples WHERE device_id = d.id ORDER BY taken_at DESC LIMIT 1) AS power_w
         FROM devices d JOIN sources c ON c.id = d.source_id
         WHERE d.user_id = $1 AND d.retired_at IS NULL ORDER BY d.role, d.name, d.id",
    )
    .bind(user.id)
    .fetch_all(&s.db)
    .await?;
    // They are stored in Spanish by the jobs, which don't know who will read them.
    for e in meters.iter_mut().map(|m| &mut m.last_poll_error).chain([&mut status.last_tariff_error]) {
        *e = e.as_deref().map(|e| lang.text(e).into_owned());
    }
    let local_network = s.config.searchable_network().is_some();
    Ok(Json(Status { meters, local_network, ..status }))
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
    /// Not needed on the home network: the device itself says which one it is.
    #[serde(default)]
    device_id: String,
    /// To read it on the home network instead of through the cloud.
    #[serde(default)]
    local: Option<LocalAccess>,
    /// To take it from what this gateway sends.
    #[serde(default)]
    gateway: Option<Uuid>,
}

#[derive(Deserialize, ToSchema)]
pub struct LocalAccess {
    address: String,
    #[serde(default)]
    user: String,
    /// Empty if the device doesn't ask for one.
    #[serde(default)]
    password: String,
}

struct Access {
    kind: &'static str,
    server: String,
    key: String,
    device: String,
    readings: Vec<Reading>,
    /// Only a gateway, which is already stored.
    gateway: Option<Uuid>,
}

fn searchable(s: &AppState) -> AppResult<LocalNetwork> {
    s.config
        .searchable_network()
        .ok_or_else(|| AppError::bad("La lectura por la red local está desactivada en este servidor."))
}

impl LocalAccess {
    async fn read(&self, s: &AppState) -> AppResult<Access> {
        let bad = |e: anyhow::Error| AppError::bad(format!("{e:#}"));
        let network = searchable(s)?;
        let server = network.parse_address(&self.address).map_err(|e| AppError::bad(e.to_string()))?;
        let key = parse_login(&self.user, &self.password).map_err(bad)?;
        let (device, readings) = s.shelly.read_local(Some(network), &server, &key).await.map_err(bad)?;
        Ok(Access { kind: LOCAL, server, key, device, readings, gateway: None })
    }
}

/// The last thing a gateway sent about a device that isn't one of its meters yet.
async fn seen(s: &AppState, user: Uuid, gateway: Uuid, device: &str) -> AppResult<Access> {
    let rows: Vec<(String, i16, f64, f64)> = sqlx::query_as(
        "SELECT g.external_id, g.channel, g.power_w, g.total_wh
         FROM gateway_seen g JOIN sources c ON c.id = g.source_id
         WHERE c.id = $1 AND c.user_id = $2 AND c.token_hash IS NOT NULL ORDER BY g.external_id, g.channel",
    )
    .bind(gateway)
    .bind(user)
    .fetch_all(&s.db)
    .await?;
    let id = rows
        .iter()
        .find(|r| r.0.eq_ignore_ascii_case(device))
        .or_else(|| rows.iter().find(|r| same_device(&r.0, device)))
        .map(|r| r.0.clone())
        .ok_or_else(|| AppError::bad("Ese gateway no ha enviado lecturas de ese dispositivo."))?;
    let readings = rows
        .into_iter()
        .filter(|r| r.0 == id)
        .map(|(_, channel, power_w, total_wh)| Reading { channel, power_w, total_wh, ..Default::default() })
        .collect();
    Ok(Access {
        kind: GATEWAY,
        server: String::new(),
        key: String::new(),
        device: id,
        readings,
        gateway: Some(gateway),
    })
}

/// It becomes a meter: it is no longer something to add.
async fn forget_seen(tx: &mut PgConnection, a: &Access, channel: i16) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM gateway_seen WHERE source_id = $1 AND external_id = $2 AND channel = $3")
        .bind(a.gateway)
        .bind(&a.device)
        .bind(channel)
        .execute(tx)
        .await?;
    Ok(())
}

impl MeterAccess {
    async fn read(&self, s: &AppState, user: Uuid) -> AppResult<Access> {
        limit(s, user, "meters", MAX_READS).await?;
        if let Some(local) = &self.local {
            return local.read(s).await;
        }
        if let Some(gateway) = self.gateway {
            return seen(s, user, gateway, self.device_id.trim()).await;
        }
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
        Ok(Access { kind: CLOUD, server, key, device, readings, gateway: None })
    }
}

/// Locks the account: two simultaneous changes to its meters can't break the maximum or repeat one.
pub(super) async fn lock(tx: &mut PgConnection, user: Uuid) -> sqlx::Result<()> {
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE").bind(user).execute(tx).await?;
    Ok(())
}

/// Stores the access to the source. The cloud is one per account; on the network, one per address.
async fn save_source(s: &AppState, tx: &mut PgConnection, user: Uuid, a: &Access) -> AppResult<Uuid> {
    if let Some(gateway) = a.gateway {
        // It may have been revoked in the meantime.
        return sqlx::query_scalar(
            "SELECT id FROM sources WHERE id = $1 AND user_id = $2 AND token_hash IS NOT NULL",
        )
        .bind(gateway)
        .bind(user)
        .fetch_optional(tx)
        .await?
        .ok_or_else(|| AppError::bad("Ese gateway ya no existe."));
    }
    let sql = match a.kind {
        LOCAL => {
            "INSERT INTO sources (user_id, kind, server, auth_key_enc) VALUES ($1, 'shelly_local', $2, $3)
             ON CONFLICT (user_id, server) WHERE kind = 'shelly_local' DO UPDATE SET
               auth_key_enc = excluded.auth_key_enc, failures = 0, retry_at = NULL RETURNING id"
        }
        _ => {
            "INSERT INTO sources (user_id, kind, server, auth_key_enc) VALUES ($1, 'shelly_cloud', $2, $3)
             ON CONFLICT (user_id) WHERE kind = 'shelly_cloud' DO UPDATE SET server = excluded.server,
               auth_key_enc = excluded.auth_key_enc, failures = 0, retry_at = NULL RETURNING id"
        }
    };
    let enc = s.cipher.encrypt(user, "auth_key", &a.key)?;
    Ok(sqlx::query_scalar(sql).bind(user).bind(&a.server).bind(enc).fetch_one(tx).await?)
}

/// Deletes the keys of the sources left without active meters, and the local ones nobody has used.
async fn forget_unused(tx: &mut PgConnection, user: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sources c SET server = NULL, auth_key_enc = NULL WHERE user_id = $1
           AND NOT EXISTS (SELECT 1 FROM devices d WHERE d.source_id = c.id AND d.retired_at IS NULL)",
    )
    .bind(user)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM sources c WHERE user_id = $1 AND kind = 'shelly_local'
           AND NOT EXISTS (SELECT 1 FROM devices d WHERE d.source_id = c.id)",
    )
    .bind(user)
    .execute(tx)
    .await?;
    Ok(())
}

/// Searches the home network for Shelly devices. It takes a few seconds.
#[utoipa::path(
    post,
    path = "/shelly/local/discover",
    operation_id = "discover_shelly",
    tag = "Shelly",
    responses((status = 200, body = Vec<FoundShelly>), (status = 429)),
)]
pub async fn discover(user: User, State(s): State<AppState>) -> AppResult<Json<Vec<FoundShelly>>> {
    let network = searchable(&s)?;
    limit(&s, user.id, "discover", MAX_SEARCHES).await?;
    Ok(Json(s.shelly.discover(network).await?))
}

/// Reads every channel of a device without storing anything.
#[utoipa::path(
    post,
    path = "/shelly/meters/test",
    operation_id = "test_meter",
    tag = "Shelly",
    responses((status = 200, body = Vec<Reading>), (status = 429)),
)]
pub async fn test_meter(
    user: User,
    State(s): State<AppState>,
    Json(r): Json<MeterAccess>,
) -> AppResult<Json<Vec<Reading>>> {
    Ok(Json(r.read(&s, user.id).await?.readings))
}

#[derive(Deserialize, ToSchema)]
pub struct MeterSettings {
    name: String,
    /// If not given, the clamp adds to the installation's total.
    #[serde(default)]
    excluded: bool,
    #[serde(default)]
    #[schema(value_type = Vec<Appliance>)]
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

pub(super) fn meter_name(raw: &str) -> AppResult<&str> {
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
    responses((status = 200, body = Created), (status = 429)),
)]
pub async fn add_meter(
    user: User,
    State(s): State<AppState>,
    Json(r): Json<MeterNew>,
) -> AppResult<Json<Created>> {
    let (name, appliances) = r.settings.check()?;
    let a = r.access.read(&s, user.id).await?;
    let reading = a
        .readings
        .iter()
        .find(|x| x.channel == r.channel)
        .ok_or_else(|| AppError::bad("El canal no existe."))?;
    let now = Utc::now();
    let mut tx = s.db.begin().await?;
    lock(&mut tx, user.id).await?;
    let active: Vec<(String, i16)> =
        sqlx::query_as("SELECT external_id, channel FROM devices WHERE user_id = $1 AND retired_at IS NULL")
            .bind(user.id)
            .fetch_all(&mut *tx)
            .await?;
    // The same clamp through the cloud and on the network would count twice.
    if active.iter().any(|(id, channel)| *channel == r.channel && same_device(id, &a.device)) {
        return Err(AppError::bad("Ese canal ya está añadido."));
    }
    let max: i16 =
        sqlx::query_scalar("SELECT p.max_meters FROM plans p JOIN users u ON u.plan = p.id WHERE u.id = $1")
            .bind(user.id)
            .fetch_one(&mut *tx)
            .await?;
    if active.len() >= max as usize {
        return Err(AppError::bad(format!("El máximo de medidores de tu cuenta es {max}.")));
    }
    let source = save_source(&s, &mut tx, user.id, &a).await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO devices (user_id, source_id, external_id, channel, name, role, appliances,
                              created_at, last_poll_at)
         VALUES ($1, $8, $2, $3, $4, $5, $6, $7, CASE WHEN $9 THEN $7 END) RETURNING id",
    )
    .bind(user.id)
    .bind(&a.device)
    .bind(r.channel)
    .bind(name)
    .bind(r.settings.role())
    .bind(appliances)
    .bind(now)
    .bind(source)
    .bind(a.gateway.is_none())
    .fetch_one(&mut *tx)
    .await?;
    forget_seen(&mut tx, &a, r.channel).await?;
    tx.commit().await?;
    // The check has already read the counter: it serves as the first baseline. What a gateway sent is
    // from before; its next reading does.
    if a.gateway.is_none() {
        energy::record(&s.db, user.id, id, now, reading).await?;
    }
    Ok(Json(Created { id }))
}

/// Changes where a meter is read from, with its device's other clamps. It keeps their history.
#[utoipa::path(
    put,
    path = "/shelly/meters/{id}/source",
    operation_id = "change_meter_source",
    tag = "Shelly",
    params(("id" = Uuid, Path, description = "Meter")),
    responses((status = 204), (status = 404), (status = 429)),
)]
pub async fn change_source(
    user: User,
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
    Json(mut r): Json<MeterAccess>,
) -> AppResult<StatusCode> {
    let device: Option<String> = sqlx::query_scalar(
        "SELECT external_id FROM devices WHERE id = $1 AND user_id = $2 AND retired_at IS NULL",
    )
    .bind(id)
    .bind(user.id)
    .fetch_optional(&s.db)
    .await?;
    let Some(device) = device else { return found(0) };
    // Through the cloud it is asked by its own identifier: it can't become another device.
    r.device_id.clone_from(&device);
    let a = r.read(&s, user.id).await?;
    if !same_device(&device, &a.device) {
        return Err(AppError::bad("En esa dirección hay otro Shelly, no el de este medidor."));
    }
    let now = Utc::now();
    let mut tx = s.db.begin().await?;
    lock(&mut tx, user.id).await?;
    let source = save_source(&s, &mut tx, user.id, &a).await?;
    let moved: Vec<(Uuid, i16)> = sqlx::query_as(
        "UPDATE devices SET source_id = $3, last_poll_error = NULL, last_poll_at = coalesce($4, last_poll_at)
         WHERE user_id = $1 AND lower(external_id) = lower($2) AND retired_at IS NULL RETURNING id, channel",
    )
    .bind(user.id)
    .bind(&device)
    .bind(source)
    .bind(a.gateway.is_none().then_some(now))
    .fetch_all(&mut *tx)
    .await?;
    if a.gateway.is_some() {
        for (_, channel) in &moved {
            if !a.readings.iter().any(|x| x.channel == *channel) {
                return Err(AppError::bad("Ese gateway no envía todos los canales de este dispositivo."));
            }
            forget_seen(&mut tx, &a, *channel).await?;
        }
    }
    forget_unused(&mut tx, user.id).await?;
    tx.commit().await?;
    if a.gateway.is_some() {
        return found(moved.len() as u64); // Its next reading counts what was used in between.
    }
    // It is the same counter: what was used since the last reading is counted once.
    for (id, channel) in &moved {
        if let Some(reading) = a.readings.iter().find(|x| x.channel == *channel) {
            energy::record(&s.db, user.id, *id, now, reading).await?;
        }
    }
    found(moved.len() as u64)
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
    lock(&mut tx, user.id).await?;
    let done = sqlx::query(
        "UPDATE devices SET retired_at = now() WHERE id = $1 AND user_id = $2 AND retired_at IS NULL",
    )
    .bind(id)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;
    forget_unused(&mut tx, user.id).await?;
    tx.commit().await?;
    found(done.rows_affected())
}
