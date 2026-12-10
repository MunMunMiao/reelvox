//! Playback telemetry: per-player counters and the process-wide totals.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::cache::{
    GLOBAL_COVER_CACHE_DEDUPED, GLOBAL_COVER_CACHE_EVICTIONS, GLOBAL_COVER_CACHE_HITS,
    GLOBAL_COVER_CACHE_MISSES,
};
use crate::decoder::{
    GLOBAL_FFMPEG_ACTIVE, GLOBAL_FFMPEG_FRAMES_DECODED, GLOBAL_FFMPEG_REAPED, GLOBAL_FFMPEG_SPAWNED,
};

pub(super) static GLOBAL_NATIVE_DECODES: AtomicU64 = AtomicU64::new(0);
pub(super) static GLOBAL_FFMPEG_FALLBACK_DECODES: AtomicU64 = AtomicU64::new(0);
pub(super) static GLOBAL_NATIVE_FALLBACK_RECOVERIES: AtomicU64 = AtomicU64::new(0);
pub(super) static GLOBAL_DECODE_ERRORS: AtomicU64 = AtomicU64::new(0);
pub(super) static GLOBAL_SEEK_COUNT: AtomicU64 = AtomicU64::new(0);
pub(super) static GLOBAL_SEEK_TOTAL_US: AtomicU64 = AtomicU64::new(0);
pub(super) static GLOBAL_SEEK_MAX_US: AtomicU64 = AtomicU64::new(0);
pub(super) static GLOBAL_LAST_SEEK_US: AtomicU64 = AtomicU64::new(0);
pub(super) static GLOBAL_NATIVE_FRAMES_PROCESSED: AtomicU64 = AtomicU64::new(0);
pub(super) static GLOBAL_BUFFER_UNDERRUNS: AtomicU64 = AtomicU64::new(0);
pub(super) static GLOBAL_HARDWARE_OVERRUNS: AtomicU64 = AtomicU64::new(0);

/// Snapshot of playback, decoder, seek latency, buffer underrun, subprocess, and cover-cache metrics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioTelemetrySnapshot {
    pub native_decodes: u64,
    pub ffmpeg_fallback_decodes: u64,
    pub native_fallback_recoveries: u64,
    pub decode_errors: u64,
    pub seek_count: u64,
    pub last_seek_latency_us: u64,
    pub avg_seek_latency_us: u64,
    pub max_seek_latency_us: u64,
    pub frames_processed: u64,
    /// Device periods that found the voice's ring empty before the end of the track.
    pub buffer_underruns: u64,
    /// OS audio hardware I/O cycle overloads reported by `cpal::ErrorKind::Xrun`.
    pub hardware_overruns: u64,
    pub ffmpeg_processes_spawned: u64,
    pub ffmpeg_processes_reaped: u64,
    pub ffmpeg_processes_active: u64,
    pub cover_cache_hits: u64,
    pub cover_cache_misses: u64,
    pub cover_cache_deduped_reads: u64,
    pub cover_cache_evictions: u64,
}

/// Process-wide cumulative audio playback, decode, subprocess, and cover-cache telemetry.
pub fn global_audio_telemetry() -> AudioTelemetrySnapshot {
    let seek_count = GLOBAL_SEEK_COUNT.load(Ordering::Relaxed);
    let seek_total_us = GLOBAL_SEEK_TOTAL_US.load(Ordering::Relaxed);
    AudioTelemetrySnapshot {
        native_decodes: GLOBAL_NATIVE_DECODES.load(Ordering::Relaxed),
        ffmpeg_fallback_decodes: GLOBAL_FFMPEG_FALLBACK_DECODES.load(Ordering::Relaxed),
        native_fallback_recoveries: GLOBAL_NATIVE_FALLBACK_RECOVERIES.load(Ordering::Relaxed),
        decode_errors: GLOBAL_DECODE_ERRORS.load(Ordering::Relaxed),
        seek_count,
        last_seek_latency_us: GLOBAL_LAST_SEEK_US.load(Ordering::Relaxed),
        avg_seek_latency_us: seek_total_us.checked_div(seek_count).unwrap_or(0),
        max_seek_latency_us: GLOBAL_SEEK_MAX_US.load(Ordering::Relaxed),
        frames_processed: GLOBAL_NATIVE_FRAMES_PROCESSED
            .load(Ordering::Relaxed)
            .saturating_add(GLOBAL_FFMPEG_FRAMES_DECODED.load(Ordering::Relaxed)),
        buffer_underruns: GLOBAL_BUFFER_UNDERRUNS.load(Ordering::Relaxed),
        hardware_overruns: GLOBAL_HARDWARE_OVERRUNS.load(Ordering::Relaxed),
        ffmpeg_processes_spawned: GLOBAL_FFMPEG_SPAWNED.load(Ordering::Relaxed),
        ffmpeg_processes_reaped: GLOBAL_FFMPEG_REAPED.load(Ordering::Relaxed),
        ffmpeg_processes_active: GLOBAL_FFMPEG_ACTIVE.load(Ordering::Relaxed),
        cover_cache_hits: GLOBAL_COVER_CACHE_HITS.load(Ordering::Relaxed),
        cover_cache_misses: GLOBAL_COVER_CACHE_MISSES.load(Ordering::Relaxed),
        cover_cache_deduped_reads: GLOBAL_COVER_CACHE_DEDUPED.load(Ordering::Relaxed),
        cover_cache_evictions: GLOBAL_COVER_CACHE_EVICTIONS.load(Ordering::Relaxed),
    }
}

