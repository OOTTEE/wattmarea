//! Gateways: programs at home that read the meters and send the readings here.

use std::{collections::HashMap, time::Duration};

use axum::{
    Json,
    extract::{FromRequestParts, Path, State},
    http::{StatusCode, header, request::Parts},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    AppState,
    account::User,
    crypto::{hash_token, new_token},
    energy,
    error::{AppError, AppResult},
    sources::{
        self,
        push::{self, MAX_READINGS, Pushed},
    },
};

const MAX_GATEWAYS: i64 = 5;
/// Batches per minute of a gateway. Sending every 10 seconds leaves plenty to catch up after an outage.
const MAX_BATCHES: usize = 60;

/// Who sends the readings. Its token is good for nothing else: the other routes ask for the session.
pub struct Gateway {
    id: Uuid,
    user_id: Uuid,
}

impl FromRequestParts<AppState> for Gateway {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, AppError> {
        let denied = || AppError::User(StatusCode::UNAUTHORIZED, "El token no es válido.".into());
        let value = parts.headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
        let (scheme, token) = value.and_then(|v| v.split_once(' ')).ok_or_else(denied)?;
        if !scheme.eq_ignore_ascii_case("bearer") {
            return Err(denied());
        }
        let row: Option<(Uuid, Uuid)> =
            sqlx::query_as("SELECT id, user_id FROM sources WHERE token_hash = $1 AND kind = 'gateway'")
                .bind(hash_token(token.trim()))
                .fetch_optional(&s.db)
                .await?;
        let (id, user_id) = row.ok_or_else(denied)?;
        // Before reading the body.
        if !s.limiter.hit(&format!("ingest:{id}"), MAX_BATCHES, Duration::from_secs(60)).await {
            return Err(AppError::User(
                StatusCode::TOO_MANY_REQUESTS,
                "Demasiados envíos. Espera un poco.".into(),
            ));
        }
        Ok(Self { id, user_id })
    }
}

#[derive(Serialize, sqlx::FromRow, ToSchema)]
#[schema(as = Gateway)]
pub struct Shown {
    id: Uuid,
    name: String,
    /// Last time it sent something.
    last_seen_at: Option<DateTime<Utc>>,
    /// What it sends that isn't a meter yet.
    #[sqlx(skip)]
    seen: Vec<Seen>,
}

#[derive(Serialize, sqlx::FromRow, ToSchema)]
#[schema(as = SeenDevice)]
struct Seen {
    #[serde(skip)]
    source_id: Uuid,
    device_id: String,
    channel: i16,
    power_w: f64,
    taken_at: DateTime<Utc>,
}

/// The account's gateways, with the devices that can be added as meters.
#[utoipa::path(
    get,
    path = "/gateways",
    operation_id = "list_gateways",
    tag = "Gateways",
    responses((status = 200, body = Vec<Shown>)),
)]
pub async fn list(user: User, State(s): State<AppState>) -> AppResult<Json<Vec<Shown>>> {
    let mut list: Vec<Shown> = sqlx::query_as(
        "SELECT id, name, last_seen_at FROM sources
         WHERE user_id = $1 AND kind = 'gateway' AND token_hash IS NOT NULL ORDER BY name, id",
    )
    .bind(user.id)
    .fetch_all(&s.db)
    .await?;
    let seen: Vec<Seen> = sqlx::query_as(
        "SELECT g.source_id, g.external_id AS device_id, g.channel, g.power_w, g.taken_at
         FROM gateway_seen g JOIN sources c ON c.id = g.source_id
         WHERE c.user_id = $1 ORDER BY g.external_id, g.channel",
    )
    .bind(user.id)
    .fetch_all(&s.db)
    .await?;
    let mut by_gateway: HashMap<Uuid, Vec<Seen>> = HashMap::new();
    seen.into_iter().for_each(|x| by_gateway.entry(x.source_id).or_default().push(x));
    for g in &mut list {
        g.seen = by_gateway.remove(&g.id).unwrap_or_default();
    }
    Ok(Json(list))
}

#[derive(Deserialize, ToSchema)]
#[schema(as = GatewayNew)]
pub struct New {
    name: String,
}

