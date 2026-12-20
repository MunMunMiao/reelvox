//! Structured error types for `rv-codec`.

use std::io;

use serde::{Deserialize, Serialize};

/// Machine-readable codec failure category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CodecErrorCode {
    Io,
    UnsupportedFormat,
    UnsupportedBitstreamInWav,
    Corrupt,
    SeekFailed,
    Cancelled,
    SidecarUnavailable,
}

impl CodecErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Io => "io",
            Self::UnsupportedFormat => "unsupported-format",
            Self::UnsupportedBitstreamInWav => "unsupported-bitstream-in-wav",
            Self::Corrupt => "corrupt",
            Self::SeekFailed => "seek-failed",
            Self::Cancelled => "cancelled",
            Self::SidecarUnavailable => "sidecar-unavailable",
        }
    }
}

/// Error returned when probing, opening, reading, or seeking an audio stream.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct CodecError {
    pub code: CodecErrorCode,
    pub message: String,
}

impl CodecError {
    pub fn new(code: CodecErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new(CodecErrorCode::Io, message)
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(CodecErrorCode::UnsupportedFormat, message)
    }

    pub fn unsupported_bitstream_in_wav(message: impl Into<String>) -> Self {
        Self::new(CodecErrorCode::UnsupportedBitstreamInWav, message)
    }

    pub fn corrupt(message: impl Into<String>) -> Self {
        Self::new(CodecErrorCode::Corrupt, message)
    }

    pub fn seek_failed(message: impl Into<String>) -> Self {
        Self::new(CodecErrorCode::SeekFailed, message)
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::new(CodecErrorCode::Cancelled, message)
    }

    pub fn sidecar_unavailable(message: impl Into<String>) -> Self {
        Self::new(CodecErrorCode::SidecarUnavailable, message)
    }
}

impl From<io::Error> for CodecError {
    fn from(err: io::Error) -> Self {
        Self::io(err.to_string())
    }
}
