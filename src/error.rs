use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

#[derive(Debug)]
pub enum AppError {
    /// Error que puede leer el usuario.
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

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, msg) = match self {
            Self::User(s, m) => (s, m),
            Self::Internal(e) => {
                tracing::error!(error = format!("{e:#}"), "error interno");
                (StatusCode::INTERNAL_SERVER_ERROR, "Error interno. Inténtalo de nuevo.".into())
            }
        };
        (status, Json(json!({ "error": msg }))).into_response()
    }
}
