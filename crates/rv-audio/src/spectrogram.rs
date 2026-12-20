//! Offline streaming STFT for the spectrogram analyser plugin.
//!
//! One pass decodes PCM via `rv_codec::DecoderRegistry` (pure-Rust native decoders first,
//! FFmpeg sidecar for long-tail codecs and DTS-in-WAV), runs a bounded hop-sampled STFT, and keeps
//! only quantised `i16` (`0.01 dB`) grids plus objective stats. Columns are merged 2:1 online when
//! the adaptive ceiling is reached, so memory never exceeds `SPECTROGRAM_BUDGET_BYTES` (20 MiB)
//! regardless of track length. Switching palettes, dB range, frequency scale, channel mode or
//! comparison layout never re-decodes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rv_codec::{CodecOpenOptions, DecoderRegistry, LogicalTrackSource, SampleBuffer};
use rv_core::{AudioSampleFormat, AudioStreamSpec, DecoderPreferences, VirtualSubtrackLocator};
use rv_dsp::DsdFirDecimator;
use serde::{Deserialize, Serialize};

use crate::analysis::{
    ChannelMode, FftPlan, build_rfft_twiddles, build_window, channel_labels, fast_log2_f32,
    linear_to_dbfs,
};
use crate::decoder::{AudioDecodeError, AudioDecodeErrorCode, DecodeCancelToken};

pub use crate::analysis::WindowKind;

/// Highest channel count analysed; 7.1 surround fits.
const MAX_ANALYZED_CHANNELS: usize = 8;
/// Hard ceiling for every `i16` grid of one track.
const SPECTROGRAM_BUDGET_BYTES: usize = 20 * 1024 * 1024;
/// Lowest dB the grids store, and the digital-silence reading.
const DB_FLOOR: f32 = -160.0;
/// Minimum columns before emitting the first progressive batch immediately.
const FIRST_BATCH_MIN_COLUMNS: usize = 4;
/// Maximum wait before emitting a non-empty first progressive batch.
const FIRST_BATCH_MAX_WAIT: Duration = Duration::from_millis(10);
/// Minimum interval between subsequent progressive batches.
const SUBSEQUENT_BATCH_INTERVAL: Duration = Duration::from_millis(12);

/// Vertical frequency mapping of a spectrogram.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpectrogramFreqScale {
    /// `0 Hz ..= max_hz`, evenly spaced.
    #[default]
    Linear,
    /// `20 Hz ..= max_hz`, logarithmic.
    Log,
    /// Mel perceptual scale.
    Mel,
}

/// Which lane of a [`SpectrogramData`] is displayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpectrogramChannelMode {
    /// Physical channels averaged in the power (RMS) domain.
    #[default]
    Combined,
    /// One lane per physical channel.
    SplitChannels,
    /// Channel 0.
    Left,
    /// Channel 1, or channel 0 for mono.
    Right,
    /// `(L + R) / 2`.
    Mid,
    /// `(L - R) / 2`; a mono source reads the `-160 dB` floor.
    Side,
}

/// How a track's time axis is aligned against a shared comparison axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpectrogramTimeAlign {
    /// Absolute seconds; a shorter track leaves the tail empty.
    #[default]
    Seconds,
    /// Each track is stretched across `0% ..= 100%` of the shared axis.
    Normalized,
}

/// One analysis request.
#[derive(Debug, Clone)]
pub struct SpectrogramRequest {
    pub file_path: PathBuf,
    /// The FFmpeg sidecar, when one is installed. Native formats decode without it.
    pub ffmpeg_path: Option<PathBuf>,
    /// The FFprobe sidecar, when one is installed, for probing exotic streams cleanly.
    pub ffprobe_path: Option<PathBuf>,
    /// Native sample rate hint when FFprobe is absent.
    pub source_sample_rate: Option<u32>,
    /// Native channel count hint when FFprobe is absent.
    pub source_channels: Option<u16>,
    /// CUE slice start, in milliseconds.
    pub start_ms: Option<f64>,
    /// CUE slice duration, in milliseconds.
    pub duration_ms: Option<f64>,
    /// Duration estimate for hop sizing and progress.
    pub expected_duration_ms: Option<f64>,
    /// Requested FFT size; see [`sanitize_spectrogram_fft_size`].
    pub fft_size: usize,
    pub window: WindowKind,
    /// Requested column ceiling (clamped to `64 ..= 2048`).
    pub max_columns: usize,
    /// Optional virtual subtrack locator for multi-track containers (e.g. SACD ISO).
    pub subtrack: Option<VirtualSubtrackLocator>,
}

/// Objective acoustic measurements of the whole analysed stream.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpectrogramStats {
    pub sample_rate: u32,
    pub channels: u16,
    pub total_frames: u64,
    pub duration_secs: f64,
    pub peak_dbfs: f32,
    pub rms_dbfs: f32,
    pub clipped_samples: u64,
    /// Highest frequency that sustains energy above the noise floor, if any.
    pub measured_cutoff_hz: Option<f32>,
}

/// Quantised STFT grids and stats of one track.
#[derive(Debug, Clone)]
pub struct SpectrogramData {
    stats: SpectrogramStats,
    fft_size: usize,
    window: WindowKind,
    columns: usize,
    freq_bins: usize,
    /// One column-major grid per analysed physical channel (`columns * freq_bins`).
    grids: Vec<Vec<i16>>,
    /// Eagerly computed Mid/Side grids for any source with at least two channels.
    mid_grid: Option<Vec<i16>>,
    side_grid: Option<Vec<i16>>,
}

/// Owned data for transferring quantised grids between processes.
#[derive(Debug, Clone, PartialEq)]
pub struct SpectrogramDataParts {
    pub stats: SpectrogramStats,
    pub fft_size: usize,
    pub window: WindowKind,
    pub columns: usize,
    pub freq_bins: usize,
    pub grids: Vec<Vec<i16>>,
    pub mid_grid: Option<Vec<i16>>,
    pub side_grid: Option<Vec<i16>>,
}

impl SpectrogramData {
    pub fn into_parts(self) -> SpectrogramDataParts {
        SpectrogramDataParts {
            stats: self.stats,
            fft_size: self.fft_size,
            window: self.window,
            columns: self.columns,
            freq_bins: self.freq_bins,
            grids: self.grids,
            mid_grid: self.mid_grid,
            side_grid: self.side_grid,
        }
    }

    pub fn from_parts(parts: SpectrogramDataParts) -> Result<Self, AudioDecodeError> {
        let cell_count = parts.columns.checked_mul(parts.freq_bins);
        if cell_count.is_none_or(|count| count == 0)
            || parts.grids.is_empty()
            || parts
                .grids
                .iter()
                .chain(&parts.mid_grid)
                .chain(&parts.side_grid)
                .any(|grid| Some(grid.len()) != cell_count)
        {
            return Err(AudioDecodeError::new(
                AudioDecodeErrorCode::InvalidInput,
                "Invalid spectrogram grid dimensions",
            ));
        }
        Ok(Self {
            stats: parts.stats,
            fft_size: parts.fft_size,
            window: parts.window,
            columns: parts.columns,
            freq_bins: parts.freq_bins,
            grids: parts.grids,
            mid_grid: parts.mid_grid,
            side_grid: parts.side_grid,
        })
    }

    pub fn stats(&self) -> &SpectrogramStats {
        &self.stats
    }

    pub fn fft_size(&self) -> usize {
        self.fft_size
    }

    pub fn window(&self) -> WindowKind {
        self.window
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn freq_bins(&self) -> usize {
        self.freq_bins
    }

    pub fn physical_grids(&self) -> &[Vec<i16>] {
        &self.grids
    }

    pub fn mid_grid(&self) -> Option<&[i16]> {
        self.mid_grid.as_deref()
    }

    pub fn side_grid(&self) -> Option<&[i16]> {
        self.side_grid.as_deref()
    }

    /// Bytes held by the quantised grids.
    pub fn approx_bytes(&self) -> usize {
        let grid_count = self.grids.len()
            + usize::from(self.mid_grid.is_some())
            + usize::from(self.side_grid.is_some());
        grid_count
            .saturating_mul(self.columns)
            .saturating_mul(self.freq_bins)
            .saturating_mul(std::mem::size_of::<i16>())
    }

    pub fn nyquist_hz(&self) -> f32 {
        self.stats.sample_rate as f32 * 0.5
    }

    /// Number of lanes the given channel mode draws.
    pub fn lane_count(&self, mode: SpectrogramChannelMode) -> usize {
        match mode {
            SpectrogramChannelMode::SplitChannels => self.grids.len(),
            _ => 1,
        }
    }

    /// Stable per-lane labels for the given channel mode.
    pub fn lane_labels(&self, mode: SpectrogramChannelMode) -> Vec<&'static str> {
        match mode {
            SpectrogramChannelMode::SplitChannels => {
                channel_labels(self.grids.len(), ChannelMode::All)
            }
            SpectrogramChannelMode::Combined => vec!["Mix"],
            SpectrogramChannelMode::Left => vec!["L"],
            SpectrogramChannelMode::Right => vec!["R"],
            SpectrogramChannelMode::Mid => vec!["Mid"],
            SpectrogramChannelMode::Side => vec!["Side"],
        }
    }

    /// Grid dB at `(time_sec, hz)` for one lane, or `None` outside the track's coverage.
    ///
    /// `Combined` averages the physical channels in the power domain, which is the RMS energy
    /// average and never biased by phase cancellation.
    pub fn sample_db(
        &self,
        mode: SpectrogramChannelMode,
        lane: usize,
        time_sec: f64,
        hz: f32,
        total_time_sec: Option<f64>,
        align: SpectrogramTimeAlign,
    ) -> Option<f32> {
        if self.columns == 0 || self.freq_bins == 0 {
            return None;
        }
        if !hz.is_finite() || hz < 0.0 || hz > self.nyquist_hz() {
            return None;
        }
        let duration = self.stats.duration_secs;
        let frac = match align {
            SpectrogramTimeAlign::Seconds => {
                if !time_sec.is_finite() || time_sec < 0.0 || time_sec > duration {
                    return None;
                }
                if duration > 0.0 {
                    time_sec / duration
                } else {
                    0.0
                }
            }
            SpectrogramTimeAlign::Normalized => match total_time_sec {
                Some(total) if total.is_finite() && total > 0.0 => {
                    if !time_sec.is_finite() || time_sec < 0.0 || time_sec > total {
                        return None;
                    }
                    time_sec / total
                }
                _ => {
                    if !time_sec.is_finite() || time_sec < 0.0 || time_sec > duration {
                        return None;
                    }
                    if duration > 0.0 {
                        time_sec / duration
                    } else {
                        0.0
                    }
                }
            },
        };
        let column = (frac * self.columns as f64).floor();
        let column = column.clamp(0.0, self.columns as f64 - 1.0) as usize;
        let nyquist = self.nyquist_hz();
        let bin = if nyquist > 0.0 {
            ((hz / nyquist) * (self.freq_bins - 1) as f32).round()
        } else {
            0.0
        };
        let bin = bin.clamp(0.0, (self.freq_bins - 1) as f32) as usize;
        let offset = column * self.freq_bins + bin;
        let grid_db = |grid: &[i16]| f32::from(grid[offset]) * 0.01;

        match mode {
            SpectrogramChannelMode::Combined => {
                if self.grids.is_empty() {
                    return None;
                }
                let mut power = 0.0f64;
                for grid in &self.grids {
                    power += 10.0f64.powf(f64::from(grid_db(grid)) / 10.0);
                }
                let mean = power / self.grids.len() as f64;
                Some((10.0 * mean.log10()) as f32)
            }
            SpectrogramChannelMode::SplitChannels => self.grids.get(lane).map(|g| grid_db(g)),
            SpectrogramChannelMode::Left => self.grids.first().map(|g| grid_db(g)),
            SpectrogramChannelMode::Right => self
                .grids
                .get(1)
                .or_else(|| self.grids.first())
                .map(|g| grid_db(g)),
            SpectrogramChannelMode::Mid => self
                .mid_grid
                .as_deref()
                .or_else(|| self.grids.first().map(Vec::as_slice))
                .map(&grid_db),
            SpectrogramChannelMode::Side => {
                Some(self.side_grid.as_deref().map_or(DB_FLOOR, grid_db))
            }
        }
    }

    /// Pixel fraction (`0.0` bottom .. `1.0` top) to frequency.
    pub fn y_frac_to_hz(y_frac: f32, max_hz: f32, scale: SpectrogramFreqScale) -> f32 {
        let max_hz = if max_hz.is_finite() {
            max_hz.max(0.0)
        } else {
            0.0
        };
        let y = if y_frac.is_finite() {
            y_frac.clamp(0.0, 1.0)
        } else {
            0.0
        };
        match scale {
            SpectrogramFreqScale::Linear => y * max_hz,
            SpectrogramFreqScale::Log => {
                let low = 20.0f32.min(max_hz);
                if max_hz <= low {
                    y * max_hz
                } else {
                    low * (max_hz / low).powf(y)
                }
            }
            SpectrogramFreqScale::Mel => {
                let mel_max = hz_to_mel(max_hz);
                mel_to_hz(y * mel_max)
            }
        }
    }

