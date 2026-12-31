//! Appliance usage assistant: turning it on and the state of the fast readings.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    AppState,
    account::User,
    assistant::{self, Activation, Progress, estimates::Identified},
    error::{AppError, AppResult},
    schema::Appliance,
};

/// Last 24 hours of the main meters.
#[derive(Serialize, sqlx::FromRow, ToSchema)]
pub struct Readings {
    count: i64,
    first: Option<DateTime<Utc>>,
    last: Option<DateTime<Utc>>,
    /// Seconds between new Shelly values with the home above 300 W: median and 90th percentile.
    /// Below that, power barely changes and the figure would be misleading.
    refresh_median: Option<f64>,
    refresh_p90: Option<f64>,
    /// Changes it is based on.
    changes: i64,
    has_apparent: bool,
    has_voltage: bool,
}

#[derive(Serialize, ToSchema)]
pub struct AssistantStatus {
    enabled: bool,
    /// Appliances in the home. Empty: all the known ones.
    #[schema(value_type = Vec<Appliance>)]
    appliances: Vec<String>,
    /// Telegram chat that is asked.
    channel: Option<Uuid>,
    /// Who can be asked.
    people: Vec<Person>,
    #[schema(value_type = Vec<Appliance>)]
    known: Vec<&'static str>,
    readings: Readings,
    /// No longer in testing.
    ready: bool,
}

#[derive(Serialize, sqlx::FromRow, ToSchema)]
pub struct Person {
    id: Uuid,
    name: String,
}

/// Assistant settings and the state of the fast readings.
#[utoipa::path(
    get,
    path = "/assistant",
    operation_id = "get_assistant",
    tag = "Assistant",
    responses((status = 200, body = AssistantStatus)),
)]
pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<AssistantStatus>> {
    let (enabled, appliances, channel): (bool, Vec<String>, Option<Uuid>) = sqlx::query_as(
        "SELECT assistant_enabled, assistant_appliances, assistant_channel FROM users WHERE id = $1",
    )
    .bind(user.id)
    .fetch_one(&s.db)
    .await?;
    // Already linked Telegram chats: only they can be asked.
    let people: Vec<Person> = sqlx::query_as(
        "SELECT id, name FROM notification_channels
         WHERE user_id = $1 AND kind = 'telegram' AND verified_at IS NOT NULL ORDER BY name, id",
    )
    .bind(user.id)
    .fetch_all(&s.db)
    .await?;
    let readings: Readings = sqlx::query_as(
        "WITH f AS (
             SELECT f.*, (power_w, apparent_va, voltage) IS DISTINCT FROM
                    (lag(power_w) OVER w, lag(apparent_va) OVER w, lag(voltage) OVER w) AS fresh
             FROM power_fine f JOIN devices d ON d.id = f.device_id
             WHERE d.user_id = $1 AND d.role = 'main' AND f.taken_at > now() - interval '24 hours'
             WINDOW w AS (PARTITION BY device_id ORDER BY taken_at)
         ), gaps AS (
             SELECT power_w, extract(epoch FROM taken_at -
                    lag(taken_at) OVER (PARTITION BY device_id ORDER BY taken_at))::float8 AS secs
             FROM f WHERE fresh
         ), busy AS (
             SELECT count(secs) AS changes,
                    percentile_cont(0.5) WITHIN GROUP (ORDER BY secs) AS refresh_median,
                    percentile_cont(0.9) WITHIN GROUP (ORDER BY secs) AS refresh_p90
             FROM gaps WHERE power_w >= 300
         )
         SELECT count(*) AS count, min(taken_at) AS first, max(taken_at) AS last,
                count(apparent_va) > 0 AS has_apparent, count(voltage) > 0 AS has_voltage,
                (SELECT changes FROM busy) AS changes, (SELECT refresh_median FROM busy) AS refresh_median,
                (SELECT refresh_p90 FROM busy) AS refresh_p90
         FROM f",
    )
    .bind(user.id)
    .fetch_one(&s.db)
    .await?;
    Ok(Json(AssistantStatus {
        enabled,
        appliances,
        channel,
        people,
        known: assistant::classify::kinds().collect(),
        readings,
        ready: assistant::progress(&s.db, user.id).await?.ready,
    }))
}

#[derive(Deserialize, ToSchema)]
#[schema(as = AssistantUpdate)]
pub struct Update {
    enabled: bool,
    /// Appliances in the home. With no value they don't change; empty means all known ones.
    #[schema(value_type = Option<Vec<Appliance>>)]
    appliances: Option<Vec<String>>,
    /// Telegram chat to ask. With no value it doesn't change; empty means nobody.
    channel: Option<String>,
}

