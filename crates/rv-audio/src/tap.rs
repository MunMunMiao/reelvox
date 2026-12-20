//! Lock-free real-time PCM tap (decision #25).
//!
//! The render callback packs fixed-size [`TapBlock`]s into an `rtrb` ring **only while a plugin
//! holds an [`AudioTapLease`]**. The write side ([`TapWriter`]) allocates nothing, takes no lock
//! and never blocks; the UI drains the newest blocks under a UI-only mutex into a shared rolling
//! window so any number of analyser tabs can slice Pre- or Post-fader samples independently.
//!
//! The ring belongs to the stream, not to a voice: opening a device stream (or the headless silent
//! clock) installs a fresh [`rtrb::Consumer`] into the hub, so a device hot-switch keeps every
//! mounted lease fed. A block carries its own `generation` (stream sequence XOR voice sequence),
//! and the history flushes whenever it changes, so a seek or track switch never splices old and
//! new audio.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};

/// Samples per tap block, aligned with the DSP block (`DSP_BLOCK_SAMPLES`).
pub const TAP_BLOCK_SAMPLES: usize = 1024;

/// 64 blocks: ~682 ms of 48 kHz stereo, covering OS default periods and Bluetooth A2DP bursts.
const TAP_RING_BLOCKS: usize = 64;

/// Frames kept in the shared history: ~682 ms at 48 kHz (~341 ms at 96 kHz), comfortably holding
/// both Bluetooth output latency ahead of the audible playhead and an 8192-point FFT behind it.
const TAP_HISTORY_MAX_FRAMES: usize = 32_768;

/// Upper cap on hardware output-latency compensation so a broken driver cannot stall visualizers.
pub(crate) const MAX_TAP_SYNC_DELAY: Duration = Duration::from_millis(350);

/// Drift threshold (seconds) above which the playback clock snaps to the hardware timestamp
/// (e.g. device hot-reroute between speakers and Bluetooth, CoreAudio Xrun slip, or sleep wake).
const PLL_SNAP_THRESHOLD_SECS: f64 = 0.015;
/// Fractional drift correction applied per hardware callback within [`PLL_SNAP_THRESHOLD_SECS`].
const PLL_CORRECTION_GAIN: f64 = 0.10;

/// Which stage of the audio pipeline a snapshot reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TapPoint {
    /// Decoded/feeder audio immediately before callback DSP stages (when `BitPerfectRaw` or DSP
    /// is bypassed, `PreDsp == PreFader`).
    PreDsp,
    /// ReplayGain + DSP + PEQ + peak limiting, before the main volume/mute.
    #[default]
    PreFader,
    /// The samples as sent to the device, after the volume/mute gain.
    PostFader,
}

/// Physical state of the audio tap, independent of the player's transport status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum TapStreamState {
    /// No stream is producing audio. Sample history and format are cleared.
    #[default]
    Closed = 0,
    /// A voice exists but is paused, buffering, or at its natural end.
    Silent = 1,
    /// The callback is rendering live samples.
    Active = 2,
}

// The low two bits hold the state. The remaining bits fence callbacks that started before an
// engine transition. One atomic lets the callback publish conditionally without taking a lock.
const STATE_MASK: u64 = 0b11;

impl TapStreamState {
    fn from_stamp(stamp: u64) -> Self {
        match stamp & STATE_MASK {
            1 => Self::Silent,
            2 => Self::Active,
            _ => Self::Closed,
        }
    }
}

/// A caller-reused snapshot of the tap's rolling window. `samples` is interleaved.
#[derive(Debug, Clone, Default)]
pub struct AudioTapSnapshot {
    pub samples: Vec<f32>,
    pub channels: usize,
    pub sample_rate: u32,
    /// Identifies the voice across seeks. Changes on a new track, restart, or close.
    pub voice_id: u64,
    /// Changes on timeline discontinuities, including a seek or stream replacement.
    pub generation: u64,
    pub stream_state: TapStreamState,
    /// Bumped when new samples enter the history or the engine clears it.
    pub seq: u64,
}

impl AudioTapSnapshot {
    /// `true` when the signal wire is carrying live PCM samples rather than digital silence.
    pub fn is_signal_active(&self) -> bool {
        self.stream_state == TapStreamState::Active
    }
}

/// One fixed-size block of Pre-DSP and Pre-fader samples plus the gain and audible playback
/// timestamp.
#[derive(Clone, Copy)]
struct TapBlock {
    pre_dsp_samples: [f32; TAP_BLOCK_SAMPLES],
    has_pre_dsp: bool,
    samples: [f32; TAP_BLOCK_SAMPLES],
    /// Valid interleaved `f32` count; always a whole number of frames.
    len: u16,
    channels: u16,
    sample_rate: u32,
    gain: f32,
    voice_id: u64,
    generation: u64,
    stream_state: TapStreamState,
    epoch: u64,
    /// Predicted wall-clock instant when frame 0 of this block exits the hardware DAC/speakers.
    play_at: Option<Instant>,
}

/// Minimum callback burst (in frames) before fallback sub-block pacing activates when no hardware
/// playback timestamp is available (headless / zero-delay drivers).
const PACE_MIN_BATCH_FRAMES: usize = 512;
/// Minimum frame advance before bumping `seq` while pacing across 60/120 Hz display vsyncs.
const PACE_MIN_STEP_FRAMES: u64 = 64;

