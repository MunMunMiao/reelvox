//! The output thread's state machine: commands, transport, track loading, seeking, device
//! switching/disconnect guard, True Gapless pre-fill, Signal Path snapshots, and the scheduling of
//! its own wakeups on an injectable clock (decision 13).

use std::fs::File;
use std::num::{NonZeroU16, NonZeroU32};
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use cpal::traits::DeviceTrait;
use rv_core::{
    ActiveTransportKind, AudioSampleFormat, AutomixStyle, BitPerfectLockReason, DecoderBackendId,
    DitherMode, DsdRate, DsdTransportMode, DspChainNode, DspWorkspaceSettings,
    ExclusiveReleasePolicy, MqaStreamInfo, MultichannelOutputPolicy, OutputAccessMode,
    ResamplerPhaseMode, SeamlessMode, SignalPathChannelMix, SignalPathDsdToPcm,
    SignalPathResampler, SignalPathSnapshot, VolumeControlMode,
};
use rv_dsp::{
    BiquadEqBank, DspChainOptions, DspNodeChain, IDENTITY_GAIN_EPSILON_DB, ReplayGainMode,
    ReplayGainSettings,
};

use super::drivers::cpal_shared::find_cpal_device;
use super::drivers::{
    DesiredHardwareTransport, DeviceOpenError, DriverOpenRequest, DriverStreamTarget,
    current_default_device_id, open_exclusive_driver, open_shared_driver,
    supported_exclusive_sample_rates,
};
use super::dsp_chain::{
    CallbackDspPlan, IrCache, TrackLoudnessMeta, compile_callback_dsp_plan, parse_track_tags,
    resolve_workspace_resampler_rate, summarize_workspace_for_signal_path,
    workspace_requires_feeder_chain,
};
use super::feed::{
    DecodeJob, FeedMode, FeedSetup, Fill, FrameCounter, RawDecodeJob, RawFeedSetup, VoiceFeeder,
};
use super::output::{
    Backend, OpenedOutputMeta, OutputPort, PhysicalTransportSpec, StreamHandle,
    device_open_forced_failure,
};
use super::queue::{
    Planned, PlayerModel, fallback_source, optional_text, plan_next, plan_previous,
};
use super::render::{
    CrossfadeCurve, DspStage, PlaybackControl, RawSilenceProtocol, SwapGain, Voice, VoiceHandoff,
    VoiceSubmission, decode_dither_mode,
};
#[cfg(test)]
use super::render::{RtOutput, rt_output};
#[cfg(test)]
use super::sources::BlockSource;
use super::sources::{
    CodecStreamOpenParams, FeederDspConfig, OpenedCodecStream, OpenedPipeline, OpenedRawPipeline,
    RawPipelineMode, build_pcm_pipeline, build_raw_pipeline, choose_dsd_pcm_rate, native_preamp,
    open_codec_stream,
};
use super::telemetry::{
    GLOBAL_DECODE_ERRORS, GLOBAL_FFMPEG_FALLBACK_DECODES, GLOBAL_NATIVE_DECODES,
    GLOBAL_NATIVE_FALLBACK_RECOVERIES,
};
use super::{
    AudioTrackSource, Cmd, PlayerQueueItem, PlayerStatus, Shared, lock_mutex, output_gain, publish,
};
use crate::decoder::DecodeCancelToken;
use crate::tap::next_tap_generation;

/// Default grace window while `Paused` before suspending the OS audio hardware stream.
pub(super) const DEFAULT_PAUSE_SUSPEND_GRACE: Duration = Duration::from_secs(2);

/// Output-thread wake cadence while a source plays: playhead publishing and natural-end detection.
pub(super) const OUTPUT_TICK: Duration = Duration::from_millis(20);

/// Hardware device identity poll cadence while playing on a hardware stream.
const DEVICE_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Minimum playhead advance between non-structural `watch` broadcasts (~5 Hz vs 50 Hz).
const WATCH_POSITION_STEP_SECS: f64 = 0.20;

#[derive(Clone, PartialEq)]
pub(super) struct ReplayGainCacheEntry {
    path: std::path::PathBuf,
    file_len: u64,
    modified: Option<SystemTime>,
    settings: ReplayGainSettings,
    gain_db: Option<f64>,
    loudness_tags: TrackLoudnessMeta,
    has_preemph_tag: bool,
}

/// ReplayGain and track loudness settings of a voice's DSP stage.
struct VoiceDsp {
    preamp: Option<f64>,
    limit_peaks: bool,
    replay_gain_centi_db: Option<i32>,
    loudness_meta: TrackLoudnessMeta,
    has_preemph_tag: bool,
}

#[derive(Clone)]
pub(super) struct VoiceSignalMeta {
    spec: rv_core::AudioStreamSpec,
    container: String,
    codec: String,
    backend_id: DecoderBackendId,
    fallback_engaged: bool,
    dts_in_wav_detected: bool,
    channel_mix: Option<SignalPathChannelMix>,
    resampler_active: Option<SignalPathResampler>,
    replay_gain_centi_db: Option<i32>,
    bit_perfect_eligible: Arc<AtomicBool>,
    is_raw_voice: bool,
    desired_transport: DesiredHardwareTransport,
    output_access_mode: OutputAccessMode,
    active_transport: ActiveTransportKind,
    bit_perfect_lock_reason: Option<BitPerfectLockReason>,
    mqa_info: Option<MqaStreamInfo>,
    dsd_to_pcm_active: Option<SignalPathDsdToPcm>,
    exclusive_fallback_reason: Option<String>,
    hdcd_expanded: Arc<AtomicBool>,
    deemphasis_applied: bool,
    convolver_ir_name: Option<String>,
    upsample_factor: Option<u8>,
    dsp_suppressed_flag: Arc<AtomicBool>,
}

#[cfg(test)]
#[derive(Clone)]
pub(super) struct SimulatedHardwarePolicy {
    pub(super) supports_exclusive: bool,
    pub(super) supports_dop: bool,
    pub(super) supports_native_dsd: bool,
    pub(super) busy_on_exclusive: bool,
    pub(super) max_sample_rate: u32,
    pub(super) shared_sample_rate: u32,
    pub(super) max_exclusive_channels: Option<u16>,
    pub(super) hardware_reopen_count: Arc<AtomicU64>,
}

impl VoiceSignalMeta {
    fn from_pcm(
        opened: &OpenedPipeline,
        track_source: &AudioTrackSource,
        replay_gain_centi_db: Option<i32>,
        route: &RouteResolution,
    ) -> Self {
        Self {
            spec: opened.spec.clone(),
            container: track_source.container.clone(),
            codec: track_source.codec.clone(),
            backend_id: opened.backend_id,
            fallback_engaged: opened.fallback_engaged || route.exclusive_fallback_reason.is_some(),
            dts_in_wav_detected: opened.dts_in_wav_detected,
            channel_mix: opened.channel_mix,
            resampler_active: opened.resampler_active,
            replay_gain_centi_db,
            bit_perfect_eligible: Arc::new(AtomicBool::new(false)),
            is_raw_voice: false,
            desired_transport: route.desired_transport,
            output_access_mode: route.effective_access_mode,
            active_transport: route.active_transport,
            bit_perfect_lock_reason: route.volume_lock_reason,
            mqa_info: opened.mqa_info,
            dsd_to_pcm_active: opened.dsd_to_pcm_active,
            exclusive_fallback_reason: route.exclusive_fallback_reason.clone(),
            hdcd_expanded: Arc::clone(&opened.hdcd_expanded),
            deemphasis_applied: opened.deemphasis_applied,
            convolver_ir_name: opened.convolver_ir_name.clone(),
            upsample_factor: route.upsample_factor,
            dsp_suppressed_flag: Arc::new(AtomicBool::new(route.dsp_suppressed)),
        }
    }

    fn from_raw(
        opened: &OpenedRawPipeline,
        track_source: &AudioTrackSource,
        route: &RouteResolution,
    ) -> Self {
        Self {
            spec: opened.spec.clone(),
            container: track_source.container.clone(),
            codec: track_source.codec.clone(),
            backend_id: opened.backend_id,
            fallback_engaged: opened.fallback_engaged || route.exclusive_fallback_reason.is_some(),
            dts_in_wav_detected: opened.dts_in_wav_detected,
            channel_mix: None,
            resampler_active: None,
            replay_gain_centi_db: None,
            bit_perfect_eligible: Arc::new(AtomicBool::new(true)),
            is_raw_voice: true,
            desired_transport: route.desired_transport,
            output_access_mode: route.effective_access_mode,
            active_transport: route.active_transport,
            bit_perfect_lock_reason: route.volume_lock_reason,
            mqa_info: opened.mqa_info,
            dsd_to_pcm_active: None,
            exclusive_fallback_reason: route.exclusive_fallback_reason.clone(),
            hdcd_expanded: Arc::new(AtomicBool::new(false)),
            deemphasis_applied: false,
            convolver_ir_name: None,
            upsample_factor: None,
            dsp_suppressed_flag: Arc::new(AtomicBool::new(true)),
        }
    }
}

#[derive(Clone)]
struct RouteResolution {
    effective_access_mode: OutputAccessMode,
    active_transport: ActiveTransportKind,
    desired_transport: DesiredHardwareTransport,
    target_sample_rate: NonZeroU32,
    target_channels: NonZeroU16,
    raw_mode: Option<RawPipelineMode>,
    raw_protocol: Option<RawSilenceProtocol>,
    volume_lock_reason: Option<BitPerfectLockReason>,
    exclusive_fallback_reason: Option<String>,
    upsample_factor: Option<u8>,
    dsp_suppressed: bool,
    physical_spec: PhysicalTransportSpec,
}

enum BuiltPipeline {
    Pcm {
        opened: OpenedPipeline,
        dsp: VoiceDsp,
        route: RouteResolution,
    },
    Raw {
        opened: OpenedRawPipeline,
        route: RouteResolution,
    },
}

impl BuiltPipeline {
    fn physical_spec(&self) -> PhysicalTransportSpec {
        match self {
            Self::Pcm { route, .. } | Self::Raw { route, .. } => route.physical_spec,
        }
    }

    fn volume_lock_reason(&self) -> Option<BitPerfectLockReason> {
        match self {
            Self::Pcm { route, .. } | Self::Raw { route, .. } => route.volume_lock_reason,
        }
    }
}

pub(super) struct QueuedGapless {
    pub(super) source: AudioTrackSource,
    pub(super) control: Arc<PlaybackControl>,
    pub(super) feeder: VoiceFeeder,
    pub(super) voice_id: u64,
    pub(super) meta: VoiceSignalMeta,
    pub(super) loudness_meta: TrackLoudnessMeta,
    pub(super) has_preemph_tag: bool,
}

pub(super) struct QueuedGaplessError {
    pub(super) source: AudioTrackSource,
    pub(super) message: String,
}

/// Monotonic time source for the output engine's scheduling decisions: the pause-suspend grace
/// deadline and the output thread's next wake.
#[derive(Clone)]
pub(super) enum EngineClock {
    System,
    #[cfg(test)]
    Manual(Arc<ManualClock>),
}

impl EngineClock {
    pub(super) fn now(&self) -> Instant {
        match self {
            Self::System => Instant::now(),
            #[cfg(test)]
            Self::Manual(clock) => clock.now(),
        }
    }
}

/// Virtual monotonic clock that only moves when a test advances it.
#[cfg(test)]
pub(super) struct ManualClock {
    origin: Instant,
    elapsed_ns: AtomicU64,
}

#[cfg(test)]
impl ManualClock {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            origin: Instant::now(),
            elapsed_ns: AtomicU64::new(0),
        })
    }

    pub(super) fn now(&self) -> Instant {
        self.origin + Duration::from_nanos(self.elapsed_ns.load(Ordering::SeqCst))
    }

    pub(super) fn set(&self, at: Instant) {
        let elapsed = at
            .checked_duration_since(self.origin)
            .and_then(|elapsed| u64::try_from(elapsed.as_nanos()).ok())
            .expect("manual clock target is representable");
        let previous = self.elapsed_ns.swap(elapsed, Ordering::SeqCst);
        assert!(previous <= elapsed, "manual clock must not run backwards");
    }
}

/// How the output thread waits for its next command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OutputWait {
    /// Playing: wake every [`OUTPUT_TICK`] to publish the playhead and detect a natural end.
    Tick,
    /// Paused inside the suspend grace: wake once, at the deadline, to suspend the stream.
    Deadline(Instant),
    /// Idle, stopped, or suspended: block in `recv()` with zero periodic wakeups.
    Forever,
}

impl OutputWait {
    /// When the output thread wakes if no command arrives first; `None` blocks until one does.
    pub(super) fn wake_at(self, now: Instant) -> Option<Instant> {
        match self {
            Self::Tick => Some(now + OUTPUT_TICK),
            Self::Deadline(deadline) => Some(deadline),
            Self::Forever => None,
        }
    }
}

/// Blocks for the next command: `Some(Some(cmd))` when one arrives, `Some(None)` when the wake
/// time passes first, and `None` once every sender is gone.
pub(super) fn recv_next_cmd(
    rx: &Receiver<Cmd>,
    wait: OutputWait,
    now: Instant,
) -> Option<Option<Cmd>> {
    let Some(wake_at) = wait.wake_at(now) else {
        return rx.recv().ok().map(Some);
    };
    let Some(remaining) = wake_at.checked_duration_since(now) else {
        return Some(None);
    };
    match rx.recv_timeout(remaining) {
        Ok(cmd) => Some(Some(cmd)),
        Err(mpsc::RecvTimeoutError::Timeout) => Some(None),
        Err(mpsc::RecvTimeoutError::Disconnected) => None,
    }
}

pub(super) fn output_thread(rx: Receiver<Cmd>, shared: Arc<Shared>, force_headless: bool) {
    let mut engine = OutputEngine::new(shared, force_headless);
    loop {
        engine.maybe_suspend_paused();
        let Some(next) = recv_next_cmd(&rx, engine.next_wait(), engine.clock.now()) else {
            break;
        };
        if engine.on_wake(next, || rx.try_recv().ok()) {
            break;
        }
    }
}

pub(super) fn handle_cmd(engine: &mut OutputEngine, cmd: Cmd) -> bool {
    match cmd {
        Cmd::Shutdown => true,
        Cmd::Load {
            source,
            autoplay,
            start_seconds,
            reply,
        } => {
            let ok = engine.start_playback(
                &source,
                PlaybackStart::LoadAt(start_seconds.max(0.0)),
                autoplay,
            );
            let _ = reply.send(ok);
            false
        }
        Cmd::PlayNext { auto, reply } => {
            let ok = engine.play_next(auto);
            let _ = reply.send(ok);
            false
        }
        Cmd::PlayPrevious { reply } => {
            let ok = engine.play_previous();
            let _ = reply.send(ok);
            false
        }
        Cmd::Pause { reply } => {
            engine.pause();
            let _ = reply.send(());
            false
        }
        Cmd::Resume { reply } => {
            engine.resume();
            let _ = reply.send(());
            false
        }
        Cmd::Toggle { reply } => {
            let ok = engine.toggle();
            let _ = reply.send(ok);
            false
        }
        Cmd::Stop { reply } => {
            engine.stop();
            let _ = reply.send(());
            false
        }
        Cmd::Seek { seconds, reply } => {
            engine.seek(seconds);
            let _ = reply.send(());
            false
        }
        Cmd::SeekIfGeneration {
            seconds,
            expected_generation,
            resume,
            reply,
        } => {
            let ok = engine.seek_if_generation(seconds, expected_generation, resume);
            let _ = reply.send(ok);
            false
        }
        Cmd::ApplyGain { reply } => {
            engine.apply_gain();
            let _ = reply.send(());
            false
        }
        Cmd::EqChanged => {
            engine.wake_feeder();
            engine.refresh_signal_path();
            false
        }
        Cmd::UpdatePauseGrace => {
            engine.reschedule_pause_suspend();
            false
        }
        Cmd::SwitchOutputDevice { device_id, reply } => {
            engine.switch_output_device(device_id);
            let _ = reply.send(());
            false
        }
        Cmd::DeviceDisconnected => {
            engine.handle_device_disconnected();
            false
        }
        Cmd::FeederReachedEof { generation } => {
            if generation == engine.shared.generation.load(Ordering::SeqCst) {
                engine.maybe_prepare_gapless();
            }
            false
        }
        Cmd::UpdateResamplerPhase { phase, reply } => {
            engine.update_resampler_phase(phase);
            let _ = reply.send(());
            false
        }
        Cmd::UpdateDitherMode { mode, reply } => {
            engine.update_dither_mode(mode);
            let _ = reply.send(());
            false
        }
        Cmd::UpdateOutputPolicy { reply } => {
            engine.rebuild_for_output_policy();
            let _ = reply.send(());
            false
        }
        Cmd::UpdateHardwareStreamConfig { reply } => {
            engine.reopen_backend_for_hardware_config();
            let _ = reply.send(());
            false
        }
        Cmd::UpdateVolumeControlMode { reply } => {
            engine.apply_volume_control_mode_change();
            let _ = reply.send(());
            false
        }
        Cmd::UpdatePlaybackSpeed { reply } => {
            engine.apply_playback_speed_change();
            let _ = reply.send(());
            false
        }
        Cmd::UpdateSeamlessPlayback => {
            engine.clear_queued_gapless();
            engine.maybe_prepare_gapless();
            false
        }
        Cmd::UpdateGapless { enabled } => {
            if !enabled {
                engine.clear_queued_gapless();
            } else {
                engine.maybe_prepare_gapless();
            }
            false
        }
        Cmd::UpdateDspWorkspace { reply } => {
            engine.sync_dsp_workspace_if_changed();
            let _ = reply.send(());
            false
        }
        Cmd::UpdateTrackLoudness { reply } => {
            engine.update_active_track_loudness();
            let _ = reply.send(());
            false
        }
        #[cfg(test)]
        Cmd::Wake => false,
    }
}

#[derive(Clone, Copy)]
pub(super) enum PlaybackStart {
    LoadAt(f64),
    RestartAt(f64),
    SeekTo(f64),
}

impl PlaybackStart {
    fn seconds(self) -> f64 {
        match self {
            Self::LoadAt(seconds) | Self::RestartAt(seconds) | Self::SeekTo(seconds) => seconds,
        }
    }
}

pub(super) struct OutputEngine {
    pub(super) shared: Arc<Shared>,
    force_headless: bool,
    pub(super) backend: Option<Backend>,
    pub(super) clock: EngineClock,
    pause_suspend_at: Option<Instant>,
    last_device_poll_at: Option<Instant>,
    current_voice_id: u64,
    current_voice_meta: Option<VoiceSignalMeta>,
    pub(super) queued_gapless: Option<QueuedGapless>,
    pub(super) queued_gapless_error: Option<QueuedGaplessError>,
    queued_reload_next: Option<AudioTrackSource>,
    gapless_skipped_voice: Option<u64>,
    pub(super) stream_error: Arc<Mutex<Option<String>>>,
    pub(super) feed_mode: FeedMode,
    ir_cache: IrCache,
    last_dsp_workspace: DspWorkspaceSettings,
    seen_dsp_version: u64,
    last_track_loudness: TrackLoudnessMeta,
    last_track_has_preemph: bool,
    #[cfg(test)]
    pub(super) before_native_seek: Option<Box<dyn FnOnce()>>,
    #[cfg(test)]
    pub(super) simulated_available_devices: Option<Vec<String>>,
    #[cfg(test)]
    pub(super) simulated_hw: Option<SimulatedHardwarePolicy>,
    #[cfg(test)]
    pub(super) simulated_hw_volume: bool,
    #[cfg(test)]
    pub(super) test_rt_sink: Option<Arc<Mutex<Option<RtOutput>>>>,
}

