//! The output thread's state machine: commands, transport, track loading, seeking, and the
//! scheduling of its own wakeups on an injectable clock (decision 13).

use std::fs::File;
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use rodio::Source;

use super::feed::{DecodeJob, FeedMode, FeedSetup, Fill, FrameCounter, VoiceFeeder};
use super::output::{Backend, StreamHandle, device_open_forced_failure, open_default_cpal_stream};
use super::queue::{
    Planned, PlayerModel, fallback_source, optional_text, plan_next, plan_previous,
};
use super::render::{DspStage, PlaybackControl, SwapGain, Voice};
#[cfg(test)]
use super::sources::IterBlockAdapter;
use super::sources::{BlockSource, DeviceSource, native_preamp, open_native};
use super::stream::{BuiltStream, DecodeWorker, build_stream_source};
use super::telemetry::{
    GLOBAL_DECODE_ERRORS, GLOBAL_FFMPEG_FALLBACK_DECODES, GLOBAL_NATIVE_DECODES,
    GLOBAL_NATIVE_FALLBACK_RECOVERIES,
};
use super::{
    AudioTrackSource, Cmd, PlayerQueueItem, PlayerStatus, Shared, lock_mutex, output_gain, publish,
};
use crate::decoder::DecodeCancelToken;
use crate::dsp::{BiquadEqBank, ReplayGainMode, ReplayGainSettings};
use crate::tap::next_tap_generation;

/// Default grace window while `Paused` before suspending the OS audio hardware stream.
pub(super) const DEFAULT_PAUSE_SUSPEND_GRACE: Duration = Duration::from_secs(2);

/// Output-thread wake cadence while a source plays: playhead publishing and natural-end detection.
pub(super) const OUTPUT_TICK: Duration = Duration::from_millis(20);

/// Minimum playhead advance between non-structural `watch` broadcasts (~5 Hz vs 50 Hz).
const WATCH_POSITION_STEP_SECS: f64 = 0.20;

#[derive(Clone, PartialEq)]
pub(super) struct ReplayGainCacheEntry {
    path: std::path::PathBuf,
    file_len: u64,
    modified: Option<SystemTime>,
    settings: ReplayGainSettings,
    gain_db: Option<f64>,
}

/// ReplayGain settings of a voice's DSP stage; the EQ follows the shared bands.
struct VoiceDsp {
    preamp: Option<f32>,
    limit_peaks: bool,
}

enum Opened {
    Native(Box<dyn BlockSource>),
    Stream(BuiltStream),
}

/// Monotonic time source for the output engine's scheduling decisions: the pause-suspend grace
/// deadline and the output thread's next wake.
///
/// Production reads [`Instant::now`]. Tests substitute a manual clock and drive the engine
/// synchronously, so the state machine (what happens) is tested apart from OS scheduling (when
/// the thread runs).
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
            allow_fallback,
            autoplay,
            start_seconds,
            reply,
        } => {
            let ok = engine.start_playback(
                &source,
                PlaybackStart::LoadAt(start_seconds.max(0.0)),
                autoplay,
                allow_fallback,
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
            false
        }
        Cmd::UpdatePauseGrace => {
            engine.reschedule_pause_suspend();
            false
        }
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
    current_voice_id: u64,
    /// Set when the engine shuts down: stream reads stop waiting for FFmpeg.
    pub(super) release: Arc<AtomicBool>,
    pub(super) stream_error: Arc<Mutex<Option<String>>>,
    pub(super) stream_ready: Arc<AtomicBool>,
    pub(super) stream_cvar: Arc<Condvar>,
    pub(super) active_stream: Option<DecodeWorker>,
    pub(super) feed_mode: FeedMode,
    #[cfg(test)]
    pub(super) before_native_seek: Option<Box<dyn FnOnce()>>,
}

impl OutputEngine {
    pub(super) fn new(shared: Arc<Shared>, force_headless: bool) -> Self {
        Self {
            shared,
            force_headless,
            backend: None,
            clock: EngineClock::System,
            pause_suspend_at: None,
            current_voice_id: 0,
            release: Arc::new(AtomicBool::new(false)),
            stream_error: Arc::new(Mutex::new(None)),
            stream_ready: Arc::new(AtomicBool::new(false)),
            stream_cvar: Arc::new(Condvar::new()),
            active_stream: None,
            feed_mode: FeedMode::Threaded,
            #[cfg(test)]
            before_native_seek: None,
        }
    }