#[derive(Debug, Default)]
struct TapHistory {
    pre_dsp: VecDeque<f32>,
    pre: VecDeque<f32>,
    post: VecDeque<f32>,
    channels: usize,
    sample_rate: u32,
    voice_id: u64,
    generation: u64,
    stream_state: TapStreamState,
    seq: u64,
    /// Cumulative frames appended in the current generation.
    total_frames: u64,
    /// Frames revealed so far to UI readers (`<= total_frames`).
    paced_frames: u64,
    /// Playback-clock anchor `(audible_time, frame_cursor)` aligned to hardware `play_at` when
    /// `timed_sync` is `true`, or wall-clock arrival for zero-delay burst pacing otherwise.
    pace_anchor: Option<(Instant, u64)>,
    /// `true` once hardware output-latency timestamps (`play_at`) are driving the audible cursor.
    timed_sync: bool,
}

impl TapHistory {
    /// Appends one block, flushing everything first when the format or generation changed.
    #[expect(
        clippy::too_many_arguments,
        reason = "hot-path tap ingestion passes slice views and stream metadata without wrapper structs"
    )]
    fn push_block(
        &mut self,
        pre_dsp_samples: Option<&[f32]>,
        samples: &[f32],
        gain: f32,
        (channels, sample_rate): (usize, u32),
        voice_id: u64,
        generation: u64,
        stream_state: TapStreamState,
        play_at: Option<Instant>,
    ) -> usize {
        if channels == 0 {
            return 0;
        }
        if self.channels != channels
            || self.sample_rate != sample_rate
            || self.voice_id != voice_id
            || self.generation != generation
        {
            self.pre_dsp.clear();
            self.pre.clear();
            self.post.clear();
            self.channels = channels;
            self.sample_rate = sample_rate;
            self.voice_id = voice_id;
            self.generation = generation;
            self.reset_pacing();
        }
        self.stream_state = stream_state;
        let frames = samples.len() / channels;
        let usable = frames * channels;
        if usable == 0 {
            return 0;
        }
        let batch_start = self.total_frames;
        let gain = if gain.is_finite() { gain } else { 0.0 };
        let pre_dsp = pre_dsp_samples
            .filter(|pre| pre.len() >= usable)
            .unwrap_or(samples);
        self.pre_dsp.extend(&pre_dsp[..usable]);
        self.pre.extend(&samples[..usable]);
        self.post
            .extend(samples[..usable].iter().map(|s| *s * gain));
        let cap = TAP_HISTORY_MAX_FRAMES * channels;
        if self.pre.len() > cap {
            let excess = self.pre.len() - cap;
            self.pre_dsp.drain(..excess);
            self.pre.drain(..excess);
            self.post.drain(..excess);
        }
        self.total_frames = self.total_frames.saturating_add(frames as u64);
        if let Some(block_play_at) = play_at {
            self.update_playback_clock(block_play_at, batch_start);
        }
        self.seq = self.seq.wrapping_add(1);
        frames
    }

    fn reset_pacing(&mut self) {
        self.total_frames = 0;
        self.paced_frames = 0;
        self.pace_anchor = None;
        self.timed_sync = false;
    }

    /// Gently disciplines the audible playback-clock anchor against the hardware `play_at` instant.
    fn update_playback_clock(&mut self, block_play_at: Instant, block_start_frame: u64) {
        if self.sample_rate == 0 {
            return;
        }
        self.timed_sync = true;
        let Some((anchor_time, anchor_frame)) = self.pace_anchor else {
            self.pace_anchor = Some((block_play_at, block_start_frame));
            return;
        };
        let frame_delta = block_start_frame as f64 - anchor_frame as f64;
        let predicted_secs = frame_delta / f64::from(self.sample_rate);
        let predicted_time = shift_instant(anchor_time, predicted_secs);
        let err_secs = signed_duration_secs(block_play_at, predicted_time);
        if err_secs.abs() > PLL_SNAP_THRESHOLD_SECS {
            self.pace_anchor = Some((block_play_at, block_start_frame));
        } else {
            let adjusted = shift_instant(anchor_time, err_secs * PLL_CORRECTION_GAIN);
            self.pace_anchor = Some((adjusted, anchor_frame));
        }
    }

    /// Advances the audible playhead cursor to `now` for smooth 60/120 Hz rendering aligned to
    /// actual speaker/headphone output time (or fallback burst pacing on zero-delay streams).
    fn advance_pacing(&mut self, drained_frames: usize, now: Instant) {
        if self.sample_rate == 0 || self.channels == 0 {
            self.paced_frames = self.total_frames;
            self.pace_anchor = None;
            return;
        }
        if self.timed_sync {
            if let Some((anchor_time, anchor_frame)) = self.pace_anchor {
                let target = if now >= anchor_time {
                    let elapsed = now.saturating_duration_since(anchor_time).as_secs_f64();
                    anchor_frame
                        .saturating_add((elapsed * f64::from(self.sample_rate)).round() as u64)
                } else {
                    let ahead = anchor_time.saturating_duration_since(now).as_secs_f64();
                    anchor_frame
                        .saturating_sub((ahead * f64::from(self.sample_rate)).round() as u64)
                }
                .min(self.total_frames)
                .max(self.paced_frames);
                if target > self.paced_frames
                    && (self.paced_frames == 0
                        || target >= self.paced_frames.saturating_add(PACE_MIN_STEP_FRAMES)
                        || target == self.total_frames)
                {
                    self.paced_frames = target;
                    self.seq = self.seq.wrapping_add(1);
                }
            }
            return;
        }
        if drained_frames > 0 {
            let batch = drained_frames as u64;
            if drained_frames >= PACE_MIN_BATCH_FRAMES && self.total_frames > batch {
                let batch_start = self.total_frames.saturating_sub(batch);
                let initial_reveal = (batch / 2).clamp(256, 512).min(batch);
                let cursor = self
                    .paced_frames
                    .max(batch_start.saturating_add(initial_reveal))
                    .min(self.total_frames);
                self.paced_frames = cursor;
                self.pace_anchor = if cursor < self.total_frames {
                    Some((now, cursor))
                } else {
                    None
                };
            } else {
                // First block of a zero-delay/headless stream or small synthetic test block.
                self.paced_frames = self.total_frames;
                self.pace_anchor = None;
            }
            return;
        }
        if let Some((anchor_time, anchor_frame)) = self.pace_anchor {
            if self.paced_frames < self.total_frames {
                let elapsed = now.saturating_duration_since(anchor_time).as_secs_f64();
                let target = anchor_frame
                    .saturating_add((elapsed * f64::from(self.sample_rate)).round() as u64)
                    .min(self.total_frames);
                if target >= self.paced_frames.saturating_add(PACE_MIN_STEP_FRAMES)
                    || target == self.total_frames
                {
                    if target > self.paced_frames {
                        self.paced_frames = target;
                        self.seq = self.seq.wrapping_add(1);
                    }
                    if self.paced_frames >= self.total_frames {
                        self.pace_anchor = None;
                    }
                }
            } else {
                self.pace_anchor = None;
            }
        }
    }
}

