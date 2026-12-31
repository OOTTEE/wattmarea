use std::{convert::Infallible, net::SocketAddr, time::Duration};

use axum::{
    Json,
    extract::{ConnectInfo, FromRequestParts, State},
    http::{StatusCode, request::Parts},
};
use axum_extra::extract::{
    CookieJar,
    cookie::{Cookie, SameSite},
};
use chrono::{TimeDelta, Utc};
use lettre::Address;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::SESSION_COOKIE;
use crate::{
    AppState,
    account::User,
    crypto,
    error::{AppError, AppResult},
    lang::{Lang, say},
    notify::{Message, Notifier},
};

const SESSION_DAYS: i64 = 30;
const HOUR: Duration = Duration::from_secs(3600);

pub struct ClientIp(String);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, Infallible> {
        // The last value is the one our proxy adds; the client can make up the earlier ones.
        let forwarded = s
            .config
            .trust_proxy
            .then(|| parts.headers.get_all("x-forwarded-for").iter().next_back())
            .flatten()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
            .map(|v| v.trim().to_owned());
        let direct = || parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_string());
        Ok(Self(forwarded.or_else(direct).unwrap_or_default()))
    }
}

#[derive(Deserialize, ToSchema)]
pub struct Credentials {
    email: String,
    password: String,
}

#[derive(Deserialize, ToSchema)]
pub struct EmailOnly {
    email: String,
}

#[derive(Deserialize, ToSchema)]
pub struct TokenOnly {
    pub token: String,
}

#[derive(Deserialize, ToSchema)]
#[schema(as = PasswordReset)]
pub struct Reset {
    token: String,
    password: String,
}

#[derive(Deserialize, ToSchema)]
pub struct PasswordChange {
    current: String,
    password: String,
}

#[derive(Serialize, ToSchema)]
pub struct ClosedSessions {
    closed: u64,
}

pub fn clean_email(raw: &str) -> AppResult<String> {
    let email = raw.trim().to_lowercase();
    if email.len() > 254 || email.parse::<Address>().is_err() {
        return Err(AppError::bad("El mail no es válido."));
    }
    Ok(email)
}

fn check_password(p: &str) -> AppResult<()> {
    if p.chars().count() < 10 {
        return Err(AppError::bad("La contraseña debe tener al menos 10 caracteres."));
    }
    if p.len() > 200 {
        return Err(AppError::bad("La contraseña es demasiado larga."));
    }
    Ok(())
}

pub(super) fn too_many() -> AppError {
    AppError::User(StatusCode::TOO_MANY_REQUESTS, "Demasiados intentos. Espera un poco.".into())
}

async fn limit_mail(s: &AppState, ip: &str, email: &str) -> AppResult<()> {
    if s.limiter.hit(&format!("mail-ip:{ip}"), 20, HOUR).await
        && s.limiter.hit(&format!("mail:{email}"), 4, HOUR).await
    {
        Ok(())
    } else {
        Err(too_many())
    }
}

/// In the background: the response time doesn't reveal whether the account exists.
fn send_mail(s: &AppState, to: String, subject: String, body: String) {
    let s = s.clone();
    tokio::spawn(async move {
        if let Err(e) = s.notifiers.email.send(&to, &Message::text(&subject, body)).await {
            tracing::error!(error = format!("{e:#}"), "could not send the account email");
        }
    });
}

/// The token goes after `#`, so it doesn't reach server or proxy logs.
pub fn link(s: &AppState, page: &str, token: &str) -> String {
    format!("{}/#/{page}?token={token}", s.config.public_url.as_str().trim_end_matches('/'))
}

async fn store_token(
    s: &AppState,
    kind: &str,
    email: &str,
    password_hash: Option<String>,
    ttl: TimeDelta,
) -> AppResult<String> {
    let (token, hash) = crypto::new_token();
    sqlx::query(
        "INSERT INTO email_tokens (token_hash, kind, email, password_hash, expires_at) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(hash)
    .bind(kind)
    .bind(email)
    .bind(password_hash)
    .bind(Utc::now() + ttl)
    .execute(&s.db)
    .await?;
    Ok(token)
}

async fn exists(s: &AppState, email: &str) -> AppResult<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE email = $1)")
        .bind(email)
        .fetch_one(&s.db)
        .await?)
}

