//! Player tests. Fixtures and the two harnesses live here:
//!
//! - [`TestDevice`]: the callback side of a manual engine. Its feeders run inline, so every
//!   sample it renders is deterministic.
//! - [`SimulatedOutput`]: a discrete-event simulation of the output thread and a device on a
//!   virtual clock (decision 13).

use std::cell::RefCell;
use std::num::{NonZeroU16, NonZeroU32};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rv_core::{DecoderPreferences, PlaybackMode, ResamplerPhaseMode, TrackRow};
use rv_dsp::{BiquadEqBank, EqBand};

use super::bench::NativeDspSource;
use super::engine::{
    EngineClock, ManualClock, OUTPUT_TICK, OutputEngine, OutputWait, PlaybackStart, handle_cmd,
    recv_next_cmd,
};
use super::feed::{FeedMode, InlineFeeds};
use super::output::{Backend, FORCE_DEVICE_FAILURE, OutputPort, StreamHandle};
use super::render::{RtOutput, rt_output};
use super::sources::{BlockSource, PipelineOpenParams, native_preamp, open_pipeline};
use super::*;

mod realtime;
mod seek;
mod simulated;
mod sources;
mod transport;

thread_local! {
    /// Every snapshot `publish` sends on this thread while a [`SimulatedOutput`] runs on it.
    /// A `watch` receiver keeps only the latest value; this keeps all of them.
    static PUBLISHED: RefCell<Option<Vec<PlayerStateSnapshot>>> = const { RefCell::new(None) };
}

pub(super) fn record_publish(snapshot: &PlayerStateSnapshot) {
    PUBLISHED.with_borrow_mut(|log| {
        if let Some(log) = log {
            log.push(snapshot.clone());
        }
    });
}

/// A headless player that can also take the FFmpeg path (when the machine has `ffmpeg`).
fn headless_player() -> AudioPlayer {
    AudioPlayer::with_config(AudioPlayerConfig {
        taglib: None,
        headless: true,
        ffmpeg_path: crate::test_support::configured_ffmpeg(),
        ffprobe_path: None,
    })
}

fn write_wav(path: &Path, sample_rate: u32, channels: u16, samples: &[i16]) {
    let data_len = u32::try_from(samples.len() * 2).unwrap();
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
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).unwrap();
}

fn write_sine(path: &Path, seconds: f64) {
    let sample_rate = 48_000u32;
    let frames = (seconds * f64::from(sample_rate)).round() as usize;
    let mut pcm = Vec::with_capacity(frames * 2);
    for frame in 0..frames {
        let t = frame as f64 / f64::from(sample_rate);
        let value = ((t * 440.0 * std::f64::consts::TAU).sin() * 0.4 * f64::from(i16::MAX)) as i16;
        pcm.push(value);
        pcm.push(value);
    }
    write_wav(path, sample_rate, 2, &pcm);
}

fn source_for(path: &Path, id: i64, seconds: f64) -> AudioTrackSource {
    AudioTrackSource {
        track_id: Some(id),
        file_path: path.to_path_buf(),
        title: format!("Track {id}"),
        artist: Some("Artist".into()),
        album: Some("Album".into()),
        has_cover: true,
        cover_hash: Some("abc".into()),
        container: "wav".into(),
        codec: "pcm_s16le".into(),
        bit_depth: Some(16),
        sample_rate: Some(48_000),
        bitrate: Some(1_536_000),
        duration_ms: (seconds * 1000.0).round() as i64,
        cue_start_ms: None,
        cue_end_ms: None,
        replay_gain_db: None,
        integrated_lufs: None,
        subtrack: None,
    }
}

fn queue_item(id: i64) -> PlayerQueueItem {
    PlayerQueueItem { id }
}

/// Polls `pred` until it holds. Only for tests that run real threads: a player's output thread,
/// a headless drain, or FFmpeg. `timeout` is a hang guard, not a latency bound.
fn wait_until(mut pred: impl FnMut() -> bool, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if pred() {
            return true;
        }
        thread::sleep(Duration::from_millis(15));
    }
    pred()
}

impl BlockSource for Box<dyn BlockSource> {
    fn channels(&self) -> NonZeroU16 {
        (**self).channels()
    }

