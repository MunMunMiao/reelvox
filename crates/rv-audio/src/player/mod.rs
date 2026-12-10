//! Desktop audio player.
//!
//! Each thread owns one part of playback:
//!
//! - The caller (UI or service) holds an [`AudioPlayer`]: it sends commands and reads snapshots.
//! - `rv-audio-output` runs the `OutputEngine` state machine (`player/engine.rs`). It opens the
//!   device, and prepares every voice off the real-time thread: decoder, DSP settings, a
//!   prefilled ring.
//! - `rv-audio-feed`, one per voice (`player/feed.rs`), decodes (Symphonia through `rodio`, or
//!   the FFmpeg PCM stream), converts to the device format, and keeps the voice's lock-free ring
//!   full.
//! - The device callback (cpal) or the headless drain runs `RtOutput` (`player/render.rs`). It pops
//!   samples, applies ReplayGain, EQ, peak limiting and volume, and never decodes, reads files or
//!   pipes, allocates, takes a lock or blocks. On underrun it outputs silence and counts it.
//!
//! A failed device open reports the problem and falls back to a silent real-time clock.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rv_core::{PlaybackMode, TrackRow};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::cache::PlaybackCache;
use crate::dsp::{DspError, EqBand, EqPlan, ReplayGainSettings};
use crate::tap::{AudioTap, AudioTapHub};

mod bench;
mod engine;
mod feed;
mod output;
mod queue;
mod render;
mod sources;
mod stream;
mod telemetry;
#[cfg(test)]
mod tests;

use engine::{DEFAULT_PAUSE_SUSPEND_GRACE, ReplayGainCacheEntry, output_thread};
use feed::SharedEqState;
use queue::{PlayerModel, RandomFn, default_random};
use telemetry::PlayerTelemetry;

pub use bench::bench_native_dsp_source_msps;
pub use queue::{TrackResolveError, TrackResolver};
pub use telemetry::{AudioTelemetrySnapshot, global_audio_telemetry};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayerStatus {
    Idle,
    Loading,
    Playing,
    Paused,
    Error,
}

/// One entry of the playback queue: a library track id.
///
/// The library owns track metadata. The player fetches a track through its resolver when the
/// track loads, and publishes the loaded track's metadata in [`PlayerStateSnapshot`]; the queue
/// itself carries no copy of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerQueueItem {
    pub id: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerStateSnapshot {
    pub status: PlayerStatus,
    pub track_id: Option<i64>,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub has_cover: bool,
    pub cover_hash: Option<String>,
    pub container: Option<String>,
    pub codec: Option<String>,
    pub bit_depth: Option<i64>,
    pub sample_rate: Option<i64>,
    pub bitrate: Option<i64>,
    pub is_transcoded: bool,
    pub current_time: f64,
    pub duration: f64,
    pub volume: f64,
    pub muted: bool,
    pub mode: PlaybackMode,
    pub queue: Arc<Vec<PlayerQueueItem>>,
    pub error_message: Option<String>,
}

