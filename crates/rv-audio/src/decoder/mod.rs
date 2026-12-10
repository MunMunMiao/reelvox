//! FFmpeg PCM decoding: decode options and errors, the cancel token, and the sidecar stream.
//!
//! The `ffmpeg` sidecar is resolved once, by `rv-app` through `rv-media`'s documented lookup
//! order, and reaches this module as [`DecodeOptions::ffmpeg_path`]. This crate never searches
//! for it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::dsp::{EqBand, compute_pcm_rms};

mod ffmpeg;

pub use ffmpeg::{build_ffmpeg_pcm_args, stream_audio_pcm};

const DEFAULT_SAMPLE_RATE: u32 = 48_000;
const DEFAULT_CHANNELS: u16 = 2;

pub(crate) static GLOBAL_FFMPEG_SPAWNED: AtomicU64 = AtomicU64::new(0);
pub(crate) static GLOBAL_FFMPEG_REAPED: AtomicU64 = AtomicU64::new(0);
pub(crate) static GLOBAL_FFMPEG_ACTIVE: AtomicU64 = AtomicU64::new(0);
pub(crate) static GLOBAL_FFMPEG_FRAMES_DECODED: AtomicU64 = AtomicU64::new(0);

/// Process-wide FFmpeg decoder subprocess and frame counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderTelemetry {
    pub ffmpeg_processes_spawned: u64,
    pub ffmpeg_processes_reaped: u64,
    pub ffmpeg_processes_active: u64,
    pub ffmpeg_frames_decoded: u64,
}

pub fn decoder_telemetry() -> DecoderTelemetry {
    DecoderTelemetry {
        ffmpeg_processes_spawned: GLOBAL_FFMPEG_SPAWNED.load(Ordering::Relaxed),
        ffmpeg_processes_reaped: GLOBAL_FFMPEG_REAPED.load(Ordering::Relaxed),
        ffmpeg_processes_active: GLOBAL_FFMPEG_ACTIVE.load(Ordering::Relaxed),
        ffmpeg_frames_decoded: GLOBAL_FFMPEG_FRAMES_DECODED.load(Ordering::Relaxed),
    }
}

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

#[derive(Debug)]
struct CancelInner {
    flag: AtomicBool,
    async_notify: Notify,
    sync_seq: AtomicU64,
    sync_waiters: AtomicUsize,
    sync_lock: Mutex<()>,
    sync_cvar: Condvar,
}

/// Cloneable event-driven cancel flag. Wakes async and sync waiters immediately without polling.
#[derive(Debug, Clone)]
pub struct DecodeCancelToken {
    inner: Arc<CancelInner>,
}

impl Default for DecodeCancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl DecodeCancelToken {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(CancelInner {
                flag: AtomicBool::new(false),
                async_notify: Notify::new(),
                sync_seq: AtomicU64::new(0),
                sync_waiters: AtomicUsize::new(0),
                sync_lock: Mutex::new(()),
                sync_cvar: Condvar::new(),
            }),
        }
    }

    pub fn cancel(&self) {
        if !self.inner.flag.swap(true, Ordering::AcqRel) {
            self.inner.async_notify.notify_waiters();
            self.inner.sync_seq.fetch_add(1, Ordering::SeqCst);
            if self.inner.sync_waiters.load(Ordering::SeqCst) > 0 {
                let _guard = self
                    .inner
                    .sync_lock
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                self.inner.sync_cvar.notify_all();
            }
        }
    }

    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.inner.flag.load(Ordering::Acquire)
    }

    pub(crate) async fn wait_cancelled(&self) {
        loop {
            let notified = self.inner.async_notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }

    #[inline]
    pub(crate) fn sync_seq(&self) -> u64 {
        self.inner.sync_seq.load(Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn notify_sync_waiters(&self) {
        self.inner.sync_seq.fetch_add(1, Ordering::SeqCst);
        if self.inner.sync_waiters.load(Ordering::SeqCst) > 0 {
            let _guard = self
                .inner
                .sync_lock
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            self.inner.sync_cvar.notify_all();
        }
    }

    pub(crate) fn wait_sync_since(&self, seen_seq: u64, timeout: Duration) {
        struct WaiterGuard<'a>(&'a AtomicUsize);
        impl Drop for WaiterGuard<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Release);
            }
        }
        if self.is_cancelled() || self.inner.sync_seq.load(Ordering::Acquire) != seen_seq {
            return;
        }
        let _waiter = WaiterGuard(&self.inner.sync_waiters);
        self.inner.sync_waiters.fetch_add(1, Ordering::SeqCst);
        if self.is_cancelled() || self.inner.sync_seq.load(Ordering::SeqCst) != seen_seq {
            return;
        }
        let guard = self
            .inner
            .sync_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let _ = self
            .inner
            .sync_cvar
            .wait_timeout_while(guard, timeout, |_| {
                self.inner.sync_seq.load(Ordering::Acquire) == seen_seq && !self.is_cancelled()
            });
    }
}

#[derive(Debug, Clone, Default)]
pub struct DecodeOptions {
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    pub start_ms: Option<f64>,
    pub duration_ms: Option<f64>,
    pub replay_gain_db: Option<f64>,
    pub eq_bands: Vec<EqBand>,
    /// The `ffmpeg` sidecar to run. Decoding fails with [`AudioDecodeErrorCode::Io`] without it.
    pub ffmpeg_path: Option<PathBuf>,
    pub cancel: Option<DecodeCancelToken>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamSummary {
    pub total_frames: u64,
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecodedAudio {
    pub samples: Vec<f32>,
    pub total_frames: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub rms: f64,
}

pub fn decode_audio_to_pcm(
    file_path: &Path,
    options: &DecodeOptions,
) -> Result<DecodedAudio, AudioDecodeError> {
    let estimated_samples = options
        .duration_ms
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map(|ms| {
            let sr = options.sample_rate.unwrap_or(DEFAULT_SAMPLE_RATE);
            let ch = options.channels.unwrap_or(DEFAULT_CHANNELS);
            ((ms / 1000.0) * f64::from(sr) * f64::from(ch)).ceil() as usize
        })
        .unwrap_or(0);
    let mut samples = Vec::with_capacity(estimated_samples);
    let summary = stream_audio_pcm(
        file_path,
        |pcm| {
            samples.extend_from_slice(pcm);
        },
        options,
    )?;
    let rms = compute_pcm_rms(&samples);
    Ok(DecodedAudio {
        samples,
        total_frames: summary.total_frames,
        sample_rate: summary.sample_rate,
        channels: summary.channels,
        rms,
    })
}
