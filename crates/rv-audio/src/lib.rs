//! Native audio playback, 64-bit DSP, and cover/playback caches.

#![forbid(unsafe_code)]

pub mod analysis;
pub mod cache;
pub mod decoder;
pub mod player;
pub mod spectrogram;

mod taglib_exec;
mod tap;

#[cfg(test)]
mod test_support;

// Counts (de)allocations inside `assert_no_alloc` scopes, which prove the real-time path never
// touches the allocator. Outside those scopes it forwards to the system allocator.
#[cfg(test)]
#[global_allocator]
static ALLOCATIONS: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

pub use cache::{
    AudioCacheError, CachedCoverFile, CachedCoverResult, CoverArtCache, CoverCache,
    CoverCacheStatus, CoverCacheTelemetry, DEFAULT_COVER_CACHE_MAX_BYTES,
    DEFAULT_COVER_CACHE_MAX_ENTRIES, PlaybackCache, SharedCachedCover, cover_hash,
    find_disc_folder_artwork,
};
pub use decoder::{AudioDecodeError, AudioDecodeErrorCode};
#[doc(hidden)]
pub use player::bench_native_dsp_source_msps;
pub use player::{
    AudioPlayer, AudioPlayerConfig, AudioTelemetrySnapshot, AudioTrackSource, PlayerQueueItem,
    PlayerStateSnapshot, PlayerStatus, TrackResolveError, TrackResolver, global_audio_telemetry,
};
pub use rv_codec::{DecodeCancelToken, DecoderTelemetry, decoder_telemetry};
pub use rv_dsp::*;
pub use spectrogram::{
    ProgressiveSpectrogramBuilder, SpectrogramChannelMode, SpectrogramColumnBatch, SpectrogramData,
    SpectrogramDataParts, SpectrogramFreqScale, SpectrogramRequest, SpectrogramStats,
    SpectrogramTimeAlign, WindowKind, compute_spectrogram, compute_spectrogram_from_pcm,
    compute_spectrogram_streaming, compute_spectrogram_with_chunk_counter,
    sanitize_spectrogram_fft_size,
};
pub use tap::{
    AudioTap, AudioTapLease, AudioTapSnapshot, TAP_BLOCK_SAMPLES, TapPoint, TapStreamState,
};

pub use rv_core::PlaybackMode;

/// Crate name marker so workspace wiring can refer to this package.
pub const CRATE_NAME: &str = "rv-audio";
