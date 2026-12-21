use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;

use iceage_core::security::redact_secrets;
use iceage_core::IceAgeError;

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
}

#[derive(Serialize)]
struct ErrorBody {
    error: String,
    code: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: impl Into<String>, message: impl AsRef<str>) -> Self {
        Self {
            status,
            code: code.into(),
            message: redact_secrets(message.as_ref()),
        }
    }

    pub fn bad_request(msg: impl AsRef<str>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "INVALID_INPUT", msg)
    }

    pub fn not_found(msg: impl AsRef<str>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "NOT_FOUND", msg)
    }

    pub fn unauthorized(msg: impl AsRef<str>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", msg)
    }

    pub fn forbidden(msg: impl AsRef<str>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "FORBIDDEN", msg)
    }

    pub fn unprocessable(code: impl Into<String>, msg: impl AsRef<str>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, code, msg)
    }
}

impl From<IceAgeError> for ApiError {
    fn from(err: IceAgeError) -> Self {
        let msg = redact_secrets(&err.to_string());
        match err {
            IceAgeError::Unauthorized(_) => Self {
                status: StatusCode::UNAUTHORIZED,
                code: "UNAUTHORIZED".to_string(),
                message: msg,
            },
            IceAgeError::Forbidden(_) => Self {
                status: StatusCode::FORBIDDEN,
                code: "FORBIDDEN".to_string(),
                message: msg,
            },
            IceAgeError::NotFound(_) => Self {
                status: StatusCode::NOT_FOUND,
                code: "NOT_FOUND".to_string(),
                message: msg,
            },
            IceAgeError::Conflict(_) => Self {
                status: StatusCode::CONFLICT,
                code: "CONFLICT".to_string(),
                message: msg,
            },
            IceAgeError::InvalidInput(_) | IceAgeError::Bundle(_) | IceAgeError::Cron(_) => Self {
                status: StatusCode::BAD_REQUEST,
                code: "INVALID_INPUT".to_string(),
                message: msg,
            },
            IceAgeError::Security(_) => Self {
                status: StatusCode::BAD_REQUEST,
                code: "SECURITY_VIOLATION".to_string(),
                message: msg,
            },
            IceAgeError::Keyring(_) => Self {
                status: StatusCode::BAD_REQUEST,
                code: "KEYRING_ERROR".to_string(),
                message: msg,
            },
            IceAgeError::SailNotConfigured(_) => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "SAIL_NOT_CONFIGURED".to_string(),
                message: msg,
            },
            IceAgeError::UntrustedBundle { code, .. } => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code,
                message: msg,
            },
            IceAgeError::GuardrailBlocked(_) => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "GUARDRAIL_BLOCKED".to_string(),
                message: msg,
            },
            IceAgeError::GateFailed(_) => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "GATE_FAILED".to_string(),
                message: msg,
            },
            IceAgeError::HookFailed { .. } => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "HOOK_FAILED".to_string(),
                message: msg,
            },
            IceAgeError::TransformFailed(_) => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "TRANSFORM_FAILED".to_string(),
                message: msg,
            },
            IceAgeError::Plugin(_) => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "PLUGIN_ERROR".to_string(),
                message: msg,
            },
            IceAgeError::Git(_) => Self {
                status: StatusCode::BAD_REQUEST,
                code: "GIT_ERROR".to_string(),
                message: msg,
            },
            IceAgeError::UnsupportedTable(_) => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "UNSUPPORTED_TABLE".to_string(),
                message: msg,
            },
            IceAgeError::SandboxUnavailable(_) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "SANDBOX_UNAVAILABLE".to_string(),
                message: msg,
            },
            IceAgeError::Iceberg(_)
            | IceAgeError::Storage(_)
            | IceAgeError::Execution(_)
            | IceAgeError::Http(_) => Self {
                status: StatusCode::BAD_GATEWAY,
                code: "UPSTREAM_ERROR".to_string(),
                message: msg,
            },
            IceAgeError::Puffin(_) => Self {
                status: StatusCode::BAD_REQUEST,
                code: "PUFFIN_ERROR".to_string(),
                message: msg,
            },
            IceAgeError::Sqlite(_) | IceAgeError::Io(_) | IceAgeError::Json(_) => Self {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                code: "INTERNAL_ERROR".to_string(),
                message: msg,
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody {
            error: redact_secrets(&self.message),
            code: self.code,
        };
        (self.status, Json(body)).into_response()
    }
}

pub type ApiResult<T> = std::result::Result<T, ApiError>;