/// Requests an account. The link that creates it goes by email.
#[utoipa::path(
    post,
    path = "/auth/register",
    operation_id = "register",
    tag = "Account",
    responses((status = 202), (status = 403), (status = 429)),
    security(()),
)]
pub async fn register(
    State(s): State<AppState>,
    ClientIp(ip): ClientIp,
    lang: Lang,
    Json(c): Json<Credentials>,
) -> AppResult<StatusCode> {
    if !s.config.accepts_accounts() {
        return Err(AppError::User(StatusCode::FORBIDDEN, "El registro está cerrado.".into()));
    }
    let email = clean_email(&c.email)?;
    check_password(&c.password)?;
    limit_mail(&s, &ip, &email).await?;
    let hash = crypto::hash_password(c.password).await?;
    if exists(&s, &email).await? {
        let url = s.config.public_url.to_string();
        send_mail(
            &s,
            email,
            say!(lang, "Ya tienes una cuenta en Wattmarea", "You already have a Wattmarea account"),
            say!(
                lang,
                "Alguien ha intentado registrarse con este mail, pero ya tienes una cuenta.\n\nEntra o recupera la contraseña en {url}\n\nSi no has sido tú, ignora este mensaje.",
                "Someone has tried to sign up with this email, but you already have an account.\n\nSign in or recover your password at {url}\n\nIf it wasn't you, ignore this message."
            ),
        );
    } else {
        let token = store_token(&s, "verify", &email, Some(hash), TimeDelta::hours(24)).await?;
        let url = link(&s, "verificar", &token);
        send_mail(
            &s,
            email,
            say!(lang, "Confirma tu cuenta de Wattmarea", "Confirm your Wattmarea account"),
            say!(
                lang,
                "Abre este enlace para crear tu cuenta (caduca en 24 horas):\n\n{url}\n\nSi no te has registrado, no lo abras.",
                "Open this link to create your account (it expires in 24 hours):\n\n{url}\n\nIf you haven't signed up, don't open it."
            ),
        );
    }
    Ok(StatusCode::ACCEPTED)
}

/// Creates the account with the token in the email.
#[utoipa::path(
    post,
    path = "/auth/verify",
    operation_id = "verify_account",
    tag = "Account",
    responses((status = 204)),
    security(()),
)]
pub async fn verify(
    State(s): State<AppState>,
    lang: Lang,
    Json(t): Json<TokenOnly>,
) -> AppResult<StatusCode> {
    let mut tx = s.db.begin().await?;
    let row: Option<(String, String)> = sqlx::query_as(
        "DELETE FROM email_tokens WHERE token_hash = $1 AND kind = 'verify' AND expires_at > now()
         RETURNING email, password_hash",
    )
    .bind(crypto::hash_token(&t.token))
    .fetch_optional(&mut *tx)
    .await?;
    let invalid = || AppError::bad("El enlace no es válido o ha caducado.");
    let (email, hash) = row.ok_or_else(invalid)?;
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO users (email, password_hash) VALUES ($1, $2) ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(&email)
    .bind(hash)
    .fetch_optional(&mut *tx)
    .await?;
    let id = id.ok_or_else(invalid)?;
    sqlx::query(
        "INSERT INTO notification_channels (user_id, kind, name, address, language, verified_at)
         VALUES ($1, 'email', $2, $3, $4, now())",
    )
    .bind(id)
    .bind(say!(lang, "Mi mail", "My email"))
    .bind(&email)
    .bind(lang)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM email_tokens WHERE email = $1 AND kind = 'verify'")
        .bind(&email)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

fn cookie(s: &AppState, value: String) -> Cookie<'static> {
    Cookie::build((SESSION_COOKIE, value))
        .path("/")
        .http_only(true)
        .secure(s.config.https())
        .same_site(SameSite::Lax)
        .build()
}

