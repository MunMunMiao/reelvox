//! Domain-error mapping onto redacted [`RpcErrorPayload`] values.
//!
//! The code table matches `mapDomainErrorToRpc` in
//! `electron/backend/service/backend-service.ts`. Each crate that already
//! exposes a payload helper is used as-is, then both strings pass through
//! [`rv_secrets::redact_sensitive_text`].

use std::io;

use rv_ai::ServiceError;
use rv_audio::{AudioCacheError, AudioDecodeError, AudioDecodeErrorCode};
use rv_core::{RpcErrorCode, RpcErrorPayload};
use rv_db::DatabaseError;
use rv_media::{EditError, MediaProbeError, ScanError, TranscodeError};
use rv_secrets::{DiagnosticsError, KeyringError, redact_sensitive_text};
use rv_taglib::{TaglibError, TaglibErrorKind};

/// Failure raised by the application service before it becomes an RPC payload.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error(transparent)]
    Edit(#[from] EditError),
    #[error(transparent)]
    Transcode(#[from] TranscodeError),
    #[error(transparent)]
    Probe(#[from] MediaProbeError),
    #[error(transparent)]
    Scan(#[from] ScanError),
    #[error(transparent)]
    AudioDecode(#[from] AudioDecodeError),
    #[error(transparent)]
    AudioCache(#[from] AudioCacheError),
    #[error(transparent)]
    Taglib(#[from] TaglibError),
    #[error(transparent)]
    Keyring(#[from] KeyringError),
    #[error(transparent)]
    Diagnostics(#[from] DiagnosticsError),
    #[error(transparent)]
    Service(#[from] ServiceError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("{0}")]
    Rpc(RpcErrorPayload),
}

impl AppError {
    fn payload(&self) -> RpcErrorPayload {
        match self {
            Self::Database(error) => error.to_rpc_payload(),
            Self::Edit(error) => error.to_rpc_payload(),
            Self::Transcode(error) => error.to_rpc_payload(),
            Self::Probe(error) => error.to_rpc_payload(),
            Self::Scan(ScanError::Database(error)) => error.to_rpc_payload(),
            Self::AudioDecode(error) => audio_decode_payload(error),
            Self::AudioCache(error) => audio_cache_payload(error),
            Self::Taglib(error) => taglib_payload(error),
            Self::Keyring(error) => error.to_rpc_error(),
            Self::Diagnostics(error) => error.to_rpc_error(),
            Self::Service(error) => error.to_payload(),
            Self::Json(error) => {
                let detail = error.to_string();
                RpcErrorPayload::new(RpcErrorCode::InvalidArgument, detail.clone(), Some(detail))
            }
            Self::Io(error) => io_payload(error),
            Self::Rpc(error) => error.clone(),
        }
    }
}

/// Run `message` and `detail` through the diagnostics redaction pipeline.
pub fn redact_rpc_payload(payload: RpcErrorPayload) -> RpcErrorPayload {
    RpcErrorPayload::new(
        payload.code,
        redact_sensitive_text(&payload.message),
        payload.detail.as_deref().map(redact_sensitive_text),
    )
}

/// Map any supported domain error onto a redacted RPC payload.
pub fn map_domain_error_to_rpc(error: impl Into<AppError>) -> RpcErrorPayload {
    redact_rpc_payload(error.into().payload())
}

pub(crate) fn invalid_argument(message: impl Into<String>) -> RpcErrorPayload {
    redact_rpc_payload(RpcErrorPayload::new(
        RpcErrorCode::InvalidArgument,
        message.into(),
        None,
    ))
}

pub(crate) fn not_found(message: impl Into<String>, detail: Option<String>) -> RpcErrorPayload {
    redact_rpc_payload(RpcErrorPayload::new(
        RpcErrorCode::NotFound,
        message.into(),
        detail,
    ))
}

pub(crate) fn internal_error(message: impl Into<String>) -> RpcErrorPayload {
    redact_rpc_payload(RpcErrorPayload::new(
        RpcErrorCode::Internal,
        message.into(),
        None,
    ))
}

pub(crate) fn rpc<T, E>(result: Result<T, E>) -> Result<T, RpcErrorPayload>
where
    E: Into<AppError>,
{
    result.map_err(map_domain_error_to_rpc)
}

pub(crate) fn io_error(message: impl Into<String>) -> RpcErrorPayload {
    redact_rpc_payload(RpcErrorPayload::new(
        RpcErrorCode::IoError,
        message.into(),
        None,
    ))
}

fn audio_decode_payload(error: &AudioDecodeError) -> RpcErrorPayload {
    let code = match error.code() {
        AudioDecodeErrorCode::InvalidInput => RpcErrorCode::InvalidArgument,
        AudioDecodeErrorCode::Io => RpcErrorCode::MediaUnavailable,
        AudioDecodeErrorCode::Decode => RpcErrorCode::UnplayableFormat,
        AudioDecodeErrorCode::Cancelled => RpcErrorCode::Cancelled,
        AudioDecodeErrorCode::Crashed => RpcErrorCode::Internal,
        AudioDecodeErrorCode::Timeout => RpcErrorCode::Timeout,
    };
    RpcErrorPayload::new(code, error.to_string(), None)
}

fn audio_cache_payload(error: &AudioCacheError) -> RpcErrorPayload {
    match error {
        AudioCacheError::Io(io) => io_payload(io),
        AudioCacheError::Metadata(message) | AudioCacheError::InvalidMetadata(message) => {
            RpcErrorPayload::new(RpcErrorCode::Internal, message.clone(), None)
        }
    }
}

fn taglib_payload(error: &TaglibError) -> RpcErrorPayload {
    let code = match error.kind() {
        TaglibErrorKind::InvalidInput | TaglibErrorKind::Unsupported => {
            RpcErrorCode::InvalidArgument
        }
        TaglibErrorKind::Io => RpcErrorCode::IoError,
        TaglibErrorKind::Corrupt | TaglibErrorKind::Save | TaglibErrorKind::Crashed => {
            RpcErrorCode::WriteFailed
        }
        TaglibErrorKind::Timeout => RpcErrorCode::Timeout,
        TaglibErrorKind::Internal => RpcErrorCode::Internal,
    };
    RpcErrorPayload::new(code, error.message().to_owned(), None)
}

fn io_payload(error: &io::Error) -> RpcErrorPayload {
    let code = match error.kind() {
        io::ErrorKind::NotFound => RpcErrorCode::NotFound,
        io::ErrorKind::PermissionDenied => RpcErrorCode::PermissionDenied,
        _ => RpcErrorCode::IoError,
    };
    RpcErrorPayload::new(code, error.to_string(), None)
}