    fn sample_rate(&self) -> NonZeroU32 {
        (**self).sample_rate()
    }

    fn read_block(&mut self, dst: &mut [f64]) -> usize {
        (**self).read_block(dst)
    }

    fn has_pre_dsp_tap(&self) -> bool {
        (**self).has_pre_dsp_tap()
    }

    fn read_block_with_pre_dsp(&mut self, dst: &mut [f64], dst_pre_dsp: &mut [f32]) -> usize {
        (**self).read_block_with_pre_dsp(dst, dst_pre_dsp)
    }
}

/// The reference chain a native voice must reproduce: the decoder at `seek_seconds` through the
/// same 64-bit DSP stage, pulled on this thread.
fn build_native_source(
    source: &AudioTrackSource,
    seek_seconds: f64,
    bands: &[EqBand],
    rms: Arc<AtomicU64>,
    limit_peaks: bool,
) -> Result<NativeDspSource<Box<dyn BlockSource>>, String> {
    let opened = open_pipeline(PipelineOpenParams {
        source,
        seek_seconds,
        device_format: None,
        resampler_phase: ResamplerPhaseMode::LinearPhase,
        preferences: DecoderPreferences::default(),
        ffmpeg_path: None,
        ffprobe_path: None,
        playback_cache: None,
        cancel: None,
        stream_error: None,
    })?;
    let channels = opened.source.channels();
    let sample_rate = opened.source.sample_rate();
    let eq = BiquadEqBank::new(
        f64::from(sample_rate.get()),
        usize::from(channels.get()),
        bands,
    )
    .map_err(|err| err.to_string())?;
    Ok(NativeDspSource::new(
        opened.source,
        eq,
        native_preamp(source),
        limit_peaks,
        rms,
        None,
        channels,
        sample_rate,
    ))
}

/// The device side of a [`manual_engine`]: before every period it runs the inline feeders, then
/// renders like the audio callback. As an iterator it hands out one rendered `f32` sample at a time.
struct TestDevice {
    rt: RtOutput,
    rt_sink: Arc<Mutex<Option<RtOutput>>>,
    feeds: InlineFeeds,
    /// `false` starves the voices: nothing refills their rings.
    feeding: bool,
    frame: Vec<f32>,
    pos: usize,
}

impl TestDevice {
    fn new(rt: RtOutput, rt_sink: Arc<Mutex<Option<RtOutput>>>, feeds: InlineFeeds) -> Self {
        Self {
            rt,
            rt_sink,
            feeds,
            feeding: true,
            frame: Vec::new(),
            pos: 0,
        }
    }

    /// One device period of `out.len()` samples.
    fn render(&mut self, out: &mut [f32]) {
        if let Some(fresh_rt) = lock_mutex(&self.rt_sink).take() {
            self.rt = fresh_rt;
        }
        if self.feeding {
            self.feeds.pump();
        }
        self.rt.render(out);
    }

    /// One raw `u32` device period of `out.len()` words.
    fn render_raw_u32(&mut self, out: &mut [u32]) {
        if let Some(fresh_rt) = lock_mutex(&self.rt_sink).take() {
            self.rt = fresh_rt;
        }
        if self.feeding {
            self.feeds.pump();
        }
        self.rt.render_raw_u32_with_delay(out, Duration::ZERO);
    }

    /// Renders `samples` samples, a frame at a time, and returns them.
    fn pull(&mut self, samples: usize) -> Vec<f32> {
        self.by_ref().take(samples).collect()
    }
}

impl Iterator for TestDevice {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.pos >= self.frame.len() {
            if self.feeding {
                self.feeds.pump();
            }
            self.rt.adopt();
            let channels = self.rt.format().map_or(1, |(channels, _)| channels);
            self.frame.resize(channels, 0.0);
            self.rt.render(&mut self.frame);
            self.pos = 0;
        }
        let sample = self.frame[self.pos];
        self.pos += 1;
        Some(sample)
    }
}