    /// Frequency to pixel fraction, the exact inverse of [`Self::y_frac_to_hz`].
    pub fn hz_to_y_frac(hz: f32, max_hz: f32, scale: SpectrogramFreqScale) -> f32 {
        let max_hz = if max_hz.is_finite() {
            max_hz.max(0.0)
        } else {
            0.0
        };
        let hz = if hz.is_finite() {
            hz.clamp(0.0, max_hz)
        } else {
            0.0
        };
        match scale {
            SpectrogramFreqScale::Linear => {
                if max_hz > 0.0 {
                    hz / max_hz
                } else {
                    0.0
                }
            }
            SpectrogramFreqScale::Log => {
                let low = 20.0f32.min(max_hz);
                if max_hz <= low {
                    if max_hz > 0.0 { hz / max_hz } else { 0.0 }
                } else {
                    ((hz.max(low) / low).ln() / (max_hz / low).ln()).clamp(0.0, 1.0)
                }
            }
            SpectrogramFreqScale::Mel => {
                let mel_max = hz_to_mel(max_hz);
                if mel_max > 0.0 {
                    (hz_to_mel(hz) / mel_max).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
        }
    }
}

fn hz_to_mel(hz: f32) -> f32 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn mel_to_hz(mel: f32) -> f32 {
    700.0 * (10.0f32.powf(mel / 2595.0) - 1.0)
}

/// Snaps an FFT size to the supported set (nearest, `2048` for `0`).
pub fn sanitize_spectrogram_fft_size(size: usize) -> usize {
    const SUPPORTED: [usize; 4] = [1024, 2048, 4096, 8192];
    if size == 0 {
        return 2048;
    }
    let mut best = SUPPORTED[0];
    let mut best_distance = usize::MAX;
    for candidate in SUPPORTED {
        let distance = candidate.abs_diff(size);
        if distance < best_distance {
            best = candidate;
            best_distance = distance;
        }
    }
    best
}

/// Incremental column delta emitted during streaming spectrogram analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct SpectrogramColumnBatch {
    pub sample_rate: u32,
    pub channels: u16,
    pub fft_size: usize,
    pub window: WindowKind,
    pub freq_bins: usize,
    /// Number of 2:1 `merge_columns` halvings applied to previously emitted columns before appending `grids`.
    pub merge_count: u32,
    pub appended_columns: usize,
    pub total_frames: u64,
    pub progress: f32,
    /// Column-major appended slices (`appended_columns * freq_bins` each), one per analysed channel.
    pub grids: Vec<Vec<i16>>,
    pub mid_grid: Option<Vec<i16>>,
    pub side_grid: Option<Vec<i16>>,
}

#[derive(Debug, Clone)]
struct ProgressiveState {
    sample_rate: u32,
    channels: u16,
    fft_size: usize,
    window: WindowKind,
    freq_bins: usize,
    columns: usize,
    total_frames: u64,
    grids: Vec<Vec<i16>>,
    mid_grid: Option<Vec<i16>>,
    side_grid: Option<Vec<i16>>,
}

/// Incrementally assembles [`SpectrogramColumnBatch`] deltas into partial [`SpectrogramData`] snapshots.
#[derive(Debug, Clone, Default)]
pub struct ProgressiveSpectrogramBuilder {
    inner: Option<ProgressiveState>,
}

impl ProgressiveSpectrogramBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply_batch(&mut self, batch: SpectrogramColumnBatch) -> Result<(), AudioDecodeError> {
        if batch.sample_rate == 0
            || batch.channels == 0
            || batch.fft_size == 0
            || batch.freq_bins == 0
            || batch.grids.is_empty()
        {
            return Err(AudioDecodeError::new(
                AudioDecodeErrorCode::InvalidInput,
                "Invalid spectrogram column batch dimensions",
            ));
        }
        let expected_len = batch
            .appended_columns
            .checked_mul(batch.freq_bins)
            .ok_or_else(|| {
                AudioDecodeError::new(
                    AudioDecodeErrorCode::InvalidInput,
                    "Spectrogram column batch dimensions overflow",
                )
            })?;
        if batch
            .grids
            .iter()
            .chain(&batch.mid_grid)
            .chain(&batch.side_grid)
            .any(|grid| grid.len() != expected_len)
        {
            return Err(AudioDecodeError::new(
                AudioDecodeErrorCode::InvalidInput,
                "Spectrogram column batch grid length mismatch",
            ));
        }

        match &mut self.inner {
            None => {
                self.inner = Some(ProgressiveState {
                    sample_rate: batch.sample_rate,
                    channels: batch.channels,
                    fft_size: batch.fft_size,
                    window: batch.window,
                    freq_bins: batch.freq_bins,
                    columns: batch.appended_columns,
                    total_frames: batch.total_frames,
                    grids: batch.grids,
                    mid_grid: batch.mid_grid,
                    side_grid: batch.side_grid,
                });
            }
            Some(state) => {
                if state.sample_rate != batch.sample_rate
                    || state.channels != batch.channels
                    || state.fft_size != batch.fft_size
                    || state.window != batch.window
                    || state.freq_bins != batch.freq_bins
                    || state.grids.len() != batch.grids.len()
                    || state.mid_grid.is_some() != batch.mid_grid.is_some()
                    || state.side_grid.is_some() != batch.side_grid.is_some()
                {
                    return Err(AudioDecodeError::new(
                        AudioDecodeErrorCode::InvalidInput,
                        "Spectrogram column batch stream metadata mismatch",
                    ));
                }
                for _ in 0..batch.merge_count {
                    if state.columns == 0 {
                        break;
                    }
                    for grid in &mut state.grids {
                        merge_grid(grid, state.freq_bins);
                    }
                    if let Some(grid) = state.mid_grid.as_mut() {
                        merge_grid(grid, state.freq_bins);
                    }
                    if let Some(grid) = state.side_grid.as_mut() {
                        merge_grid(grid, state.freq_bins);
                    }
                    state.columns /= 2;
                }
                for (dst, src) in state.grids.iter_mut().zip(batch.grids) {
                    dst.extend_from_slice(&src);
                }
                if let (Some(dst), Some(src)) = (state.mid_grid.as_mut(), batch.mid_grid) {
                    dst.extend_from_slice(&src);
                }
                if let (Some(dst), Some(src)) = (state.side_grid.as_mut(), batch.side_grid) {
                    dst.extend_from_slice(&src);
                }
                state.columns = state
                    .columns
                    .checked_add(batch.appended_columns)
                    .ok_or_else(|| {
                        AudioDecodeError::new(
                            AudioDecodeErrorCode::InvalidInput,
                            "Spectrogram column count overflow",
                        )
                    })?;
                state.total_frames = state.total_frames.max(batch.total_frames);
            }
        }
        Ok(())
    }

    pub fn snapshot(&self) -> Option<SpectrogramData> {
        let state = self.inner.as_ref()?;
        if state.columns == 0 || state.freq_bins == 0 || state.grids.is_empty() {
            return None;
        }
        let duration_secs = state.total_frames as f64 / f64::from(state.sample_rate);
        Some(SpectrogramData {
            stats: SpectrogramStats {
                sample_rate: state.sample_rate,
                channels: state.channels,
                total_frames: state.total_frames,
                duration_secs,
                peak_dbfs: DB_FLOOR,
                rms_dbfs: DB_FLOOR,
                clipped_samples: 0,
                measured_cutoff_hz: None,
            },
            fft_size: state.fft_size,
            window: state.window,
            columns: state.columns,
            freq_bins: state.freq_bins,
            grids: state.grids.clone(),
            mid_grid: state.mid_grid.clone(),
            side_grid: state.side_grid.clone(),
        })
    }
}

/// Analyses `request`, reporting progress in `0.0 ..= 1.0`.
pub fn compute_spectrogram(
    request: &SpectrogramRequest,
    cancel: &DecodeCancelToken,
    mut on_progress: impl FnMut(f32),
) -> Result<SpectrogramData, AudioDecodeError> {
    compute_spectrogram_with_chunk_counter(request, cancel, &mut on_progress, None)
}

/// Analyses PCM and counts decoded chunks independently of duration-based progress.
pub fn compute_spectrogram_with_chunk_counter(
    request: &SpectrogramRequest,
    cancel: &DecodeCancelToken,
    on_progress: &mut impl FnMut(f32),
    chunk_counter: Option<&AtomicU64>,
) -> Result<SpectrogramData, AudioDecodeError> {
    compute_spectrogram_inner(request, cancel, on_progress, None, chunk_counter)
}

/// Analyses `request` while emitting incremental [`SpectrogramColumnBatch`] deltas.
pub fn compute_spectrogram_streaming(
    request: &SpectrogramRequest,
    cancel: &DecodeCancelToken,
    on_progress: &mut impl FnMut(f32),
    on_batch: &mut impl FnMut(SpectrogramColumnBatch),
    chunk_counter: Option<&AtomicU64>,
) -> Result<SpectrogramData, AudioDecodeError> {
    compute_spectrogram_inner(request, cancel, on_progress, Some(on_batch), chunk_counter)
}

fn compute_spectrogram_inner(
    request: &SpectrogramRequest,
    cancel: &DecodeCancelToken,
    on_progress: &mut impl FnMut(f32),
    on_batch: Option<&mut dyn FnMut(SpectrogramColumnBatch)>,
    chunk_counter: Option<&AtomicU64>,
) -> Result<SpectrogramData, AudioDecodeError> {
    if cancel.is_cancelled() {
        return Err(cancelled_error());
    }
    let fft_size = sanitize_spectrogram_fft_size(request.fft_size);
    let mut emitter = StreamEmitter::new(on_batch);

    let cue_start_ms = request
        .start_ms
        .filter(|ms| ms.is_finite() && *ms >= 0.0)
        .map(|ms| ms.round() as i64);
    let cue_end_ms = request
        .duration_ms
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map(|dur| cue_start_ms.unwrap_or(0).saturating_add(dur.round() as i64));

    let source = LogicalTrackSource {
        path: request.file_path.clone(),
        container_hint: None,
        codec_hint: None,
        cue_start_ms,
        cue_end_ms,
        subtrack: request.subtrack,
    };

    let known_spec = if request.ffprobe_path.is_none()
        && let (Some(sr), Some(ch)) = (request.source_sample_rate, request.source_channels)
        && sr > 0
        && ch > 0
    {
        Some(AudioStreamSpec {
            sample_rate: sr,
            channels: ch,
            sample_format: AudioSampleFormat::F32,
            bits_per_sample: None,
        })
    } else {
        None
    };

    let options = CodecOpenOptions {
        preferences: DecoderPreferences::default(),
        known_spec,
        ffmpeg_path: request.ffmpeg_path.clone(),
        ffprobe_path: request.ffprobe_path.clone(),
        cancel: Some(cancel.clone()),
    };

    let mut opened = DecoderRegistry::open(&source, &options).map_err(AudioDecodeError::from)?;
    let spec = opened.decoder.spec().clone();
    let channels = spec.channels.max(1);
    let mut dsd_decimator = if spec.sample_format == AudioSampleFormat::Dsd1 {
        let target_pcm_hz = choose_spectrogram_dsd_pcm_rate(spec.sample_rate);
        Some(
            DsdFirDecimator::new(channels, spec.sample_rate, target_pcm_hz, 6).map_err(|err| {
                AudioDecodeError::new(
                    AudioDecodeErrorCode::Decode,
                    format!("failed to initialize DSD spectrogram decimator: {err}"),
                )
            })?,
        )
    } else {
        None
    };
    let sample_rate = dsd_decimator.as_ref().map_or_else(
        || spec.sample_rate.max(1),
        DsdFirDecimator::target_sample_rate,
    );

    let mut progress = Progress::new(request.expected_duration_ms, sample_rate);
    let mut accumulator = Accumulator::new(
        sample_rate,
        channels,
        fft_size,
        request.window,
        request.max_columns,
        request.expected_duration_ms,
    );

    let mut sample_buf = SampleBuffer::with_format(spec.sample_format);
    let mut f32_scratch = Vec::new();
    let mut f64_scratch = Vec::new();
    loop {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        let frames = opened
            .decoder
            .read_chunk(&mut sample_buf)
            .map_err(AudioDecodeError::from)?;
        if frames == 0 {
            break;
        }
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        if let (Some(decimator), SampleBuffer::Dsd(dsd_bytes)) =
            (dsd_decimator.as_mut(), &sample_buf)
        {
            let ratio = (decimator.dsd_bit_rate() / decimator.target_sample_rate()).max(1);
            let max_in_frames = (dsd_bytes.len() / usize::from(channels)).saturating_mul(8);
            let max_out_frames = max_in_frames / ratio as usize + 8;
            let needed = max_out_frames.saturating_mul(usize::from(channels));
            if f64_scratch.len() < needed {
                f64_scratch.resize(needed, 0.0);
            }
            let out_frames = decimator.process_dsd_bytes(dsd_bytes, &mut f64_scratch);
            let total_samples = out_frames.saturating_mul(usize::from(channels));
            f32_scratch.clear();
            f32_scratch.reserve(total_samples);
            for &s in &f64_scratch[..total_samples] {
                f32_scratch.push(if s.is_finite() { s as f32 } else { 0.0 });
            }
        } else {
            sample_buffer_to_f32(&sample_buf, &mut f32_scratch);
        }
        accumulator.push_interleaved(&f32_scratch);
        count_chunk(chunk_counter);
        progress.update(accumulator.total_frames, on_progress);
        let frac = progress.current(accumulator.total_frames);
        emitter.maybe_emit(&mut accumulator, frac);
    }

    accumulator.finalize_short_stream();
    progress.finish(on_progress);
    emitter.flush(&mut accumulator);
    Ok(accumulator.finish())
}

fn sample_buffer_to_f32(src: &SampleBuffer, dst: &mut Vec<f32>) {
    dst.clear();
    match src {
        SampleBuffer::S16(samples) => {
            const SCALE: f32 = 1.0 / 32_768.0;
            dst.reserve(samples.len());
            for &s in samples {
                dst.push(f32::from(s) * SCALE);
            }
        }
        SampleBuffer::S24(samples) => {
            const SCALE: f64 = 1.0 / 8_388_608.0;
            dst.reserve(samples.len());
            for &s in samples {
                dst.push((f64::from(s) * SCALE) as f32);
            }
        }
        SampleBuffer::S32(samples) => {
            const SCALE: f64 = 1.0 / 2_147_483_648.0;
            dst.reserve(samples.len());
            for &s in samples {
                dst.push((f64::from(s) * SCALE) as f32);
            }
        }
        SampleBuffer::F32(samples) => {
            dst.reserve(samples.len());
            for &s in samples {
                dst.push(if s.is_finite() { s } else { 0.0 });
            }
        }
        SampleBuffer::F64(samples) => {
            dst.reserve(samples.len());
            for &s in samples {
                dst.push(if s.is_finite() { s as f32 } else { 0.0 });
            }
        }
        SampleBuffer::Dsd(_) => {}
    }
}

