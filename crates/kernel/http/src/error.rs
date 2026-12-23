use std::fmt::Display;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use mydia_core::error::{Classify, ErrorKind};
use serde_json::json;

/// JSON error returned by every API handler.
#[derive(Debug, Clone)]
pub struct ApiError {
    pub kind: ErrorKind,
    pub code: &'static str,
    pub message: String,
    /// The error type this came from (`mydia_library.LibraryError`), the
    /// error tracker's exception name for an internal error.
    pub exception: Option<String>,
}

impl ApiError {
    pub fn new(kind: ErrorKind, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            code,
            message: message.into(),
            exception: None,
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound, "not_found", message)
    }
}

impl<E: Classify + Display> From<E> for ApiError {
    fn from(e: E) -> Self {
        let kind = e.kind();
        let mut error = Self::new(kind, code_for(kind), e.to_string());
        error.exception = Some(exception_name::<E>());
        error
    }
}

/// `<crate>.<Type>` of `E` (`mydia_library::error::LibraryError` becomes
/// `mydia_library.LibraryError`): the stand-in for an Elixir exception's
/// module name, stable per error type so occurrences group by it.
fn exception_name<E>() -> String {
    let full = std::any::type_name::<E>();
    let path = full.split('<').next().unwrap_or(full);
    let first = path.split("::").next().unwrap_or(path);
    match path.rsplit("::").next() {
        Some(last) if last != first => format!("{first}.{last}"),
        _ => first.to_owned(),
    }
}

fn code_for(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::NotFound => "not_found",
        ErrorKind::Invalid => "invalid",
        ErrorKind::Unauthorized => "unauthorized",
        ErrorKind::Forbidden => "forbidden",
        ErrorKind::Conflict => "conflict",
        ErrorKind::Unavailable => "unavailable",
        ErrorKind::Internal => "internal",
    }
}

fn status_for(kind: ErrorKind) -> StatusCode {
    match kind {
        ErrorKind::NotFound => StatusCode::NOT_FOUND,
        ErrorKind::Invalid => StatusCode::UNPROCESSABLE_ENTITY,
        ErrorKind::Unauthorized => StatusCode::UNAUTHORIZED,
        ErrorKind::Forbidden => StatusCode::FORBIDDEN,
        ErrorKind::Conflict => StatusCode::CONFLICT,
        ErrorKind::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        ErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// The real message of an internal (`500`) [`ApiError`], attached to the
/// response only for server-side error tracking and never sent to the client.
#[derive(Debug, Clone)]
pub struct InternalErrorDetail {
    pub message: String,
    /// The exception name the error tracker groups it under; `None` for a
    /// `500` that did not come from a typed error.
    pub exception: Option<String>,
}

impl InternalErrorDetail {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exception: None,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let message = if self.kind == ErrorKind::Internal {
            tracing::error!(code = self.code, message = %self.message, "internal error");
            "internal error".to_owned()
        } else {
            self.message.clone()
        };
        let detail = (self.kind == ErrorKind::Internal).then_some(InternalErrorDetail {
            message: self.message,
            exception: self.exception,
        });
        let body = json!({ "error": { "code": self.code, "message": message } });
        let mut response = (status_for(self.kind), Json(body)).into_response();
        if let Some(detail) = detail {
            response.extensions_mut().insert(detail);
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Sample;

    impl Display for Sample {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("database exploded")
        }
    }

    impl Classify for Sample {
        fn kind(&self) -> ErrorKind {
            ErrorKind::Internal
        }
    }

    #[test]
    fn a_typed_internal_error_carries_its_exception_name_to_the_response() {
        let response = ApiError::from(Sample).into_response();
        let detail = response
            .extensions()
            .get::<InternalErrorDetail>()
            .expect("detail");
        assert_eq!(detail.message, "database exploded");
        assert_eq!(
            detail.exception.as_deref(),
            Some("mydia_http.Sample"),
            "<crate>.<Type>"
        );
        // A hand-built error has no type to name.
        let response = ApiError::new(ErrorKind::Internal, "x", "boom").into_response();
        assert_eq!(
            response
                .extensions()
                .get::<InternalErrorDetail>()
                .and_then(|d| d.exception.clone()),
            None
        );
    }

    #[test]
    fn exception_names_drop_the_module_path_and_generics() {
        assert_eq!(exception_name::<Vec<String>>(), "alloc.Vec");
        assert_eq!(exception_name::<std::io::Error>(), "std.Error");
    }
}