    fn pause_grace(&self) -> Duration {
        Duration::from_nanos(self.shared.pause_suspend_grace_ns.load(Ordering::Acquire))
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

    /// One output-thread wake: the received command (if any) and every command already queued
    /// behind it, then a playhead tick and the pause-grace check. Returns `true` on shutdown.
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
        let grace = self.pause_grace();
        if grace.is_zero() {
            self.suspend_stream_now();
        } else {
            self.pause_suspend_at = Some(self.clock.now() + grace);
        }
    }

    /// Runs a pass of the active voice's feeder now (resume, EQ change).
    pub(super) fn wake_feeder(&self) {
        if let Some(feeder) = self.backend.as_ref().and_then(|b| b.feeder.as_ref()) {
            feeder.wake();
        }
    }

    pub(super) fn reschedule_pause_suspend(&mut self) {
        if self.pause_suspend_at.is_some() {
            let grace = self.pause_grace();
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
        let device_error = if self.force_headless {
            None
        } else if device_open_forced_failure() {
            Some("Default audio device unavailable (forced failure)".to_owned())
        } else {
            match open_default_cpal_stream(
                &self.shared.stream_callbacks,
                &self.shared.telemetry.hardware_overruns,
                Some(&self.shared.tap_hub),
            ) {
                Ok((port, format, stream)) => {
                    self.shared.stream_suspended.store(true, Ordering::Release);
                    self.backend = Some(Backend::new(
                        port,
                        StreamHandle::Hardware(stream),
                        Some(format),
                        None,
                    ));
                    return;
                }
                Err(err) => Some(format!("Default audio device unavailable: {err}")),
            }
        };
        if let Some(error) = &device_error {
            tracing::warn!(%error, "using headless playback");
        }
        self.shared.stream_suspended.store(true, Ordering::Release);
        self.backend = Some(Backend::headless(
            Arc::clone(&self.shared.stream_callbacks),
            device_error,
            Some(&self.shared.tap_hub),
        ));
    }

    fn stop_output(&mut self) {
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
        allow_fallback: bool,
    ) -> bool {
        let reopening = !matches!(start, PlaybackStart::LoadAt(_));
        let missing = reopening && !source.file_path.is_file();
        let mut resolved = if missing {
            self.resolve_moved_source(source)
        } else {
            None
        };
        let mut active = resolved.as_ref().unwrap_or(source);
        let mut result = self.try_start_playback(active, start, autoplay, allow_fallback);
        if reopening
            && result.is_err()
            && !missing
            && !active.file_path.is_file()
            && let Some(updated) = self.resolve_moved_source(active)
        {
            active = resolved.insert(updated);
            result = self.try_start_playback(active, start, autoplay, allow_fallback);
        }
        if let Err(message) = result {
            self.fail(active, message);
            return false;
        }
        true
    }

    fn try_start_playback(
        &mut self,
        source: &AudioTrackSource,
        start: PlaybackStart,
        autoplay: bool,
        allow_fallback: bool,
    ) -> Result<(), String> {
        let seek_seconds = start.seconds();
        self.active_stream.take();
        self.stream_error = Arc::new(Mutex::new(None));
        self.stream_ready = Arc::new(AtomicBool::new(false));
        self.stream_cvar = Arc::new(Condvar::new());
        if !source.valid_cue_range() {
            return Err("Invalid CUE range".to_owned());
        }
        if !source.file_path.is_file() || File::open(&source.file_path).is_err() {
            return Err(source.missing_file_error());
        }
        let (decode_source, limit_peaks) = self.decode_settings(source);
        let (pipeline, preamp, transcoded) =
            match self.open_source(&decode_source, seek_seconds, allow_fallback)? {
                Opened::Native(pipeline) => {
                    self.shared
                        .telemetry
                        .native_decodes
                        .fetch_add(1, Ordering::Relaxed);
                    GLOBAL_NATIVE_DECODES.fetch_add(1, Ordering::Relaxed);
                    (pipeline, native_preamp(&decode_source), false)
                }
                Opened::Stream(built) => {
                    self.shared
                        .telemetry
                        .ffmpeg_fallback_decodes
                        .fetch_add(1, Ordering::Relaxed);
                    GLOBAL_FFMPEG_FALLBACK_DECODES.fetch_add(1, Ordering::Relaxed);
                    self.active_stream = Some(built.worker);
                    (built.source, None, true)
                }
            };
        let dsp = VoiceDsp {
            preamp,
            limit_peaks,
        };
        let cancel = self
            .active_stream
            .as_ref()
            .map(|worker| worker.cancel.clone());
        self.enqueue_block(pipeline, dsp, transcoded, start, autoplay, cancel)?;
        if transcoded && let Some(message) = self.poll_stream_error() {
            return Err(message);
        }
        self.mark_loaded(source, transcoded, start, autoplay);
        Ok(())
    }

    /// `source` with its ReplayGain resolved, and whether peaks are limited.
    pub(super) fn decode_settings(&self, source: &AudioTrackSource) -> (AudioTrackSource, bool) {
        let mut decode_source = source.clone();
        let replay_gain = *lock_mutex(&self.shared.replay_gain);
        if decode_source.replay_gain_db.is_none() && replay_gain.mode != ReplayGainMode::Off {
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
                .map(|entry| entry.gain_db);
            decode_source.replay_gain_db = match cached {
                Some(gain_db) => gain_db,
                None => {
                    let gain_db = self
                        .shared
                        .taglib
                        .read_tags_and_properties(
                            &source.file_path,
                            rv_taglib::TaglibCallOptions {
                                priority: rv_taglib::TaglibPriority::Interactive,
                                timeout: Some(Duration::from_secs(3)),
                            },
                        )
                        .ok()
                        .and_then(|metadata| replay_gain.gain_db(&metadata.properties));
                    *lock_mutex(&self.shared.replay_gain_cache) = Some(ReplayGainCacheEntry {
                        path: source.file_path.clone(),
                        file_len,
                        modified,
                        settings: replay_gain,
                        gain_db,
                    });
                    gain_db
                }
            };
        }
        decode_source.replay_gain_db = decode_source.replay_gain_db.filter(|gain| gain.is_finite());
        let limit_peaks = replay_gain.mode != ReplayGainMode::Off && replay_gain.prevent_clipping;
        (decode_source, limit_peaks)
    }

    fn open_source(
        &self,
        source: &AudioTrackSource,
        seek_seconds: f64,
        allow_fallback: bool,
    ) -> Result<Opened, String> {
        if source.is_native() {
            match open_native(source, seek_seconds) {
                Ok(pipeline) => return Ok(Opened::Native(pipeline)),
                Err(_) if !source.file_path.is_file() => return Err(source.missing_file_error()),
                Err(_) if allow_fallback => {
                    self.shared
                        .telemetry
                        .native_fallback_recoveries
                        .fetch_add(1, Ordering::Relaxed);
                    GLOBAL_NATIVE_FALLBACK_RECOVERIES.fetch_add(1, Ordering::Relaxed);
                }
                Err(err) => {
                    return Err(format!(
                        "Failed to decode {}/{}: {err}; transcode fallback is disabled",
                        source.container, source.codec
                    ));
                }
            }
        } else if !allow_fallback {
            return Err(
                if source.cue_start_ms.is_some() || source.cue_end_ms.is_some() {
                    format!(
                        "CUE range requires FFmpeg transcoding and transcode fallback is disabled ({}/{})",
                        source.container, source.codec
                    )
                } else {
                    format!(
                        "Unsupported native format {}/{} and transcode fallback is disabled",
                        source.container, source.codec
                    )
                },
            );
        }
        build_stream_source(self, source, seek_seconds).map(Opened::Stream)
    }

    /// Test helper: plays any `rodio` source as a native voice.
    #[cfg(test)]
    pub(super) fn enqueue(
        &mut self,
        source: Box<dyn rodio::Source + Send>,
        transcoded: bool,
        seek_seconds: f64,
        autoplay: bool,
    ) {
        self.enqueue_block(
            Box::new(IterBlockAdapter(source)),
            VoiceDsp {
                preamp: None,
                limit_peaks: false,
            },
            transcoded,
            PlaybackStart::LoadAt(seek_seconds),
            autoplay,
            None,
        )
        .expect("enqueue a test source");
    }

    /// Builds a voice for `pipeline` (decoded PCM at `seek_seconds`) and hands it to the output.
    /// The voice's ring is prefilled here for native tracks; FFmpeg streams fill on the feeder,
    /// which waits for the sidecar.
    fn enqueue_block(
        &mut self,
        pipeline: Box<dyn BlockSource>,
        dsp: VoiceDsp,
        transcoded: bool,
        start: PlaybackStart,
        autoplay: bool,
        cancel: Option<DecodeCancelToken>,
    ) -> Result<(), String> {
        let gain = output_gain(&lock_mutex(&self.shared.model).snapshot);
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
        // The voice is built for the device the stream ended up on: a reopen can change it.
        let device_format = self
            .backend
            .as_ref()
            .and_then(|backend| backend.device_format);
        let pipeline = DeviceSource::for_output(pipeline, device_format);
        let channels = pipeline.channels();
        let sample_rate = pipeline.sample_rate();
        let (bands, eq_version) = self.shared.eq_state.snapshot();
        let eq = BiquadEqBank::new(
            f64::from(sample_rate.get()),
            usize::from(channels.get()),
            &bands,
        )
        .map_err(|err| err.to_string())?;
        let control = Arc::new(PlaybackControl::new(
            !transcoded,
            !autoplay,
            (start.seconds() * f64::from(sample_rate.get())).round() as u64,
            channels,
            sample_rate,
        ));
        let frames = FrameCounter {
            player: Arc::clone(&self.shared.telemetry.frames_processed),
            native: !transcoded,
        };
        let (mut job, ring) = DecodeJob::new(pipeline);
        let job = if transcoded || job.fill(&frames) == Fill::Full {
            Some(Box::new(job))
        } else {
            None
        };

        let preserves_voice = matches!(start, PlaybackStart::SeekTo(_))
            || matches!(start, PlaybackStart::RestartAt(pos) if pos > 0.0);
        if !preserves_voice || self.current_voice_id == 0 {
            self.current_voice_id = next_tap_generation();
        }
        let backend = self.backend.as_mut().expect("audio backend");
        // The old voice goes silent before the new one can supply samples.
        backend.retire_source();
        self.shared
            .tap_hub
            .clear_history_silent_for_voice(self.current_voice_id);
        self.shared.rms.store(0.0f64.to_bits(), Ordering::Relaxed);
        backend.gain_bits.store(gain.to_bits(), Ordering::Relaxed);
        let dsp_stage = DspStage::new(
            eq,
            dsp.preamp,
            dsp.limit_peaks,
            Arc::clone(&self.shared.rms),
            usize::from(channels.get()),
        );
        let (voice, rings) = Voice::new(
            Arc::clone(&control),
            ring,
            dsp_stage,
            Arc::clone(&backend.gain_bits),
            Arc::clone(&self.shared.telemetry.buffer_underruns),
            self.current_voice_id,
        );
        backend.feeder = Some(VoiceFeeder::start(
            FeedSetup {
                control: Arc::clone(&control),
                job,
                rings,
                eq_state: Arc::clone(&self.shared.eq_state),
                eq_version,
                frames,
                cancel,
            },
            &self.feed_mode,
        ));
        backend.source = Some(control);
        backend.port.submit(voice);
        Ok(())
    }

    fn poll_stream_error(&self) -> Option<String> {
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut guard = lock_mutex(&self.stream_error);
        while guard.is_none() && !self.stream_ready.load(Ordering::Acquire) {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let (next_guard, timeout) = self
                .stream_cvar
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poison| poison.into_inner());
            guard = next_guard;
            if timeout.timed_out() {
                break;
            }
        }
        guard.clone()
    }