fn shift_instant(base: Instant, delta_secs: f64) -> Instant {
    if !delta_secs.is_finite() || delta_secs == 0.0 {
        return base;
    }
    if delta_secs > 0.0 {
        base + Duration::from_secs_f64(delta_secs)
    } else {
        base.checked_sub(Duration::from_secs_f64(-delta_secs))
            .unwrap_or(base)
    }
}

fn signed_duration_secs(later: Instant, earlier: Instant) -> f64 {
    if later >= earlier {
        later.saturating_duration_since(earlier).as_secs_f64()
    } else {
        -earlier.saturating_duration_since(later).as_secs_f64()
    }
}

#[derive(Default)]
struct TapHubState {
    consumer: Option<Consumer<TapBlock>>,
    history: TapHistory,
    stream: Arc<AtomicU64>,
    first_live_epoch: u64,
}

impl TapHubState {
    fn set_stream_state(&self, state: TapStreamState) -> u64 {
        let epoch =
            (self.stream.load(Ordering::Relaxed) & !STATE_MASK).wrapping_add(STATE_MASK + 1);
        self.stream.store(epoch | state as u64, Ordering::Release);
        epoch
    }
}

/// Shared state behind every [`AudioTap`]: the current stream's consumer plus the rolling history.
pub(crate) struct AudioTapHub {
    active_consumers: Arc<AtomicUsize>,
    stream_seq: AtomicU64,
    state: Mutex<TapHubState>,
}