impl Default for PlayerStateSnapshot {
    fn default() -> Self {
        Self {
            status: PlayerStatus::Idle,
            track_id: None,
            title: String::new(),
            artist: None,
            album: None,
            has_cover: false,
            cover_hash: None,
            container: None,
            codec: None,
            bit_depth: None,
            sample_rate: None,
            bitrate: None,
            is_transcoded: false,
            current_time: 0.0,
            duration: 0.0,
            volume: 1.0,
            muted: false,
            mode: PlaybackMode::Sequential,
            queue: Arc::default(),
            error_message: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AudioTrackSource {
    pub track_id: Option<i64>,
    pub file_path: PathBuf,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub has_cover: bool,
    pub cover_hash: Option<String>,
    pub container: String,
    pub codec: String,
    pub bit_depth: Option<i64>,
    pub sample_rate: Option<i64>,
    pub bitrate: Option<i64>,
    pub duration_ms: i64,
    pub cue_start_ms: Option<i64>,
    pub cue_end_ms: Option<i64>,
    pub replay_gain_db: Option<f64>,
}

impl AudioTrackSource {
    pub fn from_track_row(row: &TrackRow) -> Self {
        Self {
            track_id: Some(row.id),
            file_path: PathBuf::from(&row.path),
            title: row.title.clone().unwrap_or_default(),
            artist: row.artist.clone(),
            album: row.album.clone(),
            has_cover: row.has_cover,
            cover_hash: row.cover_hash.clone(),
            container: row.container.clone(),
            codec: row.codec.clone(),
            bit_depth: row.bit_depth,
            sample_rate: row.sample_rate,
            bitrate: row.bitrate,
            duration_ms: row.duration_ms,
            cue_start_ms: row.cue_start_ms,
            cue_end_ms: row.cue_end_ms,
            replay_gain_db: None,
        }
    }

    fn duration_secs(&self) -> f64 {
        if let Some(end) = self.cue_stop_ms() {
            end.saturating_sub(self.cue_start_ms.unwrap_or(0)).max(0) as f64 / 1000.0
        } else {
            self.duration_ms.max(0) as f64 / 1000.0
        }
    }

    fn valid_cue_range(&self) -> bool {
        let start = self.cue_start_ms.unwrap_or(0);
        start >= 0 && self.cue_end_ms.is_none_or(|end| end >= start)
    }

    fn cue_stop_ms(&self) -> Option<i64> {
        self.cue_end_ms
            .filter(|end| *end > self.cue_start_ms.unwrap_or(0))
    }

    fn is_native(&self) -> bool {
        is_native_rodio_format(
            &self.container,
            &self.codec,
            self.cue_start_ms,
            self.cue_end_ms,
        )
    }

    fn missing_file_error(&self) -> String {
        format!(
            "Source audio file is missing or unreadable: {}",
            self.file_path.display()
        )
    }
}

/// WAV PCM codecs decoded by `rodio` 0.23.0 through `symphonia` 0.5.5.
const NATIVE_WAV_PCM_CODECS: &[&str] = &[
    "pcm",
    "pcm_u8",
    "pcm_s16le",
    "pcm_s24le",
    "pcm_s32le",
    "pcm_f32le",
];

/// `true` only for containers/codecs `rodio` 0.23.0 decodes itself (`symphonia` 0.5.5).
///
/// Native pairs:
/// - `mp3` / `mp3`
/// - `flac` / `flac`
/// - `ogg` | `oga` / `vorbis`
/// - `wav` / `pcm`, `pcm_u8`, `pcm_s16le`, `pcm_s24le`, `pcm_s32le`, `pcm_f32le`
/// - `m4a` | `mp4` | `aac` / `aac`
///
/// Opus is not native. `symphonia` 0.5.5 has no pure-Rust Opus decoder, so
/// `ogg`/`oga`/`opus` + `opus` stays on the FFmpeg path. Any CUE in/out point
/// also forces FFmpeg so the slice is exact.
pub fn is_native_rodio_format(
    container: &str,
    codec: &str,
    cue_start_ms: Option<i64>,
    cue_end_ms: Option<i64>,
) -> bool {
    if cue_start_ms.is_some() || cue_end_ms.is_some() {
        return false;
    }
    let container = container.trim().to_ascii_lowercase();
    let codec = codec.trim().to_ascii_lowercase();
    match container.as_str() {
        "mp3" => codec == "mp3",
        "flac" => codec == "flac",
        // Vorbis only. `opus` is intentionally excluded.
        "ogg" | "oga" => codec == "vorbis",
        "wav" => NATIVE_WAV_PCM_CODECS.contains(&codec.as_str()),
        "m4a" | "mp4" | "aac" => codec == "aac",
        _ => false,
    }
}

/// How an [`AudioPlayer`] is built.
#[derive(Debug, Clone, Default)]
pub struct AudioPlayerConfig {
    pub taglib: Option<Arc<dyn rv_taglib::TaglibExecutor>>,
    /// Drive a silent real-time clock instead of opening the default output device.
    pub headless: bool,
    /// The `ffmpeg` sidecar for formats `rodio` cannot decode and for CUE slices. `rv-app`
    /// resolves it once through `rv-media`. With `None` those tracks fail to load with an
    /// "FFmpeg is unavailable" error.
    pub ffmpeg_path: Option<PathBuf>,
}

struct Shared {
    taglib: Arc<dyn rv_taglib::TaglibExecutor>,
    model: Mutex<PlayerModel>,
    generation: AtomicU64,
    watch: watch::Sender<PlayerStateSnapshot>,
    rms: Arc<AtomicU64>,
    random: Mutex<RandomFn>,
    resolver: Mutex<Option<TrackResolver>>,
    eq_state: Arc<SharedEqState>,
    replay_gain: Mutex<ReplayGainSettings>,
    replay_gain_cache: Mutex<Option<ReplayGainCacheEntry>>,
    playback_cache: Mutex<Option<PlaybackCache>>,
    ffmpeg_path: Option<PathBuf>,
    telemetry: PlayerTelemetry,
    cmd_tx: Sender<Cmd>,
    pause_suspend_grace_ns: AtomicU64,
    stream_suspended: AtomicBool,
    stream_callbacks: Arc<AtomicU64>,
    /// Shared with the render callback: the real-time PCM tap for analyser plugins.
    tap_hub: Arc<AudioTapHub>,
    #[cfg(test)]
    output_loop_wakes: AtomicU64,
}

enum Cmd {
    Load {
        source: Box<AudioTrackSource>,
        allow_fallback: bool,
        autoplay: bool,
        start_seconds: f64,
        reply: Sender<bool>,
    },
    PlayNext {
        auto: bool,
        reply: Sender<bool>,
    },
    PlayPrevious {
        reply: Sender<bool>,
    },
    Pause {
        reply: Sender<()>,
    },
    Resume {
        reply: Sender<()>,
    },
    Toggle {
        reply: Sender<bool>,
    },
    Stop {
        reply: Sender<()>,
    },
    Seek {
        seconds: f64,
        reply: Sender<()>,
    },
    SeekIfGeneration {
        seconds: f64,
        expected_generation: u64,
        resume: bool,
        reply: Sender<bool>,
    },
    ApplyGain {
        reply: Sender<()>,
    },
    /// The EQ bands changed: the active voice's feeder compiles and hands over new coefficients.
    EqChanged,
    UpdatePauseGrace,
    Wake,
    Shutdown,
}

struct Shutdown {
    tx: Sender<Cmd>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for Shutdown {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(handle) = lock_mutex(&self.join).take() {
            let _ = handle.join();
        }
    }
}

/// Clonable handle. The last clone shuts the audio thread down.
#[derive(Clone)]
pub struct AudioPlayer {
    shared: Arc<Shared>,
    // Kept so the output thread is joined when the last handle drops.
    _shutdown: Arc<Shutdown>,
}

impl std::fmt::Debug for AudioPlayer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AudioPlayer")
            .finish_non_exhaustive()
    }
}

impl AudioPlayer {
    /// Opens the default output device. FFmpeg-only formats fail without a configured sidecar;
    /// see [`AudioPlayer::with_config`].
    pub fn new() -> Self {
        Self::with_config(AudioPlayerConfig::default())
    }