/// An engine with no output thread and no device: tests drive it, and pull its output through
/// the returned [`TestDevice`].
fn manual_engine(player: &AudioPlayer) -> (OutputEngine, TestDevice) {
    let (rings, rt) = rt_output(
        Some(&player.shared.tap_hub),
        Arc::clone(&player.shared.dither_mode),
        2,
        48_000,
    );
    let feeds = InlineFeeds::default();
    let rt_sink = Arc::new(Mutex::new(None));
    let mut engine = OutputEngine::new(Arc::clone(&player.shared), true);
    engine.feed_mode = FeedMode::Inline(feeds.clone());
    engine.test_rt_sink = Some(Arc::clone(&rt_sink));
    engine.backend = Some(Backend::new(
        OutputPort::new(rings),
        StreamHandle::Null,
        None,
        None,
        None,
    ));
    (engine, TestDevice::new(rt, rt_sink, feeds))
}

fn stereo_48k() -> (NonZeroU16, NonZeroU32) {
    (
        NonZeroU16::new(2).unwrap(),
        NonZeroU32::new(48_000).unwrap(),
    )
}

fn control_of(engine: &OutputEngine) -> Arc<super::render::PlaybackControl> {
    Arc::clone(engine.backend.as_ref().unwrap().source.as_ref().unwrap())
}

/// One simulated device callback: 10 ms of 48 kHz stereo (the `write_sine` fixture format).
const SIM_PERIOD: Duration = Duration::from_millis(10);
const SIM_PERIOD_SAMPLES: usize = 480 * 2;

/// Discrete-event simulation of the output thread and an audio device on a manual clock.
struct SimulatedOutput {
    player: AudioPlayer,
    engine: OutputEngine,
    clock: Arc<ManualClock>,
    device: TestDevice,
    loop_wake_at: Option<Instant>,
    callback_at: Option<Instant>,
    period: Vec<f32>,
    /// Optional sample recording across `advance()` calls for gapless zero-silence verification.
    recorded: Option<Vec<f32>>,
    /// Optional raw `u32` word recording across `advance()` calls for DoP/NativeDSD verification.
    raw_recorded: Option<Vec<u32>>,
    /// `player.state()` after every wake: what a polling observer can see between wakes.
    polled: Vec<PlayerStateSnapshot>,
}

impl SimulatedOutput {
    fn new(player: &AudioPlayer) -> Self {
        let (mut engine, device) = manual_engine(player);
        let clock = ManualClock::new();
        engine.clock = EngineClock::Manual(Arc::clone(&clock));
        PUBLISHED.set(Some(Vec::new()));
        let mut sim = Self {
            player: player.clone(),
            engine,
            clock,
            device,
            loop_wake_at: None,
            callback_at: None,
            period: vec![0.0; SIM_PERIOD_SAMPLES],
            recorded: None,
            raw_recorded: None,
            polled: Vec::new(),
        };
        sim.park();
        sim
    }

    fn enable_recording(&mut self) {
        self.recorded = Some(Vec::new());
    }

    fn enable_raw_recording(&mut self) {
        self.raw_recorded = Some(Vec::new());
    }

    fn now(&self) -> Instant {
        self.clock.now()
    }

    fn wakes(&self) -> u64 {
        self.engine.shared.output_loop_wakes.load(Ordering::SeqCst)
    }

    fn callbacks(&self) -> u64 {
        self.player.stream_callback_count()
    }

    fn published(&self) -> Vec<PlayerStateSnapshot> {
        PUBLISHED.with_borrow(|log| log.clone().unwrap_or_default())
    }

    /// The loop head: suspend an expired pause, then block until the next wake. The device
    /// calls back while the engine keeps the stream running.
    fn park(&mut self) {
        self.engine.maybe_suspend_paused();
        self.loop_wake_at = self.engine.next_wait().wake_at(self.now());
        assert!(
            self.loop_wake_at.is_none_or(|at| at > self.now()),
            "the output loop would spin: its next wake {:?} is not after now {:?}",
            self.loop_wake_at,
            self.now()
        );
        let running = self
            .engine
            .backend
            .as_ref()
            .is_some_and(|backend| !backend.stream_paused);
        if !running {
            self.callback_at = None;
        } else if self.callback_at.is_none() {
            self.callback_at = Some(self.now() + SIM_PERIOD);
        }
    }

    fn wake(&mut self, received: Option<Cmd>) {
        assert!(!self.engine.on_wake(received, || None));
        self.polled.push(self.player.state());
        self.park();
    }

