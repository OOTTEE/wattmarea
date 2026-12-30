use axum::{
    Json,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use utoipa::ToSchema;

use crate::lang::Lang;

/// Body of every error.
#[derive(Serialize, ToSchema)]
#[schema(as = Error)]
pub struct ErrorBody {
    /// For the user to read. In Spanish, or in English if `Accept-Language` asks for it.
    error: String,
}

/// Travels with the response so that `uniform` can translate the message.
#[derive(Clone)]
struct Message(String);

#[derive(Debug)]
pub enum AppError {
    /// An error the user may read.
    User(StatusCode, String),
    Internal(anyhow::Error),
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    pub fn bad(msg: impl Into<String>) -> Self {
        Self::User(StatusCode::BAD_REQUEST, msg.into())
    }
}

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(e: E) -> Self {
        Self::Internal(e.into())
    }
}

/// Errors from the framework (malformed body, invalid parameter, wrong method...) come as text in
/// English. It gives them the format of the others; the technical detail doesn't reach the user.
/// It also puts every message in the language of the request.
pub async fn uniform(req: Request, next: Next) -> Response {
    let lang = Lang::of(req.headers());
    let mut res = next.run(req).await;
    let status = res.status();
    if let Some(Message(msg)) = res.extensions_mut().remove() {
        return (status, body(&lang.text(&msg))).into_response();
    }
    let json = HeaderValue::from_static("application/json");
    let ours = res.headers().get(header::CONTENT_TYPE) == Some(&json);
    if ours || !(status.is_client_error() || status.is_server_error()) {
        return res;
    }
    let msg = match status {
        StatusCode::METHOD_NOT_ALLOWED => "Esa acción no existe.",
        StatusCode::PAYLOAD_TOO_LARGE => "Has enviado demasiados datos.",
        s if s.is_client_error() => "Los datos enviados no son válidos. Revísalos.",
        _ => INTERNAL,
    };
    let (mut parts, _) = res.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.remove(header::CONTENT_TYPE);
    (parts, body(&lang.text(msg))).into_response()
}

fn body(msg: &str) -> Json<ErrorBody> {
    Json(ErrorBody { error: msg.into() })
}

const INTERNAL: &str = "Error interno. Inténtalo de nuevo.";

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, msg) = match self {
            Self::User(s, m) => (s, m),
            Self::Internal(e) => {
                tracing::error!(error = format!("{e:#}"), "internal error");
                (StatusCode::INTERNAL_SERVER_ERROR, INTERNAL.into())
            }
        };
        let mut res = (status, body(&msg)).into_response();
        res.extensions_mut().insert(Message(msg));
        res
    }
}