    /// A player that renders to a silent real-time clock instead of a device.
    pub fn new_headless() -> Self {
        Self::with_config(AudioPlayerConfig {
            headless: true,
            ..AudioPlayerConfig::default()
        })
    }

    pub fn with_config(config: AudioPlayerConfig) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (watch_tx, watch_rx) = watch::channel(PlayerStateSnapshot::default());
        drop(watch_rx);
        let shared = Arc::new(Shared {
            model: Mutex::new(PlayerModel::new()),
            generation: AtomicU64::new(0),
            watch: watch_tx,
            rms: Arc::new(AtomicU64::new(0.0f64.to_bits())),
            random: Mutex::new(Arc::new(default_random)),
            resolver: Mutex::new(None),
            eq_state: Arc::default(),
            replay_gain: Mutex::default(),
            replay_gain_cache: Mutex::new(None),
            playback_cache: Mutex::default(),
            ffmpeg_path: config.ffmpeg_path,
            taglib: config
                .taglib
                .unwrap_or_else(crate::taglib_exec::in_process_taglib_executor),
            telemetry: PlayerTelemetry::default(),
            cmd_tx: cmd_tx.clone(),
            pause_suspend_grace_ns: AtomicU64::new(DEFAULT_PAUSE_SUSPEND_GRACE.as_nanos() as u64),
            stream_suspended: AtomicBool::new(true),
            stream_callbacks: Arc::new(AtomicU64::new(0)),
            tap_hub: Arc::new(AudioTapHub::new()),
            #[cfg(test)]
            output_loop_wakes: AtomicU64::new(0),
        });
        let thread_shared = Arc::clone(&shared);
        let headless = config.headless;
        let handle = thread::Builder::new()
            .name("rv-audio-output".to_owned())
            .spawn(move || output_thread(cmd_rx, thread_shared, headless))
            .expect("spawn audio output thread");
        Self {
            shared,
            _shutdown: Arc::new(Shutdown {
                tx: cmd_tx,
                join: Mutex::new(Some(handle)),
            }),
        }
    }