/// Opens a session, in the `wattmarea_session` cookie.
#[utoipa::path(
    post,
    path = "/auth/login",
    operation_id = "login",
    tag = "Account",
    responses((status = 204), (status = 429)),
    security(()),
)]
pub async fn login(
    State(s): State<AppState>,
    ClientIp(ip): ClientIp,
    jar: CookieJar,
    Json(c): Json<Credentials>,
) -> AppResult<(CookieJar, StatusCode)> {
    let email = c.email.trim().to_lowercase();
    if email.len() > 254 || c.password.len() > 200 {
        return Err(AppError::bad("Mail o contraseña incorrectos."));
    }
    let window = Duration::from_secs(900);
    let key = format!("login:{ip}:{email}");
    if !s.limiter.hit(&format!("login-ip:{ip}"), 50, window).await || !s.limiter.hit(&key, 6, window).await {
        return Err(too_many());
    }
    let row: Option<(Uuid, String)> = sqlx::query_as("SELECT id, password_hash FROM users WHERE email = $1")
        .bind(&email)
        .fetch_optional(&s.db)
        .await?;
    let (id, hash) = row.unzip();
    let ok = crypto::verify_password(c.password, hash).await?;
    let Some(id) = id.filter(|_| ok) else {
        return Err(AppError::bad("Mail o contraseña incorrectos."));
    };
    s.limiter.clear(&key).await;
    let (token, hash) = crypto::new_token();
    sqlx::query("INSERT INTO sessions (token_hash, user_id, expires_at) VALUES ($1, $2, $3)")
        .bind(hash)
        .bind(id)
        .bind(Utc::now() + TimeDelta::days(SESSION_DAYS))
        .execute(&s.db)
        .await?;
    let mut c = cookie(&s, token);
    c.make_permanent();
    Ok((jar.add(c), StatusCode::NO_CONTENT))
}

/// Closes the session, if there is one.
#[utoipa::path(
    post,
    path = "/auth/logout",
    operation_id = "logout",
    tag = "Account",
    responses((status = 204)),
    security(()),
)]
pub async fn logout(State(s): State<AppState>, jar: CookieJar) -> AppResult<(CookieJar, StatusCode)> {
    if let Some(c) = jar.get(SESSION_COOKIE) {
        sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
            .bind(crypto::hash_token(c.value()))
            .execute(&s.db)
            .await?;
    }
    let gone = cookie(&s, String::new());
    Ok((jar.remove(gone), StatusCode::NO_CONTENT))
}

/// Asks for a link to change the password. It answers the same if the account does not exist.
#[utoipa::path(
    post,
    path = "/auth/forgot",
    operation_id = "forgot_password",
    tag = "Account",
    responses((status = 202), (status = 429)),
    security(()),
)]
pub async fn forgot(
    State(s): State<AppState>,
    ClientIp(ip): ClientIp,
    lang: Lang,
    Json(r): Json<EmailOnly>,
) -> AppResult<StatusCode> {
    let email = clean_email(&r.email)?;
    limit_mail(&s, &ip, &email).await?;
    if exists(&s, &email).await? {
        let token = store_token(&s, "reset", &email, None, TimeDelta::hours(1)).await?;
        let url = link(&s, "restablecer", &token);
        send_mail(
            &s,
            email,
            say!(lang, "Cambia tu contraseña de Wattmarea", "Change your Wattmarea password"),
            say!(
                lang,
                "Abre este enlace para elegir otra contraseña (caduca en 1 hora):\n\n{url}\n\nSi no lo has pedido, ignora este mensaje.",
                "Open this link to choose another password (it expires in 1 hour):\n\n{url}\n\nIf you haven't asked for it, ignore this message."
            ),
        );
    }
    Ok(StatusCode::ACCEPTED)
}

/// Changes the password with the token in the email and closes every session.
#[utoipa::path(
    post,
    path = "/auth/reset",
    operation_id = "reset_password",
    tag = "Account",
    responses((status = 204)),
    security(()),
)]
pub async fn reset(State(s): State<AppState>, Json(r): Json<Reset>) -> AppResult<StatusCode> {
    check_password(&r.password)?;
    let token = crypto::hash_token(&r.token);
    let invalid = || AppError::bad("El enlace no es válido o ha caducado.");
    // Checked before computing the hash, which is expensive.
    let valid: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM email_tokens WHERE token_hash = $1 AND kind = 'reset' AND expires_at > now())",
    )
    .bind(&token)
    .fetch_one(&s.db)
    .await?;
    if !valid {
        return Err(invalid());
    }
    let hash = crypto::hash_password(r.password).await?;
    let mut tx = s.db.begin().await?;
    let email: Option<String> = sqlx::query_scalar(
        "DELETE FROM email_tokens WHERE token_hash = $1 AND kind = 'reset' AND expires_at > now() RETURNING email",
    )
    .bind(&token)
    .fetch_optional(&mut *tx)
    .await?;
    let email = email.ok_or_else(invalid)?;
    // Closes the open sessions and voids the other links.
    sqlx::query("DELETE FROM email_tokens WHERE email = $1 AND kind = 'reset'")
        .bind(&email)
        .execute(&mut *tx)
        .await?;
    let id: Uuid = sqlx::query_scalar("UPDATE users SET password_hash = $2 WHERE email = $1 RETURNING id")
        .bind(&email)
        .bind(hash)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM sessions WHERE user_id = $1").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Hash of the session that makes the request. `User` has already checked that it is open.