impl std::fmt::Debug for AudioTapHub {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AudioTapHub")
            .field(
                "active_consumers",
                &self.active_consumers.load(Ordering::Relaxed),
            )
            .field("stream_seq", &self.stream_seq.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl AudioTapHub {
    pub(crate) fn new() -> Self {
        Self {
            active_consumers: Arc::new(AtomicUsize::new(0)),
            stream_seq: AtomicU64::new(0),
            state: Mutex::new(TapHubState::default()),
        }
    }

    /// A new stream took over: install its consumer under the non-RT mutex and hand the producer
    /// to the renderer. The previous consumer is dropped, so its producer pushes are ignored.
    pub(crate) fn install_stream(&self) -> TapWriter {
        let (producer, consumer) = RingBuffer::new(TAP_RING_BLOCKS);
        let stream_seq = self
            .stream_seq
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        let mut state = lock(&self.state);
        let stream_state = TapStreamState::from_stamp(state.stream.load(Ordering::Acquire));
        let initial = if stream_state == TapStreamState::Closed {
            TapStreamState::Closed
        } else {
            TapStreamState::Silent
        };
        state.stream = Arc::new(AtomicU64::new(initial as u64));
        state.consumer = Some(consumer);
        state.first_live_epoch = 0;
        TapWriter {
            producer,
            active_consumers: Arc::clone(&self.active_consumers),
            stream: Arc::clone(&state.stream),
            stream_seq,
            render_stamp: initial as u64,
        }
    }

    pub(crate) fn set_stream_silent(&self) {
        lock(&self.state).set_stream_state(TapStreamState::Silent);
    }

    pub(crate) fn clear_history_silent(&self) {
        self.clear_history(TapStreamState::Silent, None);
    }

    pub(crate) fn clear_history_silent_for_voice(&self, voice_id: u64) {
        self.clear_history(TapStreamState::Silent, (voice_id != 0).then_some(voice_id));
    }

    pub(crate) fn close_stream(&self) {
        self.clear_history(TapStreamState::Closed, None);
    }

    fn clear_history(&self, stream_state: TapStreamState, next_voice_id: Option<u64>) {
        let mut state = lock(&self.state);
        state.first_live_epoch = state.set_stream_state(stream_state);
        if let Some(consumer) = state.consumer.as_mut() {
            while consumer.pop().is_ok() {}
        }
        let history = &mut state.history;
        history.pre_dsp.clear();
        history.pre.clear();
        history.post.clear();
        history.reset_pacing();
        history.stream_state = stream_state;
        history.generation = next_tap_generation();
        history.seq = history.seq.wrapping_add(1);
        if let Some(voice_id) = next_voice_id {
            history.voice_id = voice_id;
        }
        if stream_state == TapStreamState::Closed {
            history.channels = 0;
            history.sample_rate = 0;
            let mut voice_id = next_tap_generation();
            if voice_id == history.voice_id {
                voice_id = next_tap_generation();
            }
            history.voice_id = voice_id;
        }
    }

    /// Drains the newest blocks into the history and copies the latest frames to `out`.
    pub(crate) fn read_snapshot(
        &self,
        point: TapPoint,
        max_frames: usize,
        out: &mut AudioTapSnapshot,
    ) {
        let mut state = lock(&self.state);
        let TapHubState {
            consumer,
            history,
            stream,
            first_live_epoch,
        } = &mut *state;
        let mut drained_frames = 0usize;
        if let Some(consumer) = consumer.as_mut() {
            while let Ok(block) = consumer.pop() {
                // A callback already in flight may publish after the engine drains the ring.
                if block.epoch < *first_live_epoch {
                    continue;
                }
                let len = usize::from(block.len).min(TAP_BLOCK_SAMPLES);
                let pre_dsp = block.has_pre_dsp.then_some(&block.pre_dsp_samples[..len]);
                drained_frames = drained_frames.saturating_add(history.push_block(
                    pre_dsp,
                    &block.samples[..len],
                    block.gain,
                    (usize::from(block.channels), block.sample_rate),
                    block.voice_id,
                    block.generation,
                    block.stream_state,
                    block.play_at,
                ));
            }
        }
        history.stream_state = TapStreamState::from_stamp(stream.load(Ordering::Acquire));
        if history.stream_state == TapStreamState::Active {
            history.advance_pacing(drained_frames, Instant::now());
        } else {
            history.paced_frames = history.total_frames;
            history.pace_anchor = None;
            history.timed_sync = false;
        }
        out.channels = history.channels;
        out.sample_rate = history.sample_rate;
        out.voice_id = history.voice_id;
        out.generation = history.generation;
        out.seq = history.seq;
        out.stream_state = history.stream_state;
        out.samples.clear();
        let channels = history.channels;
        if channels == 0 || max_frames == 0 {
            return;
        }
        let source = match point {
            TapPoint::PreDsp => &history.pre_dsp,
            TapPoint::PreFader => &history.pre,
            TapPoint::PostFader => &history.post,
        };
        let available_frames = source.len() / channels;
        let unrevealed = history.total_frames.saturating_sub(history.paced_frames) as usize;
        let visible_end_frames = available_frames.saturating_sub(unrevealed);
        let frames = visible_end_frames.min(max_frames);
        if frames == 0 {
            return;
        }
        let start = (visible_end_frames - frames) * channels;
        let end = visible_end_frames * channels;
        copy_deque_range(source, start, end, &mut out.samples);
    }
}

fn copy_deque_range(source: &VecDeque<f32>, start: usize, end: usize, out: &mut Vec<f32>) {
    if start >= end {
        return;
    }
    let (front, back) = source.as_slices();
    let front_len = front.len();
    out.reserve(end - start);
    if start < front_len {
        let front_end = end.min(front_len);
        out.extend_from_slice(&front[start..front_end]);
    }
    if end > front_len {
        let back_start = start.saturating_sub(front_len);
        let back_end = end - front_len;
        out.extend_from_slice(&back[back_start..back_end]);
    }
}

/// The render callback's end of the tap ring. Every method is allocation-free and lock-free.
pub(crate) struct TapWriter {
    producer: Producer<TapBlock>,
    active_consumers: Arc<AtomicUsize>,
    stream: Arc<AtomicU64>,
    stream_seq: u64,
    render_stamp: u64,
}

impl TapWriter {
    pub(crate) fn begin_render(&mut self) {
        self.render_stamp = self.stream.load(Ordering::Acquire);
    }

    pub(crate) fn has_consumers(&self) -> bool {
        self.active_consumers.load(Ordering::Relaxed) > 0
    }

    /// Clamps hardware output latency so at least half of [`TAP_HISTORY_MAX_FRAMES`] always stays
    /// behind the audible playhead (preserving full 8192-point FFT windows at every sample rate).
    pub(crate) fn clamp_sync_delay(output_delay: Duration, sample_rate: u32) -> Duration {
        if output_delay.is_zero() || sample_rate == 0 {
            return Duration::ZERO;
        }
        let max_rate_delay =
            Duration::from_secs_f64((TAP_HISTORY_MAX_FRAMES / 2) as f64 / f64::from(sample_rate));
        output_delay.min(MAX_TAP_SYNC_DELAY).min(max_rate_delay)
    }

    /// Publishes the callback state only while the engine still accepts this render.
    pub(crate) fn set_stream_state(&self, state: TapStreamState) {
        let stamp = self.stream.load(Ordering::Relaxed);
        let epoch = self.render_stamp & !STATE_MASK;
        let next = epoch | state as u64;
        if stamp & !STATE_MASK == epoch
            && TapStreamState::from_stamp(stamp) != TapStreamState::Closed
            && stamp != next
        {
            let _ = self
                .stream
                .compare_exchange(stamp, next, Ordering::Release, Ordering::Relaxed);
        }
    }

    /// Packs whole frames into blocks and pushes them. Skipped entirely with no lease mounted,
    /// and full rings drop blocks instead of blocking.
    #[cfg(test)]
    pub(crate) fn push_samples(
        &mut self,
        samples: &[f32],
        channels: usize,
        sample_rate: u32,
        gain: f32,
        voice_id: u64,
        voice_generation: u64,
    ) {
        self.push_samples_timed(
            samples,
            channels,
            sample_rate,
            gain,
            voice_id,
            voice_generation,
            None,
        );
    }

    /// Packs whole frames into blocks tagged with their predicted hardware playback instant.
    pub(crate) fn push_samples_timed(
        &mut self,
        samples: &[f32],
        channels: usize,
        sample_rate: u32,
        gain: f32,
        voice_id: u64,
        voice_generation: u64,
        first_frame_play_at: Option<Instant>,
    ) {
        self.push_samples_with_pre_dsp_timed(
            None,
            samples,
            channels,
            sample_rate,
            gain,
            voice_id,
            voice_generation,
            first_frame_play_at,
        );
    }

    /// Packs whole frames (both optional `pre_dsp_samples` and `samples` [Post-DSP / Pre-Fader])
    /// into blocks tagged with their predicted hardware playback instant. Zero heap allocations.
    #[expect(
        clippy::too_many_arguments,
        reason = "zero-allocation RT tap writer avoids temporary heap wrappers"
    )]
    pub(crate) fn push_samples_with_pre_dsp_timed(
        &mut self,
        pre_dsp_samples: Option<&[f32]>,
        samples: &[f32],
        channels: usize,
        sample_rate: u32,
        gain: f32,
        voice_id: u64,
        voice_generation: u64,
        first_frame_play_at: Option<Instant>,
    ) {
        if TapStreamState::from_stamp(self.render_stamp) == TapStreamState::Closed
            || self.active_consumers.load(Ordering::Relaxed) == 0
            || channels == 0
            || channels > TAP_BLOCK_SAMPLES
        {
            return;
        }
        let usable = (samples.len() / channels) * channels;
        if usable == 0 {
            return;
        }
        let pre_dsp_slice = pre_dsp_samples.filter(|pre| pre.len() >= usable);
        let generation = (self.stream_seq << 32) ^ voice_generation;
        let per_block = (TAP_BLOCK_SAMPLES / channels) * channels;
        let rate = u64::from(sample_rate.max(1));
        let mut block = TapBlock {
            pre_dsp_samples: [0.0; TAP_BLOCK_SAMPLES],
            has_pre_dsp: pre_dsp_slice.is_some(),
            samples: [0.0; TAP_BLOCK_SAMPLES],
            len: 0,
            channels: channels as u16,
            sample_rate,
            gain,
            voice_id,
            generation,
            stream_state: TapStreamState::Active,
            epoch: self.render_stamp & !STATE_MASK,
            play_at: None,
        };
        let mut offset = 0;
        while offset < usable {
            let len = per_block.min(usable - offset);
            block.len = len as u16;
            if let Some(pre) = pre_dsp_slice {
                block.pre_dsp_samples[..len].copy_from_slice(&pre[offset..offset + len]);
            }
            block.samples[..len].copy_from_slice(&samples[offset..offset + len]);
            block.play_at = first_frame_play_at.map(|base| {
                let offset_frames = (offset / channels) as u64;
                base + Duration::from_nanos(offset_frames.saturating_mul(1_000_000_000) / rate)
            });
            // Full (UI fell behind) or abandoned (stream replaced): drop, never block.
            let _ = self.producer.push(block);
            offset += len;
        }
    }
}