    pub(super) fn mark_loaded(
        &mut self,
        source: &AudioTrackSource,
        transcoded: bool,
        start: PlaybackStart,
        autoplay: bool,
    ) {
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
        model.snapshot.is_transcoded = transcoded;
        model.snapshot.current_time = seek_seconds;
        model.snapshot.error_message = self
            .backend
            .as_ref()
            .and_then(|backend| backend.device_error.clone());
        publish(&mut model, &self.shared.watch);
    }

    fn fail(&mut self, source: &AudioTrackSource, message: String) {
        self.shared
            .telemetry
            .decode_errors
            .fetch_add(1, Ordering::Relaxed);
        GLOBAL_DECODE_ERRORS.fetch_add(1, Ordering::Relaxed);
        self.active_stream.take();
        self.stop_output();
        self.shared.tap_hub.close_stream();
        self.current_voice_id = 0;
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
        model.snapshot.is_transcoded = false;
        model.snapshot.current_time = 0.0;
        model.snapshot.duration = source.duration_secs();
        model.snapshot.error_message = Some(message);
        publish(&mut model, &self.shared.watch);
    }

    pub(super) fn play_next(&mut self, auto: bool) -> bool {
        let action = {
            let random = Arc::clone(&lock_mutex(&self.shared.random));
            let mut model = lock_mutex(&self.shared.model);
            plan_next(&mut model, auto, random.as_ref())
        };
        self.dispatch(action, true)
    }

