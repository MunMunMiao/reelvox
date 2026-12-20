//! Audio decode error types and re-exported codec cancellation / telemetry from `rv-codec`.

use serde::{Deserialize, Serialize};

pub use rv_codec::{DecodeCancelToken, DecoderTelemetry, decoder_telemetry};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AudioDecodeErrorCode {
    Io,
    Decode,
    Cancelled,
    InvalidInput,
    Crashed,
    Timeout,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{message}")]
pub struct AudioDecodeError {
    pub code: AudioDecodeErrorCode,
    pub message: String,
}

impl AudioDecodeError {
    pub fn new(code: AudioDecodeErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn code(&self) -> AudioDecodeErrorCode {
        self.code
    }
}

impl From<rv_codec::CodecError> for AudioDecodeError {
    fn from(err: rv_codec::CodecError) -> Self {
        let code = match err.code {
            rv_codec::CodecErrorCode::Io | rv_codec::CodecErrorCode::SidecarUnavailable => {
                AudioDecodeErrorCode::Io
            }
            rv_codec::CodecErrorCode::Cancelled => AudioDecodeErrorCode::Cancelled,
            rv_codec::CodecErrorCode::UnsupportedFormat
            | rv_codec::CodecErrorCode::UnsupportedBitstreamInWav
            | rv_codec::CodecErrorCode::Corrupt
            | rv_codec::CodecErrorCode::SeekFailed => AudioDecodeErrorCode::Decode,
        };
        Self::new(code, err.message)
    }
}
