mod assistant;
pub(crate) mod auth;
mod bill;
mod channels;
mod energy;
mod prices;
mod settings;
mod shelly;

use axum::{
    Json, Router,
    extract::{FromRequestParts, State},
    http::{HeaderName, HeaderValue, StatusCode, request::Parts},
    routing::{get, post, put},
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
        .route("/prices/history", get(prices::history))
        .route("/bill", get(bill::get).put(bill::update))
        .route("/energy", get(energy::get))
        .route("/energy/history", get(energy::history))
        .route("/energy/devices", get(energy::devices))
        .route("/energy/standby", get(energy::standby))
        .route("/energy/usage", get(energy::usage))
        .route("/shelly", get(shelly::get))
        .route("/shelly/tariff", put(shelly::put_tariff).delete(shelly::delete_tariff))
        .route("/shelly/meters", post(shelly::add_meter))
        .route("/shelly/meters/test", post(shelly::test_meter))
        .route("/shelly/meters/{id}", put(shelly::update_meter).delete(shelly::remove_meter))
        .route("/assistant", get(assistant::get).put(assistant::update).delete(assistant::clear))
        .route("/assistant/activations", get(assistant::activations))
        .route("/assistant/activations/{id}", put(assistant::label))
        .route("/channels", get(channels::list).post(channels::create))
        .route("/channels/{id}", put(channels::update).delete(channels::remove))
        .route("/channels/{id}/invite", post(channels::invite))
        .route("/channels/{id}/test", post(channels::test))
        .route("/recipients/confirm", post(channels::confirm))
        .route("/recipients/leave", post(channels::leave))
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