impl OutputEngine {
    pub(super) fn new(shared: Arc<Shared>, force_headless: bool) -> Self {
        let cmd_tx = shared.cmd_tx.clone();
        let (last_dsp_workspace, seen_dsp_version) = shared.dsp_state.snapshot();
        Self {
            shared,
            force_headless,
            backend: None,
            clock: EngineClock::System,
            pause_suspend_at: None,
            last_device_poll_at: None,
            current_voice_id: 0,
            current_voice_meta: None,
            queued_gapless: None,
            queued_gapless_error: None,
            queued_reload_next: None,
            gapless_skipped_voice: None,
            stream_error: Arc::new(Mutex::new(None)),
            feed_mode: FeedMode::Threaded(cmd_tx),
            ir_cache: IrCache::default(),
            last_dsp_workspace,
            seen_dsp_version,
            last_track_loudness: TrackLoudnessMeta::default(),
            last_track_has_preemph: false,
            #[cfg(test)]
            before_native_seek: None,
            #[cfg(test)]
            simulated_available_devices: None,
            #[cfg(test)]
            simulated_hw: None,
            #[cfg(test)]
            simulated_hw_volume: false,
            #[cfg(test)]
            test_rt_sink: None,
        }
    }

    fn install_headless_backend(
        &mut self,
        device_error: Option<String>,
        selected_device_offline: bool,
    ) {
        #[cfg(test)]
        if let Some(sink) = &self.test_rt_sink {
            let (rings, rt) = rt_output(
                Some(&self.shared.tap_hub),
                Arc::clone(&self.shared.dither_mode),
                2,
                48_000,
            );
            *lock_mutex(sink) = Some(rt);
            let mut backend = Backend::new(
                OutputPort::new(rings),
                StreamHandle::Null,
                None,
                None,
                device_error,
            );
            backend.selected_device_offline = selected_device_offline;
            self.backend = Some(backend);
            return;
        }
        self.backend = Some(Backend::headless(
            Arc::clone(&self.shared.stream_callbacks),
            device_error,
            selected_device_offline,
            Some(&self.shared.tap_hub),
            Arc::clone(&self.shared.dither_mode),
        ));
    }

    fn effective_pause_grace(&self) -> Option<Duration> {
        if self
            .shared
            .pause_suspend_grace_overridden
            .load(Ordering::Acquire)
        {
            return Some(Duration::from_nanos(
                self.shared.pause_suspend_grace_ns.load(Ordering::Acquire),
            ));
        }
        let is_exclusive = self
            .backend
            .as_ref()
            .and_then(|b| b.output_meta.as_ref())
            .is_some_and(|m| m.is_exclusive);
        if is_exclusive {
            return match *lock_mutex(&self.shared.exclusive_release_policy) {
                ExclusiveReleasePolicy::Immediate => Some(Duration::ZERO),
                ExclusiveReleasePolicy::After2s => Some(Duration::from_secs(2)),
                ExclusiveReleasePolicy::After10s => Some(Duration::from_secs(10)),
                ExclusiveReleasePolicy::KeepHeld => None,
            };
        }
        Some(Duration::from_nanos(
            self.shared.pause_suspend_grace_ns.load(Ordering::Acquire),
        ))
    }

    fn make_driver_request(
        &self,
        selected_device_id: Option<String>,
        pause_on_disconnect: bool,
        prefer_stereo_on_multichannel: bool,
        sample_rate: NonZeroU32,
        channels: NonZeroU16,
        transport: DesiredHardwareTransport,
        pipewire_rate_hint: Option<u32>,
    ) -> DriverOpenRequest {
        DriverOpenRequest {
            selected_device_id,
            pause_on_disconnect,
            prefer_stereo_on_multichannel,
            sample_rate,
            channels,
            transport,
            pipewire_rate_hint,
            buffer_duration: *lock_mutex(&self.shared.hardware_buffer_duration),
            wasapi_transport: *lock_mutex(&self.shared.wasapi_exclusive_transport),
            max_bit_depth: *lock_mutex(&self.shared.max_hardware_bit_depth),
        }
    }

    pub(super) fn next_wait(&self) -> OutputWait {
        if self.needs_tick() {
            OutputWait::Tick
        } else if let Some(deadline) = self.pause_suspend_at {
            OutputWait::Deadline(deadline)
        } else {
            OutputWait::Forever
        }
    }

    pub(super) fn on_wake(
        &mut self,
        received: Option<Cmd>,
        mut queued: impl FnMut() -> Option<Cmd>,
    ) -> bool {
        #[cfg(test)]
        self.shared
            .output_loop_wakes
            .fetch_add(1, Ordering::Relaxed);
        if let Some(cmd) = received {
            if handle_cmd(self, cmd) {
                return true;
            }
            while let Some(cmd) = queued() {
                if handle_cmd(self, cmd) {
                    return true;
                }
            }
        }
        if let Some(backend) = &mut self.backend {
            backend.port.collect();
            backend.port.flush();
        }
        self.sync_dsp_workspace_if_changed();
        self.tick();
        self.maybe_suspend_paused();
        false
    }

    pub(super) fn ensure_stream_playing(&mut self) -> Result<(), String> {
        self.pause_suspend_at = None;
        if let Some(backend) = &mut self.backend {
            backend.play_stream(&self.shared)?;
        }
        Ok(())
    }

    pub(super) fn suspend_stream_now(&mut self) {
        self.pause_suspend_at = None;
        if let Some(backend) = &mut self.backend {
            backend.pause_stream(&self.shared);
        }
    }

    fn schedule_pause_suspend(&mut self) {
        let should_schedule = self
            .backend
            .as_ref()
            .is_some_and(|backend| !backend.stream_paused);
        if !should_schedule {
            self.pause_suspend_at = None;
            return;
        }
        let Some(grace) = self.effective_pause_grace() else {
            self.pause_suspend_at = None;
            return;
        };
        if grace.is_zero() {
            self.suspend_stream_now();
        } else {
            self.pause_suspend_at = Some(self.clock.now() + grace);
        }
    }

    pub(super) fn wake_feeder(&self) {
        if let Some(feeder) = self.backend.as_ref().and_then(|b| b.feeder.as_ref()) {
            feeder.wake();
        }
    }

    pub(super) fn clear_queued_gapless(&mut self) {
        self.queued_gapless = None;
        self.queued_gapless_error = None;
        self.queued_reload_next = None;
        self.gapless_skipped_voice = None;
        if let Some(backend) = &mut self.backend {
            backend.port.clear_gapless();
        }
    }

    pub(super) fn reschedule_pause_suspend(&mut self) {
        let is_paused = lock_mutex(&self.shared.model).snapshot.status == PlayerStatus::Paused;
        let stream_running = self.backend.as_ref().is_some_and(|b| !b.stream_paused);
        if self.pause_suspend_at.is_some() || (is_paused && stream_running) {
            let Some(grace) = self.effective_pause_grace() else {
                self.pause_suspend_at = None;
                return;
            };
            if grace.is_zero() {
                self.suspend_stream_now();
            } else {
                self.pause_suspend_at = Some(self.clock.now() + grace);
            }
        }
    }

    pub(super) fn maybe_suspend_paused(&mut self) {
        let Some(deadline) = self.pause_suspend_at else {
            return;
        };
        let is_paused = lock_mutex(&self.shared.model).snapshot.status == PlayerStatus::Paused;
        if !is_paused {
            self.pause_suspend_at = None;
            return;
        }
        if self.clock.now() >= deadline {
            self.suspend_stream_now();
        }
    }

    pub(super) fn open_backend(&mut self) {
        let selected_device_id = lock_mutex(&self.shared.output_device_id).clone();
        let pause_on_disconnect = self
            .shared
            .pause_on_device_disconnect
            .load(Ordering::Acquire);

        #[cfg(test)]
        if let (Some(avail), Some(target)) =
            (&self.simulated_available_devices, &selected_device_id)
            && !avail.iter().any(|id| id == target)
            && pause_on_disconnect
        {
            self.shared.stream_suspended.store(true, Ordering::Release);
            self.install_headless_backend(
                Some(format!("Selected audio output device is offline: {target}")),
                true,
            );
            return;
        }

        let (device_error, offline) = if self.force_headless {
            (None, false)
        } else if device_open_forced_failure() {
            (
                Some("Default audio device unavailable (forced failure)".to_owned()),
                false,
            )
        } else {
            let req = self.make_driver_request(
                selected_device_id.clone(),
                pause_on_disconnect,
                true,
                NonZeroU32::new(48_000).unwrap_or(NonZeroU32::MIN),
                NonZeroU16::new(2).unwrap_or(NonZeroU16::MIN),
                DesiredHardwareTransport::FloatPcm,
                None,
            );
            match open_shared_driver(
                &req,
                DriverStreamTarget {
                    callbacks: &self.shared.stream_callbacks,
                    hardware_overruns: &self.shared.telemetry.hardware_overruns,
                    tap_hub: Some(&self.shared.tap_hub),
                    dither_mode: &self.shared.dither_mode,
                    cmd_tx: &self.shared.cmd_tx,
                },
            ) {
                Ok((port, meta, stream)) => {
                    self.shared.stream_suspended.store(true, Ordering::Release);
                    self.last_device_poll_at = Some(self.clock.now());
                    let spec = PhysicalTransportSpec {
                        driver_mode: OutputAccessMode::Shared,
                        transport_kind: ActiveTransportKind::Pcm,
                        is_raw_payload: false,
                        is_integer_transport: false,
                        sample_rate: meta.sample_rate.get(),
                        channels: meta.channels.get(),
                    };
                    let mut backend = Backend::new(
                        port,
                        StreamHandle::Hardware(stream),
                        Some((meta.channels, meta.sample_rate)),
                        Some(meta),
                        None,
                    );
                    backend.physical_spec = Some(spec);
                    self.backend = Some(backend);
                    return;
                }
                Err(DeviceOpenError::SelectedDeviceOffline { message }) => (Some(message), true),
                Err(DeviceOpenError::DeviceBusy(err))
                | Err(DeviceOpenError::UnsupportedFormat(err))
                | Err(DeviceOpenError::Unavailable(err)) => (
                    Some(format!("Default audio device unavailable: {err}")),
                    false,
                ),
            }
        };
        if let Some(error) = &device_error {
            tracing::warn!(%error, offline, "using headless playback");
        }
        self.shared.stream_suspended.store(true, Ordering::Release);
        self.install_headless_backend(device_error, offline);
    }

    fn stop_output(&mut self) {
        self.clear_queued_gapless();
        if let Some(backend) = &mut self.backend {
            backend.retire_source();
        }
        self.suspend_stream_now();
    }

    fn resolve_moved_source(&self, source: &AudioTrackSource) -> Option<AudioTrackSource> {
        let id = source.track_id?;
        let resolver = lock_mutex(&self.shared.resolver).clone()?;
        let resolved = resolver(&PlayerQueueItem { id }).ok()?;
        (resolved.track_id == Some(id) && resolved.file_path.is_file()).then_some(resolved)
    }

    pub(super) fn start_playback(
        &mut self,
        source: &AudioTrackSource,
        start: PlaybackStart,
        autoplay: bool,
    ) -> bool {
        let reopening = !matches!(start, PlaybackStart::LoadAt(_));
        let missing = reopening && !source.file_path.is_file();
        let mut resolved = if missing {
            self.resolve_moved_source(source)
        } else {
            None
        };
        let mut active = resolved.as_ref().unwrap_or(source);
        let mut result = self.try_start_playback(active, start, autoplay);
        if reopening
            && result.is_err()
            && !missing
            && !active.file_path.is_file()
            && let Some(updated) = self.resolve_moved_source(active)
        {
            active = resolved.insert(updated);
            result = self.try_start_playback(active, start, autoplay);
        }
        if let Err(message) = result {
            self.fail(active, message);
            return false;
        }
        true
    }