fn this_session(jar: &CookieJar) -> Vec<u8> {
    crypto::hash_token(jar.get(SESSION_COOKIE).map(Cookie::value).unwrap_or_default())
}

/// Changes the password and closes the other sessions.
#[utoipa::path(
    put,
    path = "/me/password",
    operation_id = "change_password",
    tag = "Account",
    responses((status = 204), (status = 429)),
)]
pub async fn change_password(
    user: User,
    State(s): State<AppState>,
    jar: CookieJar,
    lang: Lang,
    Json(r): Json<PasswordChange>,
) -> AppResult<StatusCode> {
    let wrong = || AppError::bad("La contraseña actual no es correcta.");
    check_password(&r.password)?;
    if r.current.len() > 200 {
        return Err(wrong());
    }
    // A session left open must not serve to guess the password.
    let key = format!("password:{}", user.id);
    if !s.limiter.hit(&key, 6, Duration::from_secs(900)).await {
        return Err(too_many());
    }
    let old: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1")
        .bind(user.id)
        .fetch_one(&s.db)
        .await?;
    if !crypto::verify_password(r.current, Some(old.clone())).await? {
        return Err(wrong());
    }
    let hash = crypto::hash_password(r.password).await?;
    let mut tx = s.db.begin().await?;
    // If it was changed meanwhile, the current one is no longer the one that was checked.
    let changed = sqlx::query("UPDATE users SET password_hash = $3 WHERE id = $1 AND password_hash = $2")
        .bind(user.id)
        .bind(old)
        .bind(hash)
        .execute(&mut *tx)
        .await?;
    if changed.rows_affected() == 0 {
        return Err(wrong());
    }
    sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND token_hash <> $2")
        .bind(user.id)
        .bind(this_session(&jar))
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM email_tokens WHERE email = $1 AND kind = 'reset'")
        .bind(&user.email)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    s.limiter.clear(&key).await;
    let url = s.config.public_url.to_string();
    send_mail(
        &s,
        user.email,
        say!(lang, "Se ha cambiado tu contraseña de Wattmarea", "Your Wattmarea password has been changed"),
        say!(
            lang,
            "La contraseña de tu cuenta se ha cambiado desde Ajustes y se han cerrado las demás sesiones.\n\nSi no has sido tú, abre {url} y elige «Recuperar contraseña» para poner otra: también cerrará todas las sesiones.",
            "The password of your account has been changed from Settings and the other sessions have been closed.\n\nIf it wasn't you, open {url} and choose “Recover password” to set another one: it will also close every session."
        ),
    );
    Ok(StatusCode::NO_CONTENT)
}

/// Closes every session of the account except the one that asks for it.
#[utoipa::path(
    delete,
    path = "/me/sessions",
    operation_id = "close_other_sessions",
    tag = "Account",
    responses((status = 200, body = ClosedSessions)),
)]
pub async fn close_others(
    user: User,
    State(s): State<AppState>,
    jar: CookieJar,
) -> AppResult<Json<ClosedSessions>> {
    let open: Vec<bool> = sqlx::query_scalar(
        "DELETE FROM sessions WHERE user_id = $1 AND token_hash <> $2 RETURNING expires_at > now()",
    )
    .bind(user.id)
    .bind(this_session(&jar))
    .fetch_all(&s.db)
    .await?;
    // The expired ones that haven't been cleaned up yet weren't open.
    Ok(Json(ClosedSessions { closed: open.into_iter().filter(|o| *o).count() as u64 }))
}
