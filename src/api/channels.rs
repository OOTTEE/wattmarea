use std::time::Duration;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::{TimeDelta, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use super::User;
use crate::{
    AppState, crypto,
    error::{AppError, AppResult},
    notify::Message,
};

pub async fn list(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let rows: Vec<(String, bool)> =
        sqlx::query_as("SELECT kind, enabled FROM notification_channels WHERE user_id = $1")
            .bind(user.id)
            .fetch_all(&s.db)
            .await?;
    let get = |k: &str| rows.iter().find(|r| r.0 == k).map(|r| r.1);
    let daily_summary: bool = sqlx::query_scalar("SELECT daily_summary FROM users WHERE id = $1")
        .bind(user.id)
        .fetch_one(&s.db)
        .await?;
    Ok(Json(json!({
        "daily_summary": daily_summary,
        "email": { "available": true, "linked": get("email").is_some(), "enabled": get("email") == Some(true) },
        "telegram": {
            "available": s.notifiers.telegram.is_some(),
            "linked": get("telegram").is_some(),
            "enabled": get("telegram") == Some(true),
        },
    })))
}

pub async fn telegram_link(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let tg = s
        .notifiers
        .telegram
        .as_ref()
        .ok_or_else(|| AppError::bad("Telegram no está configurado en este servidor."))?;
    let bot = tg.username().await?;
    let (code, hash) = crypto::new_token();
    let mut tx = s.db.begin().await?;
    sqlx::query("DELETE FROM telegram_link_codes WHERE user_id = $1").bind(user.id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO telegram_link_codes (code_hash, user_id, expires_at) VALUES ($1, $2, $3)")
        .bind(hash)
        .bind(user.id)
        .bind(Utc::now() + TimeDelta::minutes(15))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({ "url": format!("https://t.me/{bot}?start={code}") })))
}

fn missing() -> AppError {
    AppError::User(StatusCode::NOT_FOUND, "Ese canal no está vinculado.".into())
}

#[derive(Deserialize)]
pub struct Enabled {
    enabled: bool,
}

/// Resumen del gasto del día anterior, por los canales activos.
pub async fn set_summary(
    user: User,
    State(s): State<AppState>,
    Json(r): Json<Enabled>,
) -> AppResult<StatusCode> {
    sqlx::query("UPDATE users SET daily_summary = $2 WHERE id = $1")
        .bind(user.id)
        .bind(r.enabled)
        .execute(&s.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn set_enabled(
    user: User,
    State(s): State<AppState>,
    Path(kind): Path<String>,
    Json(r): Json<Enabled>,
) -> AppResult<StatusCode> {
    let done = sqlx::query("UPDATE notification_channels SET enabled = $3 WHERE user_id = $1 AND kind = $2")
        .bind(user.id)
        .bind(kind)
        .bind(r.enabled)
        .execute(&s.db)
        .await?;
    if done.rows_affected() == 0 { Err(missing()) } else { Ok(StatusCode::NO_CONTENT) }
}

pub async fn remove(
    user: User,
    State(s): State<AppState>,
    Path(kind): Path<String>,
) -> AppResult<StatusCode> {
    if kind == "email" {
        return Err(AppError::bad("El mail se puede desactivar, pero no borrar."));
    }
    sqlx::query("DELETE FROM notification_channels WHERE user_id = $1 AND kind = $2")
        .bind(user.id)
        .bind(kind)
        .execute(&s.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn test(user: User, State(s): State<AppState>, Path(kind): Path<String>) -> AppResult<StatusCode> {
    if !s.limiter.hit(format!("test:{}", user.id), 5, Duration::from_secs(600)) {
        return Err(AppError::User(
            StatusCode::TOO_MANY_REQUESTS,
            "Demasiadas pruebas. Espera un poco.".into(),
        ));
    }
    let address: Option<String> =
        sqlx::query_scalar("SELECT address FROM notification_channels WHERE user_id = $1 AND kind = $2")
            .bind(user.id)
            .bind(&kind)
            .fetch_optional(&s.db)
            .await?;
    let address = address.ok_or_else(missing)?;
    let notifier = s.notifiers.get(&kind).ok_or_else(missing)?;
    notifier
        .send(&address, &Message::text("Prueba de Wattmarea", "Los avisos de Wattmarea funcionan."))
        .await
        .map_err(|e| {
            tracing::warn!(kind, error = format!("{e:#}"), "prueba de aviso fallida");
            AppError::User(StatusCode::BAD_GATEWAY, "No se pudo enviar. Revisa la configuración.".into())
        })?;
    Ok(StatusCode::NO_CONTENT)
}