    fn play_previous(&mut self) -> bool {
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
                let allow = lock_mutex(&self.shared.model).fallback;
                self.start_playback(&source, PlaybackStart::RestartAt(0.0), autoplay, allow)
            }
            Planned::Play(item) => {
                let resolver = lock_mutex(&self.shared.resolver).clone();
                let Some(resolver) = resolver else {
                    return false;
                };
                match resolver(&item) {
                    Ok(source) => {
                        let allow = lock_mutex(&self.shared.model).fallback;
                        self.start_playback(&source, PlaybackStart::LoadAt(0.0), autoplay, allow)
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
            let allow = lock_mutex(&self.shared.model).fallback;
            let position = {
                let model = lock_mutex(&self.shared.model);
                if model.playback_armed {
                    model.snapshot.current_time
                } else {
                    0.0
                }
            };
            self.start_playback(&source, PlaybackStart::RestartAt(position), true, allow);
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
            publish(&mut model, &self.shared.watch);
        }
        self.wake_feeder();
        if let Err(err) = self.ensure_stream_playing() {
            tracing::warn!(%err, "failed to resume suspended audio stream; reopening backend");
            let (source, allow, position) = {
                let model = lock_mutex(&self.shared.model);
                (
                    model.active.clone(),
                    model.fallback,
                    model.snapshot.current_time,
                )
            };
            self.backend = None;
            if let Some(source) = source {
                self.start_playback(&source, PlaybackStart::RestartAt(position), true, allow);
            }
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
        self.active_stream.take();
        self.stop_output();
        self.shared.tap_hub.close_stream();
        self.current_voice_id = 0;
        let mut model = lock_mutex(&self.shared.model);
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        let volume = model.snapshot.volume;
        let muted = model.snapshot.muted;
        let mode = model.snapshot.mode;
        let queue = model.snapshot.queue.clone();
        let pool = model.shuffle_pool.clone();
        let history = model.shuffle_history.clone();
        let fallback = model.fallback;
        let nav = model.nav_token.wrapping_add(1);
        *model = PlayerModel::new();
        model.snapshot.volume = volume;
        model.snapshot.muted = muted;
        model.snapshot.mode = mode;
        model.snapshot.queue = queue;
        model.shuffle_pool = pool;
        model.shuffle_history = history;
        model.fallback = fallback;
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
        let (loaded, duration, status, active, allow) = {
            let model = lock_mutex(&self.shared.model);
            (
                model.loaded,
                model.snapshot.duration,
                model.snapshot.status,
                model.active.clone(),
                model.fallback,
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
        let should_play = status == PlayerStatus::Playing || resume;
        if active.cue_stop_ms().is_some() && clamped == duration {
            self.active_stream.take();
            lock_mutex(&self.stream_error).take();
            self.stop_output();
            self.shared.tap_hub.clear_history_silent();
            let mut model = lock_mutex(&self.shared.model);
            model.playback_armed = false;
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
        if active.is_native()
            && let Some(control) = self.backend.as_ref().and_then(|b| b.source.clone())
            && control.seekable
            && !control.ended()
        {
            let generation = self.shared.generation.load(Ordering::SeqCst);
            #[cfg(test)]
            if let Some(before_seek) = self.before_native_seek.take() {
                before_seek();
            }
            let (decode_source, limit_peaks) = self.decode_settings(&active);
            let preamp = native_preamp(&decode_source);
            let prepared = open_native(&decode_source, clamped);
            if self.shared.generation.load(Ordering::SeqCst) != generation {
                return false;
            }
            let device_format = self.backend.as_ref().and_then(|b| b.device_format);
            let start_frame = (clamped * f64::from(control.sample_rate.get())).round() as u64;
            let swapped = prepared.is_ok_and(|pipeline| {
                self.backend
                    .as_mut()
                    .and_then(|backend| backend.feeder.as_mut())
                    .is_some_and(|feeder| {
                        feeder.swap_in(
                            DeviceSource::for_output(pipeline, device_format),
                            start_frame,
                            SwapGain {
                                preamp,
                                limit_peaks,
                            },
                        )
                    })
            });
            if swapped {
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
                    // A paused load left the voice silent; starting playback here must also
                    // clear the voice's paused flag, not just un-pause the output stream.
                    control.paused.store(false, Ordering::Release);
                    let _ = self.ensure_stream_playing();
                }
                return true;
            }
        }
        self.start_playback(&active, PlaybackStart::SeekTo(clamped), should_play, allow)
    }

    pub(super) fn apply_gain(&mut self) {
        let gain = output_gain(&lock_mutex(&self.shared.model).snapshot);
        if let Some(backend) = self.backend.as_ref() {
            backend.gain_bits.store(gain.to_bits(), Ordering::Relaxed);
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
        let Some(source) = self
            .backend
            .as_ref()
            .and_then(|backend| backend.source.as_ref())
        else {
            return;
        };
        let ended = source.ended();
        let position = source.position();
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
        if fire {
            self.on_natural_end();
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
        if !self.play_next(true) {
            self.schedule_pause_suspend();
        }
    }
}

impl Drop for OutputEngine {
    fn drop(&mut self) {
        self.release.store(true, Ordering::SeqCst);
        self.active_stream.take();
        self.backend.take();
    }
}