fn choose_spectrogram_dsd_pcm_rate(dsd_rate_hz: u32) -> u32 {
    const SUPPORTED_RATIOS: [u32; 5] = [8, 16, 32, 64, 128];
    let preferred: &[u32] = if dsd_rate_hz.is_multiple_of(44_100) {
        &[88_200, 176_400, 352_800, 44_100]
    } else if dsd_rate_hz.is_multiple_of(48_000) {
        &[96_000, 192_000, 384_000, 48_000]
    } else {
        &[]
    };
    for &candidate in preferred {
        if dsd_rate_hz.is_multiple_of(candidate)
            && SUPPORTED_RATIOS.contains(&(dsd_rate_hz / candidate))
        {
            return candidate;
        }
    }
    for ratio in [32, 64, 16, 128, 8] {
        if dsd_rate_hz.is_multiple_of(ratio) {
            return (dsd_rate_hz / ratio).max(1);
        }
    }
    88_200
}

/// Analyses interleaved PCM already in memory; the deterministic test and fixture entry point.
pub fn compute_spectrogram_from_pcm(
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    fft_size: usize,
    window: WindowKind,
    max_columns: usize,
) -> SpectrogramData {
    let mut accumulator = Accumulator::new(
        sample_rate.max(1),
        channels.max(1),
        sanitize_spectrogram_fft_size(fft_size),
        window,
        max_columns,
        None,
    );
    accumulator.push_interleaved(samples);
    accumulator.finish()
}

struct StreamEmitter<'a> {
    started: Instant,
    last_emit: Option<Instant>,
    on_batch: Option<&'a mut dyn FnMut(SpectrogramColumnBatch)>,
}

impl<'a> StreamEmitter<'a> {
    fn new(on_batch: Option<&'a mut dyn FnMut(SpectrogramColumnBatch)>) -> Self {
        Self {
            started: Instant::now(),
            last_emit: None,
            on_batch,
        }
    }

    fn maybe_emit(&mut self, accumulator: &mut Accumulator, progress: f32) {
        let Some(on_batch) = self.on_batch.as_deref_mut() else {
            return;
        };
        let unsent = accumulator.unsent_columns();
        if unsent == 0 {
            return;
        }
        let now = Instant::now();
        let should_emit = match self.last_emit {
            None => {
                unsent >= FIRST_BATCH_MIN_COLUMNS
                    || now.duration_since(self.started) >= FIRST_BATCH_MAX_WAIT
            }
            Some(last) => now.duration_since(last) >= SUBSEQUENT_BATCH_INTERVAL,
        };
        if should_emit && let Some(batch) = accumulator.take_batch(progress) {
            self.last_emit = Some(now);
            on_batch(batch);
        }
    }

    fn flush(&mut self, accumulator: &mut Accumulator) {
        let Some(on_batch) = self.on_batch.as_deref_mut() else {
            return;
        };
        if let Some(batch) = accumulator.take_batch(1.0) {
            self.last_emit = Some(Instant::now());
            on_batch(batch);
        }
    }
}