    pub fn state(&self) -> PlayerStateSnapshot {
        self.lock_model().snapshot.clone()
    }

    /// Returns the generation used to guard seeks against playback changes.
    pub fn playback_generation(&self) -> u64 {
        let _model = self.lock_model();
        self.shared.generation.load(Ordering::SeqCst)
    }

    pub fn subscribe(&self) -> watch::Receiver<PlayerStateSnapshot> {
        self.shared.watch.subscribe()
    }

    pub fn set_queue(&self, items: Vec<PlayerQueueItem>) {
        self.set_shared_queue(Arc::new(items));
    }

    /// Share an immutable queue with playback snapshots without copying track metadata.
    pub fn set_shared_queue(&self, items: Arc<Vec<PlayerQueueItem>>) {
        let mut model = self.lock_model();
        let valid: std::collections::HashSet<i64> = items.iter().map(|item| item.id).collect();
        model.shuffle_pool.retain(|id| valid.contains(id));
        model.shuffle_history.retain(|id| valid.contains(id));
        model.snapshot.queue = items;
        publish(&mut model, &self.shared.watch);
    }

    pub fn set_mode(&self, mode: PlaybackMode) {
        let mut model = self.lock_model();
        if model.snapshot.mode == mode {
            return;
        }
        model.shuffle_pool.clear();
        model.snapshot.mode = mode;
        publish(&mut model, &self.shared.watch);
    }

    pub fn set_eq_bands(&self, bands: Vec<EqBand>) -> Result<(), DspError> {
        // Validate at 192 kHz so audible bands pass. The active voice's feeder recompiles the
        // coefficients for its own rate, and the callback ramps to them click-free.
        EqPlan::compile(192_000.0, &bands)?;
        self.shared.eq_state.publish(Arc::from(bands.as_slice()));
        let _ = self.shared.cmd_tx.send(Cmd::EqChanged);
        Ok(())
    }

    /// The real-time PCM tap analyser plugins read. Cheap to clone; the callback does no work
    /// while no [`AudioTapLease`](crate::AudioTapLease) is mounted.
    pub fn audio_tap(&self) -> AudioTap {
        AudioTap::new(Arc::clone(&self.shared.tap_hub))
    }

    pub fn telemetry(&self) -> AudioTelemetrySnapshot {
        self.shared.telemetry.snapshot()
    }

    pub fn reset_telemetry(&self) {
        self.shared.telemetry.reset();
    }

