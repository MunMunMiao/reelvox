//! Desktop audio player.
//!
//! Each thread owns one part of playback:
//!
//! - The caller (UI or service) holds an [`AudioPlayer`]: it sends commands and reads snapshots.
//! - `rv-audio-output` runs the `OutputEngine` state machine (`player/engine.rs`). It opens the
//!   device, prepares every voice off the real-time thread (`rv-codec` decoder, `f64` conversion,
//!   `ChannelMixer`, ordered `DspNodeChain`, `MasteringResampler`, prefilled `f64` ring), and
//!   pre-fills seamless next tracks (`Gapless`, `Crossfade`, `Automix`).
//! - `rv-audio-feed`, one per voice (`player/feed.rs`), decodes via `rv-codec`, converts and
//!   resamples to the device format in `f64`, and keeps the voice's lock-free `rtrb` ring full.
//! - The device callback (`cpal`) or the headless drain runs `RtOutput` (`player/render.rs`). It
//!   pops `f64` samples, splices `GaplessAfterCurrent` or blends `Crossfade`/`Automix` voices
//!   mid-period, runs zero-allocation 64-bit callback `DspNodeChain` / EQ, 64-bit volume
//!   smoothing, and TPDF/Shibata dither directly into the target buffer, and never decodes, reads
//!   files, allocates, takes a lock, or blocks.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rv_codec::LogicalTrackSource;
use rv_core::{
    ActiveTransportKind, AudioOutputDeviceInfo, BitPerfectLockReason, DecoderPreferences,
    DitherMode, DsdToPcmGainDb, DsdTransportMode, DspWorkspaceSettings, ExclusiveReleasePolicy,
    HardwareBufferDuration, MaxHardwareBitDepth, MaxHardwareSampleRate, MultichannelOutputPolicy,
    OutputAccessMode, PlaybackMode, ResamplerPhaseMode, SeamlessMode, SeamlessPlaybackSettings,
    SignalPathSnapshot, TrackDetail, TrackRow, VirtualSubtrackLocator, VolumeControlMode,
    WasapiExclusiveTransport,
};
use rv_dsp::{
    DspError, DspNodeMeterReadout, EqBand, EqPlan, IDENTITY_GAIN_EPSILON_DB, ReplayGainSettings,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::cache::PlaybackCache;
use crate::tap::{AudioTap, AudioTapHub};

mod bench;
mod drivers;
mod dsp_chain;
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

use drivers::list_output_devices;
use dsp_chain::{SharedDspMeters, SharedDspState, SharedTrackLoudness};
use engine::{DEFAULT_PAUSE_SUSPEND_GRACE, ReplayGainCacheEntry, output_thread};
use feed::SharedEqState;
use queue::{PlayerModel, RandomFn, default_random};
use render::{decode_dither_mode, encode_dither_mode};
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
    pub current_time: f64,
    pub duration: f64,
    pub volume: f64,
    pub muted: bool,
    pub mode: PlaybackMode,
    pub queue: Arc<Vec<PlayerQueueItem>>,
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_path: Option<SignalPathSnapshot>,
    #[serde(default)]
    pub volume_locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_lock_reason: Option<BitPerfectLockReason>,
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
            current_time: 0.0,
            duration: 0.0,
            volume: 1.0,
            muted: false,
            mode: PlaybackMode::Sequential,
            queue: Arc::default(),
            error_message: None,
            signal_path: None,
            volume_locked: false,
            volume_lock_reason: None,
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
    pub integrated_lufs: Option<f32>,
    pub subtrack: Option<VirtualSubtrackLocator>,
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
            integrated_lufs: None,
            subtrack: None,
        }
    }

    pub fn from_track_detail(detail: &TrackDetail) -> Self {
        let mut source = Self::from_track_row(&detail.row);
        source.subtrack =
            VirtualSubtrackLocator::from_track_key(&detail.track_key).map(|(_, loc)| loc);
        source
    }

    pub(super) fn to_logical_source(&self) -> LogicalTrackSource {
        LogicalTrackSource {
            path: self.file_path.clone(),
            container_hint: (!self.container.trim().is_empty()).then(|| self.container.clone()),
            codec_hint: (!self.codec.trim().is_empty()).then(|| self.codec.clone()),
            cue_start_ms: self.cue_start_ms,
            cue_end_ms: self.cue_end_ms,
            subtrack: None,
        }
        .with_subtrack(self.subtrack)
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

    fn missing_file_error(&self) -> String {
        format!(
            "Source audio file is missing or unreadable: {}",
            self.file_path.display()
        )
    }
}