    fn send<T>(&mut self, make: impl FnOnce(mpsc::Sender<T>) -> Cmd) -> T {
        let (reply, result) = mpsc::channel();
        self.wake(Some(make(reply)));
        result.try_recv().unwrap()
    }

    fn load(&mut self, source: AudioTrackSource, autoplay: bool) -> bool {
        self.send(|reply| Cmd::Load {
            source: Box::new(source),
            autoplay,
            start_seconds: 0.0,
            reply,
        })
    }

    fn pause(&mut self) {
        self.send(|reply| Cmd::Pause { reply });
    }

    fn resume(&mut self) {
        self.send(|reply| Cmd::Resume { reply });
    }

    fn stop(&mut self) {
        self.send(|reply| Cmd::Stop { reply });
    }

    fn disconnect_device(&mut self) {
        self.wake(Some(Cmd::DeviceDisconnected));
    }

    fn set_available_devices(&mut self, devices: Option<Vec<String>>) {
        self.engine.simulated_available_devices = devices;
    }

    fn set_output_device(&mut self, device_id: Option<String>) {
        *lock_mutex(&self.player.shared.output_device_id) = device_id.clone();
        self.send(|reply| Cmd::SwitchOutputDevice { device_id, reply });
    }

    /// Lets `span` of virtual time pass with no commands, running every device callback and
    /// every loop wake that falls inside it in time order (a callback first on a tie).
    fn advance(&mut self, span: Duration) {
        let end = self.now() + span;
        while let Some(at) = [self.loop_wake_at, self.callback_at]
            .into_iter()
            .flatten()
            .min()
            .filter(|at| *at <= end)
        {
            self.clock.set(at);
            if self.callback_at == Some(at) {
                let (ch, sr) = self
                    .engine
                    .backend
                    .as_ref()
                    .and_then(|b| b.device_format)
                    .map_or((2usize, 48_000u32), |(c, r)| {
                        (usize::from(c.get()), r.get())
                    });
                let period_samples =
                    ((u64::from(sr) * SIM_PERIOD.as_millis() as u64 / 1000) as usize).max(1) * ch;
                let is_raw = self.engine.is_active_voice_raw();
                if is_raw {
                    let mut raw_period = vec![0_u32; period_samples];
                    self.device.render_raw_u32(&mut raw_period);
                    if let Some(rec) = &mut self.raw_recorded {
                        rec.extend_from_slice(&raw_period);
                    }
                } else {
                    if self.period.len() != period_samples {
                        self.period.resize(period_samples, 0.0);
                    }
                    let mut period = std::mem::take(&mut self.period);
                    self.device.render(&mut period);
                    if let Some(rec) = &mut self.recorded {
                        rec.extend_from_slice(&period);
                    }
                    self.period = period;
                }
                self.engine
                    .shared
                    .stream_callbacks
                    .fetch_add(1, Ordering::Relaxed);
                self.callback_at = Some(at + SIM_PERIOD);
            }
            if self.loop_wake_at == Some(at) {
                self.wake(None);
            }
        }
        self.clock.set(end);
    }
}

impl Drop for SimulatedOutput {
    fn drop(&mut self) {
        PUBLISHED.set(None);
    }
}

#[test]
fn replay_gain_calls_the_injected_taglib_with_an_interactive_deadline() {
    use rv_taglib::{TaglibCallOptions, TaglibPriority};

    let taglib = Arc::new(crate::taglib_exec::tests::RecordingTaglib::default());
    let player = AudioPlayer::with_config(AudioPlayerConfig {
        taglib: Some(taglib.clone()),
        headless: true,
        ..AudioPlayerConfig::default()
    });
    player.set_replay_gain(ReplayGainSettings {
        mode: rv_dsp::ReplayGainMode::Track,
        ..ReplayGainSettings::default()
    });
    let source = source_for(Path::new("no-gain.wav"), 1, 1.0);
    let engine = OutputEngine::new(Arc::clone(&player.shared), true);
    let (resolved, _) = engine.decode_settings(&source);
    assert_eq!(resolved.replay_gain_db, None);
    assert_eq!(
        *taglib.tag_calls.lock().unwrap(),
        [(
            source.file_path,
            TaglibCallOptions {
                priority: TaglibPriority::Interactive,
                timeout: Some(Duration::from_secs(3)),
            },
        )]
    );
}
