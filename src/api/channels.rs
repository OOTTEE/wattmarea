//! An account's notification recipients.

use std::time::Duration;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::{TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::auth;
use crate::{
    AppState,
    account::User,
    crypto,
    error::{AppError, AppResult},
    lang::{Lang, say},
    notify::{Message, Notifier, add_leave_link},
    schema::RecipientKind,
};

const MAX_RECIPIENTS: i64 = 20;
const HOUR: Duration = Duration::from_secs(3600);

#[derive(Serialize, sqlx::FromRow, ToSchema)]
struct Recipient {
    id: Uuid,
    #[schema(value_type = RecipientKind)]
    kind: String,
    name: String,
    /// Email only: a chat's identifier means nothing to anyone.
    email: Option<String>,
    receives_prices: bool,
    receives_spending: bool,
    language: Lang,
    verified: bool,
}

#[derive(Serialize, ToSchema)]
pub struct Channels {
    telegram_available: bool,
    /// How many there can be.
    max: i64,
    recipients: Vec<Recipient>,
}

/// Who receives the notifications.
#[utoipa::path(
    get,
    path = "/channels",
    operation_id = "get_channels",
    tag = "Notifications",
    responses((status = 200, body = Channels)),
)]
pub async fn list(user: User, State(s): State<AppState>) -> AppResult<Json<Channels>> {
    let recipients: Vec<Recipient> = sqlx::query_as(
        "SELECT id, kind, name, CASE WHEN kind = 'email' THEN address END AS email,
                receives_prices, receives_spending, language, verified_at IS NOT NULL AS verified
         FROM notification_channels WHERE user_id = $1 ORDER BY name, id",
    )
    .bind(user.id)
    .fetch_all(&s.db)
    .await?;
    Ok(Json(Channels { telegram_available: s.notifiers.telegram.is_some(), max: MAX_RECIPIENTS, recipients }))
}

fn missing() -> AppError {
    AppError::User(StatusCode::NOT_FOUND, "Ese destinatario no existe.".into())
}

fn clean_name(raw: &str) -> AppResult<String> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(AppError::bad("El nombre debe tener entre 1 y 60 caracteres."));
    }
    Ok(name.to_owned())
}

#[derive(Deserialize, ToSchema)]
pub struct NewRecipient {
    #[schema(value_type = RecipientKind)]
    kind: String,
    name: String,
    email: Option<String>,
    receives_prices: bool,
    receives_spending: bool,
    /// If missing, the one in `Accept-Language`.
    language: Option<Lang>,
}

#[derive(Serialize, ToSchema)]
pub struct NewChannel {
    id: Uuid,
    /// Telegram link for the person to open. Empty if the invitation went by email, and missing if
    /// it wasn't needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    url: Option<Option<String>>,
}

/// Adds a recipient and invites them.
#[utoipa::path(
    post,
    path = "/channels",
    operation_id = "add_channel",
    tag = "Notifications",
    responses((status = 200, body = NewChannel), (status = 429), (status = 502)),
)]
pub async fn create(
    user: User,
    State(s): State<AppState>,
    lang: Lang,
    Json(r): Json<NewRecipient>,
) -> AppResult<Json<NewChannel>> {
    let lang = r.language.unwrap_or(lang);
    let name = clean_name(&r.name)?;
    let address = match r.kind.as_str() {
        "email" => Some(auth::clean_email(r.email.as_deref().unwrap_or_default())?),
        "telegram" if s.notifiers.telegram.is_some() => None,
        "telegram" => return Err(AppError::bad("Telegram no está configurado en este servidor.")),
        _ => return Err(AppError::bad("Ese tipo de aviso no existe.")),
    };
    // The account's own email was already confirmed at sign-up.
    let verified = address.as_deref() == Some(user.email.as_str());
    let mut tx = s.db.begin().await?;
    // Locks the account so that two simultaneous additions can't exceed the maximum.
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE").bind(user.id).execute(&mut *tx).await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM notification_channels WHERE user_id = $1")
        .bind(user.id)
        .fetch_one(&mut *tx)
        .await?;
    if count >= MAX_RECIPIENTS {
        return Err(AppError::bad(format!("El máximo es {MAX_RECIPIENTS} destinatarios.")));
    }
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO notification_channels
           (user_id, kind, name, address, receives_prices, receives_spending, language, verified_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, CASE WHEN $8 THEN now() END)
         ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(user.id)
    .bind(&r.kind)
    .bind(name)
    .bind(&address)
    .bind(r.receives_prices)
    .bind(r.receives_spending)
    .bind(lang)
    .bind(verified)
    .fetch_optional(&mut *tx)
    .await?;
    let id = id.ok_or_else(|| AppError::bad("Ese mail ya está en la lista."))?;
    tx.commit().await?;
    if verified {
        return Ok(Json(NewChannel { id, url: None }));
    }
    let url = invite_to(&s, &user, id, address.as_deref(), lang).await?;
    Ok(Json(NewChannel { id, url: Some(url) }))
}