fn count_chunk(counter: Option<&AtomicU64>) {
    if let Some(counter) = counter {
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

fn cancelled_error() -> AudioDecodeError {
    AudioDecodeError::new(
        AudioDecodeErrorCode::Cancelled,
        "Spectrogram analysis cancelled",
    )
}

/// Throttled progress emitter: at most one callback per 1 % change.
struct Progress {
    expected_frames: Option<f64>,
    last: f32,
}

impl Progress {
    fn new(expected_duration_ms: Option<f64>, sample_rate: u32) -> Self {
        let expected_frames = expected_duration_ms
            .filter(|ms| ms.is_finite() && *ms > 0.0)
            .map(|ms| ms / 1000.0 * f64::from(sample_rate));
        Self {
            expected_frames,
            last: -1.0,
        }
    }

    fn current(&self, frames: u64) -> f32 {
        let Some(expected) = self.expected_frames.filter(|expected| *expected > 0.0) else {
            return 0.0;
        };
        let progress = (frames as f64 / expected) as f32;
        if progress.is_finite() {
            progress.clamp(0.0, 0.99)
        } else {
            0.0
        }
    }

    fn update(&mut self, frames: u64, on: &mut impl FnMut(f32)) {
        let Some(expected) = self.expected_frames.filter(|expected| *expected > 0.0) else {
            return;
        };
        let progress = (frames as f64 / expected) as f32;
        self.emit(progress, on);
    }

    fn finish(&mut self, on: &mut impl FnMut(f32)) {
        self.last = 1.0;
        on(1.0);
    }

    fn emit(&mut self, progress: f32, on: &mut impl FnMut(f32)) {
        let progress = if progress.is_finite() {
            progress.clamp(0.0, 0.99)
        } else {
            0.0
        };
        if progress - self.last >= 0.01 {
            self.last = progress;
            on(progress);
        }
    }
}

#[cfg(test)]
fn quantize_db(db: f32) -> i16 {
    let db = if db.is_finite() { db } else { DB_FLOOR };
    (db.clamp(DB_FLOOR, 0.0) * 100.0).round() as i16
}

#[inline(always)]
fn power_to_quantized_db(re: f32, im: f32, scale_sq: f32) -> i16 {
    const HUNDRED_DB_PER_LOG2: f32 = 1000.0 * std::f32::consts::LOG10_2;
    let power = (re * re + im * im) * scale_sq;
    let clamped = if power.is_finite() {
        power.clamp(1.0e-16, 1.0)
    } else {
        1.0e-16
    };
    ((HUNDRED_DB_PER_LOG2 * fast_log2_f32(clamped)).round() as i16).clamp(-16_000, 0)
}

/// One streaming STFT pass: rolling windows -> quantised columns -> stats.
struct Accumulator {
    sample_rate: u32,
    /// Source channel count (may exceed [`MAX_ANALYZED_CHANNELS`] for `Combined` stats).
    channels: u16,
    /// Channels actually transformed and stored.
    analyzed: usize,
    fft_size: usize,
    bins: usize,
    window: WindowKind,
    scale_sq: f32,
    window_coeffs: Vec<f32>,
    fft_full: Option<FftPlan>,
    fft_half: Option<FftPlan>,
    rfft_twiddles: Vec<(f32, f32)>,
    re: Vec<f32>,
    im: Vec<f32>,
    rings: Vec<Vec<f32>>,
    ring_pos: usize,
    filled: usize,
    since_column: usize,
    hop: usize,
    columns: usize,
    emitted_columns: usize,
    pending_merges: u32,
    effective_max_columns: usize,
    grids: Vec<Vec<i16>>,
    mid_grid: Option<Vec<i16>>,
    side_grid: Option<Vec<i16>>,
    column_scratch: Vec<i16>,
    peak_abs: f32,
    sum_sq: f64,
    sample_count: u64,
    clipped: u64,
    total_frames: u64,
}

impl Accumulator {
    fn new(
        sample_rate: u32,
        channels: u16,
        fft_size: usize,
        window: WindowKind,
        max_columns: usize,
        expected_duration_ms: Option<f64>,
    ) -> Self {
        let channels = channels.max(1);
        let analyzed = usize::from(channels).min(MAX_ANALYZED_CHANNELS);
        let bins = fft_size / 2 + 1;
        let grid_count = if analyzed >= 2 { analyzed + 2 } else { 1 };
        let cap_by_mem = SPECTROGRAM_BUDGET_BYTES / (bins * grid_count * 2).max(1);
        let effective_max_columns = max_columns.clamp(64, 2048).min(cap_by_mem.max(64)) & !1;
        let hop = initial_hop(
            fft_size,
            effective_max_columns,
            expected_duration_ms,
            sample_rate,
        );
        let window_coeffs = build_window(window, fft_size);
        let window_sum = window_coeffs.iter().sum::<f32>().max(f32::MIN_POSITIVE);
        let scale = 2.0 / window_sum;
        let scale_sq = scale * scale;
        let fft_full = (analyzed >= 2).then(|| FftPlan::new(fft_size));
        let has_odd_channel = analyzed % 2 == 1;
        let half_n = fft_size / 2;
        let fft_half = has_odd_channel.then(|| FftPlan::new(half_n));
        let rfft_twiddles = if has_odd_channel {
            build_rfft_twiddles(fft_size)
        } else {
            Vec::new()
        };
        let grids = vec![Vec::new(); analyzed];
        let (mid_grid, side_grid) = if analyzed >= 2 {
            (Some(Vec::new()), Some(Vec::new()))
        } else {
            (None, None)
        };
        Self {
            sample_rate,
            channels,
            analyzed,
            fft_size,
            bins,
            window,
            scale_sq,
            window_coeffs,
            fft_full,
            fft_half,
            rfft_twiddles,
            re: vec![0.0; fft_size],
            im: vec![0.0; fft_size],
            rings: (0..analyzed).map(|_| vec![0.0; fft_size]).collect(),
            ring_pos: 0,
            filled: 0,
            since_column: 0,
            hop: hop.max(1),
            columns: 0,
            emitted_columns: 0,
            pending_merges: 0,
            effective_max_columns: effective_max_columns.max(2),
            grids,
            mid_grid,
            side_grid,
            column_scratch: vec![0; bins],
            peak_abs: 0.0,
            sum_sq: 0.0,
            sample_count: 0,
            clipped: 0,
            total_frames: 0,
        }
    }

    fn push_interleaved(&mut self, samples: &[f32]) {
        let stride = usize::from(self.channels);
        if stride == 0 {
            return;
        }
        let frames = samples.len() / stride;
        let sample_end = frames * stride;
        if sample_end == 0 {
            return;
        }

        const CLIP_THRESHOLD: f32 = 1.0 - 1.0e-6;
        let mut peak_abs = self.peak_abs;
        let mut sum_sq = self.sum_sq;
        let mut clipped = self.clipped;
        for block in samples[..sample_end].chunks(512) {
            let (chunks, rem) = block.as_chunks::<4>();
            let (mut p0, mut p1, mut p2, mut p3) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            let (mut s0, mut s1, mut s2, mut s3) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
            for &[x0, x1, x2, x3] in chunks {
                p0 = p0.max(x0.abs());
                p1 = p1.max(x1.abs());
                p2 = p2.max(x2.abs());
                p3 = p3.max(x3.abs());
                let (d0, d1, d2, d3) = (f64::from(x0), f64::from(x1), f64::from(x2), f64::from(x3));
                s0 = d0.mul_add(d0, s0);
                s1 = d1.mul_add(d1, s1);
                s2 = d2.mul_add(d2, s2);
                s3 = d3.mul_add(d3, s3);
            }
            let mut blk_peak = p0.max(p1).max(p2.max(p3));
            let mut blk_sq = (s0 + s1) + (s2 + s3);
            for &sample in rem {
                blk_peak = blk_peak.max(sample.abs());
                let d = f64::from(sample);
                blk_sq = d.mul_add(d, blk_sq);
            }
            peak_abs = peak_abs.max(blk_peak);
            sum_sq += blk_sq;
            if blk_peak >= CLIP_THRESHOLD {
                for &sample in block {
                    clipped += u64::from(sample.abs() >= CLIP_THRESHOLD);
                }
            }
        }
        self.peak_abs = peak_abs;
        self.sum_sq = sum_sq;
        self.clipped = clipped;
        self.sample_count += sample_end as u64;

        let n = self.fft_size;
        let mask = n - 1;
        let mut cursor = 0usize;
        while cursor < frames {
            let remaining = frames - cursor;
            let need_fill = n - self.filled;
            let need_hop = self.hop.saturating_sub(self.since_column);
            let needed = need_fill.max(need_hop).max(1);
            let advance = remaining.min(needed);

            let copy_frames = advance.min(n);
            let skip = advance - copy_frames;
            let start_frame = cursor + skip;

            // Fast path: when a single advance covers the full FFT window and triggers an emit
            // on stereo interleaved input, window directly into `re`/`im` without touching rings.
            if self.analyzed == 2
                && stride == 2
                && self.hop >= n
                && copy_frames == n
                && self.since_column + advance >= self.hop
            {
                let base = start_frame * 2;
                let pairs = samples[base..base + n * 2].as_chunks::<2>().0;
                for (((&[l, r], &w), dst_r), dst_i) in pairs
                    .iter()
                    .zip(&self.window_coeffs)
                    .zip(&mut self.re)
                    .zip(&mut self.im)
                {
                    *dst_r = l * w;
                    *dst_i = r * w;
                }
                self.ring_pos = (self.ring_pos + advance) & mask;
                self.filled = n;
                self.total_frames += advance as u64;
                cursor += advance;
                self.emit_stereo_from_windowed();
                self.since_column = 0;
                continue;
            }

            let write_start = (self.ring_pos + skip) & mask;
            let first_part = copy_frames.min(n - write_start);
            let second_part = copy_frames - first_part;

            self.write_ring_slices(
                samples,
                stride,
                start_frame,
                write_start,
                first_part,
                second_part,
            );

            self.ring_pos = (self.ring_pos + advance) & mask;
            self.filled = (self.filled + advance).min(n);
            self.total_frames += advance as u64;
            self.since_column += advance;
            cursor += advance;

            if self.filled == n && self.since_column >= self.hop {
                self.emit_column();
                self.since_column = 0;
            }
        }
    }

    fn write_ring_slices(
        &mut self,
        samples: &[f32],
        stride: usize,
        start_frame: usize,
        write_start: usize,
        first_part: usize,
        second_part: usize,
    ) {
        let mut write_seg = |src_frame: usize, dst_off: usize, count: usize| {
            if count == 0 {
                return;
            }
            if self.analyzed == 1 && stride == 1 {
                self.rings[0][dst_off..dst_off + count]
                    .copy_from_slice(&samples[src_frame..src_frame + count]);
            } else if self.analyzed == 2 && stride == 2 {
                let (head, tail) = self.rings.split_at_mut(1);
                let (left, right) = (&mut head[0], &mut tail[0]);
                let base = src_frame * 2;
                for (i, &[l, r]) in samples[base..base + count * 2]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .enumerate()
                {
                    left[dst_off + i] = l;
                    right[dst_off + i] = r;
                }
            } else {
                let base = src_frame * stride;
                for (i, frame) in samples[base..base + count * stride]
                    .chunks_exact(stride)
                    .enumerate()
                {
                    for (ch, ring) in self.rings.iter_mut().enumerate() {
                        ring[dst_off + i] = frame[ch];
                    }
                }
            }
        };
        write_seg(start_frame, write_start, first_part);
        write_seg(start_frame + first_part, 0, second_part);
    }

    /// Emits a stereo column from `self.re`/`self.im` already windowed.
    fn emit_stereo_from_windowed(&mut self) {
        if let Some(fft_full) = self.fft_full.as_ref() {
            fft_full.transform(&mut self.re, &mut self.im);
            self.store_pair_spectrum(0);
        }
        self.columns += 1;
        if self.columns >= self.effective_max_columns {
            self.merge_columns();
        }
    }

    fn store_pair_spectrum(&mut self, pair_idx: usize) {
        let n = self.fft_size;
        let half = n / 2;
        let bins = self.bins;
        let scale_sq = self.scale_sq;
        let ch_a = pair_idx * 2;
        let ch_b = ch_a + 1;
        let (head, tail) = self.grids.split_at_mut(ch_b);
        let grid_a = &mut head[ch_a];
        let grid_b = &mut tail[0];
        let old_a = grid_a.len();
        let old_b = grid_b.len();
        grid_a.resize(old_a + bins, 0);
        grid_b.resize(old_b + bins, 0);
        let out_a = &mut grid_a[old_a..old_a + bins];
        let out_b = &mut grid_b[old_b..old_b + bins];

        let pair_scale_sq = 0.25 * scale_sq;
        let ms_scale_sq = 0.0625 * scale_sq;
        let re_s = &self.re[..n];
        let im_s = &self.im[..n];

        if pair_idx == 0
            && let (Some(mid), Some(side)) = (self.mid_grid.as_mut(), self.side_grid.as_mut())
        {
            let old_m = mid.len();
            let old_s = side.len();
            mid.resize(old_m + bins, 0);
            side.resize(old_s + bins, 0);
            let out_m = &mut mid[old_m..old_m + bins];
            let out_s = &mut side[old_s..old_s + bins];

            let (r0, i0) = (re_s[0], im_s[0]);
            out_a[0] = power_to_quantized_db(r0, 0.0, scale_sq);
            out_b[0] = power_to_quantized_db(i0, 0.0, scale_sq);
            out_m[0] = power_to_quantized_db(r0 + i0, 0.0, pair_scale_sq);
            out_s[0] = power_to_quantized_db(r0 - i0, 0.0, pair_scale_sq);

            for k in 1..half {
                let m = n - k;
                let (zr_k, zi_k, zr_m, zi_m) = (re_s[k], im_s[k], re_s[m], im_s[m]);
                let (a_re, a_im, b_re, b_im) = (zr_k + zr_m, zi_k - zi_m, zi_k + zi_m, zr_m - zr_k);
                out_a[k] = power_to_quantized_db(a_re, a_im, pair_scale_sq);
                out_b[k] = power_to_quantized_db(b_re, b_im, pair_scale_sq);
                out_m[k] = power_to_quantized_db(a_re + b_re, a_im + b_im, ms_scale_sq);
                out_s[k] = power_to_quantized_db(a_re - b_re, a_im - b_im, ms_scale_sq);
            }

            let (rh, ih) = (re_s[half], im_s[half]);
            out_a[half] = power_to_quantized_db(rh, 0.0, scale_sq);
            out_b[half] = power_to_quantized_db(ih, 0.0, scale_sq);
            out_m[half] = power_to_quantized_db(rh + ih, 0.0, pair_scale_sq);
            out_s[half] = power_to_quantized_db(rh - ih, 0.0, pair_scale_sq);
        } else {
            out_a[0] = power_to_quantized_db(re_s[0], 0.0, scale_sq);
            out_b[0] = power_to_quantized_db(im_s[0], 0.0, scale_sq);
            for k in 1..half {
                let m = n - k;
                let (zr_k, zi_k, zr_m, zi_m) = (re_s[k], im_s[k], re_s[m], im_s[m]);
                let (a_re, a_im, b_re, b_im) = (zr_k + zr_m, zi_k - zi_m, zi_k + zi_m, zr_m - zr_k);
                out_a[k] = power_to_quantized_db(a_re, a_im, pair_scale_sq);
                out_b[k] = power_to_quantized_db(b_re, b_im, pair_scale_sq);
            }
            out_a[half] = power_to_quantized_db(re_s[half], 0.0, scale_sq);
            out_b[half] = power_to_quantized_db(im_s[half], 0.0, scale_sq);
        }
    }

    /// Computes one column for every lane and merges 2:1 when the adaptive ceiling is reached.
    fn emit_column(&mut self) {
        let n = self.fft_size;
        let half = n / 2;
        let mask = n - 1;
        let pos = self.ring_pos & mask;
        let filled = self.filled;
        let bins = self.bins;
        let scale_sq = self.scale_sq;

        let pair_count = self.analyzed / 2;
        if self.fft_full.is_some() {
            for pair_idx in 0..pair_count {
                let ch_a = pair_idx * 2;
                let ch_b = ch_a + 1;
                Self::window_pair_into(
                    &self.rings[ch_a],
                    &self.rings[ch_b],
                    &self.window_coeffs,
                    pos,
                    filled,
                    n,
                    &mut self.re,
                    &mut self.im,
                );
                if let Some(fft_full) = self.fft_full.as_ref() {
                    fft_full.transform(&mut self.re, &mut self.im);
                }
                self.store_pair_spectrum(pair_idx);
            }
        }

        if self.analyzed % 2 == 1
            && let Some(fft_half) = self.fft_half.as_ref()
        {
            let ch = self.analyzed - 1;
            Self::window_mono_packed_into(
                &self.rings[ch],
                &self.window_coeffs,
                pos,
                filled,
                n,
                &mut self.re[..half],
                &mut self.im[..half],
            );
            fft_half.transform(&mut self.re[..half], &mut self.im[..half]);
            self.column_scratch.resize(bins, 0);
            let zr0 = self.re[0];
            let zi0 = self.im[0];
            self.column_scratch[0] = power_to_quantized_db(zr0 + zi0, 0.0, scale_sq);
            self.column_scratch[half] = power_to_quantized_db(zr0 - zi0, 0.0, scale_sq);
            for k in 1..=half / 2 {
                let m = half - k;
                let (zr_k, zi_k) = (self.re[k], self.im[k]);
                let (zr_m, zi_m) = (self.re[m], self.im[m]);
                let e_re = 0.5 * (zr_k + zr_m);
                let e_im = 0.5 * (zi_k - zi_m);
                let o_re = 0.5 * (zi_k + zi_m);
                let o_im = -0.5 * (zr_k - zr_m);
                let (wr, wi) = self.rfft_twiddles[k];
                let tr = wr * o_re - wi * o_im;
                let ti = wr * o_im + wi * o_re;
                self.column_scratch[k] = power_to_quantized_db(e_re + tr, e_im + ti, scale_sq);
                self.column_scratch[m] = power_to_quantized_db(e_re - tr, ti - e_im, scale_sq);
            }
            self.grids[ch].extend_from_slice(&self.column_scratch);
        }

        self.columns += 1;
        if self.columns >= self.effective_max_columns {
            self.merge_columns();
        }
    }

    fn window_pair_into(
        ring_a: &[f32],
        ring_b: &[f32],
        window_coeffs: &[f32],
        pos: usize,
        filled: usize,
        n: usize,
        re: &mut [f32],
        im: &mut [f32],
    ) {
        if filled >= n {
            let tail = n - pos;
            let (w_hi, w_lo) = window_coeffs.split_at(tail);
            let ra_hi = &ring_a[pos..];
            let rb_hi = &ring_b[pos..];
            for i in 0..tail {
                let w = w_hi[i];
                re[i] = ra_hi[i] * w;
                im[i] = rb_hi[i] * w;
            }
            let ra_lo = &ring_a[..pos];
            let rb_lo = &ring_b[..pos];
            for i in 0..pos {
                let w = w_lo[i];
                re[tail + i] = ra_lo[i] * w;
                im[tail + i] = rb_lo[i] * w;
            }
        } else {
            let count = filled.min(n);
            for i in 0..count {
                let w = window_coeffs[i];
                re[i] = ring_a[i] * w;
                im[i] = ring_b[i] * w;
            }
            re[count..n].fill(0.0);
            im[count..n].fill(0.0);
        }
    }

    fn window_mono_packed_into(
        ring: &[f32],
        window_coeffs: &[f32],
        pos: usize,
        filled: usize,
        n: usize,
        re: &mut [f32],
        im: &mut [f32],
    ) {
        let half = n / 2;
        if filled >= n {
            let tail = n - pos;
            if pos & 1 == 0 {
                let tail_pairs = tail / 2;
                let lo_pairs = pos / 2;
                for j in 0..tail_pairs {
                    let s = pos + 2 * j;
                    let w = 2 * j;
                    re[j] = ring[s] * window_coeffs[w];
                    im[j] = ring[s + 1] * window_coeffs[w + 1];
                }
                for j in 0..lo_pairs {
                    let s = 2 * j;
                    let w = tail + 2 * j;
                    re[tail_pairs + j] = ring[s] * window_coeffs[w];
                    im[tail_pairs + j] = ring[s + 1] * window_coeffs[w + 1];
                }
            } else {
                let tail_pairs = tail / 2;
                let lo_pairs = (pos - 1) / 2;
                for j in 0..tail_pairs {
                    let s = pos + 2 * j;
                    let w = 2 * j;
                    re[j] = ring[s] * window_coeffs[w];
                    im[j] = ring[s + 1] * window_coeffs[w + 1];
                }
                re[tail_pairs] = ring[n - 1] * window_coeffs[tail - 1];
                im[tail_pairs] = ring[0] * window_coeffs[tail];
                for j in 0..lo_pairs {
                    let s = 1 + 2 * j;
                    let w = tail + 1 + 2 * j;
                    re[tail_pairs + 1 + j] = ring[s] * window_coeffs[w];
                    im[tail_pairs + 1 + j] = ring[s + 1] * window_coeffs[w + 1];
                }
            }
        } else {
            let count = filled.min(n);
            let pairs = count / 2;
            for j in 0..pairs {
                let idx = 2 * j;
                re[j] = ring[idx] * window_coeffs[idx];
                im[j] = ring[idx + 1] * window_coeffs[idx + 1];
            }
            if count & 1 == 1 {
                re[pairs] = ring[count - 1] * window_coeffs[count - 1];
                im[pairs] = 0.0;
                re[pairs + 1..half].fill(0.0);
                im[pairs + 1..half].fill(0.0);
            } else {
                re[pairs..half].fill(0.0);
                im[pairs..half].fill(0.0);
            }
        }
    }

    fn merge_columns(&mut self) {
        let bins = self.bins;
        for grid in &mut self.grids {
            merge_grid(grid, bins);
        }
        if let Some(grid) = self.mid_grid.as_mut() {
            merge_grid(grid, bins);
        }
        if let Some(grid) = self.side_grid.as_mut() {
            merge_grid(grid, bins);
        }
        self.columns /= 2;
        self.emitted_columns /= 2;
        self.pending_merges += 1;
        self.hop = self.hop.saturating_mul(2);
    }

    fn unsent_columns(&self) -> usize {
        self.columns.saturating_sub(self.emitted_columns)
    }

    fn take_batch(&mut self, progress: f32) -> Option<SpectrogramColumnBatch> {
        let appended_columns = self.unsent_columns();
        if appended_columns == 0 {
            return None;
        }
        let start_idx = self.emitted_columns * self.bins;
        let grids = self
            .grids
            .iter()
            .map(|grid| grid[start_idx..].to_vec())
            .collect();
        let mid_grid = self
            .mid_grid
            .as_ref()
            .map(|grid| grid[start_idx..].to_vec());
        let side_grid = self
            .side_grid
            .as_ref()
            .map(|grid| grid[start_idx..].to_vec());
        let merge_count = self.pending_merges;
        self.emitted_columns = self.columns;
        self.pending_merges = 0;
        Some(SpectrogramColumnBatch {
            sample_rate: self.sample_rate,
            channels: self.channels,
            fft_size: self.fft_size,
            window: self.window,
            freq_bins: self.bins,
            merge_count,
            appended_columns,
            total_frames: self.total_frames,
            progress: if progress.is_finite() {
                progress.clamp(0.0, 1.0)
            } else {
                0.0
            },
            grids,
            mid_grid,
            side_grid,
        })
    }

    fn finalize_short_stream(&mut self) {
        // A stream shorter than one FFT window still yields one zero-padded column.
        if self.columns == 0 && self.total_frames > 0 && self.filled > 0 {
            self.emit_column();
        }
    }

    fn finish(mut self) -> SpectrogramData {
        self.finalize_short_stream();
        let duration_secs = if self.sample_rate > 0 {
            self.total_frames as f64 / f64::from(self.sample_rate)
        } else {
            0.0
        };
        let rms_linear = if self.sample_count > 0 {
            (self.sum_sq / self.sample_count as f64).sqrt() as f32
        } else {
            0.0
        };
        let measured_cutoff_hz = self.measured_cutoff();
        SpectrogramData {
            stats: SpectrogramStats {
                sample_rate: self.sample_rate,
                channels: self.channels,
                total_frames: self.total_frames,
                duration_secs,
                peak_dbfs: linear_to_dbfs(self.peak_abs, DB_FLOOR),
                rms_dbfs: linear_to_dbfs(rms_linear, DB_FLOOR),
                clipped_samples: self.clipped,
                measured_cutoff_hz,
            },
            fft_size: self.fft_size,
            window: self.window,
            columns: self.columns,
            freq_bins: self.bins,
            grids: self.grids,
            mid_grid: self.mid_grid,
            side_grid: self.side_grid,
        }
    }

    /// Highest sustained frequency above the noise floor, or `None` for silence.
    fn measured_cutoff(&self) -> Option<f32> {
        if self.columns == 0 || self.bins < 3 || self.grids.is_empty() {
            return None;
        }
        let bins = self.bins;
        let grid = &self.grids[0];
        let mut voiced = Vec::new();
        for (column, slice) in grid.chunks_exact(bins).enumerate() {
            let peak = slice.iter().copied().max().unwrap_or(i16::MIN);
            if peak > -7_500 {
                voiced.push(column);
            }
        }
        if voiced.is_empty() {
            return None;
        }
        const TILE: usize = 32;
        let voiced_len = voiced.len();
        let mut envelope = vec![i16::MIN; bins];
        let mut tile_buf = vec![0i16; TILE * voiced_len];
        let p95_index = (voiced_len * 95 / 100).min(voiced_len - 1);
        for bin_base in (0..bins).step_by(TILE) {
            let tile_bins = (bins - bin_base).min(TILE);
            for (v_idx, &column) in voiced.iter().enumerate() {
                let row = &grid[column * bins + bin_base..column * bins + bin_base + tile_bins];
                for (t, &val) in row.iter().enumerate() {
                    tile_buf[t * voiced_len + v_idx] = val;
                }
            }
            for t in 0..tile_bins {
                let slice = &mut tile_buf[t * voiced_len..(t + 1) * voiced_len];
                let (_, &mut p95, _) = slice.select_nth_unstable(p95_index);
                envelope[bin_base + t] = p95;
            }
        }
        let max_envelope = envelope.iter().copied().max().unwrap_or(i16::MIN);
        if max_envelope <= -8_500 {
            return None;
        }
        let top_start = (bins * 95 / 100).min(bins - 1);
        let mut top = envelope[top_start..].to_vec();
        let mid = top.len() / 2;
        let (_, &mut median, _) = top.select_nth_unstable(mid);
        let noise_floor = median.min(-7_000);
        let threshold = (-8_500_i16).max(noise_floor.saturating_add(1_200));
        for bin in (2..bins).rev() {
            if envelope[bin] >= threshold
                && envelope[bin - 1] >= threshold
                && envelope[bin - 2] >= threshold
            {
                let hz = bin as f32 * self.sample_rate as f32 / self.fft_size as f32;
                return Some(hz.min(self.sample_rate as f32 * 0.5));
            }
        }
        None
    }
}

fn merge_grid(grid: &mut Vec<i16>, bins: usize) {
    if bins == 0 {
        return;
    }
    let pairs = grid.len() / bins / 2;
    for pair in 0..pairs {
        let first = 2 * pair * bins;
        let second = (2 * pair + 1) * bins;
        let dest = pair * bins;
        for bin in 0..bins {
            grid[dest + bin] = grid[first + bin].max(grid[second + bin]);
        }
    }
    grid.truncate(pairs * bins);
}

fn initial_hop(
    fft_size: usize,
    effective_max_columns: usize,
    expected_duration_ms: Option<f64>,
    sample_rate: u32,
) -> usize {
    let quarter = (fft_size / 4).max(1);
    let Some(ms) = expected_duration_ms.filter(|ms| ms.is_finite() && *ms > 0.0) else {
        return (fft_size / 2).max(1);
    };
    let estimated_frames = (ms / 1000.0 * f64::from(sample_rate)).max(0.0) as usize;
    quarter
        .max(estimated_frames / effective_max_columns.max(1))
        .max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::fft_in_place;
    use std::path::Path;

    fn sine_samples(
        sample_rate: u32,
        channels: u16,
        seconds: f64,
        tones: &[(f64, f32)],
    ) -> Vec<f32> {
        let frames = (seconds * f64::from(sample_rate)).round() as usize;
        let stride = usize::from(channels);
        let mut samples = vec![0.0f32; frames * stride];
        for frame in 0..frames {
            let t = frame as f64 / f64::from(sample_rate);
            let value = tones
                .iter()
                .map(|(hz, amp)| (std::f64::consts::TAU * hz * t).sin() as f32 * amp)
                .sum::<f32>();
            for channel in 0..stride {
                samples[frame * stride + channel] = value;
            }
        }
        samples
    }

    fn write_wav(path: &Path, sample_rate: u32, channels: u16, samples: &[f32]) {
        let pcm: Vec<i16> = samples
            .iter()
            .map(|sample| (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16)
            .collect();
        let data_len = u32::try_from(pcm.len() * 2).unwrap();
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        let byte_rate = sample_rate * u32::from(channels) * 2;
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
        bytes.extend_from_slice(&(channels * 2).to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for sample in &pcm {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn sine_wave_peaks_at_expected_frequency_and_detects_cutoff_and_clipping() {
        let sample_rate = 48_000u32;
        let mut samples = sine_samples(sample_rate, 2, 2.0, &[(1_000.0, 0.4), (18_000.0, 0.4)]);
        // Five deliberately clipped samples, one channel each.
        for index in [100, 500, 900, 1_300, 1_700] {
            samples[index * 2] = 1.0;
        }
        let data =
            compute_spectrogram_from_pcm(&samples, sample_rate, 2, 2048, WindowKind::Hann, 512);
        let duration = data.stats().duration_secs;
        let at = |hz: f32| {
            data.sample_db(
                SpectrogramChannelMode::Combined,
                0,
                duration * 0.5,
                hz,
                None,
                SpectrogramTimeAlign::Seconds,
            )
            .unwrap()
        };
        assert!(at(1_000.0) > -15.0, "1 kHz peak: {}", at(1_000.0));
        assert!(at(18_000.0) > -15.0, "18 kHz peak: {}", at(18_000.0));
        assert!(at(21_000.0) < -70.0, "above 20 kHz: {}", at(21_000.0));
        let cutoff = data.stats().measured_cutoff_hz.expect("a cutoff");
        assert!(
            (17_000.0..=19_500.0).contains(&cutoff),
            "cutoff {cutoff} Hz"
        );
        assert_eq!(data.stats().clipped_samples, 5);
    }

    #[test]
    fn mid_and_side_are_phase_accurate() {
        let sample_rate = 48_000u32;
        let frames = 48_000usize;
        let mut in_phase = Vec::with_capacity(frames * 2);
        let mut out_of_phase = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let t = frame as f64 / f64::from(sample_rate);
            let value = (std::f64::consts::TAU * 1_000.0 * t).sin() as f32 * 0.5;
            in_phase.push(value);
            in_phase.push(value);
            out_of_phase.push(value);
            out_of_phase.push(-value);
        }
        let sample = |data: &SpectrogramData, mode| {
            data.sample_db(
                mode,
                0,
                data.stats().duration_secs * 0.5,
                1_000.0,
                None,
                SpectrogramTimeAlign::Seconds,
            )
            .unwrap()
        };

        let same =
            compute_spectrogram_from_pcm(&in_phase, sample_rate, 2, 2048, WindowKind::Hann, 256);
        assert!(sample(&same, SpectrogramChannelMode::Mid) > -15.0);
        assert!(sample(&same, SpectrogramChannelMode::Side) < -100.0);

        let inverted = compute_spectrogram_from_pcm(
            &out_of_phase,
            sample_rate,
            2,
            2048,
            WindowKind::Hann,
            256,
        );
        assert!(sample(&inverted, SpectrogramChannelMode::Mid) < -100.0);
        assert!(sample(&inverted, SpectrogramChannelMode::Side) > -15.0);
    }

    #[test]
    fn online_column_merge_bounds_columns_and_memory_on_long_stream() {
        let samples = sine_samples(48_000, 1, 8.0, &[(1_000.0, 0.5)]);
        let data = compute_spectrogram_from_pcm(&samples, 48_000, 1, 2048, WindowKind::Hann, 64);
        assert!(data.columns() > 0);
        assert!(
            data.columns() <= 64,
            "columns {} exceeded the ceiling",
            data.columns()
        );
        assert!(
            data.approx_bytes() <= SPECTROGRAM_BUDGET_BYTES,
            "bytes {} exceeded the budget",
            data.approx_bytes()
        );
    }

    #[test]
    fn silent_and_ultrashort_streams_produce_finite_grid_without_cutoff() {
        let silence = vec![0.0f32; 48_000];
        let data = compute_spectrogram_from_pcm(&silence, 48_000, 1, 2048, WindowKind::Hann, 256);
        assert!(data.stats().peak_dbfs.is_finite());
        assert!(data.stats().rms_dbfs.is_finite());
        assert_eq!(data.stats().clipped_samples, 0);
        assert_eq!(data.stats().measured_cutoff_hz, None);
        let db = data
            .sample_db(
                SpectrogramChannelMode::Combined,
                0,
                0.5,
                1_000.0,
                None,
                SpectrogramTimeAlign::Seconds,
            )
            .expect("a grid sample");
        assert!(db.is_finite() && !db.is_nan());

        let ultra_short = sine_samples(48_000, 1, 20.0 / 48_000.0, &[(1_000.0, 0.5)]);
        let data =
            compute_spectrogram_from_pcm(&ultra_short, 48_000, 1, 2048, WindowKind::Hann, 256);
        assert_eq!(data.columns(), 1, "an ultra-short stream yields one column");
        assert_eq!(data.stats().measured_cutoff_hz, None);
        assert_eq!(data.stats().clipped_samples, 0);
        let db = data
            .sample_db(
                SpectrogramChannelMode::Combined,
                0,
                0.0,
                1_000.0,
                None,
                SpectrogramTimeAlign::Seconds,
            )
            .expect("a padded column");
        assert!(db.is_finite() && !db.is_nan());
    }

    #[test]
    fn diff_clamps_subfloor_dither_and_fills_missing_nyquist_with_floor() {
        // A: 96 kHz, a 30 kHz tone over sub-floor noise. B: 44.1 kHz digital zero.
        let sample_rate_a = 96_000u32;
        let frames = 48_000usize;
        let mut a = Vec::with_capacity(frames);
        let mut seed = 0x1234_5678u32;
        for frame in 0..frames {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let dither = f32::from((seed >> 24) as u8) / 255.0 * 2.0e-6 - 1.0e-6;
            let t = frame as f64 / f64::from(sample_rate_a);
            let tone = (std::f64::consts::TAU * 30_000.0 * t).sin() as f32 * 0.5;
            a.push(dither + tone);
        }
        let track_a =
            compute_spectrogram_from_pcm(&a, sample_rate_a, 1, 2048, WindowKind::Hann, 256);
        let track_b = compute_spectrogram_from_pcm(
            &vec![0.0f32; frames / 2],
            44_100,
            1,
            2048,
            WindowKind::Hann,
            256,
        );

        let floor_db = -120.0f32;
        let clamp = |db: f32| db.clamp(floor_db, 0.0);
        let read = |data: &SpectrogramData, hz: f32| {
            data.sample_db(
                SpectrogramChannelMode::Combined,
                0,
                0.25,
                hz,
                None,
                SpectrogramTimeAlign::Seconds,
            )
        };

        // Sub-floor dither on A and digital zero on B both clamp to the same floor: delta 0.
        let a_quiet = read(&track_a, 1_000.0).expect("dither floor");
        let b_quiet = read(&track_b, 1_000.0).expect("digital zero");
        assert!(a_quiet < -120.0, "dither floor {a_quiet} dB");
        assert!(b_quiet <= DB_FLOOR, "digital zero {b_quiet} dB");
        assert!((clamp(a_quiet) - clamp(b_quiet)).abs() < f32::EPSILON);

        // B has no coverage at 30 kHz, so it counts as the floor and A shows a positive delta.
        let a_high = read(&track_a, 30_000.0).expect("30 kHz tone");
        assert!(a_high > -20.0, "30 kHz tone {a_high} dB");
        assert!(
            read(&track_b, 30_000.0).is_none(),
            "30 kHz is above B's Nyquist"
        );
        assert!(clamp(a_high) - clamp(floor_db) > 20.0);
    }

    #[test]
    fn native_wav_decodes_without_ffmpeg_and_preserves_sample_rate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("native.wav");
        let samples = sine_samples(44_100, 1, 0.5, &[(1_000.0, 0.5)]);
        write_wav(&path, 44_100, 1, &samples);
        let request = SpectrogramRequest {
            file_path: path,
            ffmpeg_path: None,
            ffprobe_path: None,
            source_sample_rate: None,
            source_channels: None,
            start_ms: None,
            duration_ms: None,
            expected_duration_ms: None,
            fft_size: 2048,
            window: WindowKind::Hann,
            max_columns: 256,
            subtrack: None,
        };
        let cancel = DecodeCancelToken::new();
        let chunks = AtomicU64::new(0);
        let data =
            compute_spectrogram_with_chunk_counter(&request, &cancel, &mut |_| {}, Some(&chunks))
                .expect("native decode");
        assert!(chunks.load(Ordering::Relaxed) >= 1);
        assert_eq!(data.stats().sample_rate, 44_100);
        assert_eq!(data.stats().channels, 1);
        assert!(data.columns() > 0);
    }

    #[test]
    fn spectrogram_parts_round_trip_and_reject_invalid_grids() {
        let pcm = sine_samples(8_000, 2, 0.1, &[(1_000.0, 0.5)]);
        let parts =
            compute_spectrogram_from_pcm(&pcm, 8_000, 2, 512, WindowKind::Hann, 128).into_parts();
        assert_eq!(
            SpectrogramData::from_parts(parts.clone())
                .unwrap()
                .into_parts(),
            parts
        );
        for corrupt in [
            (|p: &mut SpectrogramDataParts| p.columns = 0) as fn(&mut SpectrogramDataParts),
            |p| p.freq_bins = 0,
            |p| p.columns = usize::MAX,
            |p| p.grids.clear(),
            |p| {
                p.grids[0].pop();
            },
            |p| {
                p.mid_grid = Some(vec![]);
            },
            |p| {
                p.side_grid = Some(vec![]);
            },
        ] {
            let mut malformed = parts.clone();
            corrupt(&mut malformed);
            assert_eq!(
                SpectrogramData::from_parts(malformed).unwrap_err().code(),
                AudioDecodeErrorCode::InvalidInput
            );
        }
    }

    #[test]
    fn cancel_token_aborts_decode_cleanly() {
        let cancel = DecodeCancelToken::new();
        cancel.cancel();
        let request = SpectrogramRequest {
            file_path: PathBuf::from("unused.wav"),
            ffmpeg_path: None,
            ffprobe_path: None,
            source_sample_rate: None,
            source_channels: None,
            start_ms: None,
            duration_ms: None,
            expected_duration_ms: None,
            fft_size: 2048,
            window: WindowKind::Hann,
            max_columns: 256,
            subtrack: None,
        };
        let error = compute_spectrogram(&request, &cancel, |_| {}).expect_err("cancelled");
        assert_eq!(error.code(), AudioDecodeErrorCode::Cancelled);
    }

    #[test]
    fn freq_scale_round_trips_linear_log_and_mel() {
        let max_hz = 24_000.0f32;
        for scale in [
            SpectrogramFreqScale::Linear,
            SpectrogramFreqScale::Log,
            SpectrogramFreqScale::Mel,
        ] {
            for step in 0..=20 {
                let y = step as f32 / 20.0;
                let hz = SpectrogramData::y_frac_to_hz(y, max_hz, scale);
                let back = SpectrogramData::hz_to_y_frac(hz, max_hz, scale);
                assert!(
                    (back - y).abs() < 1.0e-4,
                    "{scale:?} y={y} -> {hz} Hz -> {back}"
                );
            }
            assert!((SpectrogramData::y_frac_to_hz(1.0, max_hz, scale) - max_hz).abs() < 0.5);
        }
        assert_eq!(
            SpectrogramData::y_frac_to_hz(0.0, max_hz, SpectrogramFreqScale::Log),
            20.0
        );
        assert_eq!(
            SpectrogramData::y_frac_to_hz(0.0, max_hz, SpectrogramFreqScale::Linear),
            0.0
        );
        assert_eq!(
            SpectrogramData::y_frac_to_hz(0.0, max_hz, SpectrogramFreqScale::Mel),
            0.0
        );
    }

    #[test]
    fn fft_size_sanitizer_snaps_to_the_supported_set() {
        assert_eq!(sanitize_spectrogram_fft_size(0), 2048);
        assert_eq!(sanitize_spectrogram_fft_size(1024), 1024);
        assert_eq!(sanitize_spectrogram_fft_size(1500), 1024);
        assert_eq!(sanitize_spectrogram_fft_size(5000), 4096);
        assert_eq!(sanitize_spectrogram_fft_size(9000), 8192);
    }

    fn reference_stft_column(
        rings: &[Vec<f32>],
        ring_pos: usize,
        filled: usize,
        fft_size: usize,
        window_coeffs: &[f32],
        window_sum: f32,
    ) -> (Vec<Vec<i16>>, Option<Vec<i16>>, Option<Vec<i16>>) {
        let bins = fft_size / 2 + 1;
        let scale = 2.0 / window_sum;
        let transform_ring = |ring: &[f32]| -> Vec<i16> {
            let mut re = vec![0.0f32; fft_size];
            let mut im = vec![0.0f32; fft_size];
            for (k, coeff) in window_coeffs.iter().enumerate() {
                if filled >= fft_size {
                    re[k] = ring[(ring_pos + k) % fft_size] * *coeff;
                } else if k < filled {
                    re[k] = ring[k] * *coeff;
                } else {
                    break;
                }
            }
            fft_in_place(&mut re, &mut im);
            (0..bins)
                .map(|bin| {
                    let magnitude = (re[bin] * re[bin] + im[bin] * im[bin]).sqrt() * scale;
                    let db = if magnitude > f32::MIN_POSITIVE {
                        20.0 * magnitude.log10()
                    } else {
                        DB_FLOOR
                    };
                    quantize_db(db)
                })
                .collect()
        };

        let grids: Vec<Vec<i16>> = rings.iter().map(|ring| transform_ring(ring)).collect();
        let (mid, side) = if rings.len() >= 2 {
            let mut mid_ring = vec![0.0f32; fft_size];
            let mut side_ring = vec![0.0f32; fft_size];
            for i in 0..fft_size {
                mid_ring[i] = (rings[0][i] + rings[1][i]) * 0.5;
                side_ring[i] = (rings[0][i] - rings[1][i]) * 0.5;
            }
            (
                Some(transform_ring(&mid_ring)),
                Some(transform_ring(&side_ring)),
            )
        } else {
            (None, None)
        };
        (grids, mid, side)
    }

    fn reference_measured_cutoff(
        grid: &[i16],
        columns: usize,
        bins: usize,
        sample_rate: u32,
        fft_size: usize,
    ) -> Option<f32> {
        if columns == 0 || bins < 3 || grid.is_empty() {
            return None;
        }
        let mut voiced = Vec::new();
        for (column, slice) in grid.chunks_exact(bins).enumerate() {
            let peak = slice.iter().copied().max().unwrap_or(i16::MIN);
            if f32::from(peak) * 0.01 > -75.0 {
                voiced.push(column);
            }
        }
        if voiced.is_empty() {
            return None;
        }
        let mut envelope = vec![DB_FLOOR; bins];
        let mut values = Vec::with_capacity(voiced.len());
        for (bin, slot) in envelope.iter_mut().enumerate() {
            values.clear();
            values.extend(
                voiced
                    .iter()
                    .map(|column| f32::from(grid[column * bins + bin]) * 0.01),
            );
            values.sort_unstable_by(f32::total_cmp);
            let index = (values.len() * 95 / 100).min(values.len().saturating_sub(1));
            *slot = values.get(index).copied().unwrap_or(DB_FLOOR);
        }
        let max_envelope = envelope.iter().copied().fold(f32::MIN, f32::max);
        if max_envelope <= -85.0 {
            return None;
        }
        let top_start = (bins * 95 / 100).min(bins - 1);
        let mut top = envelope[top_start..].to_vec();
        top.sort_unstable_by(f32::total_cmp);
        let noise_floor = top
            .get(top.len() / 2)
            .copied()
            .unwrap_or(DB_FLOOR)
            .min(-70.0);
        let threshold = (-85.0f32).max(noise_floor + 12.0);
        for bin in (2..bins).rev() {
            if envelope[bin] >= threshold
                && envelope[bin - 1] >= threshold
                && envelope[bin - 2] >= threshold
            {
                let hz = bin as f32 * sample_rate as f32 / fft_size as f32;
                return Some(hz.min(sample_rate as f32 * 0.5));
            }
        }
        None
    }

    fn reference_spectrogram_from_pcm(
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        fft_size: usize,
        window: WindowKind,
        max_columns: usize,
        expected_duration_ms: Option<f64>,
    ) -> (
        Vec<Vec<i16>>,
        Option<Vec<i16>>,
        Option<Vec<i16>>,
        usize,
        Option<f32>,
    ) {
        let analyzed = usize::from(channels.max(1)).min(MAX_ANALYZED_CHANNELS);
        let stride = usize::from(channels.max(1));
        let fft_size = sanitize_spectrogram_fft_size(fft_size);
        let bins = fft_size / 2 + 1;
        let grid_count = if analyzed >= 2 { analyzed + 2 } else { 1 };
        let cap_by_mem = SPECTROGRAM_BUDGET_BYTES / (bins * grid_count * 2).max(1);
        let effective_max_columns =
            (max_columns.clamp(64, 2048).min(cap_by_mem.max(64)) & !1).max(2);
        let mut hop = initial_hop(
            fft_size,
            effective_max_columns,
            expected_duration_ms,
            sample_rate,
        )
        .max(1);
        let window_coeffs = build_window(window, fft_size);
        let window_sum = window_coeffs.iter().sum::<f32>().max(f32::MIN_POSITIVE);
        let mut rings = vec![vec![0.0f32; fft_size]; analyzed];
        let mut grids = vec![Vec::new(); analyzed];
        let mut mid_grid = (analyzed >= 2).then(Vec::new);
        let mut side_grid = (analyzed >= 2).then(Vec::new);
        let mut ring_pos = 0usize;
        let mut filled = 0usize;
        let mut since_column = 0usize;
        let mut columns = 0usize;
        let frames = samples.len() / stride;
        for frame in 0..frames {
            let base = frame * stride;
            for (ch, ring) in rings.iter_mut().enumerate() {
                ring[ring_pos] = samples[base + ch];
            }
            ring_pos = (ring_pos + 1) % fft_size;
            filled = (filled + 1).min(fft_size);
            since_column += 1;
            if filled == fft_size && since_column >= hop {
                let (col_grids, col_mid, col_side) = reference_stft_column(
                    &rings,
                    ring_pos,
                    filled,
                    fft_size,
                    &window_coeffs,
                    window_sum,
                );
                for (dst, src) in grids.iter_mut().zip(col_grids) {
                    dst.extend_from_slice(&src);
                }
                if let (Some(dst), Some(src)) = (mid_grid.as_mut(), col_mid) {
                    dst.extend_from_slice(&src);
                }
                if let (Some(dst), Some(src)) = (side_grid.as_mut(), col_side) {
                    dst.extend_from_slice(&src);
                }
                columns += 1;
                if columns >= effective_max_columns {
                    for grid in &mut grids {
                        merge_grid(grid, bins);
                    }
                    if let Some(grid) = mid_grid.as_mut() {
                        merge_grid(grid, bins);
                    }
                    if let Some(grid) = side_grid.as_mut() {
                        merge_grid(grid, bins);
                    }
                    columns /= 2;
                    hop = hop.saturating_mul(2);
                }
                since_column = 0;
            }
        }
        if columns == 0 && frames > 0 && filled > 0 {
            let (col_grids, col_mid, col_side) = reference_stft_column(
                &rings,
                ring_pos,
                filled,
                fft_size,
                &window_coeffs,
                window_sum,
            );
            for (dst, src) in grids.iter_mut().zip(col_grids) {
                dst.extend_from_slice(&src);
            }
            if let (Some(dst), Some(src)) = (mid_grid.as_mut(), col_mid) {
                dst.extend_from_slice(&src);
            }
            if let (Some(dst), Some(src)) = (side_grid.as_mut(), col_side) {
                dst.extend_from_slice(&src);
            }
            columns += 1;
        }
        let cutoff = reference_measured_cutoff(&grids[0], columns, bins, sample_rate, fft_size);
        (grids, mid_grid, side_grid, columns, cutoff)
    }

    fn assert_grids_match_reference(
        label: &str,
        actual: &SpectrogramData,
        ref_grids: &[Vec<i16>],
        ref_mid: Option<&[i16]>,
        ref_side: Option<&[i16]>,
    ) {
        let compare_lane = |lane_name: &str, actual_grid: &[i16], expected_grid: &[i16]| {
            assert_eq!(
                actual_grid.len(),
                expected_grid.len(),
                "{label}/{lane_name} len"
            );
            let mut max_active_diff = 0i32;
            for (idx, (&a, &e)) in actual_grid.iter().zip(expected_grid.iter()).enumerate() {
                if e > -9_500 {
                    let diff = (i32::from(a) - i32::from(e)).abs();
                    max_active_diff = max_active_diff.max(diff);
                    assert!(
                        diff <= 2,
                        "{label}/{lane_name} cell {idx}: actual={a} expected={e} (diff={diff})"
                    );
                } else if e > -11_000 {
                    let diff = (i32::from(a) - i32::from(e)).abs();
                    assert!(
                        diff <= 25,
                        "{label}/{lane_name} low-level cell {idx}: actual={a} expected={e} (diff={diff})"
                    );
                } else {
                    assert!(
                        a <= -10_500,
                        "{label}/{lane_name} quiet cell {idx}: actual={a} expected={e}"
                    );
                }
            }
            assert!(max_active_diff <= 2);
        };
        assert_eq!(
            actual.physical_grids().len(),
            ref_grids.len(),
            "{label} grid count"
        );
        for (ch, (a, e)) in actual
            .physical_grids()
            .iter()
            .zip(ref_grids.iter())
            .enumerate()
        {
            compare_lane(&format!("ch{ch}"), a, e);
        }
        match (actual.mid_grid(), ref_mid) {
            (Some(a), Some(e)) => compare_lane("mid", a, e),
            (None, None) => {}
            other => panic!("{label} mid presence mismatch: {other:?}"),
        }
        match (actual.side_grid(), ref_side) {
            (Some(a), Some(e)) => compare_lane("side", a, e),
            (None, None) => {}
            other => panic!("{label} side presence mismatch: {other:?}"),
        }
    }

    #[test]
    fn packed_real_fft_matches_reference_across_dc_nyquist_channels_and_short_streams() {
        let sr = 48_000u32;

        // 1) DC offset (0.25) + Nyquist (sample_rate / 2) in mono and stereo.
        for channels in [1u16, 2u16] {
            let frames = 4096usize;
            let stride = usize::from(channels);
            let mut samples = vec![0.0f32; frames * stride];
            for frame in 0..frames {
                let nyq = if frame % 2 == 0 { 0.25 } else { -0.25 };
                let val = 0.25 + nyq;
                for ch in 0..stride {
                    samples[frame * stride + ch] = val;
                }
            }
            let actual =
                compute_spectrogram_from_pcm(&samples, sr, channels, 1024, WindowKind::Hann, 256);
            let (rg, rm, rs, rcols, rcutoff) = reference_spectrogram_from_pcm(
                &samples,
                sr,
                channels,
                1024,
                WindowKind::Hann,
                256,
                None,
            );
            assert_eq!(actual.columns(), rcols);
            assert_eq!(actual.stats().measured_cutoff_hz, rcutoff);
            assert_grids_match_reference(
                &format!("dc_nyq_ch{channels}"),
                &actual,
                &rg,
                rm.as_deref(),
                rs.as_deref(),
            );
            let dc = actual.physical_grids()[0][0];
            let nyq = actual.physical_grids()[0][actual.freq_bins() - 1];
            assert!(dc > -700 && dc < -500, "0.25 DC expected ~-602, got {dc}");
            assert!(
                nyq > -700 && nyq < -500,
                "0.25 Nyquist expected ~-602, got {nyq}"
            );
        }

        // 2) Asymmetric L-only (1 kHz) + R-only (7 kHz).
        let frames = 8192usize;
        let mut asym = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let t = frame as f64 / f64::from(sr);
            asym.push((std::f64::consts::TAU * 1_000.0 * t).sin() as f32 * 0.5);
            asym.push((std::f64::consts::TAU * 7_000.0 * t).sin() as f32 * 0.5);
        }
        let actual_asym = compute_spectrogram_from_pcm(&asym, sr, 2, 2048, WindowKind::Hann, 256);
        let (rg, rm, rs, rcols, rcutoff) =
            reference_spectrogram_from_pcm(&asym, sr, 2, 2048, WindowKind::Hann, 256, None);
        assert_eq!(actual_asym.columns(), rcols);
        assert_eq!(actual_asym.stats().measured_cutoff_hz, rcutoff);
        assert_grids_match_reference("asym_lr", &actual_asym, &rg, rm.as_deref(), rs.as_deref());

        // 3) In-phase / anti-phase Mid vs Side.
        let bin_freq = 43.0 * f64::from(sr) / 2048.0;
        let mut in_phase = Vec::with_capacity(frames * 2);
        let mut anti_phase = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let t = frame as f64 / f64::from(sr);
            let s = (std::f64::consts::TAU * bin_freq * t).sin() as f32 * 0.5;
            in_phase.extend_from_slice(&[s, s]);
            anti_phase.extend_from_slice(&[s, -s]);
        }
        let same = compute_spectrogram_from_pcm(&in_phase, sr, 2, 2048, WindowKind::Hann, 256);
        let (rg_same, rm_same, rs_same, _, _) =
            reference_spectrogram_from_pcm(&in_phase, sr, 2, 2048, WindowKind::Hann, 256, None);
        assert_grids_match_reference(
            "in_phase",
            &same,
            &rg_same,
            rm_same.as_deref(),
            rs_same.as_deref(),
        );
        let inverted =
            compute_spectrogram_from_pcm(&anti_phase, sr, 2, 2048, WindowKind::Hann, 256);
        let (rg_inv, rm_inv, rs_inv, _, _) =
            reference_spectrogram_from_pcm(&anti_phase, sr, 2, 2048, WindowKind::Hann, 256, None);
        assert_grids_match_reference(
            "anti_phase",
            &inverted,
            &rg_inv,
            rm_inv.as_deref(),
            rs_inv.as_deref(),
        );
        let mid_peak = same
            .sample_db(
                SpectrogramChannelMode::Mid,
                0,
                0.08,
                bin_freq as f32,
                None,
                SpectrogramTimeAlign::Seconds,
            )
            .unwrap();
        let side_cancel = same
            .sample_db(
                SpectrogramChannelMode::Side,
                0,
                0.08,
                bin_freq as f32,
                None,
                SpectrogramTimeAlign::Seconds,
            )
            .unwrap();
        assert!(
            (mid_peak - (-6.02)).abs() < 0.5,
            "in-phase Mid peak={mid_peak}"
        );
        assert!(
            side_cancel <= -150.0,
            "in-phase Side should cancel <= -150 dB, got {side_cancel}"
        );
        let mid_cancel = inverted
            .sample_db(
                SpectrogramChannelMode::Mid,
                0,
                0.08,
                bin_freq as f32,
                None,
                SpectrogramTimeAlign::Seconds,
            )
            .unwrap();
        let side_peak = inverted
            .sample_db(
                SpectrogramChannelMode::Side,
                0,
                0.08,
                bin_freq as f32,
                None,
                SpectrogramTimeAlign::Seconds,
            )
            .unwrap();
        assert!(
            mid_cancel <= -150.0,
            "anti-phase Mid should cancel <= -150 dB, got {mid_cancel}"
        );
        assert!(
            (side_peak - (-6.02)).abs() < 0.5,
            "anti-phase Side peak={side_peak}"
        );

        // 4) 1, 2, 3, and 6 channels + ultra-short (< fft_size) streams.
        for channels in [1u16, 2, 3, 6] {
            for &frames_count in &[6144usize, 300usize] {
                let stride = usize::from(channels);
                let mut pcm = Vec::with_capacity(frames_count * stride);
                for frame in 0..frames_count {
                    let t = frame as f64 / f64::from(sr);
                    for ch in 0..stride {
                        let hz = 500.0 + ch as f64 * 1_100.0;
                        pcm.push((std::f64::consts::TAU * hz * t).sin() as f32 * 0.4);
                    }
                }
                let actual = compute_spectrogram_from_pcm(
                    &pcm,
                    sr,
                    channels,
                    2048,
                    WindowKind::BlackmanHarris,
                    256,
                );
                let (rg, rm, rs, rcols, rcutoff) = reference_spectrogram_from_pcm(
                    &pcm,
                    sr,
                    channels,
                    2048,
                    WindowKind::BlackmanHarris,
                    256,
                    None,
                );
                assert_eq!(actual.columns(), rcols);
                assert_eq!(actual.stats().measured_cutoff_hz, rcutoff);
                if frames_count == 300 {
                    assert_eq!(actual.columns(), 1);
                }
                assert_grids_match_reference(
                    &format!("ch{channels}_frames{frames_count}"),
                    &actual,
                    &rg,
                    rm.as_deref(),
                    rs.as_deref(),
                );
            }
        }

        // 5) Odd ring_pos wrap in mono / trailing odd channel (hop = 281, odd!).
        for channels in [1u16, 3u16] {
            let frames_count = 8_000usize;
            let stride = usize::from(channels);
            let mut pcm = Vec::with_capacity(frames_count * stride);
            for frame in 0..frames_count {
                let t = frame as f64 / f64::from(sr);
                for ch in 0..stride {
                    let hz = 750.0 + ch as f64 * 1_500.0;
                    pcm.push((std::f64::consts::TAU * hz * t).sin() as f32 * 0.4);
                }
            }
            let expected_ms = Some(375.0); // 18_000 / 64 = 281 (odd hop)
            let mut acc =
                Accumulator::new(sr, channels, 1024, WindowKind::Hamming, 64, expected_ms);
            assert_eq!(
                acc.hop % 2,
                1,
                "expected odd hop for odd ring_pos coverage, got {}",
                acc.hop
            );
            acc.push_interleaved(&pcm);
            let actual = acc.finish();
            let (rg, rm, rs, rcols, rcutoff) = reference_spectrogram_from_pcm(
                &pcm,
                sr,
                channels,
                1024,
                WindowKind::Hamming,
                64,
                expected_ms,
            );
            assert_eq!(actual.columns(), rcols);
            assert_eq!(actual.stats().measured_cutoff_hz, rcutoff);
            assert_grids_match_reference(
                &format!("odd_hop_ch{channels}"),
                &actual,
                &rg,
                rm.as_deref(),
                rs.as_deref(),
            );
        }
    }

    #[test]
    fn block_skipping_ring_matches_frame_by_frame_when_hop_exceeds_fft_size() {
        let sr = 48_000u32;
        let frames = 480_000usize; // 10.0 s
        let mut samples = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let t = frame as f64 / f64::from(sr);
            let l = (std::f64::consts::TAU * 1_000.0 * t).sin() as f32 * 0.4
                + (std::f64::consts::TAU * 9_500.0 * t).sin() as f32 * 0.25;
            let r = (std::f64::consts::TAU * 2_500.0 * t).sin() as f32 * 0.35
                + (std::f64::consts::TAU * 14_000.0 * t).sin() as f32 * 0.2;
            samples.push(l);
            samples.push(r);
        }
        // Place clipped samples in both skipped and kept regions.
        samples[200] = 1.0;
        samples[3_740 * 2 + 1] = -1.0;

        let mut block_acc = Accumulator::new(sr, 2, 1024, WindowKind::Hann, 128, Some(10_000.0));
        assert!(
            block_acc.hop > block_acc.fft_size,
            "hop {} must exceed fft_size {}",
            block_acc.hop,
            block_acc.fft_size
        );
        for chunk in samples.chunks(16_384) {
            block_acc.push_interleaved(chunk);
        }
        let block_data = block_acc.finish();

        let mut frame_acc = Accumulator::new(sr, 2, 1024, WindowKind::Hann, 128, Some(10_000.0));
        for frame in samples.as_chunks::<2>().0 {
            frame_acc.push_interleaved(frame);
        }
        let frame_data = frame_acc.finish();

        assert_eq!(block_data.stats(), frame_data.stats());
        assert_eq!(block_data.columns(), frame_data.columns());
        assert_eq!(block_data.physical_grids(), frame_data.physical_grids());
        assert_eq!(block_data.mid_grid(), frame_data.mid_grid());
        assert_eq!(block_data.side_grid(), frame_data.side_grid());
    }

    #[test]
    fn progressive_builder_matches_batch_across_online_column_merges() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long_merge.wav");
        let sr = 48_000u32;
        let samples = sine_samples(sr, 2, 6.0, &[(1_000.0, 0.4), (11_000.0, 0.3)]);
        write_wav(&path, sr, 2, &samples);

        let request = SpectrogramRequest {
            file_path: path,
            ffmpeg_path: None,
            ffprobe_path: None,
            source_sample_rate: None,
            source_channels: None,
            start_ms: None,
            duration_ms: None,
            expected_duration_ms: None,
            fft_size: 1024,
            window: WindowKind::Hann,
            max_columns: 64,
            subtrack: None,
        };
        let cancel = DecodeCancelToken::new();
        let mut batches = Vec::new();
        let mut builder = ProgressiveSpectrogramBuilder::new();
        let streamed_final = compute_spectrogram_streaming(
            &request,
            &cancel,
            &mut |_| {},
            &mut |batch| {
                batches.push(batch.clone());
                builder.apply_batch(batch).expect("valid batch");
            },
            None,
        )
        .expect("streaming decode");

        assert!(
            batches.len() >= 2,
            "expected >= 2 batches, got {}",
            batches.len()
        );
        assert!(
            batches.iter().any(|batch| batch.merge_count >= 1),
            "expected at least one batch with merge_count >= 1, got {:?}",
            batches.iter().map(|b| b.merge_count).collect::<Vec<_>>()
        );
        let snapshot = builder.snapshot().expect("non-empty builder snapshot");
        assert_eq!(snapshot.columns(), streamed_final.columns());
        assert_eq!(snapshot.freq_bins(), streamed_final.freq_bins());
        assert_eq!(snapshot.physical_grids(), streamed_final.physical_grids());
        assert_eq!(snapshot.mid_grid(), streamed_final.mid_grid());
        assert_eq!(snapshot.side_grid(), streamed_final.side_grid());

        let batch_final = compute_spectrogram(&request, &cancel, |_| {}).expect("batch decode");
        assert_eq!(streamed_final.into_parts(), batch_final.into_parts());
    }

    #[test]
    fn progressive_builder_validates_batches_and_handles_merge_from_single_column() {
        let mut empty = ProgressiveSpectrogramBuilder::new();
        assert!(empty.snapshot().is_none());

        let valid_batch = |merge_count, cols, fill: i16| SpectrogramColumnBatch {
            sample_rate: 48_000,
            channels: 2,
            fft_size: 1024,
            window: WindowKind::Hann,
            freq_bins: 513,
            merge_count,
            appended_columns: cols,
            total_frames: cols as u64 * 512,
            progress: 0.25,
            grids: vec![vec![fill; cols * 513], vec![fill; cols * 513]],
            mid_grid: Some(vec![fill; cols * 513]),
            side_grid: Some(vec![fill; cols * 513]),
        };

        // Reject invalid dimensions on initial batch.
        let mut bad_zero_sr = valid_batch(0, 1, -1000);
        bad_zero_sr.sample_rate = 0;
        assert_eq!(
            empty.apply_batch(bad_zero_sr).unwrap_err().code(),
            AudioDecodeErrorCode::InvalidInput
        );

        let mut bad_grid_len = valid_batch(0, 2, -1000);
        bad_grid_len.grids[0].pop();
        assert_eq!(
            empty.apply_batch(bad_grid_len).unwrap_err().code(),
            AudioDecodeErrorCode::InvalidInput
        );

        // Apply a 1-column batch, then merge_count = 1 (which empties 1 -> 0 before appending 4).
        empty.apply_batch(valid_batch(0, 1, -500)).unwrap();
        assert_eq!(empty.snapshot().unwrap().columns(), 1);
        empty.apply_batch(valid_batch(1, 4, -800)).unwrap();
        let snap = empty.snapshot().unwrap();
        assert_eq!(snap.columns(), 4);
        assert!(snap.physical_grids()[0].iter().all(|&v| v == -800));

        // Reject metadata mismatch on subsequent batch.
        let mut bad_sr = valid_batch(0, 1, -1000);
        bad_sr.sample_rate = 44_100;
        assert_eq!(
            empty.apply_batch(bad_sr).unwrap_err().code(),
            AudioDecodeErrorCode::InvalidInput
        );
    }

    #[test]
    fn fft_plan_matches_reference_fft_in_place_across_sizes() {
        for size in [512usize, 1024, 2048, 4096, 8192] {
            let plan = FftPlan::new(size);
            let mut re_plan = Vec::with_capacity(size);
            let mut im_plan = Vec::with_capacity(size);
            for i in 0..size {
                re_plan.push((i as f32 * 0.173).sin());
                im_plan.push((i as f32 * 0.317).cos());
            }
            let mut re_ref = re_plan.clone();
            let mut im_ref = im_plan.clone();
            plan.transform(&mut re_plan, &mut im_plan);
            fft_in_place(&mut re_ref, &mut im_ref);
            let max_err = re_plan
                .iter()
                .zip(&re_ref)
                .chain(im_plan.iter().zip(&im_ref))
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(max_err < 0.02, "FftPlan size={size} drifted by {max_err}");
        }
        // Invalid sizes do not panic.
        let mut buf = vec![1.0f32; 4];
        let mut im_buf = buf.clone();
        FftPlan::new(0).transform(&mut buf, &mut im_buf);
        FftPlan::new(3).transform(&mut buf, &mut im_buf);
    }

    #[test]
    #[ignore = "benchmark: spectrogram and realtime analysis hot paths"]
    fn bench_audio_analysis_and_spectrogram() {
        use crate::analysis::{
            FalloffSpeed, FreqScale, OscilloscopeAnalyzer, SpectrumAnalyzer, SpectrumConfig,
            SpectrumPeakMode, SpectrumSlope, TrailLevel, TriggerMode,
        };
        // 1. SpectrumAnalyzer (2048 FFT, 64 bands, stereo, 2000 frames)
        let stereo_block: Vec<Vec<f32>> = (0..2)
            .map(|ch| {
                (0..8192)
                    .map(|i| ((i as f32 * (0.041 + ch as f32 * 0.017)).sin()) * 0.5)
                    .collect()
            })
            .collect();
        let mut spec = SpectrumAnalyzer::new(2048);
        let cfg2048 = SpectrumConfig {
            fft_size: 2048,
            bands: 64,
            window: WindowKind::Hann,
            scale: FreqScale::Log,
            floor_db: -90.0,
            slope: SpectrumSlope::Pink3,
            smoothing: FalloffSpeed::Medium,
            peak_mode: SpectrumPeakMode::Decay,
        };
        spec.update(&stereo_block, 48_000, true, 1.0 / 60.0, cfg2048);
        let t0 = Instant::now();
        for _ in 0..2_000 {
            spec.update(&stereo_block, 48_000, true, 1.0 / 60.0, cfg2048);
            std::hint::black_box(spec.series());
        }
        let spec2048_us = t0.elapsed().as_micros();

        let cfg8192 = SpectrumConfig {
            fft_size: 8192,
            bands: 128,
            ..cfg2048
        };
        spec.update(&stereo_block, 48_000, true, 1.0 / 60.0, cfg8192);
        let t0 = Instant::now();
        for _ in 0..500 {
            spec.update(&stereo_block, 48_000, true, 1.0 / 60.0, cfg8192);
            std::hint::black_box(spec.series());
        }
        let spec8192_us = t0.elapsed().as_micros();

        // 2. OscilloscopeAnalyzer (stereo, 512 pts, Heavy trail, 10000 frames)
        let mut scope = OscilloscopeAnalyzer::new();
        let t0 = Instant::now();
        for _ in 0..10_000 {
            scope.update(
                &stereo_block,
                48_000,
                20,
                TriggerMode::Rising,
                TrailLevel::Heavy,
                512,
                true,
                1.0 / 60.0,
            );
            std::hint::black_box(scope.trails());
        }
        let scope_us = t0.elapsed().as_micros();

        // 3. Offline Spectrogram STFT (3-minute 44.1kHz stereo PCM, FFT 2048 & 4096, 1024 cols)
        let frames = 44_100 * 180;
        let mut pcm = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 * 0.015;
            pcm.push(t.sin() * 0.4);
            pcm.push((t * 1.5).cos() * 0.4);
        }
        let t0 = Instant::now();
        let data2048 = compute_spectrogram_from_pcm(&pcm, 44_100, 2, 2048, WindowKind::Hann, 1024);
        let stft2048_us = t0.elapsed().as_micros();
        std::hint::black_box(&data2048);

        let t0 = Instant::now();
        let data4096 = compute_spectrogram_from_pcm(&pcm, 44_100, 2, 4096, WindowKind::Hann, 1024);
        let stft4096_us = t0.elapsed().as_micros();
        std::hint::black_box(&data4096);

        println!(
            "\n=== AUDIO ANALYSIS & SPECTROGRAM BENCHMARK ===\n\
             spectrum_2048_64b_2000frames_us={spec2048_us} ({:.1} us/frame)\n\
             spectrum_8192_128b_500frames_us={spec8192_us} ({:.1} us/frame)\n\
             oscilloscope_heavy_10k_frames_us={scope_us} ({:.1} us/frame)\n\
             spectrogram_3min_stereo_fft2048_1024c_us={stft2048_us}\n\
             spectrogram_3min_stereo_fft4096_1024c_us={stft4096_us}",
            spec2048_us as f64 / 2000.0,
            spec8192_us as f64 / 500.0,
            scope_us as f64 / 10000.0,
        );
    }

    #[test]
    fn power_to_quantized_db_and_streaming_fast_path_exact_parity() {
        fn ref_power_to_quantized_db(re: f32, im: f32, scale_sq: f32) -> i16 {
            const HUNDRED_DB_PER_LOG2: f32 = 1000.0 * std::f32::consts::LOG10_2;
            let power = (re * re + im * im) * scale_sq;
            if !power.is_finite() || power <= 1.0e-16 {
                return -16_000;
            }
            if power >= 1.0 {
                return 0;
            }
            ((HUNDRED_DB_PER_LOG2 * fast_log2_f32(power)).round() as i16).clamp(-16_000, 0)
        }
        let edge_vals: &[f32] = &[
            0.0,
            -0.0,
            1e-38,
            1e-20,
            1e-9,
            1e-8,
            1e-8 * 0.999999,
            1e-8 * 1.000001,
            1e-4,
            0.5,
            0.999999,
            1.0,
            1.000001,
            10.0,
            1e20,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            f32::MIN_POSITIVE,
        ];
        for &re in edge_vals {
            for &im in &[0.0f32, 1e-8, 0.5, f32::NAN, f32::INFINITY] {
                for &scale_sq in &[1.0f32, 0.25, 0.0625, 1e-4] {
                    let got = power_to_quantized_db(re, im, scale_sq);
                    let exp = ref_power_to_quantized_db(re, im, scale_sq);
                    assert_eq!(
                        got, exp,
                        "power_to_quantized_db mismatch for re={re} im={im} scale_sq={scale_sq}"
                    );
                }
            }
        }

        let frames = 44_100 * 6;
        let mut pcm = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 * 0.017;
            let l = (t.sin() * 0.7 + (t * 7.3).cos() * 0.35).clamp(-1.0, 1.0);
            let r = ((t * 1.3).cos() * 0.8 + (t * 5.1).sin() * 0.25).clamp(-1.0, 1.0);
            pcm.push(l);
            pcm.push(r);
        }
        for &(fft_size, max_cols) in &[(2048, 32), (4096, 32), (2048, 256), (4096, 512)] {
            let mut whole = Accumulator::new(
                44_100,
                2,
                fft_size,
                WindowKind::Hann,
                max_cols,
                Some(frames as f64),
            );
            whole.push_interleaved(&pcm);
            let ref_data = whole.finish();

            let chunk_pattern = [17, 511, 512, 1024, 4095, 4096, 4097, 8192, 1500, 16384, 3];
            let mut chunked = Accumulator::new(
                44_100,
                2,
                fft_size,
                WindowKind::Hann,
                max_cols,
                Some(frames as f64),
            );
            let mut frame_off = 0usize;
            let mut pat_idx = 0usize;
            while frame_off < frames {
                let take = chunk_pattern[pat_idx % chunk_pattern.len()].min(frames - frame_off);
                chunked.push_interleaved(&pcm[frame_off * 2..(frame_off + take) * 2]);
                frame_off += take;
                pat_idx += 1;
            }
            let got_data = chunked.finish();
            assert_eq!(
                got_data.columns, ref_data.columns,
                "columns mismatch fft={fft_size} max={max_cols}"
            );
            assert_eq!(
                got_data.grids, ref_data.grids,
                "grids mismatch fft={fft_size} max={max_cols}"
            );
            assert_eq!(
                got_data.mid_grid, ref_data.mid_grid,
                "mid_grid mismatch fft={fft_size} max={max_cols}"
            );
            assert_eq!(
                got_data.side_grid, ref_data.side_grid,
                "side_grid mismatch fft={fft_size} max={max_cols}"
            );
            assert_eq!(
                got_data.stats.clipped_samples,
                ref_data.stats.clipped_samples
            );
            assert!((got_data.stats.peak_dbfs - ref_data.stats.peak_dbfs).abs() < 1e-4);
            assert!((got_data.stats.rms_dbfs - ref_data.stats.rms_dbfs).abs() < 1e-4);
        }
    }

    #[test]
    fn compute_spectrogram_decodes_1bit_dsf_via_dsd_fir_decimator() {
        use std::f64::consts::TAU;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tone_dsd64.dsf");
        let dsd_rate = 2_822_400_u32;
        let channels = 1_u16;
        let block_size = 4096_usize;
        // ~0.12s of DSD64 mono: 42_336 bytes = 338_688 1-bit samples
        let valid_bytes = 42_336_usize;
        let sample_count = (valid_bytes * 8) as u64;

        let mut s1 = 0.0_f64;
        let mut s2 = 0.0_f64;
        let mut prev_q = 0.0_f64;
        let mut lsb_bytes = Vec::with_capacity(valid_bytes);
        let phase_inc = TAU * 1_000.0 / f64::from(dsd_rate);
        let mut sample_idx = 0usize;
        for _ in 0..valid_bytes {
            let mut msb_byte = 0u8;
            for bit in 0..8 {
                let x = 0.25 * (phase_inc * (sample_idx as f64)).sin();
                s1 += x - prev_q;
                s2 += s1 - prev_q;
                let q = if s2 >= 0.0 { 1.0 } else { -1.0 };
                prev_q = q;
                if q > 0.0 {
                    msb_byte |= 1 << (7 - bit);
                }
                sample_idx += 1;
            }
            lsb_bytes.push(msb_byte.reverse_bits());
        }

        let blocks = valid_bytes.div_ceil(block_size);
        let mut data = Vec::with_capacity(blocks * block_size);
        for b in 0..blocks {
            let start = b * block_size;
            for i in 0..block_size {
                data.push(lsb_bytes.get(start + i).copied().unwrap_or(0x69));
            }
        }
        let data_chunk_size = 12_u64 + data.len() as u64;
        let total_size = 28 + 52 + data_chunk_size;
        let mut dsf = Vec::with_capacity(total_size as usize);
        dsf.extend_from_slice(b"DSD ");
        dsf.extend_from_slice(&28_u64.to_le_bytes());
        dsf.extend_from_slice(&total_size.to_le_bytes());
        dsf.extend_from_slice(&0_u64.to_le_bytes());
        dsf.extend_from_slice(b"fmt ");
        dsf.extend_from_slice(&52_u64.to_le_bytes());
        dsf.extend_from_slice(&1_u32.to_le_bytes());
        dsf.extend_from_slice(&0_u32.to_le_bytes());
        dsf.extend_from_slice(&2_u32.to_le_bytes());
        dsf.extend_from_slice(&u32::from(channels).to_le_bytes());
        dsf.extend_from_slice(&dsd_rate.to_le_bytes());
        dsf.extend_from_slice(&1_u32.to_le_bytes());
        dsf.extend_from_slice(&sample_count.to_le_bytes());
        dsf.extend_from_slice(&(block_size as u32).to_le_bytes());
        dsf.extend_from_slice(&0_u32.to_le_bytes());
        dsf.extend_from_slice(b"data");
        dsf.extend_from_slice(&data_chunk_size.to_le_bytes());
        dsf.extend_from_slice(&data);
        std::fs::write(&path, dsf).unwrap();

        let request = SpectrogramRequest {
            file_path: path,
            ffmpeg_path: None,
            ffprobe_path: None,
            source_sample_rate: None,
            source_channels: None,
            start_ms: None,
            duration_ms: None,
            expected_duration_ms: None,
            fft_size: 2048,
            window: WindowKind::Hann,
            max_columns: 64,
            subtrack: None,
        };
        let cancel = DecodeCancelToken::new();
        let result = compute_spectrogram(&request, &cancel, |_| {}).expect("DSF spectrogram");
        assert_eq!(result.stats().sample_rate, 88_200);
        assert_eq!(result.stats().channels, 1);
        assert!(result.columns() > 0);
        assert!(result.stats().peak_dbfs > -24.0);

        // Peak energy in the middle column should sit near 1 kHz (bin ~23 for 2048 FFT @ 88.2 kHz).
        let cols = result.columns();
        let bins = result.freq_bins();
        let mid_col = cols / 2;
        let grid = &result.physical_grids()[0];
        let mut peak_bin = 0usize;
        let mut peak_cb = i16::MIN;
        for bin in 1..bins {
            let cb = grid[mid_col * bins + bin];
            if cb > peak_cb {
                peak_cb = cb;
                peak_bin = bin;
            }
        }
        let peak_hz = (peak_bin as f32) * (88_200.0 / 2048.0);
        assert!(
            (peak_hz - 1_000.0).abs() < 150.0,
            "expected peak near 1000 Hz, got {peak_hz:.1} Hz (bin {peak_bin}, peak_cb {peak_cb})"
        );
    }
}
