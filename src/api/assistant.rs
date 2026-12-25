//! Asistente de consumo por aparatos: activación y estado de las lecturas rápidas.

use axum::{Json, extract::State, http::StatusCode};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::User;
use crate::{AppState, error::AppResult};

/// Últimas 24 horas de los medidores generales.
#[derive(Serialize, sqlx::FromRow)]
struct Readings {
    count: i64,
    first: Option<DateTime<Utc>>,
    last: Option<DateTime<Utc>>,
    /// Segundos entre datos nuevos de Shelly con la casa por encima de 300 W: mediana y percentil 90.
    /// Por debajo la potencia apenas cambia y el dato engañaría.
    refresh_median: Option<f64>,
    refresh_p90: Option<f64>,
    /// Cambios en los que se basa.
    changes: i64,
    has_apparent: bool,
    has_voltage: bool,
}

pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let enabled: bool = sqlx::query_scalar("SELECT assistant_enabled FROM users WHERE id = $1")
        .bind(user.id)
        .fetch_one(&s.db)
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
    Ok(Json(json!({ "enabled": enabled, "readings": readings })))
}

#[derive(Deserialize)]
pub struct Update {
    enabled: bool,
}

pub async fn update(user: User, State(s): State<AppState>, Json(r): Json<Update>) -> AppResult<StatusCode> {
    sqlx::query("UPDATE users SET assistant_enabled = $2 WHERE id = $1")
        .bind(user.id)
        .bind(r.enabled)
        .execute(&s.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Borra lo que ha guardado el asistente. El histórico de consumo no se toca.
pub async fn clear(user: User, State(s): State<AppState>) -> AppResult<StatusCode> {
    sqlx::query("DELETE FROM power_fine WHERE device_id IN (SELECT id FROM devices WHERE user_id = $1)")
        .bind(user.id)
        .execute(&s.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
