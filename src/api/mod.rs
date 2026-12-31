mod assistant;
pub(crate) mod auth;
mod bill;
mod channels;
mod energy;
mod gateways;
pub mod openapi;
mod prices;
mod settings;
mod shelly;
mod tariff;

use std::time::Duration;

use axum::{
    Json, Router,
    extract::{FromRequestParts, State},
    http::{HeaderName, HeaderValue, StatusCode, request::Parts},
    middleware::from_fn,
    routing::get,
};
use axum_extra::extract::CookieJar;
use serde::Serialize;
use tower_http::{
    limit::RequestBodyLimitLayer,
    services::{ServeDir, ServeFile},
    set_header::SetResponseHeaderLayer,
};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    AppState,
    account::User,
    crypto::hash_token,
    error::{self, AppError, AppResult},
};

pub const SESSION_COOKIE: &str = "wattmarea_session";

/// Handlers that ask for the user require login.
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

/// Counts an expensive action of an account. Over `max` in ten minutes, it is refused.
async fn limit(s: &AppState, user: Uuid, action: &str, max: usize) -> AppResult<()> {
    if s.limiter.hit(&format!("{action}:{user}"), max, Duration::from_secs(600)).await {
        Ok(())
    } else {
        Err(auth::too_many())
    }
}

/// What was just created.
#[derive(Serialize, ToSchema)]
pub struct Created {
    id: Uuid,
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
}

async fn health(State(s): State<AppState>) -> AppResult<Json<Health>> {
    sqlx::query("SELECT 1").execute(&s.db).await?;
    Ok(Json(Health { status: "ok" }))
}

async fn not_found() -> AppError {
    AppError::User(StatusCode::NOT_FOUND, "No existe.".into())
}

/// Every route in `/api`. Those that aren't added here don't exist, so none is left undescribed.
fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(auth::register))
        .routes(routes!(auth::verify))
        .routes(routes!(auth::login))
        .routes(routes!(auth::logout))
        .routes(routes!(auth::forgot))
        .routes(routes!(auth::reset))
        .routes(routes!(auth::change_password))
        .routes(routes!(auth::close_others))
        .routes(routes!(settings::me, settings::update))
        .routes(routes!(prices::get))
        .routes(routes!(prices::history))
        .routes(routes!(bill::get, bill::update))
        .routes(routes!(bill::compare))
        .routes(routes!(tariff::get, tariff::update))
        .routes(routes!(energy::get))
        .routes(routes!(energy::history))
        .routes(routes!(energy::devices))
        .routes(routes!(energy::standby))
        .routes(routes!(energy::power))
        .routes(routes!(energy::usage))
        .routes(routes!(shelly::get))
        .routes(routes!(shelly::put_tariff, shelly::delete_tariff))
        .routes(routes!(shelly::add_meter))
        .routes(routes!(shelly::test_meter))
        .routes(routes!(shelly::discover))
        .routes(routes!(shelly::change_source))
        .routes(routes!(shelly::update_meter, shelly::remove_meter))
        .routes(routes!(gateways::list, gateways::create))
        .routes(routes!(gateways::revoke))
        .routes(routes!(gateways::ingest))
        .routes(routes!(assistant::get, assistant::update, assistant::clear))
        .routes(routes!(assistant::activations))
        .routes(routes!(assistant::label))
        .routes(routes!(channels::list, channels::create))
        .routes(routes!(channels::update, channels::remove))
        .routes(routes!(channels::invite))
        .routes(routes!(channels::test))
        .routes(routes!(channels::confirm))
        .routes(routes!(channels::leave))
}

pub fn router(state: AppState) -> Router {
    let api = routes()
        .split_for_parts()
        .0
        .fallback(not_found)
        .layer(RequestBodyLimitLayer::new(32 * 1024))
        .layer(from_fn(error::uniform))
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
        .layer(header(
            "content-security-policy",
            "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ))
        .layer(header("x-content-type-options", "nosniff"))
        // Links in emails carry a token.
        .layer(header("referrer-policy", "no-referrer"))
        // Browsers remember it: from then on they don't even try http.
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("strict-transport-security"),
            state.config.https().then(|| HeaderValue::from_static("max-age=31536000")),
        ))
        .with_state(state)
}
