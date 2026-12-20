//! Logical track locators, native-bit-depth sample buffers, and the `AudioDecoder` trait.

use std::path::PathBuf;

use rv_core::{
    AudioSampleFormat, AudioStreamSpec, DecoderBackendId, MqaStreamInfo, VirtualSubtrackLocator,
};

use crate::error::CodecError;

/// Logical track locator unifying whole-file tracks, CUE `[start_ms, end_ms)` sub-ranges,
/// and SACD / DSDIFF virtual subtracks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicalTrackSource {
    pub path: PathBuf,
    pub container_hint: Option<String>,
    pub codec_hint: Option<String>,
    pub cue_start_ms: Option<i64>,
    pub cue_end_ms: Option<i64>,
    pub subtrack: Option<VirtualSubtrackLocator>,
}

impl LogicalTrackSource {
    /// Creates a whole-file track locator with no hints, CUE bounds, or virtual subtrack.
    pub fn from_path(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            container_hint: None,
            codec_hint: None,
            cue_start_ms: None,
            cue_end_ms: None,
            subtrack: None,
        }
    }

    /// Attaches an optional virtual subtrack locator (SACD area/track or DSDIFF chapter).
    pub fn with_subtrack(mut self, subtrack: Option<VirtualSubtrackLocator>) -> Self {
        self.subtrack = subtrack;
        self
    }
}

/// Interleaved decoded audio chunk preserving native bit depth without implicit coercion.
///
/// `Dsd(Vec<u8>)` is strictly canonical **MSB-first, byte-interleaved** (`channels` bytes per
/// 8-sample 1-bit byte-frame).
#[derive(Debug, Clone, PartialEq)]
pub enum SampleBuffer {
    S16(Vec<i16>),
    S24(Vec<i32>),
    S32(Vec<i32>),
    F32(Vec<f32>),
    F64(Vec<f64>),
    Dsd(Vec<u8>),
}

impl SampleBuffer {
    /// Allocates an empty sample buffer matching `format`.
    pub fn with_format(format: AudioSampleFormat) -> Self {
        match format {
            AudioSampleFormat::S16 => Self::S16(Vec::new()),
            AudioSampleFormat::S24 => Self::S24(Vec::new()),
            AudioSampleFormat::S32 => Self::S32(Vec::new()),
            AudioSampleFormat::F32 => Self::F32(Vec::new()),
            AudioSampleFormat::F64 => Self::F64(Vec::new()),
            AudioSampleFormat::Dsd1 => Self::Dsd(Vec::new()),
        }
    }

    pub const fn format(&self) -> AudioSampleFormat {
        match self {
            Self::S16(_) => AudioSampleFormat::S16,
            Self::S24(_) => AudioSampleFormat::S24,
            Self::S32(_) => AudioSampleFormat::S32,
            Self::F32(_) => AudioSampleFormat::F32,
            Self::F64(_) => AudioSampleFormat::F64,
            Self::Dsd(_) => AudioSampleFormat::Dsd1,
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::S16(v) => v.len(),
            Self::S24(v) | Self::S32(v) => v.len(),
            Self::F32(v) => v.len(),
            Self::F64(v) => v.len(),
            Self::Dsd(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn frames(&self, channels: u16) -> usize {
        let ch = usize::from(channels.max(1));
        match self {
            Self::Dsd(v) => (v.len() / ch) * 8,
            _ => self.len() / ch,
        }
    }

    /// Returns the number of 8-sample DSD byte-frames in `SampleBuffer::Dsd` (`0` for PCM).
    pub fn dsd_byte_frames(&self, channels: u16) -> usize {
        let ch = usize::from(channels.max(1));
        match self {
            Self::Dsd(v) => v.len() / ch,
            _ => 0,
        }
    }

    pub fn clear(&mut self) {
        match self {
            Self::S16(v) => v.clear(),
            Self::S24(v) | Self::S32(v) => v.clear(),
            Self::F32(v) => v.clear(),
            Self::F64(v) => v.clear(),
            Self::Dsd(v) => v.clear(),
        }
    }

    /// Clears the buffer and switches its active variant to `format` if needed, preserving
    /// backing capacity when the variant already matches.
    pub(crate) fn reset_for(&mut self, format: AudioSampleFormat) {
        if self.format() == format {
            self.clear();
        } else {
            *self = Self::with_format(format);
        }
    }
}

/// Streaming block-based audio decoder decoupled from audio output devices and DSP.
pub trait AudioDecoder: Send {
    fn spec(&self) -> &AudioStreamSpec;
    fn backend_id(&self) -> DecoderBackendId;
    fn total_frames(&self) -> Option<u64>;
    fn is_dts_in_wav(&self) -> bool {
        false
    }
    fn mqa_info(&self) -> Option<MqaStreamInfo> {
        None
    }
    /// Reads the next chunk of interleaved native-format frames into `out`.
    /// Returns `Ok(0)` at logical EOF.
    fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError>;
    /// Seeks to `target_frame` relative to logical track start (frame 0).
    fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError>;
}

/// Converts a millisecond offset to a rounded frame index at `sample_rate`.
pub(crate) fn ms_to_frame(ms: i64, sample_rate: u32) -> u64 {
    if ms <= 0 || sample_rate == 0 {
        return 0;
    }
    let scaled = u128::from(ms as u64) * u128::from(sample_rate);
    u64::try_from((scaled + 500) / 1000).unwrap_or(u64::MAX)
}

/// Computes `[cue_start_frame, cue_end_frame)` bounds clamped to optional `raw_total_frames`.
pub(crate) fn resolve_cue_bounds(
    source: &LogicalTrackSource,
    sample_rate: u32,
    raw_total_frames: Option<u64>,
) -> (u64, Option<u64>) {
    let mut start = source
        .cue_start_ms
        .map_or(0, |ms| ms_to_frame(ms, sample_rate));
    if let Some(total) = raw_total_frames {
        start = start.min(total);
    }
    let end = match (source.cue_end_ms, raw_total_frames) {
        (Some(end_ms), Some(total)) => Some(ms_to_frame(end_ms, sample_rate).min(total).max(start)),
        (Some(end_ms), None) => Some(ms_to_frame(end_ms, sample_rate).max(start)),
        (None, Some(total)) => Some(total.max(start)),
        (None, None) => None,
    };
    (start, end)
}
