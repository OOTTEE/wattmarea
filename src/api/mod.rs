mod auth;
mod channels;
mod energy;
mod prices;
mod settings;
mod shelly;

use axum::{
    Json, Router,
    extract::{FromRequestParts, State},
    http::{HeaderName, HeaderValue, StatusCode, request::Parts},
    routing::{delete, get, post, put},
};
use axum_extra::extract::CookieJar;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tower_http::{
    limit::RequestBodyLimitLayer,
    services::{ServeDir, ServeFile},
    set_header::SetResponseHeaderLayer,
};
use uuid::Uuid;

use crate::{
    AppState,
    crypto::hash_token,
    error::{AppError, AppResult},
    prices::{Zone, tax_factor},
};

pub const SESSION_COOKIE: &str = "wattmarea_session";

/// Usuario de la sesión. Los manejadores que lo piden exigen login.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub zone: String,
    pub electricity_tax_pct: Decimal,
    pub vat_pct: Decimal,
}

impl User {
    pub fn zone(&self) -> &'static Zone {
        crate::jobs::zone_of(&self.zone)
    }
    pub fn factor(&self) -> Decimal {
        tax_factor(self.electricity_tax_pct, self.vat_pct)
    }
}

impl FromRequestParts<AppState> for User {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, AppError> {
        let denied = || AppError::User(StatusCode::UNAUTHORIZED, "Inicia sesión.".into());
        let jar = CookieJar::from_headers(&parts.headers);
        let token = jar.get(SESSION_COOKIE).ok_or_else(denied)?.value();
        sqlx::query_as(
            "SELECT u.id, u.email, u.zone, u.electricity_tax_pct, u.vat_pct
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = $1 AND s.expires_at > now()",
        )
        .bind(hash_token(token))
        .fetch_optional(&s.db)
        .await?
        .ok_or_else(denied)
    }
}

async fn health(State(s): State<AppState>) -> AppResult<Json<Value>> {
    sqlx::query("SELECT 1").execute(&s.db).await?;
    Ok(Json(json!({ "status": "ok" })))
}

async fn not_found() -> AppError {
    AppError::User(StatusCode::NOT_FOUND, "No existe.".into())
}

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/auth/register", post(auth::register))
        .route("/auth/verify", post(auth::verify))
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/forgot", post(auth::forgot))
        .route("/auth/reset", post(auth::reset))
        .route("/me", get(settings::me).put(settings::update))
        .route("/prices", get(prices::get))
        .route("/energy", get(energy::get))
        .route("/shelly", get(shelly::get))
        .route("/shelly/tariff", put(shelly::put_tariff).delete(shelly::delete_tariff))
        .route("/shelly/meter/test", post(shelly::test_meter))
        .route("/shelly/meter", put(shelly::put_meter).delete(shelly::delete_meter))
        .route("/channels", get(channels::list))
        .route("/me/summary", put(channels::set_summary))
        .route("/channels/telegram/link", post(channels::telegram_link))
        .route("/channels/{kind}", delete(channels::remove).put(channels::set_enabled))
        .route("/channels/{kind}/test", post(channels::test))
        .fallback(not_found)
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("cache-control"),
            HeaderValue::from_static("no-store"),
        ));

    let web = ServeDir::new(&state.config.web_dir)
        .fallback(ServeFile::new(state.config.web_dir.join("index.html")));
    let header = |name, value| {
        SetResponseHeaderLayer::overriding(HeaderName::from_static(name), HeaderValue::from_static(value))
    };

    Router::new()
        .route("/health", get(health))
        .nest("/api", api)
        .fallback_service(web)
        .layer(RequestBodyLimitLayer::new(32 * 1024))
        .layer(header(
            "content-security-policy",
            "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ))
        .layer(header("x-content-type-options", "nosniff"))
        // Los enlaces de los mails llevan un token.
        .layer(header("referrer-policy", "no-referrer"))
        .with_state(state)
}
