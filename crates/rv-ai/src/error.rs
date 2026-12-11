//! Structured failures shared by the AI and MCP services.
//!
//! Codes match `electron/backend/common` callers and `RpcErrorCode`, so
//! `rv-app` can map a [`ServiceError`] onto an [`RpcErrorPayload`] without
//! inspecting module-private types.

use rv_core::{RpcErrorCode, RpcErrorPayload};
use rv_db::DatabaseError;
use rv_secrets::KeyringError;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ServiceError {
    pub code: RpcErrorCode,
    pub message: String,
}

macro_rules! error_ctors {
    ($($name:ident => $code:ident),* $(,)?) => {
        $(
            pub(crate) fn $name(message: impl Into<String>) -> Self {
                Self::new(RpcErrorCode::$code, message)
            }
        )*
    };
}

impl ServiceError {
    pub fn new(code: RpcErrorCode, message: impl Into<String>) -> Self {
        let message = rv_secrets::redact_sensitive_text(&message.into());
        Self { code, message }
    }

    error_ctors! {
        invalid_arg => InvalidArgument,
        not_found => NotFound,
        conflict => Conflict,
        already_exists => AlreadyExists,
        io => IoError,
        skill_invalid => SkillInvalid,
        mcp_oauth => McpOauthFailed,
        mcp_auth_required => McpAuthRequired,
        mcp_connect => McpConnectFailed,
        provider_error => ProviderError,
        auth_failed => AuthFailed,
        rate_limited => RateLimited,
        network_error => NetworkError,
        timeout => Timeout,
        cancelled => Cancelled,
        internal => Internal,
    }

    pub fn code(&self) -> RpcErrorCode {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn to_payload(&self) -> RpcErrorPayload {
        RpcErrorPayload::new(self.code, self.message.clone(), None)
    }
}

impl From<KeyringError> for ServiceError {
    fn from(error: KeyringError) -> Self {
        let payload = error.to_rpc_error();
        Self {
            code: payload.code,
            message: payload.message,
        }
    }
}

impl From<DatabaseError> for ServiceError {
    fn from(error: DatabaseError) -> Self {
        Self::new(error.to_rpc_code(), error.message)
    }
}

pub type ServiceResult<T> = Result<T, ServiceError>;