#[derive(Serialize, ToSchema)]
#[schema(as = NewGateway)]
pub struct Token {
    id: Uuid,
    /// It isn't shown again: only its hash is stored.
    token: String,
}

/// Creates a gateway and its token.
#[utoipa::path(
    post,
    path = "/gateways",
    operation_id = "create_gateway",
    tag = "Gateways",
    responses((status = 200, body = Token)),
)]
pub async fn create(user: User, State(s): State<AppState>, Json(r): Json<New>) -> AppResult<Json<Token>> {
    let name = super::shelly::meter_name(&r.name)?;
    let (token, hash) = new_token();
    let mut tx = s.db.begin().await?;
    super::shelly::lock(&mut tx, user.id).await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sources WHERE user_id = $1 AND kind = 'gateway' AND token_hash IS NOT NULL",
    )
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    if count >= MAX_GATEWAYS {
        return Err(AppError::bad(format!("Hay un máximo de {MAX_GATEWAYS} gateways.")));
    }
    let id = sqlx::query_scalar(
        "INSERT INTO sources (user_id, kind, name, token_hash) VALUES ($1, 'gateway', $2, $3) RETURNING id",
    )
    .bind(user.id)
    .bind(name)
    .bind(hash)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(Token { id, token }))
}

/// Revokes the token at once. Its meters stay, with their history, until they change source.
#[utoipa::path(
    delete,
    path = "/gateways/{id}",
    operation_id = "revoke_gateway",
    tag = "Gateways",
    params(("id" = Uuid, Path, description = "Gateway")),
    responses((status = 204), (status = 404)),
)]
pub async fn revoke(user: User, State(s): State<AppState>, Path(id): Path<Uuid>) -> AppResult<StatusCode> {
    let mut tx = s.db.begin().await?;
    super::shelly::lock(&mut tx, user.id).await?;
    let done = sqlx::query(
        "UPDATE sources SET token_hash = NULL
         WHERE id = $1 AND user_id = $2 AND kind = 'gateway' AND token_hash IS NOT NULL",
    )
    .bind(id)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::User(StatusCode::NOT_FOUND, "Ese gateway no existe.".into()));
    }
    sqlx::query("DELETE FROM gateway_seen WHERE source_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query(
        "DELETE FROM sources c WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM devices d WHERE d.source_id = c.id)",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
#[schema(as = ReadingBatch)]
pub struct Body {
    /// Up to 200, in any order.
    readings: Vec<Pushed>,
}

#[derive(Serialize, ToSchema)]
pub struct Ingested {
    /// Repeated ones are also accepted, but don't count twice.
    accepted: usize,
    /// Of the future, older than 7 days or from before the meter was added. Sending them again is useless.
    rejected: usize,
}

/// Receives readings from a gateway. A batch can be sent again if the answer didn't arrive.
#[utoipa::path(
    post,
    path = "/ingest",
    operation_id = "ingest",
    tag = "Gateways",
    responses((status = 200, body = Ingested), (status = 429)),
    security(("gateway" = [])),
)]
pub async fn ingest(
    gateway: Gateway,
    State(s): State<AppState>,
    Json(r): Json<Body>,
) -> AppResult<Json<Ingested>> {
    let now = Utc::now();
    let meters = sources::push_meters(&s.db, gateway.id, now - push::MAX_AGE).await?;
    let batch = push::sort(r.readings, &meters, now).ok_or_else(|| {
        AppError::bad(format!("Hay lecturas no válidas o más de {MAX_READINGS}. No se ha guardado ninguna."))
    })?;
    for (id, r) in &batch.energy {
        energy::record(&s.db, gateway.user_id, *id, r.taken_at, &r.reading()).await?;
    }
    sources::save_powers(&s.db, &batch.power).await?;
    for m in &meters {
        if let Some((_, last)) = batch.power.iter().rfind(|(id, _)| *id == m.id) {
            sources::pushed(&s.db, m.id, last.taken_at).await?;
        }
    }
    sources::save_seen(&s.db, gateway.id, &batch.seen).await?;
    sqlx::query("UPDATE sources SET last_seen_at = $2 WHERE id = $1")
        .bind(gateway.id)
        .bind(now)
        .execute(&s.db)
        .await?;
    Ok(Json(Ingested { accepted: batch.accepted, rejected: batch.rejected }))
}