/// Monotonic per-voice generation, seeded before the voice reaches the callback.
pub(crate) fn next_tap_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Cheap handle to the player's real-time tap. Any number of analyser tabs can clone it.
#[derive(Debug, Clone)]
pub struct AudioTap {
    hub: Arc<AudioTapHub>,
}

impl AudioTap {
    pub(crate) fn new(hub: Arc<AudioTapHub>) -> Self {
        Self { hub }
    }

    /// A RAII lease: while any lease lives, the callback copies samples (and only then).
    pub fn subscribe(&self) -> AudioTapLease {
        self.hub.active_consumers.fetch_add(1, Ordering::AcqRel);
        AudioTapLease {
            hub: Arc::clone(&self.hub),
        }
    }

    pub fn stream_state(&self) -> TapStreamState {
        TapStreamState::from_stamp(lock(&self.hub.state).stream.load(Ordering::Acquire))
    }

    /// Drains new blocks and copies the latest `max_frames` frames of `point` into `out`.
    pub fn read_snapshot(&self, point: TapPoint, max_frames: usize, out: &mut AudioTapSnapshot) {
        self.hub.read_snapshot(point, max_frames, out);
    }

    /// Feeds deterministic synthetic audio into the history: UI/rendering tests never need a
    /// device. A new `generation` or format flushes the stale history first.
    #[cfg(any(test, feature = "test-support"))]
    pub fn inject_test_samples(
        &self,
        samples: &[f32],
        channels: usize,
        sample_rate: u32,
        gain: f32,
        voice_id: u64,
        generation: u64,
        stream_state: TapStreamState,
    ) {
        if stream_state == TapStreamState::Closed {
            self.close_stream_for_test();
            return;
        }
        let mut state = lock(&self.hub.state);
        state.set_stream_state(stream_state);
        state.history.push_block(
            None,
            samples,
            gain,
            (channels, sample_rate),
            voice_id,
            generation,
            stream_state,
            None,
        );
        state.history.paced_frames = state.history.total_frames;
        state.history.pace_anchor = None;
        state.history.timed_sync = false;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn close_stream_for_test(&self) {
        self.hub.close_stream();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn active_consumer_count_for_test(&self) -> usize {
        self.hub.active_consumers.load(Ordering::Acquire)
    }
}

/// Keeps the tap active while it lives; the last drop lets the callback skip the copy.
#[derive(Debug)]
pub struct AudioTapLease {
    hub: Arc<AudioTapHub>,
}

impl Drop for AudioTapLease {
    fn drop(&mut self) {
        self.hub.active_consumers.fetch_sub(1, Ordering::AcqRel);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_stream_drains_unread_ring_blocks_and_resets_format() {
        let (tap, _lease, mut writer) = subscribed();
        writer.set_stream_state(TapStreamState::Active);
        writer.push_samples(&[0.5, -0.5], 2, 48_000, 1.0, 10, 10);
        let mut snap = AudioTapSnapshot::default();
        tap.read_snapshot(TapPoint::PreFader, 64, &mut snap);
        let before = (snap.voice_id, snap.generation, snap.seq);
        writer.push_samples(&[0.25; 2 * TAP_BLOCK_SAMPLES], 2, 48_000, 1.0, 10, 10);
        assert_eq!(lock(&tap.hub.state).consumer.as_ref().unwrap().slots(), 2);
        tap.close_stream_for_test();
        assert_eq!(lock(&tap.hub.state).consumer.as_ref().unwrap().slots(), 0);

        // An in-flight callback can still push after the drain.
        writer.set_stream_state(TapStreamState::Active);
        writer.push_samples(&[0.75, -0.75], 2, 48_000, 1.0, 10, 10);
        tap.read_snapshot(TapPoint::PostFader, 64, &mut snap);
        assert_eq!(snap.stream_state, TapStreamState::Closed);
        assert!(snap.samples.is_empty());
        assert_eq!((snap.channels, snap.sample_rate), (0, 0));
        assert_ne!(snap.voice_id, before.0);
        assert_ne!(snap.generation, before.1);
        assert!(snap.seq > before.2);

        writer.begin_render();
        writer.set_stream_state(TapStreamState::Active);
        writer.push_samples(&[1.0, -1.0], 2, 48_000, 1.0, 10, 10);
        tap.read_snapshot(TapPoint::PreFader, 64, &mut snap);
        assert_eq!(snap.stream_state, TapStreamState::Closed);
        assert!(snap.samples.is_empty());
    }

    #[test]
    fn clear_history_silent_drains_and_discards_late_blocks_but_keeps_format() {
        let (tap, _lease, mut writer) = subscribed();
        writer.set_stream_state(TapStreamState::Active);
        writer.push_samples(&[0.5, -0.5], 2, 48_000, 1.0, 10, 10);
        let mut snap = AudioTapSnapshot::default();
        tap.read_snapshot(TapPoint::PreFader, 64, &mut snap);
        let generation = snap.generation;
        writer.push_samples(&[0.25; 2 * TAP_BLOCK_SAMPLES], 2, 48_000, 1.0, 10, 10);
        assert_eq!(lock(&tap.hub.state).consumer.as_ref().unwrap().slots(), 2);
        tap.hub.clear_history_silent();
        assert_eq!(lock(&tap.hub.state).consumer.as_ref().unwrap().slots(), 0);
        writer.set_stream_state(TapStreamState::Active);
        writer.push_samples(&[0.75, -0.75], 2, 48_000, 1.0, 10, 10);
        tap.read_snapshot(TapPoint::PreFader, 64, &mut snap);
        assert_eq!(snap.stream_state, TapStreamState::Silent);
        assert!(snap.samples.is_empty());
        assert_eq!(
            (snap.voice_id, snap.channels, snap.sample_rate),
            (10, 2, 48_000)
        );
        assert_ne!(snap.generation, generation);
    }

    fn subscribed() -> (AudioTap, AudioTapLease, TapWriter) {
        let hub = Arc::new(AudioTapHub::new());
        let tap = AudioTap::new(Arc::clone(&hub));
        let lease = tap.subscribe();
        let mut writer = hub.install_stream();
        hub.set_stream_silent();
        writer.begin_render();
        (tap, lease, writer)
    }

    #[test]
    fn tap_skips_when_no_consumers_and_delivers_when_subscribed() {
        let hub = Arc::new(AudioTapHub::new());
        let tap = AudioTap::new(Arc::clone(&hub));
        let mut writer = hub.install_stream();
        hub.set_stream_silent();
        writer.begin_render();
        writer.set_stream_state(TapStreamState::Active);
        writer.push_samples(&[0.5, -0.5], 2, 48_000, 1.0, 8, 1);

        let mut out = AudioTapSnapshot::default();
        tap.read_snapshot(TapPoint::PreFader, 16, &mut out);
        assert!(
            out.samples.is_empty(),
            "no lease mounted: nothing was copied"
        );
        assert_eq!(out.stream_state, TapStreamState::Active);

        let _lease = tap.subscribe();
        writer.push_samples(&[0.25, -0.25], 2, 48_000, 1.0, 8, 1);
        tap.read_snapshot(TapPoint::PreFader, 16, &mut out);
        assert_eq!(out.samples, vec![0.25, -0.25]);
        assert_eq!((out.channels, out.sample_rate), (2, 48_000));
        assert!(out.seq > 0);
    }

    #[test]
    fn pre_and_post_fader_diverge_on_mute_and_seek_resets_history() {
        let (tap, _lease, mut writer) = subscribed();
        let mut out = AudioTapSnapshot::default();

        writer.push_samples(&[0.5, -0.5], 2, 48_000, 1.0, 8, 1);
        tap.read_snapshot(TapPoint::PreFader, 8, &mut out);
        assert_eq!(out.samples, vec![0.5, -0.5]);
        tap.read_snapshot(TapPoint::PostFader, 8, &mut out);
        assert_eq!(out.samples, vec![0.5, -0.5]);

        // Muted: Post-fader goes silent, Pre-fader keeps the programme material.
        writer.push_samples(&[0.5, -0.5], 2, 48_000, 0.0, 8, 1);
        tap.read_snapshot(TapPoint::PreFader, 1, &mut out);
        assert_eq!(out.samples, vec![0.5, -0.5]);
        tap.read_snapshot(TapPoint::PostFader, 1, &mut out);
        assert_eq!(out.samples, vec![0.0, 0.0]);

        // A seek bumps the voice generation: the old frames must not be spliced in.
        writer.push_samples(&[0.1, 0.2], 2, 48_000, 0.5, 8, 2);
        tap.read_snapshot(TapPoint::PreFader, 64, &mut out);
        assert_eq!(out.samples, vec![0.1, 0.2]);
        tap.read_snapshot(TapPoint::PostFader, 64, &mut out);
        assert_eq!(out.samples, vec![0.05, 0.1]);

        writer.set_stream_state(TapStreamState::Silent);
        tap.read_snapshot(TapPoint::PreFader, 1, &mut out);
        assert_eq!(out.stream_state, TapStreamState::Silent);
    }

    #[test]
    fn tap_survives_stream_replacement_and_clears_stale_history() {
        let hub = Arc::new(AudioTapHub::new());
        let tap = AudioTap::new(Arc::clone(&hub));
        let _lease = tap.subscribe();
        let mut first = hub.install_stream();
        hub.set_stream_silent();
        first.begin_render();
        first.set_stream_state(TapStreamState::Active);
        first.push_samples(&[1.0, -1.0], 2, 48_000, 1.0, 8, 1);

        // The device stream is reopened: a fresh consumer takes over while the lease lives on.
        let mut second = hub.install_stream();
        first.set_stream_state(TapStreamState::Silent);
        first.push_samples(&[0.75, -0.75], 2, 48_000, 1.0, 8, 1);
        second.begin_render();
        second.set_stream_state(TapStreamState::Active);
        second.push_samples(&[0.25, -0.25], 2, 48_000, 1.0, 8, 1);

        let mut out = AudioTapSnapshot::default();
        tap.read_snapshot(TapPoint::PreFader, 64, &mut out);
        assert_eq!(out.samples, vec![0.25, -0.25]);
        assert_eq!(out.stream_state, TapStreamState::Active);
        assert_eq!(
            out.generation,
            (2u64 << 32) ^ 1,
            "the new stream's sequence identifies the generation"
        );
    }

    #[test]
    fn large_steady_state_audio_burst_paces_smoothly_across_display_frames() {
        let (tap, _lease, mut writer) = subscribed();
        writer.set_stream_state(TapStreamState::Active);
        // Initial burst seeds the stream.
        let seed = vec![0.1f32; 1024 * 2];
        writer.push_samples(&seed, 2, 48_000, 1.0, 8, 1);
        let mut out = AudioTapSnapshot::default();
        tap.read_snapshot(TapPoint::PreFader, 64, &mut out);
        assert_eq!(out.samples.len(), 64 * 2);

        // Steady-state 2048-frame burst (~42.7 ms): first read reveals an immediate slice,
        // then subsequent reads advance `seq` smoothly with elapsed wall time.
        let mut ramp = Vec::with_capacity(2048 * 2);
        for frame in 0..2048 {
            let v = frame as f32 / 2048.0;
            ramp.push(v);
            ramp.push(v);
        }
        writer.push_samples(&ramp, 2, 48_000, 1.0, 8, 1);
        tap.read_snapshot(TapPoint::PreFader, 64, &mut out);
        let first_seq = out.seq;
        let first_tail = *out.samples.last().unwrap();
        assert!(
            first_tail < 0.9,
            "large callback should pace rather than jumping straight to end: {first_tail}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        tap.read_snapshot(TapPoint::PreFader, 64, &mut out);
        assert!(
            out.seq > first_seq,
            "elapsed time must advance paced cursor and bump seq"
        );
        assert!(
            *out.samples.last().unwrap() > first_tail,
            "paced cursor must reveal later samples over time"
        );
    }

    #[test]
    fn hardware_playback_timestamp_holds_samples_until_audible_then_paces_smoothly() {
        let mut history = TapHistory::default();
        let rate = 48_000u32;
        let t0 = Instant::now();
        // Simulate a 60 ms hardware output latency (e.g. Bluetooth / OS default buffer + DAC).
        let play_at = t0 + Duration::from_millis(60);
        let mut ramp = Vec::with_capacity(2048 * 2);
        for frame in 0..2048 {
            let v = frame as f32 / 2048.0;
            ramp.push(v);
            ramp.push(v);
        }
        let pushed = history.push_block(
            None,
            &ramp,
            1.0,
            (2, rate),
            10,
            1,
            TapStreamState::Active,
            Some(play_at),
        );
        assert_eq!(pushed, 2048);

        // Before `play_at`, audio has not physically exited the speakers yet.
        history.advance_pacing(pushed, t0 + Duration::from_millis(20));
        assert_eq!(history.paced_frames, 0);

        // 10 ms after `play_at`, ~480 frames have become audible.
        let seq_before = history.seq;
        history.advance_pacing(0, play_at + Duration::from_millis(10));
        assert!(
            (460..=500).contains(&history.paced_frames),
            "expected ~480 audible frames, got {}",
            history.paced_frames
        );
        assert!(history.seq > seq_before);

        // 25 ms after `play_at`, ~1200 frames have become audible and cursor advances monotonically.
        let prev = history.paced_frames;
        let seq_mid = history.seq;
        history.advance_pacing(0, play_at + Duration::from_millis(25));
        assert!(history.paced_frames > prev && history.paced_frames < 2048);
        assert!(history.seq > seq_mid);

        // Latency clamp guarantees at least half of TAP_HISTORY_MAX_FRAMES remains behind the
        // audible playhead so an 8192-point FFT is never starved even at 96 kHz.
        let clamp_48k = TapWriter::clamp_sync_delay(Duration::from_secs(2), 48_000);
        assert!(clamp_48k <= MAX_TAP_SYNC_DELAY);
        let clamp_96k = TapWriter::clamp_sync_delay(Duration::from_secs(2), 96_000);
        let frames_96k = (clamp_96k.as_secs_f64() * 96_000.0).round() as usize;
        assert!(
            TAP_HISTORY_MAX_FRAMES - frames_96k >= 16_384,
            "96 kHz delay clamp must preserve >= 16384 frames behind playhead, got delay {clamp_96k:?}"
        );
    }

    #[test]
    fn pre_dsp_tap_tracks_separate_stream_and_defaults_to_pre_fader_when_absent() {
        let (tap, _lease, mut writer) = subscribed();
        writer.set_stream_state(TapStreamState::Active);
        let mut out = AudioTapSnapshot::default();

        // When pre_dsp is provided, PreDsp and PreFader diverge cleanly.
        writer.push_samples_with_pre_dsp_timed(
            Some(&[0.25, -0.25]),
            &[0.5, -0.5],
            2,
            48_000,
            0.5,
            9,
            1,
            None,
        );
        tap.read_snapshot(TapPoint::PreDsp, 8, &mut out);
        assert_eq!(out.samples, vec![0.25, -0.25]);
        tap.read_snapshot(TapPoint::PreFader, 8, &mut out);
        assert_eq!(out.samples, vec![0.5, -0.5]);
        tap.read_snapshot(TapPoint::PostFader, 8, &mut out);
        assert_eq!(out.samples, vec![0.25, -0.25]);

        // When pre_dsp is absent (e.g. BitPerfectRaw), PreDsp == PreFader.
        writer.push_samples(&[0.75, -0.75], 2, 48_000, 0.5, 9, 2);
        tap.read_snapshot(TapPoint::PreDsp, 8, &mut out);
        assert_eq!(out.samples, vec![0.75, -0.75]);
        tap.read_snapshot(TapPoint::PreFader, 8, &mut out);
        assert_eq!(out.samples, vec![0.75, -0.75]);
    }
}