/// Creates an invitation. For Telegram it returns the link; for email, it sends it.
async fn invite_to(
    s: &AppState,
    user: &User,
    id: Uuid,
    email: Option<&str>,
    lang: Lang,
) -> AppResult<Option<String>> {
    let allowed = s.limiter.hit(&format!("invite:{}", user.id), 20, HOUR).await
        && match email {
            Some(e) => s.limiter.hit(&format!("invite-to:{e}"), 3, HOUR).await,
            None => true,
        };
    if !allowed {
        return Err(AppError::User(
            StatusCode::TOO_MANY_REQUESTS,
            "Demasiadas invitaciones. Prueba dentro de una hora.".into(),
        ));
    }
    let (token, hash) = crypto::new_token();
    let mut tx = s.db.begin().await?;
    sqlx::query("DELETE FROM recipient_invites WHERE channel_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO recipient_invites (token_hash, channel_id, expires_at) VALUES ($1, $2, $3)")
        .bind(hash)
        .bind(id)
        .bind(Utc::now() + TimeDelta::days(3))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let Some(email) = email else {
        let tg = s.notifiers.telegram.as_ref().ok_or_else(missing)?;
        return Ok(Some(format!("https://t.me/{}?start={token}", tg.username().await?)));
    };
    // Without the name typed by the user: it could be used to send text to strangers.
    let body = say!(
        lang,
        "{} quiere que recibas avisos de Wattmarea sobre el precio de la luz.\n\nPara aceptar, abre este enlace (caduca en 3 días):\n\n{}\n\nSi no te interesa, ignora este mensaje y no recibirás nada más.",
        "{} wants you to get Wattmarea notifications about the electricity price.\n\nTo accept, open this link (it expires in 3 days):\n\n{}\n\nIf you aren't interested, ignore this message and you won't get anything else.",
        user.email,
        auth::link(s, "confirmar", &token)
    );
    let subject =
        say!(lang, "Invitación a los avisos de Wattmarea", "Invitation to the Wattmarea notifications");
    let msg = Message::text(&subject, body);
    s.notifiers.email.send(email, &msg).await.map_err(|e| {
        tracing::warn!(error = format!("{e:#}"), "invitation not sent");
        AppError::User(StatusCode::BAD_GATEWAY, "No se pudo enviar la invitación. Reinténtalo.".into())
    })?;
    Ok(None)
}

#[derive(sqlx::FromRow)]
struct Found {
    kind: String,
    address: Option<String>,
    language: Lang,
    verified: bool,
}

/// Only if it belongs to this account.
async fn find(s: &AppState, user: &User, id: Uuid) -> AppResult<Found> {
    sqlx::query_as(
        "SELECT kind, address, language, verified_at IS NOT NULL AS verified FROM notification_channels
         WHERE id = $1 AND user_id = $2",
    )
    .bind(id)
    .bind(user.id)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(missing)
}

#[derive(Serialize, ToSchema)]
pub struct Invitation {
    /// Telegram link. Empty if the invitation went by email.
    url: Option<String>,
}

/// Invites a recipient again.
#[utoipa::path(
    post,
    path = "/channels/{id}/invite",
    operation_id = "invite_channel",
    tag = "Notifications",
    params(("id" = Uuid, Path, description = "Recipient")),
    responses((status = 200, body = Invitation), (status = 404), (status = 429), (status = 502)),
)]
pub async fn invite(
    user: User,
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
) -> AppResult<Json<Invitation>> {
    let found = find(&s, &user, id).await?;
    if found.verified {
        return Err(AppError::bad("Ya está confirmado."));
    }
    let url = invite_to(&s, &user, id, found.address.as_deref(), found.language).await?;
    Ok(Json(Invitation { url }))
}

#[derive(Deserialize, ToSchema)]
#[schema(as = RecipientPreferences)]
pub struct Preferences {
    name: String,
    receives_prices: bool,
    receives_spending: bool,
    /// If missing, it doesn't change.
    language: Option<Lang>,
}