#[derive(Default)]
pub(super) struct PlayerTelemetry {
    pub(super) native_decodes: AtomicU64,
    pub(super) ffmpeg_fallback_decodes: AtomicU64,
    pub(super) native_fallback_recoveries: AtomicU64,
    pub(super) decode_errors: AtomicU64,
    pub(super) seek_count: AtomicU64,
    pub(super) seek_total_us: AtomicU64,
    pub(super) seek_max_us: AtomicU64,
    pub(super) last_seek_us: AtomicU64,
    pub(super) frames_processed: Arc<AtomicU64>,
    pub(super) buffer_underruns: Arc<AtomicU64>,
    pub(super) hardware_overruns: Arc<AtomicU64>,
    pub(super) stream_workers_spawned: Arc<AtomicU64>,
    pub(super) stream_workers_reaped: Arc<AtomicU64>,
    pub(super) stream_workers_active: Arc<AtomicU64>,
}

impl PlayerTelemetry {
    pub(super) fn record_seek(&self, elapsed_us: u64) {
        self.seek_count.fetch_add(1, Ordering::Relaxed);
        self.seek_total_us.fetch_add(elapsed_us, Ordering::Relaxed);
        self.last_seek_us.store(elapsed_us, Ordering::Relaxed);
        self.seek_max_us.fetch_max(elapsed_us, Ordering::Relaxed);

        GLOBAL_SEEK_COUNT.fetch_add(1, Ordering::Relaxed);
        GLOBAL_SEEK_TOTAL_US.fetch_add(elapsed_us, Ordering::Relaxed);
        GLOBAL_LAST_SEEK_US.store(elapsed_us, Ordering::Relaxed);
        GLOBAL_SEEK_MAX_US.fetch_max(elapsed_us, Ordering::Relaxed);
    }

    pub(super) fn snapshot(&self) -> AudioTelemetrySnapshot {
        let seek_count = self.seek_count.load(Ordering::Relaxed);
        let seek_total = self.seek_total_us.load(Ordering::Relaxed);
        AudioTelemetrySnapshot {
            native_decodes: self.native_decodes.load(Ordering::Relaxed),
            ffmpeg_fallback_decodes: self.ffmpeg_fallback_decodes.load(Ordering::Relaxed),
            native_fallback_recoveries: self.native_fallback_recoveries.load(Ordering::Relaxed),
            decode_errors: self.decode_errors.load(Ordering::Relaxed),
            seek_count,
            last_seek_latency_us: self.last_seek_us.load(Ordering::Relaxed),
            avg_seek_latency_us: seek_total.checked_div(seek_count).unwrap_or(0),
            max_seek_latency_us: self.seek_max_us.load(Ordering::Relaxed),
            frames_processed: self.frames_processed.load(Ordering::Relaxed),
            buffer_underruns: self.buffer_underruns.load(Ordering::Relaxed),
            hardware_overruns: self.hardware_overruns.load(Ordering::Relaxed),
            ffmpeg_processes_spawned: self.stream_workers_spawned.load(Ordering::Relaxed),
            ffmpeg_processes_reaped: self.stream_workers_reaped.load(Ordering::Relaxed),
            ffmpeg_processes_active: self.stream_workers_active.load(Ordering::Relaxed),
            cover_cache_hits: GLOBAL_COVER_CACHE_HITS.load(Ordering::Relaxed),
            cover_cache_misses: GLOBAL_COVER_CACHE_MISSES.load(Ordering::Relaxed),
            cover_cache_deduped_reads: GLOBAL_COVER_CACHE_DEDUPED.load(Ordering::Relaxed),
            cover_cache_evictions: GLOBAL_COVER_CACHE_EVICTIONS.load(Ordering::Relaxed),
        }
    }

    pub(super) fn reset(&self) {
        self.native_decodes.store(0, Ordering::Relaxed);
        self.ffmpeg_fallback_decodes.store(0, Ordering::Relaxed);
        self.native_fallback_recoveries.store(0, Ordering::Relaxed);
        self.decode_errors.store(0, Ordering::Relaxed);
        self.seek_count.store(0, Ordering::Relaxed);
        self.seek_total_us.store(0, Ordering::Relaxed);
        self.seek_max_us.store(0, Ordering::Relaxed);
        self.last_seek_us.store(0, Ordering::Relaxed);
        self.frames_processed.store(0, Ordering::Relaxed);
        self.buffer_underruns.store(0, Ordering::Relaxed);
        self.hardware_overruns.store(0, Ordering::Relaxed);
        self.stream_workers_spawned.store(0, Ordering::Relaxed);
        self.stream_workers_reaped.store(0, Ordering::Relaxed);
        self.stream_workers_active.store(0, Ordering::Relaxed);
    }
}
