//! Native audio playback, PCM decode, EQ, and cover cache.

#![forbid(unsafe_code)]

pub mod analysis;
pub mod cache;
pub mod decoder;
pub mod dsp;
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
    AudioCacheError, CachedCoverFile, CachedCoverResult, CoverCache, CoverCacheStatus,
    CoverCacheTelemetry, DEFAULT_COVER_CACHE_MAX_BYTES, DEFAULT_COVER_CACHE_MAX_ENTRIES,
    PlaybackCache, SharedCachedCover, cover_hash,
};
pub use decoder::{
    AudioDecodeError, AudioDecodeErrorCode, DecodeCancelToken, DecodeOptions, DecodedAudio,
    DecoderTelemetry, StreamSummary, build_ffmpeg_pcm_args, decode_audio_to_pcm, decoder_telemetry,
    stream_audio_pcm,
};
pub use dsp::{
    BiquadEqBank, DEFAULT_SMOOTH_FRAMES, DENORMAL_FLUSH_THRESHOLD, DspError, EqBand, EqPlan,
    IDENTITY_GAIN_EPSILON_DB, MAX_EQ_BANDS, ReplayGainMode, ReplayGainSettings, SmoothedGain,
    compute_pcm_rms,
};
#[doc(hidden)]
pub use player::bench_native_dsp_source_msps;
pub use player::{
    AudioPlayer, AudioPlayerConfig, AudioTelemetrySnapshot, AudioTrackSource, PlayerQueueItem,
    PlayerStateSnapshot, PlayerStatus, TrackResolveError, TrackResolver, global_audio_telemetry,
    is_native_rodio_format,
};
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