/// Turns the assistant on or off, with its appliances and who it asks.
#[utoipa::path(
    put,
    path = "/assistant",
    operation_id = "update_assistant",
    tag = "Assistant",
    responses((status = 204)),
)]
pub async fn update(user: User, State(s): State<AppState>, Json(r): Json<Update>) -> AppResult<StatusCode> {
    if let Some(list) = &r.appliances {
        assistant::check_owned(list).map_err(|e| AppError::bad(e.to_string()))?;
    }
    let bad = || AppError::bad("Elige un Telegram ya vinculado.");
    let channel: Option<Uuid> = match r.channel.as_deref() {
        None | Some("") => None,
        Some(id) => Some(id.parse().map_err(|_| bad())?),
    };
    // A computer is only looked for where there is one: when it is marked, the stored days are reviewed.
    let done = sqlx::query(
        "UPDATE users SET assistant_enabled = $2, assistant_appliances = coalesce($3, assistant_appliances),
           assistant_version = CASE WHEN 'computer' = ANY($3) AND 'computer' <> ALL(assistant_appliances)
                                    THEN 0 ELSE assistant_version END,
           assistant_channel = CASE WHEN $4 THEN $5 ELSE assistant_channel END
         WHERE id = $1 AND ($5::uuid IS NULL OR EXISTS (
             SELECT 1 FROM notification_channels c WHERE c.id = $5 AND c.user_id = $1
               AND c.kind = 'telegram' AND c.verified_at IS NOT NULL))",
    )
    .bind(user.id)
    .bind(r.enabled)
    .bind(r.appliances)
    .bind(r.channel.is_some())
    .bind(channel)
    .execute(&s.db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(bad());
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, ToSchema)]
pub struct Activations {
    enabled: bool,
    #[schema(value_type = Vec<Appliance>)]
    known: Vec<&'static str>,
    timezone: &'static str,
    /// Probability from which it is assigned automatically.
    sure: f64,
    likely: f64,
    activations: Vec<Activation>,
    /// Accuracy on what already has an answer.
    hits: Vec<Hits>,
    /// What is left before it stops being in testing.
    progress: Progress,
    /// Usage with a name since there are fast readings.
    identified: Option<Identified>,
}

#[derive(Serialize, ToSchema)]
pub struct Hits {
    #[schema(value_type = Appliance)]
    kind: String,
    right: i64,
    total: i64,
}

/// Appliance uses over the last 14 days, and accuracy.
#[utoipa::path(
    get,
    path = "/assistant/activations",
    operation_id = "get_activations",
    tag = "Assistant",
    responses((status = 200, body = Activations)),
)]
pub async fn activations(user: User, State(s): State<AppState>) -> AppResult<Json<Activations>> {
    let list = assistant::recent(&s.db, user.id, Utc::now() - TimeDelta::days(14)).await?;
    let enabled: bool = sqlx::query_scalar("SELECT assistant_enabled FROM users WHERE id = $1")
        .bind(user.id)
        .fetch_one(&s.db)
        .await?;
    let hits = assistant::hits(&s.db, user.id)
        .await?
        .into_iter()
        .map(|(kind, right, total)| Hits { kind, right, total })
        .collect();
    Ok(Json(Activations {
        enabled,
        known: assistant::classify::kinds().collect(),
        timezone: user.zone().tz.name(),
        sure: assistant::classify::SURE,
        likely: assistant::classify::LIKELY,
        activations: list,
        hits,
        progress: assistant::progress(&s.db, user.id).await?,
        identified: assistant::identified(&s.db, user.id, Utc::now()).await?,
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct Label {
    /// With no value, the answer is removed.
    #[schema(value_type = Option<Appliance>)]
    kind: Option<String>,
}

/// Says which appliance a use was.
#[utoipa::path(
    put,
    path = "/assistant/activations/{id}",
    operation_id = "label_activation",
    tag = "Assistant",
    params(("id" = Uuid, Path, description = "Appliance use")),
    responses((status = 204), (status = 404)),
)]
pub async fn label(
    user: User,
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
    Json(r): Json<Label>,
) -> AppResult<StatusCode> {
    if r.kind.as_deref().is_some_and(|k| !assistant::is_label(k)) {
        return Err(AppError::bad("Ese aparato no existe."));
    }
    if !assistant::set_label(&s.db, user.id, id, r.kind.as_deref()).await? {
        return Err(AppError::User(StatusCode::NOT_FOUND, "Ese uso ya no existe.".into()));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes what the assistant has stored. The usage history isn't touched.
#[utoipa::path(
    delete,
    path = "/assistant",
    operation_id = "clear_assistant",
    tag = "Assistant",
    responses((status = 204)),
)]
pub async fn clear(user: User, State(s): State<AppState>) -> AppResult<StatusCode> {
    let mut tx = s.db.begin().await?;
    for sql in [
        "DELETE FROM power_fine WHERE device_id IN (SELECT id FROM devices WHERE user_id = $1)",
        "DELETE FROM activations WHERE user_id = $1",
        "DELETE FROM fridge_days WHERE user_id = $1",
        "UPDATE users SET profile_kind = NULL, profile_at = NULL WHERE id = $1",
    ] {
        sqlx::query(sql).bind(user.id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