    fn simulated_hw_active(&self) -> bool {
        #[cfg(test)]
        {
            self.simulated_hw.is_some()
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    fn has_test_rt_sink(&self) -> bool {
        #[cfg(test)]
        {
            self.test_rt_sink.is_some()
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    fn ensure_backend_ready(&mut self) -> bool {
        let needs_reopen = self.backend.is_none()
            || self
                .backend
                .as_ref()
                .is_some_and(|b| b.selected_device_offline);
        if needs_reopen {
            if let Some(mut old) = self.backend.take() {
                old.retire_source();
            }
            self.open_backend();
        } else {
            #[cfg(test)]
            if let (Some(avail), Some(target)) = (
                &self.simulated_available_devices,
                lock_mutex(&self.shared.output_device_id).as_ref(),
            ) && !avail.iter().any(|id| id == target)
                && self
                    .shared
                    .pause_on_device_disconnect
                    .load(Ordering::Acquire)
                && let Some(backend) = &mut self.backend
            {
                backend.selected_device_offline = true;
                backend.device_error =
                    Some(format!("Selected audio output device is offline: {target}"));
            }
        }
        self.backend
            .as_ref()
            .is_some_and(|b| b.selected_device_offline)
    }

    fn open_track_codec(
        &self,
        source: &AudioTrackSource,
        seek_seconds: f64,
        cancel: Option<DecodeCancelToken>,
        stream_error: Option<Arc<Mutex<Option<String>>>>,
    ) -> Result<(OpenedCodecStream, VoiceDsp), String> {
        let (decode_source, limit_peaks, loudness_meta, has_preemph_tag) =
            self.decode_settings_with_dsp(source);
        let dsp_ws_owns_chain = {
            let ws = lock_mutex(&self.shared.dsp_state.settings);
            ws.enabled && ws.has_active_nodes()
        };
        let (preamp, limit_peaks, replay_gain_centi_db) = if dsp_ws_owns_chain {
            (None, false, None)
        } else {
            (
                native_preamp(&decode_source),
                limit_peaks,
                decode_source
                    .replay_gain_db
                    .map(|db| (db * 100.0).round() as i32),
            )
        };
        let preferences = *lock_mutex(&self.shared.decoder_preferences);
        let cache = lock_mutex(&self.shared.playback_cache).clone();
        let opened = open_codec_stream(CodecStreamOpenParams {
            source: &decode_source,
            seek_seconds,
            preferences,
            ffmpeg_path: self.shared.ffmpeg_path.as_deref(),
            ffprobe_path: self.shared.ffprobe_path.as_deref(),
            playback_cache: cache.as_ref(),
            cancel,
            stream_error,
        })?;
        self.record_decoder_telemetry(opened.backend_id, opened.fallback_engaged);
        Ok((
            opened,
            VoiceDsp {
                preamp,
                limit_peaks,
                replay_gain_centi_db,
                loudness_meta,
                has_preemph_tag,
            },
        ))
    }

    fn current_playback_speed(&self) -> f64 {
        f64::from_bits(self.shared.playback_speed_bits.load(Ordering::Acquire))
    }

    fn speed_override_active(&self) -> bool {
        (self.current_playback_speed() - 1.0).abs() > 1.0e-4
    }

    fn backend_supports_hardware_volume(&self) -> bool {
        #[cfg(test)]
        if self.simulated_hw_volume {
            return true;
        }
        self.backend
            .as_ref()
            .and_then(|b| b.output_meta.as_ref())
            .is_some_and(|m| m.supports_hardware_volume)
    }

    fn resolve_pcm_volume_lock_reason(&self) -> Option<BitPerfectLockReason> {
        match *lock_mutex(&self.shared.volume_control_mode) {
            VolumeControlMode::Software64Bit => None,
            VolumeControlMode::FixedZeroDbfs => Some(BitPerfectLockReason::FixedZeroDbfs),
            VolumeControlMode::HardwareDevice => {
                if self.backend_supports_hardware_volume() {
                    None
                } else {
                    Some(BitPerfectLockReason::HardwareVolumeUnsupported)
                }
            }
        }
    }

    fn cap_rate_by_user_limit(&self, rate_hz: u32) -> u32 {
        match lock_mutex(&self.shared.max_hardware_sample_rate).max_hz() {
            Some(cap) if cap > 0 => rate_hz.min(cap),
            _ => rate_hz,
        }
    }

    fn cap_bits_by_user_limit(&self, bits: u8) -> u8 {
        match lock_mutex(&self.shared.max_hardware_bit_depth).max_bits() {
            Some(cap) if cap > 0 => bits.min(cap),
            _ => bits,
        }
    }

    fn resolve_exclusive_target_rate(
        &self,
        base_rate: u32,
        dsp_ws: &DspWorkspaceSettings,
    ) -> (NonZeroU32, Option<u8>) {
        let base = base_rate.max(1);
        let max_allowed = self.max_exclusive_rate_for_active_device(768_000);
        let (desired, factor) = resolve_workspace_resampler_rate(dsp_ws, base, max_allowed);
        let capped = self.cap_rate_by_user_limit(desired);
        let clamped_sr = match max_allowed {
            Some(max_hz) if max_hz > 0 => capped.min(max_hz),
            _ => capped,
        }
        .max(1);
        let effective_factor = if clamped_sr >= base.saturating_mul(4) {
            Some(4)
        } else if clamped_sr >= base.saturating_mul(2) {
            Some(2)
        } else if clamped_sr > base {
            Some(((clamped_sr + base / 2) / base).clamp(2, 8) as u8)
        } else {
            factor.filter(|_| clamped_sr > base)
        };
        (
            NonZeroU32::new(clamped_sr).unwrap_or(NonZeroU32::MIN),
            effective_factor,
        )
    }

    fn plan_route(
        &self,
        spec: &rv_core::AudioStreamSpec,
        mqa_info: Option<MqaStreamInfo>,
        dsp: &VoiceDsp,
    ) -> RouteResolution {
        let requested_mode = *lock_mutex(&self.shared.output_access_mode);
        let dsd_mode = *lock_mutex(&self.shared.dsd_transport_mode);
        let multichannel_policy = *lock_mutex(&self.shared.multichannel_policy);
        let mqa_passthrough = self.shared.mqa_passthrough.load(Ordering::Acquire);
        let dsp_ws = lock_mutex(&self.shared.dsp_state.settings).clone();
        let speed_override = self.speed_override_active();
        let dsp_has_stages = dsp_ws.enabled && dsp_ws.has_active_nodes();
        let bit_perfect_suppresses_dsp =
            requested_mode == OutputAccessMode::ExclusiveBitPerfect && !speed_override;
        let dsp_owns_chain = dsp_has_stages && !bit_perfect_suppresses_dsp;
        let eq_active = if dsp_owns_chain {
            true
        } else if bit_perfect_suppresses_dsp {
            false
        } else {
            self.active_eq_band_count() > 0
        };
        let replay_gain_active = if dsp_owns_chain || bit_perfect_suppresses_dsp {
            false
        } else {
            dsp.replay_gain_centi_db.is_some()
        };
        let pcm_vol_lock = self.resolve_pcm_volume_lock_reason();

        let (saved_volume, saved_muted) = {
            let model = lock_mutex(&self.shared.model);
            if model.snapshot.volume_locked {
                (
                    model.saved_pcm_volume.unwrap_or(1.0),
                    model.saved_pcm_muted.unwrap_or(false),
                )
            } else {
                (model.snapshot.volume, model.snapshot.muted)
            }
        };

        let sim_only = self.force_headless && !self.simulated_hw_active();
        let headless_default_2ch_48k =
            sim_only && self.backend.is_none() && !self.has_test_rt_sink();
        let in_ch = NonZeroU16::new(spec.channels.max(1)).unwrap_or(NonZeroU16::MIN);
        let shared_ch = match multichannel_policy {
            MultichannelOutputPolicy::AlwaysStereoDownmix if in_ch.get() > 2 => {
                NonZeroU16::new(2).unwrap_or(in_ch)
            }
            _ => self
                .backend
                .as_ref()
                .and_then(|b| b.device_format)
                .map(|(ch, _)| ch)
                .unwrap_or_else(|| {
                    if headless_default_2ch_48k {
                        NonZeroU16::new(2).unwrap_or(in_ch)
                    } else {
                        in_ch
                    }
                }),
        };
        let shared_sr = self.default_shared_sample_rate(spec.sample_rate);

        if requested_mode == OutputAccessMode::Shared || sim_only {
            return RouteResolution {
                effective_access_mode: OutputAccessMode::Shared,
                active_transport: ActiveTransportKind::Pcm,
                desired_transport: DesiredHardwareTransport::FloatPcm,
                target_sample_rate: shared_sr,
                target_channels: shared_ch,
                raw_mode: None,
                raw_protocol: None,
                volume_lock_reason: pcm_vol_lock,
                exclusive_fallback_reason: None,
                upsample_factor: None,
                dsp_suppressed: false,
                physical_spec: PhysicalTransportSpec {
                    driver_mode: OutputAccessMode::Shared,
                    transport_kind: ActiveTransportKind::Pcm,
                    is_raw_payload: false,
                    is_integer_transport: false,
                    sample_rate: shared_sr.get(),
                    channels: shared_ch.get(),
                },
            };
        }

        let target_ch = match multichannel_policy {
            MultichannelOutputPolicy::AlwaysStereoDownmix if in_ch.get() > 2 => {
                NonZeroU16::new(2).unwrap_or(in_ch)
            }
            _ => in_ch,
        };

        // Exclusive with active workspace DSP — OR temporary playback_speed != 1.0 (even when
        // ExclusiveBitPerfect is configured!) — routes through the 64-bit f64 PCM pipeline.
        let force_pcm_dsp =
            speed_override || (requested_mode == OutputAccessMode::Exclusive && dsp_has_stages);

        // 1. 1-bit DSD source routing.
        if spec.sample_format == AudioSampleFormat::Dsd1 {
            if dsd_mode == DsdTransportMode::PcmConvert || force_pcm_dsp {
                let base_pcm_hz = choose_dsd_pcm_rate(spec.sample_rate, None);
                let (sr_nz, upsample_factor) = if dsp_owns_chain {
                    self.resolve_exclusive_target_rate(base_pcm_hz, &dsp_ws)
                } else {
                    let capped = self.cap_rate_by_user_limit(base_pcm_hz);
                    (NonZeroU32::new(capped.max(1)).unwrap_or(shared_sr), None)
                };
                return RouteResolution {
                    effective_access_mode: OutputAccessMode::Exclusive,
                    active_transport: ActiveTransportKind::Pcm,
                    desired_transport: DesiredHardwareTransport::FloatPcm,
                    target_sample_rate: sr_nz,
                    target_channels: target_ch,
                    raw_mode: None,
                    raw_protocol: None,
                    volume_lock_reason: pcm_vol_lock,
                    exclusive_fallback_reason: None,
                    upsample_factor,
                    dsp_suppressed: false,
                    physical_spec: PhysicalTransportSpec {
                        driver_mode: OutputAccessMode::Exclusive,
                        transport_kind: ActiveTransportKind::Pcm,
                        is_raw_payload: false,
                        is_integer_transport: false,
                        sample_rate: sr_nz.get(),
                        channels: target_ch.get(),
                    },
                };
            }

            let prefer_native =
                dsd_mode == DsdTransportMode::Auto && self.endpoint_supports_native_dsd();
            if prefer_native {
                let dsd32_hz = NonZeroU32::new((spec.sample_rate / 32).max(1)).unwrap_or(shared_sr);
                return RouteResolution {
                    effective_access_mode: requested_mode,
                    active_transport: ActiveTransportKind::NativeDsd,
                    desired_transport: DesiredHardwareTransport::NativeDsd,
                    target_sample_rate: dsd32_hz,
                    target_channels: in_ch,
                    raw_mode: Some(RawPipelineMode::NativeDsd),
                    raw_protocol: Some(RawSilenceProtocol::NativeDsd0x69),
                    volume_lock_reason: Some(BitPerfectLockReason::NativeDsd),
                    exclusive_fallback_reason: None,
                    upsample_factor: None,
                    dsp_suppressed: bit_perfect_suppresses_dsp && dsp_has_stages,
                    physical_spec: PhysicalTransportSpec {
                        driver_mode: requested_mode,
                        transport_kind: ActiveTransportKind::NativeDsd,
                        is_raw_payload: true,
                        is_integer_transport: true,
                        sample_rate: dsd32_hz.get(),
                        channels: in_ch.get(),
                    },
                };
            }

            let dop_hz = DsdRate::dop_carrier_hz(spec.sample_rate)
                .unwrap_or_else(|| (spec.sample_rate / 16).max(1));
            let dop_sr = NonZeroU32::new(dop_hz).unwrap_or(shared_sr);
            return RouteResolution {
                effective_access_mode: requested_mode,
                active_transport: ActiveTransportKind::Dop,
                desired_transport: DesiredHardwareTransport::Dop,
                target_sample_rate: dop_sr,
                target_channels: in_ch,
                raw_mode: Some(RawPipelineMode::Dop {
                    msb_aligned_in_32: true,
                }),
                raw_protocol: Some(RawSilenceProtocol::DopAlternating0x05Fa0x69 {
                    msb_aligned_in_32: true,
                }),
                volume_lock_reason: Some(BitPerfectLockReason::DsdDop),
                exclusive_fallback_reason: None,
                upsample_factor: None,
                dsp_suppressed: bit_perfect_suppresses_dsp && dsp_has_stages,
                physical_spec: PhysicalTransportSpec {
                    driver_mode: requested_mode,
                    transport_kind: ActiveTransportKind::Dop,
                    is_raw_payload: true,
                    is_integer_transport: true,
                    sample_rate: dop_sr.get(),
                    channels: in_ch.get(),
                },
            };
        }

        // 2. Read-only MQA Passthrough routing (Exclusive + integer S16/S24/S32 + mqa_passthrough).
        let capped_src_hz = self.cap_rate_by_user_limit(spec.sample_rate.max(1));
        let rate_capped_below_source = capped_src_hz < spec.sample_rate.max(1);
        let sr_nz = NonZeroU32::new(capped_src_hz.max(1)).unwrap_or(shared_sr);
        let raw_src_bits = spec
            .bits_per_sample
            .unwrap_or_else(|| spec.sample_format.bits())
            .clamp(16, 32);
        let src_bits = self.cap_bits_by_user_limit(raw_src_bits);
        let bits_capped_below_source = src_bits < raw_src_bits;

        if mqa_info.is_some()
            && mqa_passthrough
            && !force_pcm_dsp
            && !rate_capped_below_source
            && !bits_capped_below_source
            && spec.sample_format.is_integer()
            && target_ch == in_ch
        {
            return RouteResolution {
                effective_access_mode: requested_mode,
                active_transport: ActiveTransportKind::Pcm,
                desired_transport: DesiredHardwareTransport::IntegerPcm {
                    bit_depth: src_bits,
                },
                target_sample_rate: sr_nz,
                target_channels: in_ch,
                raw_mode: Some(RawPipelineMode::IntegerPcm),
                raw_protocol: Some(RawSilenceProtocol::PcmZero),
                volume_lock_reason: Some(BitPerfectLockReason::MqaPassthrough),
                exclusive_fallback_reason: None,
                upsample_factor: None,
                dsp_suppressed: bit_perfect_suppresses_dsp && dsp_has_stages,
                physical_spec: PhysicalTransportSpec {
                    driver_mode: requested_mode,
                    transport_kind: ActiveTransportKind::Pcm,
                    is_raw_payload: true,
                    is_integer_transport: true,
                    sample_rate: sr_nz.get(),
                    channels: in_ch.get(),
                },
            };
        }

        // 3. Exclusive PCM (BitPerfectRaw when integer + bypassed or ExclusiveBitPerfect).
        let vol_unity =
            pcm_vol_lock.is_some() || (!saved_muted && (saved_volume - 1.0).abs() < 1.0e-6);
        let user_dsp_bypassed =
            !eq_active && !replay_gain_active && vol_unity && target_ch == in_ch;
        let use_raw_int = spec.sample_format.is_integer()
            && !speed_override
            && !rate_capped_below_source
            && !bits_capped_below_source
            && *lock_mutex(&self.shared.volume_control_mode) != VolumeControlMode::HardwareDevice
            && (requested_mode == OutputAccessMode::ExclusiveBitPerfect
                || (!force_pcm_dsp && user_dsp_bypassed));
        if use_raw_int {
            let lock_reason = if requested_mode == OutputAccessMode::ExclusiveBitPerfect {
                Some(BitPerfectLockReason::UserExclusiveBitPerfect)
            } else {
                pcm_vol_lock
            };
            return RouteResolution {
                effective_access_mode: requested_mode,
                active_transport: ActiveTransportKind::Pcm,
                desired_transport: DesiredHardwareTransport::IntegerPcm {
                    bit_depth: src_bits,
                },
                target_sample_rate: sr_nz,
                target_channels: in_ch,
                raw_mode: Some(RawPipelineMode::IntegerPcm),
                raw_protocol: Some(RawSilenceProtocol::PcmZero),
                volume_lock_reason: lock_reason,
                exclusive_fallback_reason: None,
                upsample_factor: None,
                dsp_suppressed: bit_perfect_suppresses_dsp && dsp_has_stages,
                physical_spec: PhysicalTransportSpec {
                    driver_mode: requested_mode,
                    transport_kind: ActiveTransportKind::Pcm,
                    is_raw_payload: true,
                    is_integer_transport: true,
                    sample_rate: sr_nz.get(),
                    channels: in_ch.get(),
                },
            };
        }

        let (pcm_sr, upsample_factor) = if dsp_owns_chain {
            self.resolve_exclusive_target_rate(spec.sample_rate, &dsp_ws)
        } else {
            (sr_nz, None)
        };

        RouteResolution {
            effective_access_mode: OutputAccessMode::Exclusive,
            active_transport: ActiveTransportKind::Pcm,
            desired_transport: DesiredHardwareTransport::FloatPcm,
            target_sample_rate: pcm_sr,
            target_channels: target_ch,
            raw_mode: None,
            raw_protocol: None,
            volume_lock_reason: pcm_vol_lock,
            exclusive_fallback_reason: None,
            upsample_factor,
            dsp_suppressed: false,
            physical_spec: PhysicalTransportSpec {
                driver_mode: OutputAccessMode::Exclusive,
                transport_kind: ActiveTransportKind::Pcm,
                is_raw_payload: false,
                is_integer_transport: false,
                sample_rate: pcm_sr.get(),
                channels: target_ch.get(),
            },
        }
    }

    fn default_shared_sample_rate(&self, source_rate: u32) -> NonZeroU32 {
        #[cfg(test)]
        if let Some(hw) = &self.simulated_hw {
            return NonZeroU32::new(hw.shared_sample_rate.max(1)).unwrap_or(NonZeroU32::MIN);
        }
        if let Some((_, sr)) = self.backend.as_ref().and_then(|b| b.device_format) {
            return sr;
        }
        if self.force_headless
            && !self.simulated_hw_active()
            && self.backend.is_none()
            && !self.has_test_rt_sink()
        {
            return NonZeroU32::new(48_000).unwrap_or(NonZeroU32::MIN);
        }
        NonZeroU32::new(source_rate.max(1)).unwrap_or(NonZeroU32::MIN)
    }

    fn endpoint_supports_native_dsd(&self) -> bool {
        #[cfg(test)]
        if let Some(hw) = &self.simulated_hw {
            return hw.supports_native_dsd;
        }
        #[cfg(target_os = "linux")]
        {
            let selected = lock_mutex(&self.shared.output_device_id).clone();
            super::drivers::list_output_devices().into_iter().any(|d| {
                d.supports_native_dsd
                    && selected
                        .as_deref()
                        .map_or(d.is_system_default || d.id.starts_with("hw:"), |s| {
                            d.id == s
                        })
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn max_exclusive_rate_for_active_device(&self, source_rate: u32) -> Option<u32> {
        let user_cap = lock_mutex(&self.shared.max_hardware_sample_rate).max_hz();
        let apply_cap = |rate: u32| -> u32 {
            match user_cap {
                Some(cap) if cap > 0 => rate.min(cap),
                _ => rate,
            }
        };
        #[cfg(test)]
        if let Some(hw) = &self.simulated_hw {
            return (hw.max_sample_rate > 0).then(|| apply_cap(hw.max_sample_rate));
        }
        let selected = lock_mutex(&self.shared.output_device_id).clone();
        let rates = supported_exclusive_sample_rates(selected.as_deref());
        let capped_source = apply_cap(source_rate);
        rates
            .iter()
            .copied()
            .filter(|&r| r <= capped_source)
            .max()
            .or_else(|| {
                rates
                    .iter()
                    .copied()
                    .filter(|&r| user_cap.is_none_or(|c| r <= c))
                    .max()
            })
            .or_else(|| rates.into_iter().max().map(apply_cap))
            .or(user_cap)
    }

    fn try_open_driver_exclusive(
        &self,
        req: &DriverOpenRequest,
    ) -> Result<(OutputPort, OpenedOutputMeta, StreamHandle), DeviceOpenError> {
        #[cfg(test)]
        if let Some(hw) = &self.simulated_hw {
            if hw.busy_on_exclusive {
                return Err(DeviceOpenError::DeviceBusy(
                    "Audio endpoint is held in exclusive mode by another process".to_owned(),
                ));
            }
            if req.transport == DesiredHardwareTransport::NativeDsd && !hw.supports_native_dsd {
                return Err(DeviceOpenError::UnsupportedFormat(
                    "Simulated DAC does not support Native DSD".to_owned(),
                ));
            }
            if req.transport == DesiredHardwareTransport::Dop && !hw.supports_dop {
                return Err(DeviceOpenError::UnsupportedFormat(
                    "Simulated DAC does not support DoP".to_owned(),
                ));
            }
            if !hw.supports_exclusive
                || req.sample_rate.get() > hw.max_sample_rate
                || hw
                    .max_exclusive_channels
                    .is_some_and(|max_ch| req.channels.get() > max_ch)
            {
                return Err(DeviceOpenError::UnsupportedFormat(format!(
                    "Simulated DAC cannot open {} ch / {} Hz (max {:?} ch, {} Hz)",
                    req.channels.get(),
                    req.sample_rate.get(),
                    hw.max_exclusive_channels,
                    hw.max_sample_rate
                )));
            }
            hw.hardware_reopen_count.fetch_add(1, Ordering::AcqRel);
            let sink = self.test_rt_sink.as_ref().expect("simulated test_rt_sink");
            let (rings, mut rt) = rt_output(
                Some(&self.shared.tap_hub),
                Arc::clone(&self.shared.dither_mode),
                usize::from(req.channels.get()),
                req.sample_rate.get(),
            );
            let active_transport = match req.transport {
                DesiredHardwareTransport::NativeDsd => ActiveTransportKind::NativeDsd,
                DesiredHardwareTransport::Dop => ActiveTransportKind::Dop,
                DesiredHardwareTransport::IntegerPcm { .. }
                | DesiredHardwareTransport::FloatPcm => ActiveTransportKind::Pcm,
            };
            if active_transport == ActiveTransportKind::NativeDsd {
                rt.set_idle_raw_protocol(
                    RawSilenceProtocol::NativeDsd0x69,
                    usize::from(req.channels.get()),
                );
            } else if active_transport == ActiveTransportKind::Dop {
                rt.set_idle_raw_protocol(
                    RawSilenceProtocol::DopAlternating0x05Fa0x69 {
                        msb_aligned_in_32: true,
                    },
                    usize::from(req.channels.get()),
                );
            } else if matches!(req.transport, DesiredHardwareTransport::IntegerPcm { .. }) {
                rt.set_idle_raw_protocol(
                    RawSilenceProtocol::PcmZero,
                    usize::from(req.channels.get()),
                );
            }
            *lock_mutex(sink) = Some(rt);
            let (output_bits, output_is_integer, format_label) = match req.transport {
                DesiredHardwareTransport::NativeDsd => (1, true, "Native DSD 1-bit".to_owned()),
                DesiredHardwareTransport::Dop => (24, true, "DoP 24-in-32".to_owned()),
                DesiredHardwareTransport::IntegerPcm { bit_depth } => {
                    (bit_depth, true, format!("{bit_depth}-bit Int"))
                }
                DesiredHardwareTransport::FloatPcm => (32, false, "32-bit Float".to_owned()),
            };
            let meta = OpenedOutputMeta {
                channels: req.channels,
                sample_rate: req.sample_rate,
                output_bits,
                output_is_integer,
                is_exclusive: true,
                active_transport,
                format_label,
                device_id: req.selected_device_id.clone(),
                device_name: "Simulated DAC".to_owned(),
                driver_name: "SimExclusive".to_owned(),
                supports_hardware_volume: self.simulated_hw_volume,
            };
            return Ok((OutputPort::new(rings), meta, StreamHandle::Null));
        }

        open_exclusive_driver(
            req,
            DriverStreamTarget {
                callbacks: &self.shared.stream_callbacks,
                hardware_overruns: &self.shared.telemetry.hardware_overruns,
                tap_hub: Some(&self.shared.tap_hub),
                dither_mode: &self.shared.dither_mode,
                cmd_tx: &self.shared.cmd_tx,
            },
        )
        .map(|(p, m, s)| (p, m, StreamHandle::Hardware(s)))
    }

    fn try_open_driver_shared(
        &self,
        req: &DriverOpenRequest,
    ) -> Result<(OutputPort, OpenedOutputMeta, StreamHandle), DeviceOpenError> {
        #[cfg(test)]
        if let Some(hw) = &self.simulated_hw {
            hw.hardware_reopen_count.fetch_add(1, Ordering::AcqRel);
            let sink = self.test_rt_sink.as_ref().expect("simulated test_rt_sink");
            let sr = NonZeroU32::new(hw.shared_sample_rate.max(1)).unwrap_or(req.sample_rate);
            let (rings, rt) = rt_output(
                Some(&self.shared.tap_hub),
                Arc::clone(&self.shared.dither_mode),
                usize::from(req.channels.get()),
                sr.get(),
            );
            *lock_mutex(sink) = Some(rt);
            let meta = OpenedOutputMeta {
                channels: req.channels,
                sample_rate: sr,
                output_bits: 32,
                output_is_integer: false,
                is_exclusive: false,
                active_transport: ActiveTransportKind::Pcm,
                format_label: "32-bit Float".to_owned(),
                device_id: req.selected_device_id.clone(),
                device_name: "Simulated Shared Mixer".to_owned(),
                driver_name: "SimShared".to_owned(),
                supports_hardware_volume: self.simulated_hw_volume,
            };
            return Ok((OutputPort::new(rings), meta, StreamHandle::Null));
        }

        open_shared_driver(
            req,
            DriverStreamTarget {
                callbacks: &self.shared.stream_callbacks,
                hardware_overruns: &self.shared.telemetry.hardware_overruns,
                tap_hub: Some(&self.shared.tap_hub),
                dither_mode: &self.shared.dither_mode,
                cmd_tx: &self.shared.cmd_tx,
            },
        )
        .map(|(p, m, s)| (p, m, StreamHandle::Hardware(s)))
    }

    /// Ensures `self.backend` matches `route.physical_spec`, reopening or falling back cleanly if
    /// hardware refuses exclusive lock or sample rate. Returns `(hardware_switched, device_offline)`.
    fn ensure_backend_for_route(
        &mut self,
        route: &mut RouteResolution,
        source_spec: &rv_core::AudioStreamSpec,
    ) -> (bool, bool) {
        if let Some(b) = &self.backend
            && !b.selected_device_offline
            && b.physical_spec == Some(route.physical_spec)
        {
            return (false, false);
        }

        if self.force_headless && !self.simulated_hw_active() {
            let offline = self.ensure_backend_ready();
            return (false, offline);
        }

        if device_open_forced_failure() {
            if let Some(mut old) = self.backend.take() {
                old.retire_source();
            }
            self.open_backend();
            return (true, false);
        }

        let selected_device_id = lock_mutex(&self.shared.output_device_id).clone();
        let pause_on_disconnect = self
            .shared
            .pause_on_device_disconnect
            .load(Ordering::Acquire);

        #[cfg(test)]
        if let (Some(avail), Some(target)) =
            (&self.simulated_available_devices, &selected_device_id)
            && !avail.iter().any(|id| id == target)
            && pause_on_disconnect
        {
            if let Some(mut old) = self.backend.take() {
                old.retire_source();
            }
            self.shared.stream_suspended.store(true, Ordering::Release);
            self.install_headless_backend(
                Some(format!("Selected audio output device is offline: {target}")),
                true,
            );
            return (true, true);
        }

        if route.effective_access_mode == OutputAccessMode::Shared {
            if let Some(b) = &self.backend
                && !b.selected_device_offline
                && b.output_meta.as_ref().is_some_and(|m| !m.is_exclusive)
            {
                route.target_channels = b.device_format.map_or(route.target_channels, |(ch, _)| ch);
                route.target_sample_rate = b
                    .device_format
                    .map_or(route.target_sample_rate, |(_, sr)| sr);
                route.physical_spec.sample_rate = route.target_sample_rate.get();
                route.physical_spec.channels = route.target_channels.get();
                return (false, false);
            }
            let req = self.make_driver_request(
                selected_device_id,
                pause_on_disconnect,
                true,
                route.target_sample_rate,
                route.target_channels,
                DesiredHardwareTransport::FloatPcm,
                Some(source_spec.sample_rate),
            );
            if let Some(mut old) = self.backend.take() {
                old.retire_source();
            }
            match self.try_open_driver_shared(&req) {
                Ok((port, meta, stream)) => {
                    self.shared.stream_suspended.store(true, Ordering::Release);
                    self.last_device_poll_at = Some(self.clock.now());
                    route.target_channels = meta.channels;
                    route.target_sample_rate = meta.sample_rate;
                    route.physical_spec = PhysicalTransportSpec {
                        driver_mode: OutputAccessMode::Shared,
                        transport_kind: ActiveTransportKind::Pcm,
                        is_raw_payload: false,
                        is_integer_transport: false,
                        sample_rate: meta.sample_rate.get(),
                        channels: meta.channels.get(),
                    };
                    let mut backend = Backend::new(
                        port,
                        stream,
                        Some((meta.channels, meta.sample_rate)),
                        Some(meta),
                        None,
                    );
                    backend.physical_spec = Some(route.physical_spec);
                    self.backend = Some(backend);
                    return (true, false);
                }
                Err(DeviceOpenError::SelectedDeviceOffline { message }) => {
                    self.install_headless_backend(Some(message), true);
                    return (true, true);
                }
                Err(err) => {
                    self.install_headless_backend(Some(err.into_message()), false);
                    return (true, false);
                }
            }
        }

        // Exclusive / ExclusiveBitPerfect path: retire previous stream first so same device
        // releases any prior hog/exclusive session cleanly before opening the new clock.
        if let Some(mut old) = self.backend.take() {
            old.retire_source();
        }

        let req = self.make_driver_request(
            selected_device_id.clone(),
            pause_on_disconnect,
            false,
            route.target_sample_rate,
            route.target_channels,
            route.desired_transport,
            None,
        );

        match self.try_open_driver_exclusive(&req) {
            Ok((port, meta, stream)) => {
                self.shared.stream_suspended.store(true, Ordering::Release);
                self.last_device_poll_at = Some(self.clock.now());
                let spec = PhysicalTransportSpec {
                    driver_mode: route.effective_access_mode,
                    transport_kind: meta.active_transport,
                    is_raw_payload: route.raw_mode.is_some(),
                    is_integer_transport: !matches!(
                        route.desired_transport,
                        DesiredHardwareTransport::FloatPcm
                    ),
                    sample_rate: meta.sample_rate.get(),
                    channels: meta.channels.get(),
                };
                route.target_channels = meta.channels;
                route.target_sample_rate = meta.sample_rate;
                route.physical_spec = spec;
                let mut backend = Backend::new(
                    port,
                    stream,
                    Some((meta.channels, meta.sample_rate)),
                    Some(meta),
                    None,
                );
                backend.physical_spec = Some(spec);
                self.backend = Some(backend);
                (true, false)
            }
            Err(DeviceOpenError::SelectedDeviceOffline { message }) => {
                self.install_headless_backend(Some(message), true);
                (true, true)
            }
            Err(DeviceOpenError::DeviceBusy(msg)) => {
                tracing::warn!(reason = %msg, "exclusive audio device busy; falling back to Shared");
                let fallback_ch = if *lock_mutex(&self.shared.multichannel_policy)
                    == MultichannelOutputPolicy::AlwaysStereoDownmix
                    && route.target_channels.get() > 2
                {
                    NonZeroU16::new(2).unwrap_or(route.target_channels)
                } else {
                    route.target_channels
                };
                route.effective_access_mode = OutputAccessMode::Shared;
                route.active_transport = ActiveTransportKind::Pcm;
                route.desired_transport = DesiredHardwareTransport::FloatPcm;
                route.raw_mode = None;
                route.raw_protocol = None;
                route.volume_lock_reason = None;
                route.exclusive_fallback_reason = Some(msg);
                let shared_sr = self.default_shared_sample_rate(source_spec.sample_rate);
                let shared_req = self.make_driver_request(
                    selected_device_id,
                    pause_on_disconnect,
                    true,
                    shared_sr,
                    fallback_ch,
                    DesiredHardwareTransport::FloatPcm,
                    Some(source_spec.sample_rate),
                );
                match self.try_open_driver_shared(&shared_req) {
                    Ok((port, meta, stream)) => {
                        self.shared.stream_suspended.store(true, Ordering::Release);
                        self.last_device_poll_at = Some(self.clock.now());
                        route.target_channels = meta.channels;
                        route.target_sample_rate = meta.sample_rate;
                        route.physical_spec = PhysicalTransportSpec {
                            driver_mode: OutputAccessMode::Shared,
                            transport_kind: ActiveTransportKind::Pcm,
                            is_raw_payload: false,
                            is_integer_transport: false,
                            sample_rate: meta.sample_rate.get(),
                            channels: meta.channels.get(),
                        };
                        let mut backend = Backend::new(
                            port,
                            stream,
                            Some((meta.channels, meta.sample_rate)),
                            Some(meta),
                            None,
                        );
                        backend.physical_spec = Some(route.physical_spec);
                        self.backend = Some(backend);
                        (true, false)
                    }
                    Err(err) => {
                        self.install_headless_backend(Some(err.into_message()), false);
                        (true, false)
                    }
                }
            }
            Err(DeviceOpenError::UnsupportedFormat(msg)) => {
                // Stay in Exclusive mode if possible: downgrade NativeDSD -> DoP -> Exclusive PCM
                // at max hardware rate (decimated/resampled via DsdFirDecimator / MasteringResampler).
                if route.desired_transport == DesiredHardwareTransport::NativeDsd
                    && let Some(dop_hz) = DsdRate::dop_carrier_hz(source_spec.sample_rate)
                {
                    let dop_sr = NonZeroU32::new(dop_hz).unwrap_or(route.target_sample_rate);
                    let dop_req = DriverOpenRequest {
                        sample_rate: dop_sr,
                        transport: DesiredHardwareTransport::Dop,
                        ..req.clone()
                    };
                    if let Ok((port, meta, stream)) = self.try_open_driver_exclusive(&dop_req) {
                        self.shared.stream_suspended.store(true, Ordering::Release);
                        self.last_device_poll_at = Some(self.clock.now());
                        route.active_transport = ActiveTransportKind::Dop;
                        route.desired_transport = DesiredHardwareTransport::Dop;
                        route.raw_mode = Some(RawPipelineMode::Dop {
                            msb_aligned_in_32: true,
                        });
                        route.raw_protocol = Some(RawSilenceProtocol::DopAlternating0x05Fa0x69 {
                            msb_aligned_in_32: true,
                        });
                        route.volume_lock_reason = Some(BitPerfectLockReason::DsdDop);
                        route.target_channels = meta.channels;
                        route.target_sample_rate = meta.sample_rate;
                        route.physical_spec = PhysicalTransportSpec {
                            driver_mode: route.effective_access_mode,
                            transport_kind: ActiveTransportKind::Dop,
                            is_raw_payload: true,
                            is_integer_transport: true,
                            sample_rate: meta.sample_rate.get(),
                            channels: meta.channels.get(),
                        };
                        let mut backend = Backend::new(
                            port,
                            stream,
                            Some((meta.channels, meta.sample_rate)),
                            Some(meta),
                            None,
                        );
                        backend.physical_spec = Some(route.physical_spec);
                        self.backend = Some(backend);
                        return (true, false);
                    }
                }

                let fallback_hz = self
                    .max_exclusive_rate_for_active_device(source_spec.sample_rate)
                    .unwrap_or(48_000);
                let fallback_sr = NonZeroU32::new(fallback_hz).unwrap_or(NonZeroU32::MIN);
                let fallback_ch = if *lock_mutex(&self.shared.multichannel_policy)
                    == MultichannelOutputPolicy::AlwaysStereoDownmix
                    && req.channels.get() > 2
                {
                    NonZeroU16::new(2).unwrap_or(req.channels)
                } else {
                    req.channels
                };
                let resampled_req = DriverOpenRequest {
                    sample_rate: fallback_sr,
                    channels: fallback_ch,
                    transport: DesiredHardwareTransport::FloatPcm,
                    ..req
                };
                if let Ok((port, meta, stream)) = self.try_open_driver_exclusive(&resampled_req) {
                    self.shared.stream_suspended.store(true, Ordering::Release);
                    self.last_device_poll_at = Some(self.clock.now());
                    route.effective_access_mode = OutputAccessMode::Exclusive;
                    route.active_transport = ActiveTransportKind::Pcm;
                    route.desired_transport = DesiredHardwareTransport::FloatPcm;
                    route.raw_mode = None;
                    route.raw_protocol = None;
                    route.volume_lock_reason = None;
                    route.exclusive_fallback_reason = Some(msg);
                    route.target_channels = meta.channels;
                    route.target_sample_rate = meta.sample_rate;
                    route.physical_spec = PhysicalTransportSpec {
                        driver_mode: OutputAccessMode::Exclusive,
                        transport_kind: ActiveTransportKind::Pcm,
                        is_raw_payload: false,
                        is_integer_transport: false,
                        sample_rate: meta.sample_rate.get(),
                        channels: meta.channels.get(),
                    };
                    let mut backend = Backend::new(
                        port,
                        stream,
                        Some((meta.channels, meta.sample_rate)),
                        Some(meta),
                        None,
                    );
                    backend.physical_spec = Some(route.physical_spec);
                    self.backend = Some(backend);
                    return (true, false);
                }

                // Final safety net: fall back to Shared mixer.
                route.effective_access_mode = OutputAccessMode::Shared;
                route.active_transport = ActiveTransportKind::Pcm;
                route.desired_transport = DesiredHardwareTransport::FloatPcm;
                route.raw_mode = None;
                route.raw_protocol = None;
                route.volume_lock_reason = None;
                route.exclusive_fallback_reason = Some(msg);
                let shared_req = self.make_driver_request(
                    selected_device_id,
                    pause_on_disconnect,
                    true,
                    self.default_shared_sample_rate(source_spec.sample_rate),
                    fallback_ch,
                    DesiredHardwareTransport::FloatPcm,
                    Some(source_spec.sample_rate),
                );
                match self.try_open_driver_shared(&shared_req) {
                    Ok((port, meta, stream)) => {
                        self.shared.stream_suspended.store(true, Ordering::Release);
                        self.last_device_poll_at = Some(self.clock.now());
                        route.target_channels = meta.channels;
                        route.target_sample_rate = meta.sample_rate;
                        route.physical_spec = PhysicalTransportSpec {
                            driver_mode: OutputAccessMode::Shared,
                            transport_kind: ActiveTransportKind::Pcm,
                            is_raw_payload: false,
                            is_integer_transport: false,
                            sample_rate: meta.sample_rate.get(),
                            channels: meta.channels.get(),
                        };
                        let mut backend = Backend::new(
                            port,
                            stream,
                            Some((meta.channels, meta.sample_rate)),
                            Some(meta),
                            None,
                        );
                        backend.physical_spec = Some(route.physical_spec);
                        self.backend = Some(backend);
                        (true, false)
                    }
                    Err(err) => {
                        self.install_headless_backend(Some(err.into_message()), false);
                        (true, false)
                    }
                }
            }
            Err(DeviceOpenError::Unavailable(msg)) => {
                route.effective_access_mode = OutputAccessMode::Shared;
                route.active_transport = ActiveTransportKind::Pcm;
                route.raw_mode = None;
                route.raw_protocol = None;
                route.volume_lock_reason = None;
                route.exclusive_fallback_reason = Some(msg.clone());
                self.open_backend();
                if let Some(b) = &self.backend
                    && let Some((ch, sr)) = b.device_format
                {
                    route.target_channels = ch;
                    route.target_sample_rate = sr;
                    route.physical_spec = PhysicalTransportSpec {
                        driver_mode: OutputAccessMode::Shared,
                        transport_kind: ActiveTransportKind::Pcm,
                        is_raw_payload: false,
                        is_integer_transport: false,
                        sample_rate: sr.get(),
                        channels: ch.get(),
                    };
                }
                (
                    true,
                    self.backend
                        .as_ref()
                        .is_some_and(|b| b.selected_device_offline),
                )
            }
        }
    }

    fn apply_volume_lock_before_voice(&self, lock_reason: Option<BitPerfectLockReason>) -> f64 {
        let mut model = lock_mutex(&self.shared.model);
        if let Some(reason) = lock_reason {
            if !model.snapshot.volume_locked {
                model.saved_pcm_volume = Some(model.snapshot.volume);
                model.saved_pcm_muted = Some(model.snapshot.muted);
            }
            model.snapshot.volume_locked = true;
            model.snapshot.volume_lock_reason = Some(reason);
            model.snapshot.volume = 1.0;
            model.snapshot.muted = false;
            return 1.0;
        }
        if model.snapshot.volume_locked {
            if let Some(saved_vol) = model.saved_pcm_volume.take() {
                model.snapshot.volume = saved_vol;
            }
            if let Some(saved_muted) = model.saved_pcm_muted.take() {
                model.snapshot.muted = saved_muted;
            }
            model.snapshot.volume_locked = false;
            model.snapshot.volume_lock_reason = None;
        }
        output_gain(&model.snapshot)
    }

    fn record_decoder_telemetry(&self, backend_id: DecoderBackendId, fallback_engaged: bool) {
        match backend_id {
            DecoderBackendId::Symphonia
            | DecoderBackendId::PureRustDsd
            | DecoderBackendId::ScarletBook => {
                self.shared
                    .telemetry
                    .native_decodes
                    .fetch_add(1, Ordering::Relaxed);
                GLOBAL_NATIVE_DECODES.fetch_add(1, Ordering::Relaxed);
            }
            DecoderBackendId::FfmpegSidecar => {
                self.shared
                    .telemetry
                    .ffmpeg_fallback_decodes
                    .fetch_add(1, Ordering::Relaxed);
                GLOBAL_FFMPEG_FALLBACK_DECODES.fetch_add(1, Ordering::Relaxed);
            }
        }
        if fallback_engaged {
            self.shared
                .telemetry
                .native_fallback_recoveries
                .fetch_add(1, Ordering::Relaxed);
            GLOBAL_NATIVE_FALLBACK_RECOVERIES.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn try_start_playback(
        &mut self,
        source: &AudioTrackSource,
        start: PlaybackStart,
        autoplay: bool,
    ) -> Result<(), String> {
        let seek_seconds = start.seconds();
        self.clear_queued_gapless();
        *lock_mutex(&self.stream_error) = None;
        if !source.valid_cue_range() {
            return Err("Invalid CUE range".to_owned());
        }
        if !source.file_path.is_file() || File::open(&source.file_path).is_err() {
            return Err(source.missing_file_error());
        }

        let prev_physical_spec = self.backend.as_ref().and_then(|b| b.physical_spec);
        let cancel = DecodeCancelToken::new();
        let (codec_stream, dsp) = self.open_track_codec(
            source,
            seek_seconds,
            Some(cancel.clone()),
            Some(Arc::clone(&self.stream_error)),
        )?;
        let spec_copy = codec_stream.spec.clone();
        let mut route = self.plan_route(&spec_copy, codec_stream.mqa_info, &dsp);
        let (_reopened, offline) = self.ensure_backend_for_route(&mut route, &spec_copy);
        let effective_autoplay = autoplay && !offline;

        let resampler_phase = *lock_mutex(&self.shared.resampler_phase);
        let multichannel_policy = *lock_mutex(&self.shared.multichannel_policy);
        let dsp_ws = lock_mutex(&self.shared.dsp_state.settings).clone();
        let active_loudness = dsp.loudness_meta;
        let active_has_preemph = dsp.has_preemph_tag;
        let dsd_gain_db = lock_mutex(&self.shared.dsd_to_pcm_gain).gain_db();
        let built = if let Some(raw_mode) = route.raw_mode {
            BuiltPipeline::Raw {
                opened: build_raw_pipeline(codec_stream, raw_mode, dsd_gain_db)?,
                route,
            }
        } else {
            let device_format = self.backend.as_ref().and_then(|b| b.device_format);
            let feeder_dsp = self.build_feeder_dsp_config(
                &spec_copy,
                device_format,
                &dsp_ws,
                active_loudness,
                active_has_preemph,
                route.dsp_suppressed,
            )?;
            BuiltPipeline::Pcm {
                opened: build_pcm_pipeline(
                    codec_stream,
                    device_format,
                    resampler_phase,
                    multichannel_policy,
                    Some(feeder_dsp),
                )?,
                dsp,
                route,
            }
        };

        if matches!(start, PlaybackStart::LoadAt(_)) {
            self.shared
                .dsp_clipping_detected
                .store(false, Ordering::Release);
        }
        self.last_track_loudness = active_loudness;
        self.last_track_has_preemph = active_has_preemph;
        self.shared.track_loudness.publish(active_loudness);

        let new_spec = built.physical_spec();
        let rate_or_transport_changed = !matches!(start, PlaybackStart::SeekTo(_))
            && prev_physical_spec != Some(new_spec)
            && new_spec.driver_mode != OutputAccessMode::Shared;
        let leading_silence_frames = if rate_or_transport_changed {
            let delay_ms = self.shared.dac_rate_switch_delay_ms.load(Ordering::Acquire);
            (u64::from(new_spec.sample_rate) * u64::from(delay_ms)) / 1000
        } else {
            0
        };

        let meta = self.enqueue_built(
            built,
            start,
            effective_autoplay,
            Some(cancel),
            leading_silence_frames,
        )?;
        self.mark_loaded(source, meta, start, effective_autoplay);
        if effective_autoplay {
            self.maybe_prepare_gapless();
        }
        Ok(())
    }

    fn build_feeder_dsp_config(
        &mut self,
        spec: &rv_core::AudioStreamSpec,
        device_format: Option<(NonZeroU16, NonZeroU32)>,
        dsp_ws: &DspWorkspaceSettings,
        loudness_meta: TrackLoudnessMeta,
        has_preemph_tag: bool,
        dsp_suppressed: bool,
    ) -> Result<FeederDspConfig, String> {
        let prefs = *lock_mutex(&self.shared.decoder_preferences);
        let dsd_gain_db = lock_mutex(&self.shared.dsd_to_pcm_gain).gain_db();
        let seamless = *lock_mutex(&self.shared.seamless_playback);
        let playback_speed = self.current_playback_speed();
        let resampler_phase = *lock_mutex(&self.shared.resampler_phase);

        let workspace_chain = if !dsp_suppressed && workspace_requires_feeder_chain(dsp_ws) {
            let in_sr = spec.sample_rate.max(1);
            let pcm_in_sr = if spec.sample_format == AudioSampleFormat::Dsd1 {
                choose_dsd_pcm_rate(in_sr, device_format.map(|(_, sr)| sr.get()))
            } else {
                in_sr
            };
            let out_ch = device_format.map_or(spec.channels.max(1), |(ch, _)| ch.get());
            let max_dev_rate = self.max_exclusive_rate_for_active_device(768_000);
            let (ir_map, ir_name) = self.ir_cache.load_ir_map_for_nodes(
                &dsp_ws.nodes,
                resampler_phase,
                self.shared.ffmpeg_path.as_deref(),
                self.shared.ffprobe_path.as_deref(),
            );
            let chain = DspNodeChain::new(
                &dsp_ws.nodes,
                pcm_in_sr,
                out_ch,
                &ir_map,
                DspChainOptions {
                    loudness_context: loudness_meta.to_loudness_context(),
                    max_hardware_sample_rate: max_dev_rate,
                    max_chunk_frames: 4_096,
                },
            )
            .map_err(|err| err.to_string())?;
            self.shared.dsp_meters.configure_from_nodes(dsp_ws);
            Some((chain, ir_name, Arc::clone(&self.shared.dsp_meters)))
        } else {
            None
        };

        Ok(FeederDspConfig {
            auto_hdcd_expand: prefs.auto_hdcd_expand,
            auto_cd_deemphasis: prefs.auto_cd_deemphasis,
            has_preemph_tag,
            dsd_to_pcm_gain_db: dsd_gain_db,
            trim_edge_silence: seamless.trim_edge_silence,
            playback_speed,
            workspace_chain,
        })
    }

    fn resolve_lufs_for_source(
        &self,
        source: &AudioTrackSource,
        mut tags: TrackLoudnessMeta,
    ) -> TrackLoudnessMeta {
        let override_entry = source.track_id.and_then(|id| {
            lock_mutex(&self.shared.track_r128_lufs_overrides)
                .iter()
                .rev()
                .find(|(tid, _)| **tid == id)
                .map(|(_, lufs)| *lufs)
        });
        tags.integrated_lufs = match override_entry {
            Some(lufs) => lufs,
            None => source.integrated_lufs,
        };
        tags
    }

    /// `source` with its ReplayGain resolved, and whether peaks are limited.
    #[cfg(test)]
    pub(super) fn decode_settings(&self, source: &AudioTrackSource) -> (AudioTrackSource, bool) {
        let (decode_source, limit_peaks, _, _) = self.decode_settings_with_dsp(source);
        (decode_source, limit_peaks)
    }

    fn decode_settings_with_dsp(
        &self,
        source: &AudioTrackSource,
    ) -> (AudioTrackSource, bool, TrackLoudnessMeta, bool) {
        let mut decode_source = source.clone();
        let replay_gain = *lock_mutex(&self.shared.replay_gain);
        let prefs = *lock_mutex(&self.shared.decoder_preferences);
        let dsp_ws_active = {
            let ws = lock_mutex(&self.shared.dsp_state.settings);
            ws.enabled && ws.has_active_nodes()
        };
        let need_tags = (decode_source.replay_gain_db.is_none()
            && replay_gain.mode != ReplayGainMode::Off)
            || dsp_ws_active
            || prefs.auto_cd_deemphasis;

        let (mut loudness_tags, mut has_preemph_tag) = (TrackLoudnessMeta::default(), false);
        if need_tags {
            let meta = std::fs::metadata(&source.file_path).ok();
            let file_len = meta.as_ref().map_or(0, std::fs::Metadata::len);
            let modified = meta.as_ref().and_then(|m| m.modified().ok());
            let cached = lock_mutex(&self.shared.replay_gain_cache)
                .as_ref()
                .filter(|entry| {
                    entry.path == source.file_path
                        && entry.file_len == file_len
                        && entry.modified == modified
                        && entry.settings == replay_gain
                })
                .map(|entry| (entry.gain_db, entry.loudness_tags, entry.has_preemph_tag));
            let (gain_db, tags, preemph) = match cached {
                Some(entry) => entry,
                None => {
                    let read = self
                        .shared
                        .taglib
                        .read_tags_and_properties(
                            &source.file_path,
                            rv_taglib::TaglibCallOptions {
                                priority: rv_taglib::TaglibPriority::Interactive,
                                timeout: Some(Duration::from_secs(3)),
                            },
                        )
                        .ok();
                    let gain_db = read
                        .as_ref()
                        .and_then(|metadata| replay_gain.gain_db(&metadata.properties));
                    let (tags, preemph) = read
                        .as_ref()
                        .map_or((TrackLoudnessMeta::default(), false), |metadata| {
                            parse_track_tags(&metadata.properties)
                        });
                    *lock_mutex(&self.shared.replay_gain_cache) = Some(ReplayGainCacheEntry {
                        path: source.file_path.clone(),
                        file_len,
                        modified,
                        settings: replay_gain,
                        gain_db,
                        loudness_tags: tags,
                        has_preemph_tag: preemph,
                    });
                    (gain_db, tags, preemph)
                }
            };
            if decode_source.replay_gain_db.is_none() && replay_gain.mode != ReplayGainMode::Off {
                decode_source.replay_gain_db = gain_db;
            }
            loudness_tags = tags;
            has_preemph_tag = preemph;
        }
        decode_source.replay_gain_db = decode_source.replay_gain_db.filter(|gain| gain.is_finite());
        let loudness_meta = self.resolve_lufs_for_source(source, loudness_tags);
        let limit_peaks = replay_gain.mode != ReplayGainMode::Off && replay_gain.prevent_clipping;
        (decode_source, limit_peaks, loudness_meta, has_preemph_tag)
    }

    #[cfg(test)]
    pub(super) fn is_active_voice_raw(&self) -> bool {
        self.current_voice_meta
            .as_ref()
            .is_some_and(|m| m.is_raw_voice)
    }

    #[cfg(test)]
    pub(super) fn enqueue_f64(
        &mut self,
        source: Box<dyn BlockSource>,
        seek_seconds: f64,
        autoplay: bool,
    ) -> VoiceSignalMeta {
        let ch = source.channels();
        let sr = source.sample_rate();
        let spec = rv_core::AudioStreamSpec {
            sample_rate: sr.get(),
            channels: ch.get(),
            sample_format: rv_core::AudioSampleFormat::F64,
            bits_per_sample: Some(64),
        };
        let opened = OpenedPipeline {
            source,
            spec,
            backend_id: DecoderBackendId::Symphonia,
            mqa_info: None,
            dsd_to_pcm_active: None,
            fallback_engaged: false,
            dts_in_wav_detected: false,
            channel_mix: None,
            resampler_active: None,
            hdcd_expanded: Arc::new(AtomicBool::new(false)),
            deemphasis_applied: false,
            convolver_ir_name: None,
            effective_tempo: 1.0,
            seekable: true,
        };
        let dsp = VoiceDsp {
            preamp: None,
            limit_peaks: false,
            replay_gain_centi_db: None,
            loudness_meta: TrackLoudnessMeta::default(),
            has_preemph_tag: false,
        };
        let route = RouteResolution {
            effective_access_mode: OutputAccessMode::Shared,
            active_transport: ActiveTransportKind::Pcm,
            desired_transport: DesiredHardwareTransport::FloatPcm,
            target_sample_rate: sr,
            target_channels: ch,
            raw_mode: None,
            raw_protocol: None,
            volume_lock_reason: None,
            exclusive_fallback_reason: None,
            upsample_factor: None,
            dsp_suppressed: false,
            physical_spec: PhysicalTransportSpec {
                driver_mode: OutputAccessMode::Shared,
                transport_kind: ActiveTransportKind::Pcm,
                is_raw_payload: false,
                is_integer_transport: false,
                sample_rate: sr.get(),
                channels: ch.get(),
            },
        };
        if self.backend.is_none() {
            let _ = self.ensure_backend_ready();
        }
        self.enqueue_built(
            BuiltPipeline::Pcm { opened, dsp, route },
            PlaybackStart::LoadAt(seek_seconds),
            autoplay,
            None,
            0,
        )
        .expect("enqueue test f64 source")
    }

    fn build_voice_from_built(
        &self,
        built: BuiltPipeline,
        args: VoiceBuildArgs<'_>,
        leading_silence_frames: u64,
    ) -> Result<
        (
            Box<Voice>,
            Arc<PlaybackControl>,
            VoiceFeeder,
            VoiceSignalMeta,
        ),
        String,
    > {
        let VoiceBuildArgs {
            start,
            autoplay,
            cancel,
            voice_id,
            generation,
            track_source,
        } = args;
        let backend = self.backend.as_ref().expect("audio backend");

        match built {
            BuiltPipeline::Pcm { opened, dsp, route } => {
                let channels = opened.source.channels();
                let sample_rate = opened.source.sample_rate();
                let (bands, eq_version) = self.shared.eq_state.snapshot();
                let (dsp_ws, dsp_version) = self.shared.dsp_state.snapshot();
                let (_loudness_meta, loudness_version) = self.shared.track_loudness.snapshot();
                let eq = BiquadEqBank::new(
                    f64::from(sample_rate.get()),
                    usize::from(channels.get()),
                    &bands,
                )
                .map_err(|err| err.to_string())?;
                let initial_plan = if route.dsp_suppressed {
                    self.shared.dsp_meters.clear();
                    CallbackDspPlan::bypass()
                } else {
                    let plan = compile_callback_dsp_plan(
                        &dsp_ws,
                        usize::from(channels.get()),
                        sample_rate.get(),
                        &dsp.loudness_meta,
                    )
                    .map_err(|err| err.to_string())?;
                    if plan.workspace_active {
                        self.shared.dsp_meters.configure_from_nodes(&dsp_ws);
                    } else if !dsp_ws.enabled || !dsp_ws.has_active_nodes() {
                        self.shared.dsp_meters.clear();
                    }
                    plan
                };
                let start_frame = PlaybackControl::start_frame_for_seconds(
                    start.seconds(),
                    sample_rate.get(),
                    opened.effective_tempo,
                );
                let control = Arc::new(PlaybackControl::with_tempo(
                    opened.seekable,
                    !autoplay,
                    start_frame,
                    opened.effective_tempo,
                    channels,
                    sample_rate,
                ));
                let frames = FrameCounter {
                    player: Arc::clone(&self.shared.telemetry.frames_processed),
                    native: opened.backend_id == DecoderBackendId::Symphonia,
                };
                let meta = VoiceSignalMeta::from_pcm(
                    &opened,
                    track_source,
                    dsp.replay_gain_centi_db,
                    &route,
                );
                let (mut job, ring) = DecodeJob::new(opened.source);
                let ended = job.fill(&frames) == Fill::Ended;
                control.feeder_eof.store(ended, Ordering::Release);
                let job = (!ended).then(|| Box::new(job));

                self.update_bit_perfect_flag(&meta);

                let dsp_stage = DspStage::with_workspace(
                    eq,
                    dsp.preamp,
                    dsp.limit_peaks,
                    Arc::clone(&self.shared.rms),
                    usize::from(channels.get()),
                    sample_rate.get(),
                    Arc::clone(&self.shared.dsp_clipping_detected),
                    Some(Arc::clone(&self.shared.dsp_meters)),
                    Some(initial_plan),
                );
                let (voice, rings) = Voice::new(
                    Arc::clone(&control),
                    ring,
                    dsp_stage,
                    Arc::clone(&backend.gain_bits),
                    Arc::clone(&self.shared.telemetry.buffer_underruns),
                    voice_id,
                    Arc::clone(&meta.bit_perfect_eligible),
                );
                let feeder = VoiceFeeder::start(
                    FeedSetup {
                        control: Arc::clone(&control),
                        job,
                        rings,
                        eq_state: Arc::clone(&self.shared.eq_state),
                        eq_version,
                        dsp_state: Arc::clone(&self.shared.dsp_state),
                        dsp_version,
                        dsp_meters: Arc::clone(&self.shared.dsp_meters),
                        dsp_suppressed: Arc::clone(&meta.dsp_suppressed_flag),
                        track_loudness: Arc::clone(&self.shared.track_loudness),
                        loudness_version,
                        frames,
                        cancel,
                        generation,
                    },
                    &self.feed_mode,
                );
                Ok((voice, control, feeder, meta))
            }
            BuiltPipeline::Raw { opened, route } => {
                let channels = opened.source.channels();
                let hw_sample_rate = opened.source.sample_rate();
                let tap_channels = usize::from(opened.source.tap_channels().get());
                let tap_sample_rate = opened.source.tap_sample_rate().get();
                let control = Arc::new(PlaybackControl::new(
                    opened.seekable,
                    !autoplay,
                    (start.seconds() * f64::from(hw_sample_rate.get())).round() as u64,
                    channels,
                    hw_sample_rate,
                ));
                let frames = FrameCounter {
                    player: Arc::clone(&self.shared.telemetry.frames_processed),
                    native: matches!(
                        opened.backend_id,
                        DecoderBackendId::Symphonia
                            | DecoderBackendId::PureRustDsd
                            | DecoderBackendId::ScarletBook
                    ),
                };
                let meta = VoiceSignalMeta::from_raw(&opened, track_source, &route);
                let (mut job, ring) = RawDecodeJob::new(opened.source);
                let ended = job.fill(&frames) == Fill::Ended;
                control.feeder_eof.store(ended, Ordering::Release);
                let job = (!ended).then(|| Box::new(job));

                let protocol = route.raw_protocol.unwrap_or(RawSilenceProtocol::PcmZero);
                let (voice, rings) = Voice::new_bit_perfect_raw(
                    Arc::clone(&control),
                    ring,
                    tap_channels,
                    tap_sample_rate,
                    protocol,
                    leading_silence_frames,
                    Arc::clone(&self.shared.telemetry.buffer_underruns),
                    voice_id,
                );
                let feeder = VoiceFeeder::start_raw(
                    RawFeedSetup {
                        control: Arc::clone(&control),
                        job,
                        rings,
                        frames,
                        cancel,
                        generation,
                    },
                    &self.feed_mode,
                );
                Ok((voice, control, feeder, meta))
            }
        }
    }

    fn enqueue_built(
        &mut self,
        built: BuiltPipeline,
        start: PlaybackStart,
        autoplay: bool,
        cancel: Option<DecodeCancelToken>,
        leading_silence_frames: u64,
    ) -> Result<VoiceSignalMeta, String> {
        let gain = self.apply_volume_lock_before_voice(built.volume_lock_reason());
        if self.backend.is_none() {
            self.open_backend();
        }
        if autoplay {
            if self.ensure_stream_playing().is_err() {
                self.backend = None;
                self.open_backend();
                if self.ensure_stream_playing().is_err() {
                    self.force_headless = true;
                    self.backend = None;
                    self.open_backend();
                    let _ = self.ensure_stream_playing();
                }
            }
        } else {
            self.schedule_pause_suspend();
        }

        let preserves_voice = matches!(start, PlaybackStart::SeekTo(_))
            || matches!(start, PlaybackStart::RestartAt(pos) if pos > 0.0);
        if !preserves_voice || self.current_voice_id == 0 {
            self.current_voice_id = next_tap_generation();
        }
        let voice_id = self.current_voice_id;
        let generation = if matches!(start, PlaybackStart::SeekTo(_)) {
            self.shared.generation.load(Ordering::SeqCst)
        } else {
            self.shared
                .generation
                .load(Ordering::SeqCst)
                .wrapping_add(1)
        };

        let dummy_source = AudioTrackSource {
            track_id: None,
            file_path: std::path::PathBuf::new(),
            title: String::new(),
            artist: None,
            album: None,
            has_cover: false,
            cover_hash: None,
            container: String::new(),
            codec: String::new(),
            bit_depth: None,
            sample_rate: None,
            bitrate: None,
            duration_ms: 0,
            cue_start_ms: None,
            cue_end_ms: None,
            replay_gain_db: None,
            integrated_lufs: None,
            subtrack: None,
        };
        let (voice, control, feeder, meta) = self.build_voice_from_built(
            built,
            VoiceBuildArgs {
                start,
                autoplay,
                cancel,
                voice_id,
                generation,
                track_source: &dummy_source,
            },
            leading_silence_frames,
        )?;

        let sw_gain = self.effective_software_gain(gain);
        let use_hw_vol =
            *lock_mutex(&self.shared.volume_control_mode) == VolumeControlMode::HardwareDevice;
        self.shared
            .tap_hub
            .clear_history_silent_for_voice(self.current_voice_id);
        self.shared.rms.store(0.0f64.to_bits(), Ordering::Relaxed);
        let Some(backend) = self.backend.as_mut() else {
            return Err("Audio backend unavailable".to_owned());
        };
        backend.retire_source();
        backend
            .gain_bits
            .store(sw_gain.to_bits(), Ordering::Release);
        if use_hw_vol {
            let _ = backend.set_hardware_volume(gain as f32);
        }
        backend.feeder = Some(feeder);
        backend.source = Some(control);
        backend.port.submit(VoiceSubmission {
            voice,
            handoff: VoiceHandoff::Immediate,
            gapless_epoch: 0,
        });
        Ok(meta)
    }

    pub(super) fn mark_loaded(
        &mut self,
        source: &AudioTrackSource,
        mut meta: VoiceSignalMeta,
        start: PlaybackStart,
        autoplay: bool,
    ) {
        meta.container = source.container.clone();
        meta.codec = source.codec.clone();
        let seek_seconds = start.seconds();
        let mut model = lock_mutex(&self.shared.model);
        if !matches!(start, PlaybackStart::SeekTo(_)) {
            self.shared.generation.fetch_add(1, Ordering::SeqCst);
        }
        model.loaded = true;
        model.playback_armed = true;
        model.time_hold = false;
        model.set_active(source);
        model.snapshot.status = if autoplay {
            PlayerStatus::Playing
        } else {
            PlayerStatus::Paused
        };
        model.snapshot.current_time = seek_seconds;
        model.snapshot.error_message = self
            .backend
            .as_ref()
            .and_then(|backend| backend.device_error.clone());
        model.snapshot.signal_path = Some(self.build_signal_path_snapshot(&meta, &model.snapshot));
        self.current_voice_meta = Some(meta);
        publish(&mut model, &self.shared.watch);
    }

    fn effective_software_gain(&self, logical_gain: f64) -> f64 {
        if *lock_mutex(&self.shared.volume_control_mode) == VolumeControlMode::HardwareDevice
            && self.backend_supports_hardware_volume()
        {
            if logical_gain <= 0.0 { 0.0 } else { 1.0 }
        } else {
            logical_gain
        }
    }

    fn update_bit_perfect_flag(&self, meta: &VoiceSignalMeta) {
        if meta.is_raw_voice {
            meta.bit_perfect_eligible.store(true, Ordering::Relaxed);
            return;
        }
        let model = lock_mutex(&self.shared.model);
        let dsp_ws = lock_mutex(&self.shared.dsp_state.settings).clone();
        let requested_mode = *lock_mutex(&self.shared.output_access_mode);
        let speed_override = self.speed_override_active();
        let ws_active = dsp_ws.enabled && dsp_ws.has_active_nodes();
        let dsp_suppressed =
            requested_mode == OutputAccessMode::ExclusiveBitPerfect && !speed_override && ws_active;
        let has_workspace_dsp = ws_active && !dsp_suppressed;
        let summary = summarize_workspace_for_signal_path(&dsp_ws, &self.last_track_loudness);
        let eq_bands = if has_workspace_dsp {
            summary.eq_active_bands
        } else if dsp_suppressed {
            0
        } else {
            self.active_eq_band_count()
        };
        let hw_vol_bypass = *lock_mutex(&self.shared.volume_control_mode)
            == VolumeControlMode::HardwareDevice
            && self.backend_supports_hardware_volume();
        let vol_pct = if model.snapshot.muted {
            0
        } else if hw_vol_bypass {
            100
        } else {
            (model.snapshot.volume * 100.0).round().clamp(0.0, 100.0) as u8
        };
        let (out_is_integer, out_bits) = self
            .backend
            .as_ref()
            .and_then(|b| b.output_meta.as_ref())
            .map_or((false, 32), |m| (m.output_is_integer(), m.output_bits()));
        let src_bits = meta
            .spec
            .bits_per_sample
            .unwrap_or_else(|| meta.spec.sample_format.bits());
        let bit_perfect = !speed_override
            && meta.spec.sample_format.is_integer()
            && out_is_integer
            && src_bits <= out_bits
            && meta.channel_mix.is_none()
            && meta.resampler_active.is_none()
            && eq_bands == 0
            && meta.replay_gain_centi_db.is_none()
            && !has_workspace_dsp
            && !meta.hdcd_expanded.load(Ordering::Relaxed)
            && !meta.deemphasis_applied
            && meta.convolver_ir_name.is_none()
            && meta.upsample_factor.is_none()
            && vol_pct == 100
            && !model.snapshot.muted;
        meta.bit_perfect_eligible
            .store(bit_perfect, Ordering::Relaxed);
    }

    fn active_eq_band_count(&self) -> u8 {
        let (bands, _) = self.shared.eq_state.snapshot();
        bands
            .iter()
            .filter(|b| b.gain_db.abs() > IDENTITY_GAIN_EPSILON_DB)
            .count()
            .min(usize::from(u8::MAX)) as u8
    }

    fn build_signal_path_snapshot(
        &self,
        meta: &VoiceSignalMeta,
        snapshot: &super::PlayerStateSnapshot,
    ) -> SignalPathSnapshot {
        let dsp_ws = lock_mutex(&self.shared.dsp_state.settings).clone();
        let requested_mode = *lock_mutex(&self.shared.output_access_mode);
        let speed_override = self.speed_override_active();
        let ws_active = dsp_ws.enabled && dsp_ws.has_active_nodes();
        let dsp_suppressed_by_bit_perfect =
            requested_mode == OutputAccessMode::ExclusiveBitPerfect && !speed_override && ws_active;
        meta.dsp_suppressed_flag.store(
            meta.is_raw_voice || dsp_suppressed_by_bit_perfect,
            Ordering::Release,
        );
        let has_workspace_dsp = !meta.is_raw_voice && ws_active && !dsp_suppressed_by_bit_perfect;
        let ws_summary = if has_workspace_dsp {
            summarize_workspace_for_signal_path(&dsp_ws, &self.last_track_loudness)
        } else {
            super::dsp_chain::WorkspaceSignalSummary::default()
        };

        let eq_active_bands = if meta.is_raw_voice {
            0
        } else if has_workspace_dsp {
            ws_summary.eq_active_bands
        } else if dsp_suppressed_by_bit_perfect {
            0
        } else {
            self.active_eq_band_count()
        };
        let hdcd_expanded = if meta.is_raw_voice {
            false
        } else {
            meta.hdcd_expanded.load(Ordering::Acquire)
        };
        let deemphasis_applied = if meta.is_raw_voice {
            false
        } else {
            meta.deemphasis_applied
        };
        let convolver_ir_name = if meta.is_raw_voice {
            None
        } else {
            meta.convolver_ir_name.clone()
        };
        let crossfeed_active = if has_workspace_dsp {
            ws_summary.crossfeed_active
        } else {
            None
        };
        let loudness_gain_centi_db = if has_workspace_dsp {
            ws_summary.loudness_gain_centi_db
        } else {
            None
        };
        let clipping_detected = if meta.is_raw_voice {
            false
        } else {
            self.shared.dsp_clipping_detected.load(Ordering::Acquire)
        };
        let hw_vol_bypass = *lock_mutex(&self.shared.volume_control_mode)
            == VolumeControlMode::HardwareDevice
            && self.backend_supports_hardware_volume();
        let volume_percent = if snapshot.muted {
            0
        } else {
            (snapshot.volume * 100.0).round().clamp(0.0, 100.0) as u8
        };
        let effective_sw_vol_unity = !snapshot.muted && (hw_vol_bypass || volume_percent == 100);
        let dither_mode = decode_dither_mode(self.shared.dither_mode.load(Ordering::Relaxed));
        let (output_device_name, output_format_summary, out_is_integer, out_bits) = self
            .backend
            .as_ref()
            .and_then(|b| b.output_meta.as_ref())
            .map_or_else(
                || {
                    let sr = self
                        .backend
                        .as_ref()
                        .and_then(|b| b.source.as_ref())
                        .map_or(meta.spec.sample_rate, |s| s.sample_rate.get());
                    (
                        "Headless".to_owned(),
                        format!("64-bit Float / {}", format_hz(sr)),
                        false,
                        64u8,
                    )
                },
                |m| {
                    (
                        m.device_name.clone(),
                        m.format_summary(),
                        m.output_is_integer(),
                        m.output_bits(),
                    )
                },
            );

        let src_bits = meta
            .spec
            .bits_per_sample
            .unwrap_or_else(|| meta.spec.sample_format.bits());
        let bit_perfect_integer = if meta.is_raw_voice {
            true
        } else {
            !speed_override
                && meta.spec.sample_format.is_integer()
                && out_is_integer
                && src_bits <= out_bits
                && meta.channel_mix.is_none()
                && meta.resampler_active.is_none()
                && eq_active_bands == 0
                && meta.replay_gain_centi_db.is_none()
                && !has_workspace_dsp
                && !hdcd_expanded
                && !deemphasis_applied
                && convolver_ir_name.is_none()
                && crossfeed_active.is_none()
                && loudness_gain_centi_db.is_none()
                && meta.upsample_factor.is_none()
                && effective_sw_vol_unity
        };
        meta.bit_perfect_eligible
            .store(bit_perfect_integer, Ordering::Relaxed);

        let label = if !meta.container.trim().is_empty() {
            meta.container.trim().to_ascii_uppercase()
        } else if !meta.codec.trim().is_empty() {
            meta.codec.trim().to_ascii_uppercase()
        } else if meta.spec.sample_format == AudioSampleFormat::Dsd1 {
            "DSD".to_owned()
        } else {
            "PCM".to_owned()
        };
        let fmt_desc = if meta.spec.sample_format == AudioSampleFormat::Dsd1 {
            "1-bit DSD".to_owned()
        } else if meta.spec.sample_format.is_integer() {
            format!("{src_bits}-bit")
        } else {
            format!("{src_bits}-bit Float")
        };
        let source_summary = format!(
            "{label} · {fmt_desc} / {} · {} ch",
            format_hz(meta.spec.sample_rate),
            meta.spec.channels
        );
        let internal_precision = if meta.is_raw_voice {
            match meta.active_transport {
                ActiveTransportKind::NativeDsd => "1-bit DSD Direct".to_owned(),
                ActiveTransportKind::Dop => "DoP 24-in-32 Direct".to_owned(),
                ActiveTransportKind::Pcm => "Integer Bypass".to_owned(),
            }
        } else if bit_perfect_integer {
            "Integer Bypass".to_owned()
        } else if has_workspace_dsp || speed_override {
            "Enhanced 64-bit Float".to_owned()
        } else {
            "64-bit Float".to_owned()
        };
        let dither_applied = if !meta.is_raw_voice && out_is_integer && !bit_perfect_integer {
            Some(dither_mode)
        } else {
            None
        };

        SignalPathSnapshot {
            bit_perfect_integer,
            source_summary,
            decoder_backend: meta.backend_id,
            fallback_engaged: meta.fallback_engaged,
            dts_in_wav_detected: meta.dts_in_wav_detected,
            internal_precision,
            channel_mix: meta.channel_mix,
            resampler_active: meta.resampler_active,
            replay_gain_centi_db: meta.replay_gain_centi_db,
            eq_active_bands,
            volume_percent,
            dither_applied,
            output_device_name,
            output_format_summary,
            output_access_mode: meta.output_access_mode,
            active_transport: meta.active_transport,
            bit_perfect_lock_reason: meta.bit_perfect_lock_reason,
            mqa_info: meta.mqa_info,
            dsd_to_pcm_active: meta.dsd_to_pcm_active,
            exclusive_fallback_reason: meta.exclusive_fallback_reason.clone(),
            dsp_suppressed_by_bit_perfect,
            hdcd_expanded,
            deemphasis_applied,
            convolver_ir_name,
            crossfeed_active,
            loudness_gain_centi_db,
            upsample_factor: meta.upsample_factor,
            clipping_detected,
        }
    }

    pub(super) fn refresh_signal_path(&mut self) {
        let Some(meta) = self.current_voice_meta.clone() else {
            return;
        };
        let mut model = lock_mutex(&self.shared.model);
        if model.loaded {
            let next_sp = self.build_signal_path_snapshot(&meta, &model.snapshot);
            if model.snapshot.signal_path.as_ref() != Some(&next_sp) {
                model.snapshot.signal_path = Some(next_sp);
                publish(&mut model, &self.shared.watch);
            }
        }
    }

    fn fail(&mut self, source: &AudioTrackSource, message: String) {
        self.shared
            .telemetry
            .decode_errors
            .fetch_add(1, Ordering::Relaxed);
        GLOBAL_DECODE_ERRORS.fetch_add(1, Ordering::Relaxed);
        self.stop_output();
        self.shared.tap_hub.close_stream();
        self.current_voice_id = 0;
        self.current_voice_meta = None;
        let mut model = lock_mutex(&self.shared.model);
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        model.loaded = false;
        model.playback_armed = false;
        model.time_hold = false;
        model.active = None;
        model.snapshot.status = PlayerStatus::Error;
        model.snapshot.track_id = source.track_id;
        model.snapshot.title = source.title.clone();
        model.snapshot.artist = source.artist.clone();
        model.snapshot.album = source.album.clone();
        model.snapshot.has_cover = source.has_cover;
        model.snapshot.cover_hash = source.cover_hash.clone();
        model.snapshot.container = optional_text(&source.container);
        model.snapshot.codec = optional_text(&source.codec);
        model.snapshot.bit_depth = source.bit_depth;
        model.snapshot.sample_rate = source.sample_rate;
        model.snapshot.bitrate = source.bitrate;
        model.snapshot.current_time = 0.0;
        model.snapshot.duration = source.duration_secs();
        model.snapshot.signal_path = None;
        model.snapshot.error_message = Some(message);
        publish(&mut model, &self.shared.watch);
    }

    pub(super) fn play_next(&mut self, auto: bool) -> bool {
        self.clear_queued_gapless();
        let action = {
            let random = Arc::clone(&lock_mutex(&self.shared.random));
            let mut model = lock_mutex(&self.shared.model);
            plan_next(&mut model, auto, random.as_ref())
        };
        self.dispatch(action, true)
    }

    fn play_previous(&mut self) -> bool {
        self.clear_queued_gapless();
        let action = {
            let mut model = lock_mutex(&self.shared.model);
            plan_previous(&mut model)
        };
        let restart_in_place = matches!(action, Planned::RestartInPlace);
        if restart_in_place {
            return self.seek(0.0);
        }
        self.dispatch(action, true)
    }

    fn dispatch(&mut self, action: Planned, autoplay: bool) -> bool {
        match action {
            Planned::None => false,
            Planned::RestartInPlace => self.seek(0.0),
            Planned::RestartLoaded => {
                let Some(source) = lock_mutex(&self.shared.model).active.clone() else {
                    return false;
                };
                self.start_playback(&source, PlaybackStart::RestartAt(0.0), autoplay)
            }
            Planned::Play(item) => {
                let resolver = lock_mutex(&self.shared.resolver).clone();
                let Some(resolver) = resolver else {
                    return false;
                };
                match resolver(&item) {
                    Ok(source) => {
                        self.start_playback(&source, PlaybackStart::LoadAt(0.0), autoplay)
                    }
                    Err(error) => {
                        let fallback = fallback_source(&item);
                        self.fail(&fallback, error.to_string());
                        false
                    }
                }
            }
        }
    }

    pub(super) fn pause(&mut self) {
        {
            let mut model = lock_mutex(&self.shared.model);
            if !model.loaded {
                return;
            }
            if let Some(source) = self
                .backend
                .as_ref()
                .and_then(|backend| backend.source.as_ref())
            {
                source.paused.store(true, Ordering::Release);
            }
            self.shared.tap_hub.set_stream_silent();
            model.snapshot.status = PlayerStatus::Paused;
            publish(&mut model, &self.shared.watch);
        }
        self.schedule_pause_suspend();
    }

    pub(super) fn resume(&mut self) {
        // If previously offline, probe device again on user resume.
        let was_offline = self
            .backend
            .as_ref()
            .is_some_and(|b| b.selected_device_offline);
        if was_offline || self.backend.is_none() {
            if let Some(mut old) = self.backend.take() {
                old.retire_source();
            }
            self.open_backend();
            if self
                .backend
                .as_ref()
                .is_some_and(|b| b.selected_device_offline)
            {
                let err = self.backend.as_ref().and_then(|b| b.device_error.clone());
                let mut model = lock_mutex(&self.shared.model);
                if model.loaded {
                    model.snapshot.status = PlayerStatus::Paused;
                    model.snapshot.error_message = err;
                    publish(&mut model, &self.shared.watch);
                }
                return;
            }
        }

        let current = self
            .backend
            .as_ref()
            .and_then(|backend| backend.source.as_ref());
        let restart = {
            let model = lock_mutex(&self.shared.model);
            model.loaded && (!model.playback_armed || current.is_none_or(|source| source.ended()))
        };
        if restart {
            let Some(source) = lock_mutex(&self.shared.model).active.clone() else {
                return;
            };
            let position = {
                let model = lock_mutex(&self.shared.model);
                if model.playback_armed {
                    model.snapshot.current_time
                } else {
                    0.0
                }
            };
            self.start_playback(&source, PlaybackStart::RestartAt(position), true);
            return;
        }
        {
            let mut model = lock_mutex(&self.shared.model);
            if !model.loaded {
                return;
            }
            if let Some(source) = current {
                source.paused.store(false, Ordering::Release);
            }
            model.snapshot.status = PlayerStatus::Playing;
            if let Some(backend) = &self.backend
                && !backend.selected_device_offline
                && backend.device_error.is_none()
            {
                model.snapshot.error_message = None;
            }
            publish(&mut model, &self.shared.watch);
        }
        self.wake_feeder();
        if let Err(err) = self.ensure_stream_playing() {
            tracing::warn!(%err, "failed to resume suspended audio stream; reopening backend");
            let (source, position) = {
                let model = lock_mutex(&self.shared.model);
                (model.active.clone(), model.snapshot.current_time)
            };
            self.backend = None;
            if let Some(source) = source {
                self.start_playback(&source, PlaybackStart::RestartAt(position), true);
            }
        } else if self
            .backend
            .as_ref()
            .and_then(|b| b.source.as_ref())
            .is_some_and(|s| s.feeder_eof.load(Ordering::Acquire))
        {
            self.maybe_prepare_gapless();
        }
    }

    fn toggle(&mut self) -> bool {
        let status = lock_mutex(&self.shared.model).snapshot.status;
        let loaded = lock_mutex(&self.shared.model).loaded;
        if status == PlayerStatus::Playing {
            self.pause();
            true
        } else if loaded {
            self.resume();
            true
        } else {
            false
        }
    }

    pub(super) fn stop(&mut self) {
        self.stop_output();
        self.shared.tap_hub.close_stream();
        self.current_voice_id = 0;
        self.current_voice_meta = None;
        let mut model = lock_mutex(&self.shared.model);
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        let volume = if model.snapshot.volume_locked {
            model
                .saved_pcm_volume
                .take()
                .unwrap_or(model.snapshot.volume)
        } else {
            model.snapshot.volume
        };
        let muted = if model.snapshot.volume_locked {
            model.saved_pcm_muted.take().unwrap_or(model.snapshot.muted)
        } else {
            model.snapshot.muted
        };
        let mode = model.snapshot.mode;
        let queue = model.snapshot.queue.clone();
        let pool = model.shuffle_pool.clone();
        let history = model.shuffle_history.clone();
        let nav = model.nav_token.wrapping_add(1);
        *model = PlayerModel::new();
        model.snapshot.volume = volume;
        model.snapshot.muted = muted;
        model.snapshot.mode = mode;
        model.snapshot.queue = queue;
        model.shuffle_pool = pool;
        model.shuffle_history = history;
        model.nav_token = nav;
        publish(&mut model, &self.shared.watch);
    }

    pub(super) fn seek_if_generation(
        &mut self,
        seconds: f64,
        expected_generation: u64,
        resume: bool,
    ) -> bool {
        if self.shared.generation.load(Ordering::SeqCst) != expected_generation {
            return false;
        }
        let seek_started = Instant::now();
        let ok = self.seek_inner(seconds, resume);
        if ok {
            self.shared
                .telemetry
                .record_seek(seek_started.elapsed().as_micros() as u64);
        }
        ok
    }

    pub(super) fn seek(&mut self, seconds: f64) -> bool {
        let seek_started = Instant::now();
        let ok = self.seek_inner(seconds, false);
        if ok {
            self.shared
                .telemetry
                .record_seek(seek_started.elapsed().as_micros() as u64);
        }
        ok
    }

    fn seek_inner(&mut self, seconds: f64, resume: bool) -> bool {
        self.clear_queued_gapless();
        let (loaded, duration, status, active) = {
            let model = lock_mutex(&self.shared.model);
            (
                model.loaded,
                model.snapshot.duration,
                model.snapshot.status,
                model.active.clone(),
            )
        };
        if !loaded {
            return false;
        }
        let Some(active) = active else {
            return false;
        };
        let clamped = if seconds.is_finite() {
            seconds.clamp(0.0, duration.max(0.0))
        } else {
            0.0
        };
        let should_play = (status == PlayerStatus::Playing || resume)
            && !self
                .backend
                .as_ref()
                .is_some_and(|b| b.selected_device_offline);

        if active.cue_stop_ms().is_some() && clamped == duration {
            self.stop_output();
            *lock_mutex(&self.stream_error) = None;
            self.shared.tap_hub.clear_history_silent();
            let mut model = lock_mutex(&self.shared.model);
            model.playback_armed = loaded;
            model.time_hold = false;
            model.snapshot.status = PlayerStatus::Paused;
            model.snapshot.current_time = clamped;
            publish(&mut model, &self.shared.watch);
            return true;
        }
        let missing = !active.file_path.is_file();
        let active = if missing {
            let Some(resolved) = self.resolve_moved_source(&active) else {
                self.fail(&active, active.missing_file_error());
                return false;
            };
            resolved
        } else {
            active
        };
        let clamped = clamped.min(active.duration_secs());

        if let Some(control) = self.backend.as_ref().and_then(|b| b.source.clone())
            && control.seekable
            && !control.ended()
        {
            let generation = self.shared.generation.load(Ordering::SeqCst);
            #[cfg(test)]
            if let Some(before_seek) = self.before_native_seek.take() {
                before_seek();
            }
            let cancel = DecodeCancelToken::new();
            let prepared = self.open_track_codec(
                &active,
                clamped,
                Some(cancel),
                Some(Arc::clone(&self.stream_error)),
            );
            if self.shared.generation.load(Ordering::SeqCst) != generation {
                return false;
            }
            let current_is_raw = self
                .current_voice_meta
                .as_ref()
                .is_some_and(|m| m.is_raw_voice);
            let resampler_phase = *lock_mutex(&self.shared.resampler_phase);
            let multichannel_policy = *lock_mutex(&self.shared.multichannel_policy);
            let device_format = self.backend.as_ref().and_then(|b| b.device_format);
            let dsd_gain_db = lock_mutex(&self.shared.dsd_to_pcm_gain).gain_db();
            let swapped = if let Ok((codec_stream, dsp)) = prepared {
                if !codec_stream.seekable {
                    false
                } else if current_is_raw {
                    let start_frame =
                        (clamped * f64::from(control.sample_rate.get())).round() as u64;
                    let spec_copy = codec_stream.spec.clone();
                    let route = self.plan_route(&spec_copy, codec_stream.mqa_info, &dsp);
                    match route.raw_mode.and_then(|raw_mode| {
                        build_raw_pipeline(codec_stream, raw_mode, dsd_gain_db).ok()
                    }) {
                        Some(raw_opened) => self
                            .backend
                            .as_mut()
                            .and_then(|backend| backend.feeder.as_mut())
                            .is_some_and(|feeder| {
                                feeder.swap_in_raw(raw_opened.source, start_frame, generation)
                            }),
                        None => false,
                    }
                } else {
                    let spec_copy = codec_stream.spec.clone();
                    let dsp_ws = lock_mutex(&self.shared.dsp_state.settings).clone();
                    let dsp_suppressed = self
                        .current_voice_meta
                        .as_ref()
                        .is_some_and(|m| m.dsp_suppressed_flag.load(Ordering::Acquire));
                    let feeder_dsp = self
                        .build_feeder_dsp_config(
                            &spec_copy,
                            device_format,
                            &dsp_ws,
                            dsp.loudness_meta,
                            dsp.has_preemph_tag,
                            dsp_suppressed,
                        )
                        .ok();
                    match build_pcm_pipeline(
                        codec_stream,
                        device_format,
                        resampler_phase,
                        multichannel_policy,
                        feeder_dsp,
                    ) {
                        Ok(opened) => {
                            let start_frame = PlaybackControl::start_frame_for_seconds(
                                clamped,
                                control.sample_rate.get(),
                                opened.effective_tempo,
                            );
                            self.backend
                                .as_mut()
                                .and_then(|backend| backend.feeder.as_mut())
                                .is_some_and(|feeder| {
                                    feeder.swap_in(
                                        opened.source,
                                        start_frame,
                                        opened.effective_tempo,
                                        SwapGain {
                                            preamp: dsp.preamp,
                                            limit_peaks: dsp.limit_peaks,
                                        },
                                        generation,
                                    )
                                })
                        }
                        Err(_) => false,
                    }
                }
            } else {
                false
            };
            if swapped {
                self.clear_queued_gapless();
                self.shared.rms.store(0.0f64.to_bits(), Ordering::Relaxed);
                {
                    let mut model = lock_mutex(&self.shared.model);
                    if missing {
                        model.set_active(&active);
                    }
                    model.time_hold = false;
                    model.snapshot.current_time = clamped;
                    if should_play {
                        model.snapshot.status = PlayerStatus::Playing;
                    }
                    publish(&mut model, &self.shared.watch);
                }
                if should_play {
                    control.paused.store(false, Ordering::Release);
                    let _ = self.ensure_stream_playing();
                    if control.feeder_eof.load(Ordering::Acquire) {
                        self.maybe_prepare_gapless();
                    }
                }
                return true;
            }
        }
        self.start_playback(&active, PlaybackStart::SeekTo(clamped), should_play)
    }

    pub(super) fn apply_gain(&mut self) {
        let gain = output_gain(&lock_mutex(&self.shared.model).snapshot);
        let sw_gain = self.effective_software_gain(gain);
        let use_hw_vol = *lock_mutex(&self.shared.volume_control_mode)
            == VolumeControlMode::HardwareDevice
            && self.backend_supports_hardware_volume();
        if let Some(backend) = self.backend.as_mut() {
            backend
                .gain_bits
                .store(sw_gain.to_bits(), Ordering::Relaxed);
            if use_hw_vol {
                let _ = backend.set_hardware_volume(gain as f32);
            }
        }
        if let Some(meta) = &self.current_voice_meta {
            self.update_bit_perfect_flag(meta);
        }
        self.refresh_signal_path();
    }

    fn apply_volume_control_mode_change(&mut self) {
        if self.current_voice_meta.is_some() && lock_mutex(&self.shared.model).loaded {
            let current_is_raw = self
                .current_voice_meta
                .as_ref()
                .is_some_and(|m| m.is_raw_voice);
            if current_is_raw {
                self.rebuild_for_output_policy();
                return;
            }
            let lock_reason = self.resolve_pcm_volume_lock_reason();
            let gain = self.apply_volume_lock_before_voice(lock_reason);
            if let Some(meta) = self.current_voice_meta.as_mut() {
                meta.bit_perfect_lock_reason = lock_reason;
            }
            let sw_gain = self.effective_software_gain(gain);
            let use_hw_vol = *lock_mutex(&self.shared.volume_control_mode)
                == VolumeControlMode::HardwareDevice
                && self.backend_supports_hardware_volume();
            if let Some(backend) = self.backend.as_mut() {
                backend
                    .gain_bits
                    .store(sw_gain.to_bits(), Ordering::Relaxed);
                if use_hw_vol {
                    let _ = backend.set_hardware_volume(gain as f32);
                }
            }
            self.refresh_signal_path();
            publish(&mut lock_mutex(&self.shared.model), &self.shared.watch);
            return;
        }
        let lock_reason = self.resolve_pcm_volume_lock_reason();
        let _ = self.apply_volume_lock_before_voice(lock_reason);
        publish(&mut lock_mutex(&self.shared.model), &self.shared.watch);
    }

    fn reopen_backend_for_hardware_config(&mut self) {
        self.clear_queued_gapless();
        let (loaded, was_playing, pos, active) = self.snapshot_position_and_source();
        if let Some(mut old) = self.backend.take() {
            old.retire_source();
        }
        if loaded && let Some(source) = active {
            self.start_playback(&source, PlaybackStart::RestartAt(pos), was_playing);
        } else {
            self.open_backend();
            self.refresh_signal_path();
        }
    }

    fn apply_playback_speed_change(&mut self) {
        self.clear_queued_gapless();
        let has_voice = self.current_voice_meta.is_some() && lock_mutex(&self.shared.model).loaded;
        if !has_voice {
            return;
        }
        let current_is_raw = self
            .current_voice_meta
            .as_ref()
            .is_some_and(|m| m.is_raw_voice);
        let speed_override = self.speed_override_active();
        let would_restore_raw = !speed_override
            && self.current_voice_meta.as_ref().is_some_and(|meta| {
                let dummy_dsp = VoiceDsp {
                    preamp: None,
                    limit_peaks: false,
                    replay_gain_centi_db: meta.replay_gain_centi_db,
                    loudness_meta: self.last_track_loudness,
                    has_preemph_tag: self.last_track_has_preemph,
                };
                self.plan_route(&meta.spec, meta.mqa_info, &dummy_dsp)
                    .raw_mode
                    .is_some()
            });
        if current_is_raw || would_restore_raw {
            self.rebuild_for_output_policy();
            return;
        }
        let dsp_ws = lock_mutex(&self.shared.dsp_state.settings).clone();
        if self.swap_feeder_in_place(&dsp_ws) {
            self.wake_feeder();
            self.refresh_signal_path();
        }
    }

    pub(super) fn switch_output_device(&mut self, device_id: Option<String>) {
        *lock_mutex(&self.shared.output_device_id) = device_id;
        self.clear_queued_gapless();
        let (loaded, was_playing, pos, active) = self.snapshot_position_and_source();
        if let Some(mut old) = self.backend.take() {
            old.retire_source();
        }
        self.open_backend();
        if loaded && let Some(source) = active {
            self.start_playback(&source, PlaybackStart::RestartAt(pos), was_playing);
        } else {
            let err = self.backend.as_ref().and_then(|b| b.device_error.clone());
            let mut model = lock_mutex(&self.shared.model);
            if model.snapshot.status != PlayerStatus::Error {
                model.snapshot.error_message = err;
                publish(&mut model, &self.shared.watch);
            }
        }
    }

    pub(super) fn handle_device_disconnected(&mut self) {
        self.clear_queued_gapless();
        let (loaded, was_playing, pos, active) = self.snapshot_position_and_source();
        if let Some(mut old) = self.backend.take() {
            old.retire_source();
        }
        self.shared.tap_hub.set_stream_silent();
        self.shared.stream_suspended.store(true, Ordering::Release);

        let pause_on_disconnect = self
            .shared
            .pause_on_device_disconnect
            .load(Ordering::Acquire);
        if pause_on_disconnect {
            self.install_headless_backend(
                Some("Audio output device disconnected".to_owned()),
                true,
            );
            let mut model = lock_mutex(&self.shared.model);
            model.playback_armed = loaded;
            model.time_hold = false;
            if loaded {
                model.snapshot.status = PlayerStatus::Paused;
                model.snapshot.current_time = pos;
                if let Some(meta) = &self.current_voice_meta {
                    model.snapshot.signal_path =
                        Some(self.build_signal_path_snapshot(meta, &model.snapshot));
                }
            }
            model.snapshot.error_message = Some("Audio output device disconnected".to_owned());
            publish(&mut model, &self.shared.watch);
            return;
        }

        // Fall back to current system default device and continue from exact position.
        *lock_mutex(&self.shared.output_device_id) = None;
        self.open_backend();
        if loaded && let Some(source) = active {
            self.start_playback(&source, PlaybackStart::RestartAt(pos), was_playing);
        }
    }

    fn snapshot_position_and_source(&self) -> (bool, bool, f64, Option<AudioTrackSource>) {
        let model = lock_mutex(&self.shared.model);
        let pos = self
            .backend
            .as_ref()
            .and_then(|b| b.source.as_ref())
            .map_or(model.snapshot.current_time, |s| s.position());
        let clamped = if model.snapshot.duration > 0.0 {
            pos.clamp(0.0, model.snapshot.duration)
        } else {
            pos.max(0.0)
        };
        (
            model.loaded,
            model.snapshot.status == PlayerStatus::Playing,
            clamped,
            model.active.clone(),
        )
    }

    fn update_resampler_phase(&mut self, phase: ResamplerPhaseMode) {
        *lock_mutex(&self.shared.resampler_phase) = phase;
        let needs_rebuild = self
            .current_voice_meta
            .as_ref()
            .is_some_and(|m| m.resampler_active.is_some());
        if needs_rebuild {
            let (loaded, was_playing, pos, active) = self.snapshot_position_and_source();
            if loaded && let Some(source) = active {
                self.start_playback(&source, PlaybackStart::RestartAt(pos), was_playing);
                return;
            }
        }
        self.refresh_signal_path();
    }

    fn update_dither_mode(&mut self, _mode: DitherMode) {
        self.refresh_signal_path();
    }

    pub(super) fn rebuild_for_output_policy(&mut self) {
        self.clear_queued_gapless();
        let (loaded, was_playing, pos, active) = self.snapshot_position_and_source();
        if loaded && let Some(source) = active {
            self.start_playback(&source, PlaybackStart::RestartAt(pos), was_playing);
        } else {
            self.refresh_signal_path();
        }
    }

    pub(super) fn update_active_track_loudness(&mut self) {
        let active = lock_mutex(&self.shared.model).active.clone();
        if let Some(source) = active {
            let next = self.resolve_lufs_for_source(&source, self.last_track_loudness);
            self.last_track_loudness = next;
            self.shared.track_loudness.publish(next);
            self.wake_feeder();
            self.refresh_signal_path();
        }
    }

    pub(super) fn sync_dsp_workspace_if_changed(&mut self) {
        let (next_ws, version) = self.shared.dsp_state.snapshot();
        if version == self.seen_dsp_version {
            return;
        }
        let prev_ws = std::mem::replace(&mut self.last_dsp_workspace, next_ws.clone());
        self.seen_dsp_version = version;

        let prev_has_stages = prev_ws.enabled && prev_ws.has_active_nodes();
        let next_has_stages = next_ws.enabled && next_ws.has_active_nodes();

        let active_source = lock_mutex(&self.shared.model).active.clone();
        if !prev_has_stages
            && next_has_stages
            && let Some(source) = active_source.as_ref()
        {
            let (_, _, loudness_meta, has_preemph_tag) = self.decode_settings_with_dsp(source);
            self.last_track_loudness = loudness_meta;
            self.last_track_has_preemph = has_preemph_tag;
            self.shared.track_loudness.publish(loudness_meta);
        }

        let has_voice = self.current_voice_meta.is_some() && lock_mutex(&self.shared.model).loaded;
        if !has_voice {
            if !next_has_stages {
                self.shared.dsp_meters.clear();
            }
            return;
        }

        let requested_mode = *lock_mutex(&self.shared.output_access_mode);
        if requested_mode == OutputAccessMode::ExclusiveBitPerfect && !self.speed_override_active()
        {
            self.shared.dsp_meters.clear();
            self.refresh_signal_path();
            return;
        }

        let current_is_raw = self
            .current_voice_meta
            .as_ref()
            .is_some_and(|m| m.is_raw_voice);
        if current_is_raw {
            if next_has_stages {
                self.rebuild_for_output_policy();
            } else {
                self.refresh_signal_path();
            }
            return;
        }

        let sim_only = self.force_headless && !self.simulated_hw_active();
        let restores_raw_passthrough = !next_has_stages
            && !self.speed_override_active()
            && self.current_voice_meta.as_ref().is_some_and(|meta| {
                let dummy_dsp = VoiceDsp {
                    preamp: None,
                    limit_peaks: false,
                    replay_gain_centi_db: meta.replay_gain_centi_db,
                    loudness_meta: self.last_track_loudness,
                    has_preemph_tag: self.last_track_has_preemph,
                };
                let next_route = self.plan_route(&meta.spec, meta.mqa_info, &dummy_dsp);
                next_route.raw_mode.is_some()
                    && matches!(
                        next_route.volume_lock_reason,
                        Some(
                            BitPerfectLockReason::NativeDsd
                                | BitPerfectLockReason::DsdDop
                                | BitPerfectLockReason::MqaPassthrough
                        )
                    )
            });

        let rate_changed = requested_mode == OutputAccessMode::Exclusive
            && !sim_only
            && self.current_voice_meta.as_ref().is_some_and(|meta| {
                let prev_sr = self.resolve_exclusive_target_rate(meta.spec.sample_rate, &prev_ws);
                let next_sr = self.resolve_exclusive_target_rate(meta.spec.sample_rate, &next_ws);
                prev_sr != next_sr
            });

        if restores_raw_passthrough || rate_changed {
            self.rebuild_for_output_policy();
            return;
        }

        let prev_feeder = workspace_requires_feeder_chain(&prev_ws);
        let next_feeder = workspace_requires_feeder_chain(&next_ws);
        if (prev_feeder || next_feeder)
            && !feeder_chain_nodes_eq(&prev_ws, &next_ws)
            && !self.swap_feeder_in_place(&next_ws)
        {
            return;
        }

        self.wake_feeder();
        if let Some(meta) = self.current_voice_meta.clone() {
            self.update_bit_perfect_flag(&meta);
        }
        self.refresh_signal_path();
    }

    fn swap_feeder_in_place(&mut self, next_ws: &DspWorkspaceSettings) -> bool {
        let Some(active) = lock_mutex(&self.shared.model).active.clone() else {
            return false;
        };
        let Some(control) = self
            .backend
            .as_ref()
            .and_then(|b| b.source.as_ref())
            .map(Arc::clone)
        else {
            return false;
        };
        if !control.seekable || control.ended() {
            self.rebuild_for_output_policy();
            return false;
        }
        let pos_seconds = control.position().max(0.0);
        let generation = self.shared.generation.load(Ordering::SeqCst);
        let cancel = DecodeCancelToken::new();
        let Ok((codec_stream, dsp)) = self.open_track_codec(
            &active,
            pos_seconds,
            Some(cancel),
            Some(Arc::clone(&self.stream_error)),
        ) else {
            return false;
        };
        if !codec_stream.seekable {
            self.rebuild_for_output_policy();
            return false;
        }
        let spec_copy = codec_stream.spec.clone();
        let resampler_phase = *lock_mutex(&self.shared.resampler_phase);
        let multichannel_policy = *lock_mutex(&self.shared.multichannel_policy);
        let device_format = self.backend.as_ref().and_then(|b| b.device_format);
        let dsp_suppressed = self
            .current_voice_meta
            .as_ref()
            .is_some_and(|m| m.dsp_suppressed_flag.load(Ordering::Acquire));
        let feeder_dsp = match self.build_feeder_dsp_config(
            &spec_copy,
            device_format,
            next_ws,
            dsp.loudness_meta,
            dsp.has_preemph_tag,
            dsp_suppressed,
        ) {
            Ok(cfg) => cfg,
            Err(err) => {
                let mut model = lock_mutex(&self.shared.model);
                model.snapshot.error_message = Some(err);
                publish(&mut model, &self.shared.watch);
                return false;
            }
        };
        let opened = match build_pcm_pipeline(
            codec_stream,
            device_format,
            resampler_phase,
            multichannel_policy,
            Some(feeder_dsp),
        ) {
            Ok(opened) => opened,
            Err(err) => {
                let mut model = lock_mutex(&self.shared.model);
                model.snapshot.error_message = Some(err);
                publish(&mut model, &self.shared.watch);
                return false;
            }
        };
        let start_frame = PlaybackControl::start_frame_for_seconds(
            pos_seconds,
            control.sample_rate.get(),
            opened.effective_tempo,
        );
        let new_hdcd = Arc::clone(&opened.hdcd_expanded);
        let new_deemph = opened.deemphasis_applied;
        let new_ir = opened.convolver_ir_name.clone();
        let swapped = self
            .backend
            .as_mut()
            .and_then(|b| b.feeder.as_mut())
            .is_some_and(|feeder| {
                feeder.swap_in(
                    opened.source,
                    start_frame,
                    opened.effective_tempo,
                    SwapGain {
                        preamp: dsp.preamp,
                        limit_peaks: dsp.limit_peaks,
                    },
                    generation,
                )
            });
        if !swapped {
            self.rebuild_for_output_policy();
            return false;
        }
        if let Some(meta) = self.current_voice_meta.as_mut() {
            meta.hdcd_expanded = new_hdcd;
            meta.deemphasis_applied = new_deemph;
            meta.convolver_ir_name = new_ir;
        }
        true
    }

    pub(super) fn maybe_prepare_gapless(&mut self) {
        let seamless = *lock_mutex(&self.shared.seamless_playback);
        if seamless.mode == SeamlessMode::Off
            || !self.shared.gapless_enabled.load(Ordering::Acquire)
        {
            return;
        }
        if self.queued_gapless.is_some()
            || self.queued_gapless_error.is_some()
            || self.gapless_skipped_voice == Some(self.current_voice_id)
        {
            return;
        }
        let Some(backend) = &self.backend else {
            return;
        };
        if backend.selected_device_offline {
            return;
        }
        let Some(current_control) = backend.source.as_ref().map(Arc::clone) else {
            return;
        };
        if current_control.ended() {
            return;
        }

        let desired_overlap_secs = match seamless.mode {
            SeamlessMode::Off | SeamlessMode::Gapless => 0.0,
            SeamlessMode::Crossfade { duration_secs, .. } => {
                let d = f64::from(duration_secs);
                if d.is_finite() {
                    d.clamp(0.5, 12.0)
                } else {
                    3.0
                }
            }
            SeamlessMode::Automix { .. } => 4.0,
        };

        let cur_duration = lock_mutex(&self.shared.model).snapshot.duration;
        let cur_pos = current_control.position();
        let feeder_eof = current_control.feeder_eof.load(Ordering::Acquire);
        let ready_for_overlap = desired_overlap_secs > 0.0
            && cur_duration > 0.0
            && (cur_duration - cur_pos) <= desired_overlap_secs + 1.0;
        if !feeder_eof && !ready_for_overlap {
            return;
        }

        let (planned, current_active) = {
            let random = Arc::clone(&lock_mutex(&self.shared.random));
            let mut model = lock_mutex(&self.shared.model);
            if model.snapshot.status != PlayerStatus::Playing || !model.playback_armed {
                return;
            }
            let planned = plan_next(&mut model, true, random.as_ref());
            (planned, model.active.clone())
        };

        let next_source = match planned {
            Planned::None | Planned::RestartInPlace => return,
            Planned::RestartLoaded => match current_active.clone() {
                Some(src) => src,
                None => return,
            },
            Planned::Play(item) => {
                let resolver = lock_mutex(&self.shared.resolver).clone();
                let Some(resolver) = resolver else {
                    return;
                };
                match resolver(&item) {
                    Ok(src) => src,
                    Err(err) => {
                        self.queued_gapless_error = Some(QueuedGaplessError {
                            source: fallback_source(&item),
                            message: err.to_string(),
                        });
                        return;
                    }
                }
            }
        };

        // Honor `keep_album_gapless`: if consecutive tracks share a non-empty album title, only
        // wait until `feeder_eof` (True Gapless) rather than pre-overlapping early!
        let keep_album_gapless_match =
            matches!(
                seamless.mode,
                SeamlessMode::Crossfade {
                    keep_album_gapless: true,
                    ..
                }
            ) && same_non_empty_album(current_active.as_ref(), &next_source);
        if keep_album_gapless_match && !feeder_eof {
            return;
        }

        if !next_source.valid_cue_range() {
            self.queued_gapless_error = Some(QueuedGaplessError {
                source: next_source,
                message: "Invalid CUE range".to_owned(),
            });
            return;
        }
        if !next_source.file_path.is_file() || File::open(&next_source.file_path).is_err() {
            let msg = next_source.missing_file_error();
            self.queued_gapless_error = Some(QueuedGaplessError {
                source: next_source,
                message: msg,
            });
            return;
        }

        let cancel = DecodeCancelToken::new();
        let (codec_stream, dsp) = match self.open_track_codec(
            &next_source,
            0.0,
            Some(cancel.clone()),
            Some(Arc::clone(&self.stream_error)),
        ) {
            Ok(res) => res,
            Err(message) => {
                self.queued_gapless_error = Some(QueuedGaplessError {
                    source: next_source,
                    message,
                });
                return;
            }
        };

        let next_spec_copy = codec_stream.spec.clone();
        let next_route = self.plan_route(&next_spec_copy, codec_stream.mqa_info, &dsp);
        let current_physical_spec = self.backend.as_ref().and_then(|b| b.physical_spec);
        let matches_physical =
            current_physical_spec.is_some_and(|cur| cur == next_route.physical_spec);
        let cur_meta = self.current_voice_meta.as_ref();
        let payload_differs =
            cur_meta.is_some_and(|m| m.is_raw_voice != next_route.raw_mode.is_some());
        let transport_differs =
            cur_meta.is_some_and(|m| m.desired_transport != next_route.desired_transport);
        let volume_lock_differs = cur_meta.is_some_and(|m| {
            m.bit_perfect_lock_reason.is_some() != next_route.volume_lock_reason.is_some()
        });
        let must_reload_at_end = if self
            .backend
            .as_ref()
            .is_some_and(|b| b.device_format.is_none())
        {
            next_route.physical_spec.channels != current_control.channels.get()
                || next_route.physical_spec.sample_rate != current_control.sample_rate.get()
                || payload_differs
                || volume_lock_differs
        } else {
            !matches_physical || payload_differs || transport_differs || volume_lock_differs
        };

        if must_reload_at_end {
            self.gapless_skipped_voice = Some(self.current_voice_id);
            self.queued_reload_next = Some(next_source);
            return;
        }

        let resampler_phase = *lock_mutex(&self.shared.resampler_phase);
        let multichannel_policy = *lock_mutex(&self.shared.multichannel_policy);
        let device_format = self.backend.as_ref().and_then(|b| b.device_format);
        let dsp_ws = lock_mutex(&self.shared.dsp_state.settings).clone();
        let next_loudness_meta = dsp.loudness_meta;
        let next_has_preemph = dsp.has_preemph_tag;
        let dsd_gain_db = lock_mutex(&self.shared.dsd_to_pcm_gain).gain_db();
        let is_next_raw = next_route.raw_mode.is_some();
        let built = if let Some(raw_mode) = next_route.raw_mode {
            match build_raw_pipeline(codec_stream, raw_mode, dsd_gain_db) {
                Ok(raw_opened) => BuiltPipeline::Raw {
                    opened: raw_opened,
                    route: next_route,
                },
                Err(message) => {
                    self.queued_gapless_error = Some(QueuedGaplessError {
                        source: next_source,
                        message,
                    });
                    return;
                }
            }
        } else {
            let feeder_dsp = match self.build_feeder_dsp_config(
                &next_spec_copy,
                device_format,
                &dsp_ws,
                next_loudness_meta,
                next_has_preemph,
                next_route.dsp_suppressed,
            ) {
                Ok(cfg) => cfg,
                Err(message) => {
                    self.queued_gapless_error = Some(QueuedGaplessError {
                        source: next_source,
                        message,
                    });
                    return;
                }
            };
            match build_pcm_pipeline(
                codec_stream,
                device_format,
                resampler_phase,
                multichannel_policy,
                Some(feeder_dsp),
            ) {
                Ok(opened) => BuiltPipeline::Pcm {
                    opened,
                    dsp,
                    route: next_route,
                },
                Err(message) => {
                    self.queued_gapless_error = Some(QueuedGaplessError {
                        source: next_source,
                        message,
                    });
                    return;
                }
            }
        };

        let next_voice_id = next_tap_generation();
        let next_generation = self
            .shared
            .generation
            .load(Ordering::SeqCst)
            .wrapping_add(1);
        let (voice, control, feeder, meta) = match self.build_voice_from_built(
            built,
            VoiceBuildArgs {
                start: PlaybackStart::LoadAt(0.0),
                autoplay: true,
                cancel: Some(cancel),
                voice_id: next_voice_id,
                generation: next_generation,
                track_source: &next_source,
            },
            0,
        ) {
            Ok(built) => built,
            Err(message) => {
                self.queued_gapless_error = Some(QueuedGaplessError {
                    source: next_source,
                    message,
                });
                return;
            }
        };

        let handoff = if is_next_raw || keep_album_gapless_match {
            VoiceHandoff::GaplessAfterCurrent
        } else {
            match seamless.mode {
                SeamlessMode::Off | SeamlessMode::Gapless => VoiceHandoff::GaplessAfterCurrent,
                SeamlessMode::Crossfade { .. } => {
                    let (trigger_at_frame, overlap_frames) = compute_crossfade_window(
                        &current_control,
                        cur_duration,
                        desired_overlap_secs,
                    );
                    VoiceHandoff::Crossfade {
                        trigger_at_frame,
                        overlap_frames,
                        curve: CrossfadeCurve::EqualPower,
                    }
                }
                SeamlessMode::Automix { style } => {
                    let (trigger_at_frame, overlap_frames) = compute_crossfade_window(
                        &current_control,
                        cur_duration,
                        desired_overlap_secs,
                    );
                    let curve = match style {
                        AutomixStyle::Basic => CrossfadeCurve::AutomixBasic,
                        AutomixStyle::Multiband => CrossfadeCurve::AutomixMultiband,
                        AutomixStyle::FilterSweep => CrossfadeCurve::AutomixFilterSweep,
                    };
                    VoiceHandoff::Crossfade {
                        trigger_at_frame,
                        overlap_frames,
                        curve,
                    }
                }
            }
        };

        if let Some(backend) = &mut self.backend {
            backend.port.submit(VoiceSubmission {
                voice,
                handoff,
                gapless_epoch: 0,
            });
        }
        self.queued_gapless = Some(QueuedGapless {
            source: next_source,
            control,
            feeder,
            voice_id: next_voice_id,
            meta,
            loudness_meta: next_loudness_meta,
            has_preemph_tag: next_has_preemph,
        });
    }

    fn complete_gapless_transition(&mut self, gapless: QueuedGapless, keep_outgoing_fading: bool) {
        let gain = self.apply_volume_lock_before_voice(gapless.meta.bit_perfect_lock_reason);
        let sw_gain = self.effective_software_gain(gain);
        let Some(backend) = &mut self.backend else {
            return;
        };
        backend
            .gain_bits
            .store(sw_gain.to_bits(), Ordering::Release);
        if keep_outgoing_fading {
            backend.retiring_source = backend.source.take();
            backend.retiring_feeder = backend.feeder.take();
        } else {
            backend.retiring_source = None;
            backend.retiring_feeder = None;
        }
        backend.source = Some(Arc::clone(&gapless.control));
        backend.feeder = Some(gapless.feeder);
        self.current_voice_id = gapless.voice_id;
        self.queued_reload_next = None;
        self.gapless_skipped_voice = None;
        self.last_track_loudness = gapless.loudness_meta;
        self.last_track_has_preemph = gapless.has_preemph_tag;
        self.shared.track_loudness.publish(gapless.loudness_meta);
        self.shared
            .dsp_clipping_detected
            .store(false, Ordering::Release);
        let meta = gapless.meta;

        {
            let mut model = lock_mutex(&self.shared.model);
            self.shared.generation.fetch_add(1, Ordering::SeqCst);
            model.loaded = true;
            model.playback_armed = true;
            model.time_hold = false;
            model.set_active(&gapless.source);
            model.snapshot.status = PlayerStatus::Playing;
            let pos = gapless.control.position();
            model.snapshot.current_time = if model.snapshot.duration > 0.0 {
                pos.min(model.snapshot.duration)
            } else {
                pos
            };
            model.snapshot.signal_path =
                Some(self.build_signal_path_snapshot(&meta, &model.snapshot));
            self.current_voice_meta = Some(meta);
            publish(&mut model, &self.shared.watch);
        }

        if gapless.control.feeder_eof.load(Ordering::Acquire) {
            self.maybe_prepare_gapless();
        }
    }

    fn poll_hardware_device_change(&mut self) {
        if self.force_headless {
            return;
        }
        let is_hardware_playing = self
            .backend
            .as_ref()
            .is_some_and(|b| matches!(b.stream, StreamHandle::Hardware(_)))
            && lock_mutex(&self.shared.model).snapshot.status == PlayerStatus::Playing;
        if !is_hardware_playing {
            return;
        }
        let now = self.clock.now();
        if let Some(last) = self.last_device_poll_at
            && now.saturating_duration_since(last) < DEVICE_POLL_INTERVAL
        {
            return;
        }
        self.last_device_poll_at = Some(now);

        let opened_id = self
            .backend
            .as_ref()
            .and_then(|b| b.output_meta.as_ref())
            .and_then(|m| m.device_id.clone());
        if opened_id.as_deref().is_some_and(|id| id.starts_with("hw:")) {
            return;
        }
        let selected_id = lock_mutex(&self.shared.output_device_id).clone();
        let host = cpal::default_host();
        let changed = match selected_id {
            Some(target) => {
                let live_id = find_cpal_device(&host, &target)
                    .and_then(|d| d.id().ok())
                    .map(|id| id.to_string());
                live_id != opened_id
            }
            None => current_default_device_id() != opened_id,
        };
        if changed {
            tracing::warn!("hardware output device identity changed during playback");
            self.handle_device_disconnected();
        }
    }

    fn needs_tick(&self) -> bool {
        self.backend
            .as_ref()
            .is_some_and(|backend| backend.source.is_some())
            && lock_mutex(&self.shared.model).snapshot.status == PlayerStatus::Playing
    }

    pub(super) fn tick(&mut self) {
        let message = lock_mutex(&self.stream_error).take();
        if let Some(message) = message {
            let source = lock_mutex(&self.shared.model).active.clone();
            if let Some(source) = source {
                self.fail(&source, message);
                return;
            }
        }
        self.poll_hardware_device_change();

        if let Some(backend) = self.backend.as_mut()
            && backend.retiring_source.as_ref().is_some_and(|s| s.ended())
        {
            backend.retiring_source = None;
            backend.retiring_feeder = None;
        }

        let (ended, _feeder_eof, position) = {
            let Some(source) = self
                .backend
                .as_ref()
                .and_then(|backend| backend.source.as_ref())
            else {
                return;
            };
            (
                source.ended(),
                source.feeder_eof.load(Ordering::Acquire),
                source.position(),
            )
        };

        if !ended
            && self.queued_gapless.is_none()
            && self.queued_gapless_error.is_none()
            && self.gapless_skipped_voice != Some(self.current_voice_id)
        {
            self.maybe_prepare_gapless();
        }

        let crossfade_started = !ended
            && self
                .queued_gapless
                .as_ref()
                .is_some_and(|g| g.control.frame_position.load(Ordering::Relaxed) > 0);
        if crossfade_started && let Some(gapless) = self.queued_gapless.take() {
            self.complete_gapless_transition(gapless, true);
            return;
        }

        let fire = {
            let mut model = lock_mutex(&self.shared.model);
            if model.snapshot.status == PlayerStatus::Playing
                && model.playback_armed
                && !model.time_hold
            {
                let shown = if model.snapshot.duration > 0.0 {
                    position.min(model.snapshot.duration)
                } else {
                    position
                };
                if (shown - model.snapshot.current_time).abs() >= 0.02 {
                    model.snapshot.current_time = shown;
                    let rewound = shown + 0.05 < model.last_watch_time;
                    let stepped = (shown - model.last_watch_time).abs() >= WATCH_POSITION_STEP_SECS;
                    if rewound || stepped {
                        publish(&mut model, &self.shared.watch);
                    }
                }
            }
            ended && model.playback_armed && model.snapshot.status == PlayerStatus::Playing
        };
        let refresh_dsp_indicators = self.current_voice_meta.as_ref().is_some_and(|meta| {
            if meta.is_raw_voice {
                return false;
            }
            let clip_now = self.shared.dsp_clipping_detected.load(Ordering::Acquire);
            let hdcd_now = meta.hdcd_expanded.load(Ordering::Acquire);
            lock_mutex(&self.shared.model)
                .snapshot
                .signal_path
                .as_ref()
                .is_some_and(|sp| sp.clipping_detected != clip_now || sp.hdcd_expanded != hdcd_now)
        });
        if refresh_dsp_indicators {
            self.refresh_signal_path();
        }

        if fire {
            if let Some(gapless) = self.queued_gapless.take() {
                self.complete_gapless_transition(gapless, false);
            } else if let Some(err) = self.queued_gapless_error.take() {
                self.fail(&err.source, err.message);
            } else {
                self.on_natural_end();
            }
        }
    }

    fn on_natural_end(&mut self) {
        {
            let mut model = lock_mutex(&self.shared.model);
            if !model.playback_armed {
                return;
            }
            self.shared.generation.fetch_add(1, Ordering::SeqCst);
            model.playback_armed = false;
            model.time_hold = false;
            self.shared.tap_hub.set_stream_silent();
            model.snapshot.status = PlayerStatus::Paused;
            model.snapshot.current_time = 0.0;
            publish(&mut model, &self.shared.watch);
        }
        if let Some(next_source) = self.queued_reload_next.take() {
            self.gapless_skipped_voice = None;
            if !self.start_playback(&next_source, PlaybackStart::LoadAt(0.0), true) {
                self.schedule_pause_suspend();
            }
            return;
        }
        if !self.play_next(true) {
            self.schedule_pause_suspend();
        }
    }
}

struct VoiceBuildArgs<'a> {
    start: PlaybackStart,
    autoplay: bool,
    cancel: Option<DecodeCancelToken>,
    voice_id: u64,
    generation: u64,
    track_source: &'a AudioTrackSource,
}

fn same_non_empty_album(cur: Option<&AudioTrackSource>, next: &AudioTrackSource) -> bool {
    let Some(cur_album) = cur
        .and_then(|c| c.album.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let Some(next_album) = next
        .album
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    cur_album == next_album
}

fn compute_crossfade_window(
    current_control: &PlaybackControl,
    cur_duration_secs: f64,
    overlap_secs: f64,
) -> (u64, u64) {
    let sr = f64::from(current_control.sample_rate.get().max(1));
    let tempo = current_control.tempo();
    let total_out_frames = if cur_duration_secs.is_finite() && cur_duration_secs > 0.0 {
        ((cur_duration_secs / tempo) * sr).round().max(1.0) as u64
    } else {
        (sr * 30.0) as u64
    };
    let raw_overlap = (overlap_secs * sr).round().max(1.0) as u64;
    let eff_overlap = raw_overlap.min((total_out_frames / 2).max(1));
    let trigger_at_frame = total_out_frames.saturating_sub(eff_overlap);
    (trigger_at_frame, eff_overlap)
}

fn feeder_chain_nodes_eq(a: &DspWorkspaceSettings, b: &DspWorkspaceSettings) -> bool {
    let a_active: Vec<&DspChainNode> = if a.enabled {
        a.nodes.iter().filter(|n| n.enabled).collect()
    } else {
        Vec::new()
    };
    let b_active: Vec<&DspChainNode> = if b.enabled {
        b.nodes.iter().filter(|n| n.enabled).collect()
    } else {
        Vec::new()
    };
    a_active == b_active
}

fn format_hz(hz: u32) -> String {
    if hz.is_multiple_of(1000) {
        format!("{} kHz", hz / 1000)
    } else {
        format!("{:.1} kHz", f64::from(hz) / 1000.0)
    }
}

impl Drop for OutputEngine {
    fn drop(&mut self) {
        self.queued_gapless.take();
        self.backend.take();
    }
}