/// Changes the name of a recipient, what they receive and in which language.
#[utoipa::path(
    put,
    path = "/channels/{id}",
    operation_id = "update_channel",
    tag = "Notifications",
    params(("id" = Uuid, Path, description = "Recipient")),
    responses((status = 204), (status = 404)),
)]
pub async fn update(
    user: User,
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
    Json(r): Json<Preferences>,
) -> AppResult<StatusCode> {
    let done = sqlx::query(
        "UPDATE notification_channels SET name = $3, receives_prices = $4, receives_spending = $5,
                language = COALESCE($6, language)
         WHERE id = $1 AND user_id = $2",
    )
    .bind(id)
    .bind(user.id)
    .bind(clean_name(&r.name)?)
    .bind(r.receives_prices)
    .bind(r.receives_spending)
    .bind(r.language)
    .execute(&s.db)
    .await?;
    if done.rows_affected() == 0 { Err(missing()) } else { Ok(StatusCode::NO_CONTENT) }
}

/// Removes a recipient.
#[utoipa::path(
    delete,
    path = "/channels/{id}",
    operation_id = "remove_channel",
    tag = "Notifications",
    params(("id" = Uuid, Path, description = "Recipient")),
    responses((status = 204), (status = 404)),
)]
pub async fn remove(user: User, State(s): State<AppState>, Path(id): Path<Uuid>) -> AppResult<StatusCode> {
    let done = sqlx::query("DELETE FROM notification_channels WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user.id)
        .execute(&s.db)
        .await?;
    if done.rows_affected() == 0 { Err(missing()) } else { Ok(StatusCode::NO_CONTENT) }
}

/// Sends a test message.
#[utoipa::path(
    post,
    path = "/channels/{id}/test",
    operation_id = "test_channel",
    tag = "Notifications",
    params(("id" = Uuid, Path, description = "Recipient")),
    responses((status = 204), (status = 404), (status = 429), (status = 502)),
)]
pub async fn test(user: User, State(s): State<AppState>, Path(id): Path<Uuid>) -> AppResult<StatusCode> {
    let Found { kind, address, language: lang, verified } = find(&s, &user, id).await?;
    let address = address.filter(|_| verified).ok_or_else(|| AppError::bad("Todavía no ha confirmado."))?;
    if !s.limiter.hit(&format!("test:{}", user.id), 5, Duration::from_secs(600)).await {
        return Err(AppError::User(
            StatusCode::TOO_MANY_REQUESTS,
            "Demasiadas pruebas. Espera un poco.".into(),
        ));
    }
    let notifier = s.notifiers.get(&kind).ok_or_else(missing)?;
    let mut message = Message::text(
        &say!(lang, "Prueba de Wattmarea", "Wattmarea test"),
        say!(lang, "Los avisos de Wattmarea funcionan.", "Wattmarea notifications work."),
    );
    add_leave_link(&s, &kind, id, lang, &mut message);
    notifier.send(&address, &message).await.map_err(|e| {
        tracing::warn!(kind, error = format!("{e:#}"), "test notification failed");
        AppError::User(StatusCode::BAD_GATEWAY, "No se pudo enviar. Revisa la configuración.".into())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Public: the invited person accepts from the link in the email.
#[utoipa::path(
    post,
    path = "/recipients/confirm",
    operation_id = "confirm_recipient",
    tag = "Notifications",
    responses((status = 204)),
    security(()),
)]
pub async fn confirm(State(s): State<AppState>, Json(t): Json<auth::TokenOnly>) -> AppResult<StatusCode> {
    let done = sqlx::query(
        "WITH i AS (DELETE FROM recipient_invites WHERE token_hash = $1 AND expires_at > now()
                      AND channel_id IN (SELECT id FROM notification_channels WHERE kind = 'email')
                    RETURNING channel_id)
         UPDATE notification_channels c SET verified_at = now() FROM i WHERE c.id = i.channel_id",
    )
    .bind(crypto::hash_token(&t.token))
    .execute(&s.db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::bad("El enlace no es válido o ha caducado."));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Public: unsubscribe from the link in every email. Repeating it isn't an error.
#[utoipa::path(
    post,
    path = "/recipients/leave",
    operation_id = "leave_recipient",
    tag = "Notifications",
    responses((status = 204)),
    security(()),
)]
pub async fn leave(State(s): State<AppState>, Json(t): Json<auth::TokenOnly>) -> AppResult<StatusCode> {
    let id = crypto::check_leave_token(&s.config.app_secret, &t.token)
        .ok_or_else(|| AppError::bad("El enlace no es válido."))?;
    sqlx::query("DELETE FROM notification_channels WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(StatusCode::NO_CONTENT)
}