    /// Configures how long a paused stream keeps hardware active before suspending.
    pub fn set_pause_suspend_grace(&self, grace: Duration) {
        let nanos = u64::try_from(grace.as_nanos()).unwrap_or(u64::MAX);
        self.shared
            .pause_suspend_grace_ns
            .store(nanos, Ordering::Release);
        let _ = self.shared.cmd_tx.send(Cmd::UpdatePauseGrace);
    }

    /// Returns `true` when the underlying hardware/drain output stream is currently suspended.
    pub fn is_stream_suspended(&self) -> bool {
        self.shared.stream_suspended.load(Ordering::Acquire)
    }

    /// Cumulative hardware/drain audio render callback invocations since creation.
    pub fn stream_callback_count(&self) -> u64 {
        self.shared.stream_callbacks.load(Ordering::Relaxed)
    }

    pub fn set_transcode_fallback(&self, enabled: bool) {
        self.lock_model().fallback = enabled;
    }

    pub fn set_replay_gain(&self, settings: ReplayGainSettings) {
        *lock_mutex(&self.shared.replay_gain) = settings;
    }

    pub fn set_playback_cache(&self, cache: PlaybackCache) {
        *lock_mutex(&self.shared.playback_cache) = Some(cache);
    }

    pub fn set_track_resolver(&self, resolver: Option<TrackResolver>) {
        *lock_mutex(&self.shared.resolver) = resolver;
    }

    pub fn set_random_source<F>(&self, fn_rand: F)
    where
        F: Fn() -> f64 + Send + Sync + 'static,
    {
        *lock_mutex(&self.shared.random) = Arc::new(fn_rand);
    }

    pub fn load_and_play(&self, source: AudioTrackSource, allow_transcode_fallback: bool) -> bool {
        self.call_load(source, allow_transcode_fallback, true, 0.0)
    }

    pub fn load_track(&self, source: AudioTrackSource, allow_transcode_fallback: bool) -> bool {
        self.call_load(source, allow_transcode_fallback, false, 0.0)
    }

    /// Loads and immediately plays `source`, starting at `start_seconds` instead of `0.0`.
    pub fn load_and_play_at(
        &self,
        source: AudioTrackSource,
        allow_transcode_fallback: bool,
        start_seconds: f64,
    ) -> bool {
        self.call_load(source, allow_transcode_fallback, true, start_seconds)
    }

    pub fn play_next(&self, auto_advance: bool) -> bool {
        self.call_bool(|reply| Cmd::PlayNext {
            auto: auto_advance,
            reply,
        })
    }

    pub fn play_previous(&self) -> bool {
        self.call_bool(|reply| Cmd::PlayPrevious { reply })
    }

    pub fn toggle_play_pause(&self) -> bool {
        self.call_bool(|reply| Cmd::Toggle { reply })
    }

    pub fn pause(&self) {
        self.call_ack(|reply| Cmd::Pause { reply });
    }

    pub fn resume(&self) {
        self.call_ack(|reply| Cmd::Resume { reply });
    }

    pub fn stop(&self) {
        self.call_ack(|reply| Cmd::Stop { reply });
    }

    pub fn seek(&self, seconds: f64) {
        self.call_ack(|reply| Cmd::Seek { seconds, reply });
    }

    /// Seeks only if `expected_generation` still matches on the output thread.
    pub fn seek_if_generation(&self, seconds: f64, expected_generation: u64) -> bool {
        self.call_seek_if_generation(seconds, expected_generation, false)
    }

    /// Seeks and guarantees playback afterwards, atomically and only if the generation matches.
    pub fn seek_and_play_if_generation(&self, seconds: f64, expected_generation: u64) -> bool {
        self.call_seek_if_generation(seconds, expected_generation, true)
    }

    fn call_seek_if_generation(
        &self,
        seconds: f64,
        expected_generation: u64,
        resume: bool,
    ) -> bool {
        self.call_bool(|reply| Cmd::SeekIfGeneration {
            seconds,
            expected_generation,
            resume,
            reply,
        })
    }

