//! Player tests. Fixtures and the two harnesses live here:
//!
//! - [`TestDevice`]: the callback side of a manual engine. Its feeders run inline, so every
//!   sample it renders is deterministic.
//! - [`SimulatedOutput`]: a discrete-event simulation of the output thread and a device on a
//!   virtual clock (decision 13).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rv_core::{PlaybackMode, TrackRow};

use super::bench::NativeDspSource;
use super::engine::{
    EngineClock, ManualClock, OUTPUT_TICK, OutputEngine, OutputWait, PlaybackStart, handle_cmd,
    recv_next_cmd,
};
use super::feed::{FeedMode, InlineFeeds};
use super::output::{Backend, FORCE_DEVICE_FAILURE, OutputPort, StreamHandle};
use super::render::{RtOutput, rt_output};
use super::sources::{BlockSampleInput, BlockSource, native_preamp, open_native};
use super::stream::stream_window;
use super::*;
use crate::dsp::{BiquadEqBank, EqBand};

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

/// Reads a block source as a sample input: a short read means its end.
impl BlockSampleInput for Box<dyn BlockSource> {
    fn fill_block(&mut self, dst: &mut [f32]) -> (usize, bool) {
        let channels = usize::from(self.channels().get().max(1));
        let wanted = (dst.len() / channels) * channels;
        let read = self.read_block(&mut dst[..wanted]);
        (read, read < wanted)
    }
}

/// The reference chain a native voice must reproduce: the decoder at `seek_seconds` through the
/// same DSP stage, pulled on this thread.
fn build_native_source(
    source: &AudioTrackSource,
    seek_seconds: f64,
    bands: &[EqBand],
    rms: Arc<AtomicU64>,
    limit_peaks: bool,
) -> Result<NativeDspSource<Box<dyn BlockSource>>, String> {
    let pipeline = open_native(source, seek_seconds)?;
    let channels = pipeline.channels().get();
    let sample_rate = pipeline.sample_rate().get();
    let eq = BiquadEqBank::new(f64::from(sample_rate), usize::from(channels), bands)
        .map_err(|err| err.to_string())?;
    Ok(NativeDspSource::new(
        pipeline,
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
/// renders like the audio callback. As an iterator it hands out one rendered frame at a time.
struct TestDevice {
    rt: RtOutput,
    feeds: InlineFeeds,
    /// `false` starves the voices: nothing refills their rings.
    feeding: bool,
    frame: Vec<f32>,
    pos: usize,
}

impl TestDevice {
    fn new(rt: RtOutput, feeds: InlineFeeds) -> Self {
        Self {
            rt,
            feeds,
            feeding: true,
            frame: Vec::new(),
            pos: 0,
        }
    }

    /// One device period of `out.len()` samples.
    fn render(&mut self, out: &mut [f32]) {
        if self.feeding {
            self.feeds.pump();
        }
        self.rt.render(out);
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
    let (rings, rt) = rt_output(Some(&player.shared.tap_hub));
    let feeds = InlineFeeds::default();
    let mut engine = OutputEngine::new(Arc::clone(&player.shared), true);
    engine.feed_mode = FeedMode::Inline(feeds.clone());
    engine.backend = Some(Backend::new(
        OutputPort::new(rings),
        StreamHandle::Null,
        None,
        None,
    ));
    (engine, TestDevice::new(rt, feeds))
}

fn stereo_48k() -> (rodio::ChannelCount, rodio::SampleRate) {
    (
        rodio::ChannelCount::new(2).unwrap(),
        rodio::SampleRate::new(48_000).unwrap(),
    )
}

fn control_of(engine: &OutputEngine) -> Arc<super::render::PlaybackControl> {
    Arc::clone(engine.backend.as_ref().unwrap().source.as_ref().unwrap())
}

/// One simulated device callback: 10 ms of 48 kHz stereo (the `write_sine` fixture format).
const SIM_PERIOD: Duration = Duration::from_millis(10);
const SIM_PERIOD_SAMPLES: usize = 480 * 2;

/// Discrete-event simulation of the output thread and an audio device on a manual clock.
///
/// The engine, its commands, ticks, scheduling decisions and sample pipeline are the production
/// ones; only time is virtual and the feeders run inline. The loop wakes exactly where
/// `recv_next_cmd` would stop waiting (`OutputWait::wake_at`), a command is handled the instant
/// it is sent (as a blocked `recv` returns it), and while the engine keeps the stream running the
/// device pulls one 10 ms period every 10 ms and counts it as a stream callback.
struct SimulatedOutput {
    player: AudioPlayer,
    engine: OutputEngine,
    clock: Arc<ManualClock>,
    device: TestDevice,
    loop_wake_at: Option<Instant>,
    callback_at: Option<Instant>,
    period: Vec<f32>,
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
            polled: Vec::new(),
        };
        sim.park();
        sim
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
        // A wake at or before now would make `recv_next_cmd` return at once, forever: the
        // real thread would busy-spin until wall time moved past the deadline.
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
            allow_fallback: false,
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
                let mut period = std::mem::take(&mut self.period);
                self.device.render(&mut period);
                self.period = period;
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
        mode: crate::ReplayGainMode::Track,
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