/// How an [`AudioPlayer`] is built.
#[derive(Debug, Clone, Default)]
pub struct AudioPlayerConfig {
    pub taglib: Option<Arc<dyn rv_taglib::TaglibExecutor>>,
    /// Drive a silent real-time clock instead of opening the default output device.
    pub headless: bool,
    /// Injected `ffmpeg` sidecar path for sidecar-only formats and DTS-in-WAV.
    pub ffmpeg_path: Option<PathBuf>,
    /// Injected `ffprobe` sidecar path for probing sidecar-only streams.
    pub ffprobe_path: Option<PathBuf>,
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
    dsp_state: Arc<SharedDspState>,
    dsp_meters: Arc<SharedDspMeters>,
    dsp_clipping_detected: Arc<AtomicBool>,
    track_loudness: Arc<SharedTrackLoudness>,
    track_r128_lufs_overrides: Mutex<BTreeMap<i64, Option<f32>>>,
    replay_gain: Mutex<ReplayGainSettings>,
    replay_gain_cache: Mutex<Option<ReplayGainCacheEntry>>,
    playback_cache: Mutex<Option<PlaybackCache>>,
    ffmpeg_path: Option<PathBuf>,
    ffprobe_path: Option<PathBuf>,
    output_device_id: Mutex<Option<String>>,
    pause_on_device_disconnect: AtomicBool,
    gapless_enabled: AtomicBool,
    seamless_playback: Mutex<SeamlessPlaybackSettings>,
    playback_speed_bits: AtomicU64,
    hardware_buffer_duration: Mutex<HardwareBufferDuration>,
    exclusive_release_policy: Mutex<ExclusiveReleasePolicy>,
    wasapi_exclusive_transport: Mutex<WasapiExclusiveTransport>,
    max_hardware_sample_rate: Mutex<MaxHardwareSampleRate>,
    max_hardware_bit_depth: Mutex<MaxHardwareBitDepth>,
    dsd_to_pcm_gain: Mutex<DsdToPcmGainDb>,
    volume_control_mode: Mutex<VolumeControlMode>,
    resampler_phase: Mutex<ResamplerPhaseMode>,
    dither_mode: Arc<AtomicU8>,
    decoder_preferences: Mutex<DecoderPreferences>,
    output_access_mode: Mutex<OutputAccessMode>,
    dsd_transport_mode: Mutex<DsdTransportMode>,
    dac_rate_switch_delay_ms: AtomicU16,
    multichannel_policy: Mutex<MultichannelOutputPolicy>,
    mqa_passthrough: AtomicBool,
    telemetry: PlayerTelemetry,
    cmd_tx: Sender<Cmd>,
    pause_suspend_grace_ns: AtomicU64,
    pause_suspend_grace_overridden: AtomicBool,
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
    SwitchOutputDevice {
        device_id: Option<String>,
        reply: Sender<()>,
    },
    DeviceDisconnected,
    FeederReachedEof {
        generation: u64,
    },
    UpdateResamplerPhase {
        phase: ResamplerPhaseMode,
        reply: Sender<()>,
    },
    UpdateDitherMode {
        mode: DitherMode,
        reply: Sender<()>,
    },
    UpdateOutputPolicy {
        reply: Sender<()>,
    },
    UpdateHardwareStreamConfig {
        reply: Sender<()>,
    },
    UpdateVolumeControlMode {
        reply: Sender<()>,
    },
    UpdatePlaybackSpeed {
        reply: Sender<()>,
    },
    UpdateSeamlessPlayback,
    UpdateGapless {
        enabled: bool,
    },
    UpdateDspWorkspace {
        reply: Sender<()>,
    },
    UpdateTrackLoudness {
        reply: Sender<()>,
    },
    #[cfg(test)]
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

rv_core::impl_debug_non_exhaustive!(AudioPlayer);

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
        let default_seamless = SeamlessPlaybackSettings::default();
        let gapless_default = default_seamless.mode != SeamlessMode::Off;
        let shared = Arc::new(Shared {
            model: Mutex::new(PlayerModel::new()),
            generation: AtomicU64::new(0),
            watch: watch_tx,
            rms: Arc::new(AtomicU64::new(0.0f64.to_bits())),
            random: Mutex::new(Arc::new(default_random)),
            resolver: Mutex::new(None),
            eq_state: Arc::default(),
            dsp_state: Arc::default(),
            dsp_meters: Arc::default(),
            dsp_clipping_detected: Arc::new(AtomicBool::new(false)),
            track_loudness: Arc::default(),
            track_r128_lufs_overrides: Mutex::new(BTreeMap::new()),
            replay_gain: Mutex::default(),
            replay_gain_cache: Mutex::new(None),
            playback_cache: Mutex::default(),
            ffmpeg_path: config.ffmpeg_path,
            ffprobe_path: config.ffprobe_path,
            output_device_id: Mutex::new(None),
            pause_on_device_disconnect: AtomicBool::new(true),
            gapless_enabled: AtomicBool::new(gapless_default),
            seamless_playback: Mutex::new(default_seamless),
            playback_speed_bits: AtomicU64::new(1.0_f64.to_bits()),
            hardware_buffer_duration: Mutex::new(HardwareBufferDuration::default()),
            exclusive_release_policy: Mutex::new(ExclusiveReleasePolicy::default()),
            wasapi_exclusive_transport: Mutex::new(WasapiExclusiveTransport::default()),
            max_hardware_sample_rate: Mutex::new(MaxHardwareSampleRate::default()),
            max_hardware_bit_depth: Mutex::new(MaxHardwareBitDepth::default()),
            dsd_to_pcm_gain: Mutex::new(DsdToPcmGainDb::default()),
            volume_control_mode: Mutex::new(VolumeControlMode::default()),
            resampler_phase: Mutex::new(ResamplerPhaseMode::default()),
            dither_mode: Arc::new(AtomicU8::new(encode_dither_mode(DitherMode::default()))),
            decoder_preferences: Mutex::new(DecoderPreferences::default()),
            output_access_mode: Mutex::new(OutputAccessMode::default()),
            dsd_transport_mode: Mutex::new(DsdTransportMode::default()),
            dac_rate_switch_delay_ms: AtomicU16::new(150),
            multichannel_policy: Mutex::new(MultichannelOutputPolicy::default()),
            mqa_passthrough: AtomicBool::new(true),
            taglib: config
                .taglib
                .unwrap_or_else(crate::taglib_exec::in_process_taglib_executor),
            telemetry: PlayerTelemetry::default(),
            cmd_tx: cmd_tx.clone(),
            pause_suspend_grace_ns: AtomicU64::new(DEFAULT_PAUSE_SUSPEND_GRACE.as_nanos() as u64),
            pause_suspend_grace_overridden: AtomicBool::new(false),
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

    /// Enumerates physical audio output devices on the host, excluding virtual `"null"` sinks.
    pub fn list_output_devices() -> Vec<AudioOutputDeviceInfo> {
        list_output_devices()
    }

    /// Selects a physical output device by stable ID (`None` follows system default).
    /// Idempotent: returns immediately without rebuilding the stream when unchanged.
    pub fn set_output_device(&self, device_id: Option<String>) {
        {
            let mut guard = lock_mutex(&self.shared.output_device_id);
            if *guard == device_id {
                return;
            }
            *guard = device_id.clone();
        }
        self.call_ack(|reply| Cmd::SwitchOutputDevice { device_id, reply });
    }

    /// Returns the currently configured output device ID (`None` follows system default).
    pub fn output_device(&self) -> Option<String> {
        lock_mutex(&self.shared.output_device_id).clone()
    }

    /// Enables or disables automatic pause when the active output device disconnects. Idempotent.
    pub fn set_pause_on_device_disconnect(&self, enabled: bool) {
        self.shared
            .pause_on_device_disconnect
            .store(enabled, Ordering::Release);
    }

    /// Returns whether playback automatically pauses on active output device disconnect.
    pub fn pause_on_device_disconnect(&self) -> bool {
        self.shared
            .pause_on_device_disconnect
            .load(Ordering::Acquire)
    }

    /// Configures 4-mode seamless transition (`Off`, `Gapless`, `Crossfade`, `Automix`) and
    /// edge-silence trimming. Idempotent.
    pub fn set_seamless_playback(&self, settings: SeamlessPlaybackSettings) {
        {
            let mut guard = lock_mutex(&self.shared.seamless_playback);
            if *guard == settings {
                return;
            }
            *guard = settings;
        }
        let enabled = settings.mode != SeamlessMode::Off;
        self.shared
            .gapless_enabled
            .store(enabled, Ordering::Release);
        let _ = self.shared.cmd_tx.send(Cmd::UpdateSeamlessPlayback);
    }

    /// Returns the currently active seamless playback settings.
    pub fn seamless_playback(&self) -> SeamlessPlaybackSettings {
        *lock_mutex(&self.shared.seamless_playback)
    }

    /// Enables or disables sample-exact True Gapless playback. Idempotent.
    pub fn set_gapless_enabled(&self, enabled: bool) {
        {
            let mut guard = lock_mutex(&self.shared.seamless_playback);
            if enabled && guard.mode == SeamlessMode::Off {
                guard.mode = SeamlessMode::Gapless;
            } else if !enabled && guard.mode != SeamlessMode::Off {
                guard.mode = SeamlessMode::Off;
            }
        }
        let prev = self.shared.gapless_enabled.swap(enabled, Ordering::AcqRel);
        if prev == enabled {
            return;
        }
        let _ = self.shared.cmd_tx.send(Cmd::UpdateGapless { enabled });
    }

    /// Returns whether seamless transition (`Gapless` / `Crossfade` / `Automix`) is enabled.
    pub fn gapless_enabled(&self) -> bool {
        self.shared.gapless_enabled.load(Ordering::Acquire)
    }

    /// Sets temporary playback speed (`0.50x..=2.00x`, e.g. `0.75` for lyrics sync, `1.0` normal).
    ///
    /// While `speed != 1.0`, bit-perfect passthrough is temporarily suspended into 64-bit PCM WSOLA
    /// time-stretching (pitch preserved); restoring `1.0` restores bit-perfect hardware transport.
    pub fn set_playback_speed(&self, speed: f64) {
        let clean = sanitize_playback_speed(speed);
        let prev = f64::from_bits(self.shared.playback_speed_bits.load(Ordering::Acquire));
        if (prev - clean).abs() < 1.0e-6 {
            return;
        }
        self.shared
            .playback_speed_bits
            .store(clean.to_bits(), Ordering::Release);
        self.call_ack(|reply| Cmd::UpdatePlaybackSpeed { reply });
    }

    /// Returns the active temporary playback speed (`1.0` normal).
    pub fn playback_speed(&self) -> f64 {
        f64::from_bits(self.shared.playback_speed_bits.load(Ordering::Acquire))
    }

    /// Configures hardware audio buffer duration (`SystemDefault` or fixed latency preset).
    pub fn set_hardware_buffer_duration(&self, duration: HardwareBufferDuration) {
        {
            let mut guard = lock_mutex(&self.shared.hardware_buffer_duration);
            if *guard == duration {
                return;
            }
            *guard = duration;
        }
        self.call_ack(|reply| Cmd::UpdateHardwareStreamConfig { reply });
    }

    pub fn hardware_buffer_duration(&self) -> HardwareBufferDuration {
        *lock_mutex(&self.shared.hardware_buffer_duration)
    }

    /// Configures how long an exclusive stream holds hardware lock after pausing.
    pub fn set_exclusive_release_policy(&self, policy: ExclusiveReleasePolicy) {
        {
            let mut guard = lock_mutex(&self.shared.exclusive_release_policy);
            if *guard == policy
                && !self
                    .shared
                    .pause_suspend_grace_overridden
                    .load(Ordering::Acquire)
            {
                return;
            }
            *guard = policy;
        }
        self.shared
            .pause_suspend_grace_overridden
            .store(false, Ordering::Release);
        let _ = self.shared.cmd_tx.send(Cmd::UpdatePauseGrace);
    }

    pub fn exclusive_release_policy(&self) -> ExclusiveReleasePolicy {
        *lock_mutex(&self.shared.exclusive_release_policy)
    }

    /// Configures Windows WASAPI Exclusive transport (`Auto`, `EventDriven`, or `PushPolling`).
    pub fn set_wasapi_exclusive_transport(&self, transport: WasapiExclusiveTransport) {
        {
            let mut guard = lock_mutex(&self.shared.wasapi_exclusive_transport);
            if *guard == transport {
                return;
            }
            *guard = transport;
        }
        self.call_ack(|reply| Cmd::UpdateHardwareStreamConfig { reply });
    }

    pub fn wasapi_exclusive_transport(&self) -> WasapiExclusiveTransport {
        *lock_mutex(&self.shared.wasapi_exclusive_transport)
    }

    /// Caps the maximum hardware sample rate negotiated on Exclusive endpoints.
    pub fn set_max_hardware_sample_rate(&self, max_rate: MaxHardwareSampleRate) {
        {
            let mut guard = lock_mutex(&self.shared.max_hardware_sample_rate);
            if *guard == max_rate {
                return;
            }
            *guard = max_rate;
        }
        self.call_ack(|reply| Cmd::UpdateOutputPolicy { reply });
    }

    pub fn max_hardware_sample_rate(&self) -> MaxHardwareSampleRate {
        *lock_mutex(&self.shared.max_hardware_sample_rate)
    }

    /// Caps the maximum integer hardware bit depth negotiated on Exclusive endpoints.
    pub fn set_max_hardware_bit_depth(&self, max_depth: MaxHardwareBitDepth) {
        {
            let mut guard = lock_mutex(&self.shared.max_hardware_bit_depth);
            if *guard == max_depth {
                return;
            }
            *guard = max_depth;
        }
        self.call_ack(|reply| Cmd::UpdateOutputPolicy { reply });
    }

    pub fn max_hardware_bit_depth(&self) -> MaxHardwareBitDepth {
        *lock_mutex(&self.shared.max_hardware_bit_depth)
    }

    /// Configures DSD-to-PCM decimation headroom boost (`0 dB` or `+6 dB`).
    pub fn set_dsd_to_pcm_gain(&self, gain: DsdToPcmGainDb) {
        {
            let mut guard = lock_mutex(&self.shared.dsd_to_pcm_gain);
            if *guard == gain {
                return;
            }
            *guard = gain;
        }
        self.call_ack(|reply| Cmd::UpdateOutputPolicy { reply });
    }

    pub fn dsd_to_pcm_gain(&self) -> DsdToPcmGainDb {
        *lock_mutex(&self.shared.dsd_to_pcm_gain)
    }

    /// Sets volume control architecture (`Software64Bit`, `HardwareDevice`, or `FixedZeroDbfs`).
    pub fn set_volume_control_mode(&self, mode: VolumeControlMode) {
        {
            let mut guard = lock_mutex(&self.shared.volume_control_mode);
            if *guard == mode {
                return;
            }
            *guard = mode;
        }
        self.call_ack(|reply| Cmd::UpdateVolumeControlMode { reply });
    }

    pub fn volume_control_mode(&self) -> VolumeControlMode {
        *lock_mutex(&self.shared.volume_control_mode)
    }

    /// Sets the `rubato` Sinc resampler digital filter phase mode. Idempotent.
    pub fn set_resampler_phase(&self, phase: ResamplerPhaseMode) {
        {
            let mut guard = lock_mutex(&self.shared.resampler_phase);
            if *guard == phase {
                return;
            }
            *guard = phase;
        }
        self.call_ack(|reply| Cmd::UpdateResamplerPhase { phase, reply });
    }

    /// Returns the active Sinc resampler digital filter phase mode.
    pub fn resampler_phase(&self) -> ResamplerPhaseMode {
        *lock_mutex(&self.shared.resampler_phase)
    }

    /// Sets the integer output quantization dither mode. Idempotent.
    pub fn set_dither_mode(&self, mode: DitherMode) {
        let encoded = encode_dither_mode(mode);
        let prev = self.shared.dither_mode.swap(encoded, Ordering::AcqRel);
        if decode_dither_mode(prev) == mode {
            return;
        }
        let ws_has_active = self.workspace_dsp_active_flag();
        {
            let mut model = self.lock_model();
            if let Some(sp) = model.snapshot.signal_path.as_mut() {
                recompute_signal_path_derived(sp, mode, ws_has_active);
                publish(&mut model, &self.shared.watch);
            }
        }
        self.call_ack(|reply| Cmd::UpdateDitherMode { mode, reply });
    }

    /// Returns the active integer output quantization dither mode.
    pub fn dither_mode(&self) -> DitherMode {
        decode_dither_mode(self.shared.dither_mode.load(Ordering::Relaxed))
    }

    /// Sets per-format-family decoder engine preferences and fallback policy. Idempotent.
    pub fn set_decoder_preferences(&self, prefs: DecoderPreferences) {
        let mut guard = lock_mutex(&self.shared.decoder_preferences);
        if *guard == prefs {
            return;
        }
        *guard = prefs;
    }

    pub fn decoder_preferences(&self) -> DecoderPreferences {
        *lock_mutex(&self.shared.decoder_preferences)
    }

    /// Sets the hardware output access policy (`Shared`, `Exclusive`, or `ExclusiveBitPerfect`).
    pub fn set_output_access_mode(&self, mode: OutputAccessMode) {
        {
            let mut guard = lock_mutex(&self.shared.output_access_mode);
            if *guard == mode {
                return;
            }
            *guard = mode;
        }
        self.call_ack(|reply| Cmd::UpdateOutputPolicy { reply });
    }

    pub fn output_access_mode(&self) -> OutputAccessMode {
        *lock_mutex(&self.shared.output_access_mode)
    }

    /// Sets the DSD hardware transport preference (`Auto`, `DopOnly`, or `PcmConvert`).
    pub fn set_dsd_transport_mode(&self, mode: DsdTransportMode) {
        {
            let mut guard = lock_mutex(&self.shared.dsd_transport_mode);
            if *guard == mode {
                return;
            }
            *guard = mode;
        }
        self.call_ack(|reply| Cmd::UpdateOutputPolicy { reply });
    }

    pub fn dsd_transport_mode(&self) -> DsdTransportMode {
        *lock_mutex(&self.shared.dsd_transport_mode)
    }

    /// Sets the DAC rate-switch silence delay in milliseconds (clamped to `0..=500`).
    pub fn set_dac_rate_switch_delay_ms(&self, delay_ms: u16) {
        let clamped = delay_ms.min(500);
        self.shared
            .dac_rate_switch_delay_ms
            .store(clamped, Ordering::Release);
    }

    pub fn dac_rate_switch_delay_ms(&self) -> u16 {
        self.shared.dac_rate_switch_delay_ms.load(Ordering::Acquire)
    }

    /// Sets the multichannel downmix/passthrough policy.
    pub fn set_multichannel_policy(&self, policy: MultichannelOutputPolicy) {
        {
            let mut guard = lock_mutex(&self.shared.multichannel_policy);
            if *guard == policy {
                return;
            }
            *guard = policy;
        }
        self.call_ack(|reply| Cmd::UpdateOutputPolicy { reply });
    }

    pub fn multichannel_policy(&self) -> MultichannelOutputPolicy {
        *lock_mutex(&self.shared.multichannel_policy)
    }

    /// Enables or disables read-only MQA passthrough mode (locking volume to 0 dBFS in exclusive mode).
    pub fn set_mqa_passthrough(&self, enabled: bool) {
        let prev = self.shared.mqa_passthrough.swap(enabled, Ordering::AcqRel);
        if prev == enabled {
            return;
        }
        self.call_ack(|reply| Cmd::UpdateOutputPolicy { reply });
    }

    pub fn mqa_passthrough(&self) -> bool {
        self.shared.mqa_passthrough.load(Ordering::Acquire)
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
        let workspace_owns_eq = self.workspace_dsp_active_flag();
        if !workspace_owns_eq {
            let active_bands = bands
                .iter()
                .filter(|b| b.gain_db.abs() > IDENTITY_GAIN_EPSILON_DB)
                .count()
                .min(usize::from(u8::MAX)) as u8;
            let dither_mode = self.dither_mode();
            let mut model = self.lock_model();
            if let Some(sp) = model.snapshot.signal_path.as_mut() {
                sp.eq_active_bands = active_bands;
                recompute_signal_path_derived(sp, dither_mode, false);
                publish(&mut model, &self.shared.watch);
            }
        }
        let _ = self.shared.cmd_tx.send(Cmd::EqChanged);
        Ok(())
    }

    /// Updates the ordered UI v2 64-bit DSP workspace (`enabled`, ordered `nodes`, presets).
    /// Idempotent when unchanged.
    pub fn set_dsp_workspace(&self, settings: DspWorkspaceSettings) {
        if !self.shared.dsp_state.publish(settings) {
            return;
        }
        self.call_ack(|reply| Cmd::UpdateDspWorkspace { reply });
    }

    /// Returns the currently active workspace DSP settings.
    pub fn dsp_workspace(&self) -> DspWorkspaceSettings {
        lock_mutex(&self.shared.dsp_state.settings).clone()
    }

    /// Returns realtime gain-reduction readouts (`>= 0.0` dB) for active `#07 GainLimiter` and
    /// `#08 DynamicCompressor` nodes in the active DSP chain.
    pub fn dsp_gain_reduction_readouts(&self) -> Vec<DspNodeMeterReadout> {
        self.shared.dsp_meters.snapshot()
    }

    /// Clears the latched DSP clipping indicator flag on the player and current signal path.
    pub fn reset_dsp_clipping_indicator(&self) {
        self.shared
            .dsp_clipping_detected
            .store(false, Ordering::Release);
        let mut model = self.lock_model();
        if let Some(sp) = model.snapshot.signal_path.as_mut()
            && sp.clipping_detected
        {
            sp.clipping_detected = false;
            publish(&mut model, &self.shared.watch);
        }
    }

    /// Sets or updates the cached ITU-R BS.1770-4 integrated LUFS for `track_id`, updating the
    /// active voice's loudness normalization live if `track_id` is currently loaded.
    pub fn set_track_r128_lufs(&self, track_id: i64, integrated_lufs: Option<f32>) {
        let clean = integrated_lufs.filter(|v| v.is_finite());
        {
            let mut map = lock_mutex(&self.shared.track_r128_lufs_overrides);
            if map.len() >= 512 && !map.contains_key(&track_id) {
                map.clear();
            }
            map.insert(track_id, clean);
        }
        {
            let mut model = self.lock_model();
            if let Some(active) = model.active.as_mut()
                && active.track_id == Some(track_id)
            {
                active.integrated_lufs = clean;
            }
        }
        self.call_ack(|reply| Cmd::UpdateTrackLoudness { reply });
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
        self.shared
            .pause_suspend_grace_overridden
            .store(true, Ordering::Release);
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

    pub fn load_and_play(&self, source: AudioTrackSource) -> bool {
        self.call_load(source, true, 0.0)
    }

    pub fn load_track(&self, source: AudioTrackSource) -> bool {
        self.call_load(source, false, 0.0)
    }

    /// Loads and immediately plays `source`, starting at `start_seconds` instead of `0.0`.
    pub fn load_and_play_at(&self, source: AudioTrackSource, start_seconds: f64) -> bool {
        self.call_load(source, true, start_seconds)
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
        let dither_mode = self.dither_mode();
        let ws_has_active = self.workspace_dsp_active_flag();
        let locked = {
            let mut model = self.lock_model();
            let clamped = clamp_unit(volume);
            if model.snapshot.volume_locked {
                model.saved_pcm_volume = Some(clamped);
                model.saved_pcm_muted = Some(clamped == 0.0);
                true
            } else {
                model.snapshot.volume = clamped;
                model.snapshot.muted = clamped == 0.0;
                update_snapshot_volume_signal_path_with_ws(
                    &mut model.snapshot,
                    dither_mode,
                    ws_has_active,
                );
                publish(&mut model, &self.shared.watch);
                false
            }
        };
        if !locked {
            self.call_ack(|reply| Cmd::ApplyGain { reply });
        }
    }

    /// Updates the stored volume without clearing an existing mute.
    pub fn set_volume_preserving_mute(&self, volume: f64) {
        let dither_mode = self.dither_mode();
        let ws_has_active = self.workspace_dsp_active_flag();
        let locked = {
            let mut model = self.lock_model();
            let clamped = clamp_unit(volume);
            if model.snapshot.volume_locked {
                model.saved_pcm_volume = Some(clamped);
                if clamped == 0.0 {
                    model.saved_pcm_muted = Some(true);
                }
                true
            } else {
                model.snapshot.volume = clamped;
                if clamped == 0.0 {
                    model.snapshot.muted = true;
                }
                update_snapshot_volume_signal_path_with_ws(
                    &mut model.snapshot,
                    dither_mode,
                    ws_has_active,
                );
                publish(&mut model, &self.shared.watch);
                false
            }
        };
        if !locked {
            self.call_ack(|reply| Cmd::ApplyGain { reply });
        }
    }

    pub fn set_muted(&self, muted: bool) {
        let dither_mode = self.dither_mode();
        let ws_has_active = self.workspace_dsp_active_flag();
        let locked = {
            let mut model = self.lock_model();
            if model.snapshot.volume_locked {
                model.saved_pcm_muted = Some(muted);
                true
            } else {
                model.snapshot.muted = muted;
                update_snapshot_volume_signal_path_with_ws(
                    &mut model.snapshot,
                    dither_mode,
                    ws_has_active,
                );
                publish(&mut model, &self.shared.watch);
                false
            }
        };
        if !locked {
            self.call_ack(|reply| Cmd::ApplyGain { reply });
        }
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

    fn workspace_dsp_active_flag(&self) -> bool {
        let ws = lock_mutex(&self.shared.dsp_state.settings);
        ws.enabled && ws.has_active_nodes()
    }

    fn call_load(&self, source: AudioTrackSource, autoplay: bool, start_seconds: f64) -> bool {
        self.call_bool(|reply| Cmd::Load {
            source: Box::new(source),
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

fn sanitize_playback_speed(speed: f64) -> f64 {
    if !speed.is_finite() {
        return 1.0;
    }
    let clamped = speed.clamp(0.50, 2.00);
    if (clamped - 1.0).abs() < 1.0e-4 {
        1.0
    } else {
        clamped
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

fn output_gain(snapshot: &PlayerStateSnapshot) -> f64 {
    if snapshot.muted { 0.0 } else { snapshot.volume }
}

#[cfg(test)]
pub(super) fn update_snapshot_volume_signal_path(
    snapshot: &mut PlayerStateSnapshot,
    dither_mode: DitherMode,
) {
    update_snapshot_volume_signal_path_with_ws(snapshot, dither_mode, false);
}

fn update_snapshot_volume_signal_path_with_ws(
    snapshot: &mut PlayerStateSnapshot,
    dither_mode: DitherMode,
    ws_has_active: bool,
) {
    let pct = if snapshot.muted {
        0
    } else {
        (snapshot.volume * 100.0).round().clamp(0.0, 100.0) as u8
    };
    if let Some(sp) = snapshot.signal_path.as_mut() {
        sp.volume_percent = pct;
        recompute_signal_path_derived(sp, dither_mode, ws_has_active);
    }
}

fn parse_bits_before_tag(text: &str) -> Option<u8> {
    let idx = text.find("-bit")?;
    let prefix = text[..idx].rsplit(|c: char| !c.is_ascii_digit()).next()?;
    prefix.parse().ok()
}

fn recompute_signal_path_derived(
    sp: &mut SignalPathSnapshot,
    dither_mode: DitherMode,
    ws_has_active: bool,
) {
    if sp.active_transport != ActiveTransportKind::Pcm {
        sp.bit_perfect_integer = true;
        sp.internal_precision = match sp.active_transport {
            ActiveTransportKind::NativeDsd => "1-bit DSD Direct".to_owned(),
            ActiveTransportKind::Dop => "DoP 24-in-32 Direct".to_owned(),
            ActiveTransportKind::Pcm => "Integer Bypass".to_owned(),
        };
        sp.dither_applied = None;
        return;
    }
    let src_is_int =
        sp.source_summary.contains("-bit") && !sp.source_summary.contains("-bit Float");
    let out_is_int =
        sp.output_format_summary.contains("-bit Int") || sp.output_format_summary.contains("DoP");
    let bits_ok = match (
        parse_bits_before_tag(&sp.source_summary),
        parse_bits_before_tag(&sp.output_format_summary),
    ) {
        (Some(src), Some(out)) => src <= out,
        _ => false,
    };
    let has_workspace_dsp = ws_has_active && !sp.dsp_suppressed_by_bit_perfect;
    let has_dsp_stages = sp.channel_mix.is_some()
        || sp.resampler_active.is_some()
        || sp.dsd_to_pcm_active.is_some()
        || sp.eq_active_bands > 0
        || sp.replay_gain_centi_db.is_some()
        || sp.hdcd_expanded
        || sp.deemphasis_applied
        || sp.convolver_ir_name.is_some()
        || sp.crossfeed_active.is_some()
        || sp.loudness_gain_centi_db.is_some()
        || sp.upsample_factor.is_some()
        || has_workspace_dsp;
    let dsp_bypassed = !has_dsp_stages && sp.volume_percent == 100;
    let bit_perfect = src_is_int && out_is_int && bits_ok && dsp_bypassed;
    sp.bit_perfect_integer = bit_perfect;
    sp.internal_precision = if bit_perfect {
        "Integer Bypass".to_owned()
    } else if has_workspace_dsp {
        "Enhanced 64-bit Float".to_owned()
    } else {
        "64-bit Float".to_owned()
    };
    sp.dither_applied = if out_is_int && !bit_perfect {
        Some(dither_mode)
    } else {
        None
    };
}