    pub fn set_volume(&self, volume: f64) {
        {
            let mut model = self.lock_model();
            let clamped = clamp_unit(volume);
            model.snapshot.volume = clamped;
            model.snapshot.muted = clamped == 0.0;
            publish(&mut model, &self.shared.watch);
        }
        self.call_ack(|reply| Cmd::ApplyGain { reply });
    }

    /// Updates the stored volume without clearing an existing mute.
    ///
    /// `set_volume` is the slider path: a non-zero value unmutes and `0.0` mutes.
    /// This helper keeps `muted == true` when the new volume is above zero, and
    /// still mutes when the clamped value is `0.0`. Output gain is applied either way.
    pub fn set_volume_preserving_mute(&self, volume: f64) {
        {
            let mut model = self.lock_model();
            let clamped = clamp_unit(volume);
            model.snapshot.volume = clamped;
            if clamped == 0.0 {
                model.snapshot.muted = true;
            }
            publish(&mut model, &self.shared.watch);
        }
        self.call_ack(|reply| Cmd::ApplyGain { reply });
    }

    pub fn set_muted(&self, muted: bool) {
        {
            let mut model = self.lock_model();
            model.snapshot.muted = muted;
            publish(&mut model, &self.shared.watch);
        }
        self.call_ack(|reply| Cmd::ApplyGain { reply });
    }

    pub fn toggle_mute(&self) {
        let muted = !self.state().muted;
        self.set_muted(muted);
    }

    pub fn dismiss_error(&self) {
        let mut model = self.lock_model();
        model.snapshot.error_message = None;
        publish(&mut model, &self.shared.watch);
    }

    pub fn measure_rms(&self) -> f64 {
        let model = self.lock_model();
        if model.snapshot.status != PlayerStatus::Playing
            || model.snapshot.muted
            || model.snapshot.volume == 0.0
        {
            return 0.0;
        }
        let raw = f64::from_bits(self.shared.rms.load(Ordering::Relaxed));
        raw * model.snapshot.volume
    }

    /// Pins `current_time` until the next seek, load, or stop so tests can
    /// exercise the 3 second previous-track rule without waiting on the clock.
    pub fn set_current_time_for_test(&self, seconds: f64) {
        if !seconds.is_finite() {
            return;
        }
        let mut model = self.lock_model();
        model.snapshot.current_time = seconds;
        model.time_hold = true;
        publish(&mut model, &self.shared.watch);
    }

    fn call_load(
        &self,
        source: AudioTrackSource,
        allow_fallback: bool,
        autoplay: bool,
        start_seconds: f64,
    ) -> bool {
        self.call_bool(|reply| Cmd::Load {
            source: Box::new(source),
            allow_fallback,
            autoplay,
            start_seconds,
            reply,
        })
    }

    fn call_bool(&self, make: impl FnOnce(Sender<bool>) -> Cmd) -> bool {
        let (tx, rx) = mpsc::channel();
        if self.shared.cmd_tx.send(make(tx)).is_err() {
            return false;
        }
        rx.recv_timeout(Duration::from_secs(30)).unwrap_or(false)
    }

    fn call_ack(&self, make: impl FnOnce(Sender<()>) -> Cmd) {
        let (tx, rx) = mpsc::channel();
        if self.shared.cmd_tx.send(make(tx)).is_err() {
            return;
        }
        let _ = rx.recv_timeout(Duration::from_secs(30));
    }

    fn lock_model(&self) -> std::sync::MutexGuard<'_, PlayerModel> {
        lock_mutex(&self.shared.model)
    }
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

fn lock_mutex<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn publish(model: &mut PlayerModel, watch_tx: &watch::Sender<PlayerStateSnapshot>) {
    model.last_watch_time = model.snapshot.current_time;
    #[cfg(test)]
    tests::record_publish(&model.snapshot);
    let _ = watch_tx.send_replace(model.snapshot.clone());
}

fn clamp_unit(value: f64) -> f64 {
    if !value.is_finite() {
        1.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

fn output_gain(snapshot: &PlayerStateSnapshot) -> f32 {
    if snapshot.muted {
        0.0
    } else {
        snapshot.volume as f32
    }
}
