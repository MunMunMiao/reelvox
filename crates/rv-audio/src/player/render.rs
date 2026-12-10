//! The real-time side of playback: everything the device callback (or the headless drain) runs.
//!
//! [`RtOutput::render`] is the whole callback. It only pops samples from lock-free rings
//! (`rtrb`), reads atomics, and runs the fixed-size DSP block ([`DspStage`]). It never decodes,
//! reads files or pipes, takes a lock, blocks, or (de)allocates: every buffer is sized before the
//! voice reaches the callback, and anything that owns heap memory (a replaced voice, a ring left
//! behind by a seek) goes back over a ring to be freed on another thread. When a voice's ring runs
//! dry before the track ends, the callback outputs silence and counts one underrun.
//!
//! The engine side of these rings lives in [`super::output::OutputPort`] (voices) and
//! [`super::feed`] (samples, seek handoffs and EQ coefficients).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer, PushError};

use super::telemetry::GLOBAL_BUFFER_UNDERRUNS;
use crate::dsp::{
    BiquadEqBank, DEFAULT_SMOOTH_FRAMES, EqPlan, SmoothedGain, finalize_block_and_rms,
};
use crate::tap::{AudioTapHub, TapStreamState, TapWriter, next_tap_generation};

/// Maximum channel count whose DSP block is stored inline in [`DspStage`].
const INLINE_DSP_CHANNELS: usize = 8;

/// Samples processed per DSP pass (aligned down to whole frames; 512 stereo frames).
pub(super) const DSP_BLOCK_SAMPLES: usize = 1024;

/// Voices the engine may hand over before the renderer adopts them.
pub(super) const VOICE_INBOX_CAPACITY: usize = 8;

/// Voices the renderer can hand back for freeing; larger than the inbox so that adopting every
/// queued voice never finds this ring full.
const VOICE_RETIRED_CAPACITY: usize = 2 * VOICE_INBOX_CAPACITY;

/// Seek handoffs a voice holds before the renderer adopts them.
pub(super) const SWAP_CAPACITY: usize = 8;

/// Rings a voice can hand back after seeks; larger than [`SWAP_CAPACITY`] for the same reason.
pub(super) const RETIRED_RING_CAPACITY: usize = 2 * SWAP_CAPACITY;

/// Compiled EQ plans in flight to one voice. The renderer applies only the newest.
pub(super) const EQ_PLAN_CAPACITY: usize = 4;

/// State one voice shares between the engine (output thread), its feeder and the callback.
pub(super) struct PlaybackControl {
    /// Native voices seek in place by swapping in a new ring; FFmpeg voices reopen instead.
    pub(super) seekable: bool,
    pub(super) paused: AtomicBool,
    /// `(requested ring generation << 1) | ended`, so that ending the voice and requesting an
    /// in-place seek cannot both win: see [`Self::request_swap`] and [`Self::try_end`].
    state: AtomicU64,
    /// Output frames rendered since the start of the track (the playhead).
    pub(super) frame_position: AtomicU64,
    pub(super) channels: rodio::ChannelCount,
    pub(super) sample_rate: rodio::SampleRate,
}

impl PlaybackControl {
    pub(super) fn new(
        seekable: bool,
        paused: bool,
        frame_position: u64,
        channels: rodio::ChannelCount,
        sample_rate: rodio::SampleRate,
    ) -> Self {
        Self {
            seekable,
            paused: AtomicBool::new(paused),
            state: AtomicU64::new(0),
            frame_position: AtomicU64::new(frame_position),
            channels,
            sample_rate,
        }
    }

    pub(super) fn ended(&self) -> bool {
        self.state.load(Ordering::Acquire) & 1 == 1
    }

    /// Retires the voice: the renderer outputs silence for it from now on.
    pub(super) fn end(&self) {
        self.state.fetch_or(1, Ordering::AcqRel);
    }

    pub(super) fn position(&self) -> f64 {
        self.frame_position.load(Ordering::Relaxed) as f64 / f64::from(self.sample_rate.get())
    }

    /// Reserves the ring generation of an in-place seek. `None` once the voice has ended: the
    /// renderer reached the end of the track first, so the seek must reopen it instead.
    pub(super) fn request_swap(&self) -> Option<u64> {
        let mut current = self.state.load(Ordering::Acquire);
        loop {
            if current & 1 == 1 {
                return None;
            }
            let next = current + 2;
            match self.state.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(next >> 1),
                Err(observed) => current = observed,
            }
        }
    }

    /// Ends the voice at the end of the ring of `generation`, unless a newer ring was requested.
    /// Returns whether the voice has ended.
    pub(super) fn try_end(&self, generation: u64) -> bool {
        let playing = generation << 1;
        match self
            .state
            .compare_exchange(playing, playing | 1, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(current) => current & 1 == 1,
        }
    }
}

/// The reading end of a voice's PCM ring. The feeder drops its producer at the end of the track.
pub(super) struct RingReader {
    pcm: Consumer<f32>,
}

impl RingReader {
    pub(super) fn new(pcm: Consumer<f32>) -> Self {
        Self { pcm }
    }

    /// Whether the feeder reached the end of the track and every sample has been read.
    fn drained_at_end(&self) -> bool {
        if !self.pcm.is_abandoned() {
            return false;
        }
        // Pairs with the producer's drop so that its last pushes are visible (rtrb #114).
        fence(Ordering::Acquire);
        self.pcm.is_empty()
    }
}

/// ReplayGain settings a seek re-reads, as a fresh decoder chain would.
#[derive(Debug, Clone, Copy)]
pub(super) struct SwapGain {
    pub(super) preamp: Option<f32>,
    pub(super) limit_peaks: bool,
}

/// A prefilled ring that replaces a voice's ring on an in-place seek.
pub(super) struct RingSwap {
    pub(super) generation: u64,
    pub(super) ring: RingReader,
    pub(super) start_frame: u64,
    pub(super) gain: SwapGain,
}

/// Fixed-size DSP block: ReplayGain preamp, live EQ, optional peak limiting, and the RMS tap.
pub(super) struct DspStage {
    eq: BiquadEqBank,
    preamp: Option<f32>,
    limit_peaks: bool,
    rms: Arc<AtomicU64>,
    block_rms: f64,
    block_inline: [f32; DSP_BLOCK_SAMPLES],
    pub(super) block_overflow: Vec<f32>,
    capacity: usize,
    pos: usize,
    filled: usize,
    channels: usize,
}

impl DspStage {
    pub(super) fn new(
        eq: BiquadEqBank,
        preamp: Option<f32>,
        limit_peaks: bool,
        rms: Arc<AtomicU64>,
        channels: usize,
    ) -> Self {
        let channels = channels.max(1);
        let (capacity, block_overflow) = if channels <= INLINE_DSP_CHANNELS {
            (
                ((DSP_BLOCK_SAMPLES / channels).max(1)) * channels,
                Vec::new(),
            )
        } else {
            let capacity = 512 * channels;
            (capacity, vec![0.0; capacity])
        };
        Self {
            eq,
            preamp: preamp.filter(|gain| gain.is_finite()),
            limit_peaks,
            rms,
            block_rms: 0.0,
            block_inline: [0.0; DSP_BLOCK_SAMPLES],
            block_overflow,
            capacity,
            pos: 0,
            filled: 0,
            channels,
        }
    }

    pub(super) fn channels(&self) -> usize {
        self.channels
    }

    pub(super) fn is_drained(&self) -> bool {
        self.pos >= self.filled
    }

    /// The whole block buffer, for the next input. Only meaningful once drained.
    pub(super) fn input(&mut self) -> &mut [f32] {
        let capacity = self.capacity;
        if self.block_overflow.is_empty() {
            &mut self.block_inline[..capacity]
        } else {
            &mut self.block_overflow[..capacity]
        }
    }

    /// Processes the first `len` samples of [`Self::input`] in place (`len` is whole frames).
    pub(super) fn commit(&mut self, len: usize) {
        let preamp = self.preamp;
        let limit_peaks = self.limit_peaks;
        let eq_bypassed = self.eq.is_bypassed();
        let block = if self.block_overflow.is_empty() {
            &mut self.block_inline[..len]
        } else {
            &mut self.block_overflow[..len]
        };
        self.block_rms = if eq_bypassed {
            finalize_block_and_rms(block, preamp, limit_peaks)
        } else {
            // ReplayGain matches FFmpeg `-af volume={db}dB`: linear gain before EQ and the RMS tap.
            if let Some(gain) = preamp.filter(|gain| (*gain - 1.0).abs() > 1.0e-7) {
                for sample in block.iter_mut() {
                    *sample *= gain;
                }
            }
            self.eq.process_block(block);
            finalize_block_and_rms(block, None, limit_peaks)
        };
        self.filled = len;
        self.pos = 0;
    }

    /// The processed samples not yet consumed.
    pub(super) fn pending(&self) -> &[f32] {
        if self.block_overflow.is_empty() {
            &self.block_inline[self.pos..self.filled]
        } else {
            &self.block_overflow[self.pos..self.filled]
        }
    }

    /// Marks `samples` consumed; publishes the block's RMS once all of it was.
    pub(super) fn consume(&mut self, samples: usize) {
        self.pos += samples;
        if self.pos >= self.filled && self.filled > 0 {
            self.rms.store(self.block_rms.to_bits(), Ordering::Relaxed);
        }
    }

    pub(super) fn apply_plan(&mut self, plan: &EqPlan) {
        self.eq.apply_plan(plan);
    }

    /// Drops the processed block and the filter memory: the next sample starts a new position.
    fn restart(&mut self, gain: SwapGain) {
        self.preamp = gain.preamp.filter(|preamp| preamp.is_finite());
        self.limit_peaks = gain.limit_peaks;
        self.pos = 0;
        self.filled = 0;
        self.block_rms = 0.0;
        self.eq.reset();
        self.rms.store(0.0f64.to_bits(), Ordering::Relaxed);
    }
}

/// The callback-side half of one playing track.
pub(super) struct Voice {
    control: Arc<PlaybackControl>,
    ring: RingReader,
    swaps: Consumer<RingSwap>,
    retired_rings: Producer<RingReader>,
    eq_plans: Consumer<EqPlan>,
    dsp: DspStage,
    gain_bits: Arc<AtomicU32>,
    gain_smoother: SmoothedGain,
    underruns: Arc<AtomicU64>,
    generation: u64,
    voice_id: u64,
    /// Bumped when a new voice or a seek ring arrives, so the tap flushes stale samples.
    tap_generation: u64,
    /// Whether a sample has been rendered: before the first one an empty ring is a slow start
    /// (FFmpeg still launching), not an underrun.
    started: bool,
}

/// Engine-side ends of a voice's rings, returned by [`Voice::new`].
pub(super) struct VoiceRings {
    pub(super) swaps: Producer<RingSwap>,
    pub(super) retired_rings: Consumer<RingReader>,
    pub(super) eq_plans: Producer<EqPlan>,
}

impl Voice {
    pub(super) fn new(
        control: Arc<PlaybackControl>,
        ring: RingReader,
        dsp: DspStage,
        gain_bits: Arc<AtomicU32>,
        underruns: Arc<AtomicU64>,
        voice_id: u64,
    ) -> (Box<Self>, VoiceRings) {
        let (swaps_tx, swaps) = rtrb::RingBuffer::new(SWAP_CAPACITY);
        let (retired_rings, retired_rx) = rtrb::RingBuffer::new(RETIRED_RING_CAPACITY);
        let (eq_tx, eq_plans) = rtrb::RingBuffer::new(EQ_PLAN_CAPACITY);
        let initial_gain = f32::from_bits(gain_bits.load(Ordering::Relaxed));
        let voice = Box::new(Self {
            control,
            ring,
            swaps,
            retired_rings,
            eq_plans,
            dsp,
            gain_bits,
            gain_smoother: SmoothedGain::new(initial_gain, DEFAULT_SMOOTH_FRAMES),
            underruns,
            generation: 0,
            voice_id,
            tap_generation: next_tap_generation(),
            started: false,
        });
        (
            voice,
            VoiceRings {
                swaps: swaps_tx,
                retired_rings: retired_rx,
                eq_plans: eq_tx,
            },
        )
    }

    pub(super) fn channels(&self) -> usize {
        self.dsp.channels()
    }

    pub(super) fn sample_rate(&self) -> u32 {
        self.control.sample_rate.get()
    }

    /// Switches to the newest ring an in-place seek handed over, if any.
    fn adopt_swaps(&mut self) {
        let mut adopted = None;
        while self.retired_rings.slots() > 0 {
            let Ok(swap) = self.swaps.pop() else {
                break;
            };
            let previous = std::mem::replace(&mut self.ring, swap.ring);
            hand_back(&mut self.retired_rings, previous);
            self.generation = swap.generation;
            self.control
                .frame_position
                .store(swap.start_frame, Ordering::Relaxed);
            adopted = Some(swap.gain);
        }
        if let Some(gain) = adopted {
            self.dsp.restart(gain);
            self.tap_generation = next_tap_generation();
        }
    }

    fn apply_newest_eq_plan(&mut self) {
        let mut newest = None;
        while let Ok(plan) = self.eq_plans.pop() {
            newest = Some(plan);
        }
        if let Some(plan) = newest {
            self.dsp.apply_plan(&plan);
        }
    }

    /// Refills the DSP block from the ring. `false` when the ring has no whole frame.
    fn refill(&mut self) -> bool {
        self.apply_newest_eq_plan();
        let channels = self.dsp.channels();
        let available = (self.ring.pcm.slots() / channels) * channels;
        let input = self.dsp.input();
        let wanted = available.min(input.len());
        if wanted == 0 {
            return false;
        }
        let (read, _) = self.ring.pcm.pop_partial_slice(&mut input[..wanted]);
        let read = read.len();
        self.dsp.commit(read);
        read > 0
    }

    /// Renders whole frames into `out`; a trailing partial frame is left silent. The optional tap
    /// writer receives the Pre-fader samples and the gain in force, allocation- and lock-free.
    #[cfg(test)]
    pub(super) fn render(&mut self, out: &mut [f32], tap: Option<&mut TapWriter>) {
        self.render_with_delay(out, tap, Duration::ZERO);
    }

    pub(super) fn render_with_delay(
        &mut self,
        out: &mut [f32],
        mut tap: Option<&mut TapWriter>,
        output_delay: Duration,
    ) {
        self.adopt_swaps();
        let channels = self.dsp.channels();
        let frames_len = (out.len() / channels) * channels;
        out[frames_len..].fill(0.0);
        let out = &mut out[..frames_len];
        let target_gain = f32::from_bits(self.gain_bits.load(Ordering::Relaxed));
        if self.control.ended() || self.control.paused.load(Ordering::Acquire) {
            self.gain_smoother.set_immediate(target_gain);
            out.fill(0.0);
            if let Some(writer) = tap.as_deref_mut() {
                writer.set_stream_state(TapStreamState::Silent);
            }
            return;
        }
        if !self.started {
            self.gain_smoother.set_immediate(target_gain);
        } else {
            self.gain_smoother.set_target(target_gain);
        }
        let sample_rate = self.sample_rate();
        let clamped_delay = TapWriter::clamp_sync_delay(output_delay, sample_rate);
        let base_play_at =
            if !clamped_delay.is_zero() && tap.as_deref().is_some_and(TapWriter::has_consumers) {
                Some(Instant::now() + clamped_delay)
            } else {
                None
            };
        let rate = u64::from(sample_rate.max(1));
        let mut written = 0;
        while written < out.len() {
            if self.dsp.is_drained() && !self.refill() {
                if self.ring.drained_at_end() {
                    // Ends here unless a seek already asked for a new ring.
                    self.control.try_end(self.generation);
                } else if self.started {
                    self.underruns.fetch_add(1, Ordering::Relaxed);
                    GLOBAL_BUFFER_UNDERRUNS.fetch_add(1, Ordering::Relaxed);
                }
                out[written..].fill(0.0);
                if let Some(writer) = tap.as_deref_mut() {
                    writer.set_stream_state(TapStreamState::Silent);
                }
                return;
            }
            let pending = self.dsp.pending();
            let take = pending.len().min(out.len() - written);
            let target = &mut out[written..written + take];
            self.gain_smoother
                .apply_copy(target, &pending[..take], channels);
            if let Some(writer) = tap.as_deref_mut() {
                writer.set_stream_state(TapStreamState::Active);
                let chunk_play_at = base_play_at.map(|base| {
                    let offset_frames = (written / channels) as u64;
                    base + Duration::from_nanos(offset_frames.saturating_mul(1_000_000_000) / rate)
                });
                writer.push_samples_timed(
                    &pending[..take],
                    channels,
                    sample_rate,
                    self.gain_smoother.current(),
                    self.voice_id,
                    self.tap_generation,
                    chunk_play_at,
                );
            }
            self.dsp.consume(take);
            self.control
                .frame_position
                .fetch_add((take / channels) as u64, Ordering::Relaxed);
            self.started = true;
            written += take;
        }
    }
}

/// Pushes into a ring that the caller checked has a free slot.
fn hand_back<T>(ring: &mut Producer<T>, value: T) {
    if let Err(PushError::Full(value)) = ring.push(value) {
        // Unreachable: the caller checked for room. Leaking is better than freeing here.
        std::mem::forget(value);
    }
}

/// The callback's state: the voice being played and the rings that exchange voices with the
/// engine. Owned by the cpal callback closure or the headless drain thread.
pub(super) struct RtOutput {
    voice: Option<Box<Voice>>,
    inbox: Consumer<Box<Voice>>,
    retired: Producer<Box<Voice>>,
    tap: Option<TapWriter>,
}

/// The engine's ends of an [`RtOutput`]'s rings.
pub(super) struct VoiceRingEnds {
    pub(super) inbox: Producer<Box<Voice>>,
    pub(super) retired: Consumer<Box<Voice>>,
}

/// Builds a renderer for one stream. `tap_hub` installs a fresh consumer for that stream, so the
/// mounted leases keep receiving blocks across a device reopen.
pub(super) fn rt_output(tap_hub: Option<&Arc<AudioTapHub>>) -> (VoiceRingEnds, RtOutput) {
    let (inbox_tx, inbox) = rtrb::RingBuffer::new(VOICE_INBOX_CAPACITY);
    let (retired, retired_rx) = rtrb::RingBuffer::new(VOICE_RETIRED_CAPACITY);
    (
        VoiceRingEnds {
            inbox: inbox_tx,
            retired: retired_rx,
        },
        RtOutput {
            voice: None,
            inbox,
            retired,
            tap: tap_hub.map(|hub| hub.install_stream()),
        },
    )
}

impl RtOutput {
    /// Switches to the newest voice the engine handed over. Replaced voices go back to the
    /// engine to be freed there.
    pub(super) fn adopt(&mut self) {
        while self.retired.slots() > 0 {
            let Ok(next) = self.inbox.pop() else {
                break;
            };
            if let Some(previous) = self.voice.replace(next) {
                hand_back(&mut self.retired, previous);
            }
        }
    }

    /// `(channels, sample rate)` of the voice being played.
    pub(super) fn format(&self) -> Option<(usize, u32)> {
        self.voice
            .as_ref()
            .map(|voice| (voice.channels(), voice.sample_rate()))
    }

    /// The device callback: fills `out` (interleaved, whole frames) with the current voice, or
    /// silence.
    pub(super) fn render(&mut self, out: &mut [f32]) {
        self.render_with_delay(out, Duration::ZERO);
    }

    /// Renders one device callback period with the OS-reported output latency to the hardware DAC.
    pub(super) fn render_with_delay(&mut self, out: &mut [f32], output_delay: Duration) {
        self.adopt();
        if let Some(tap) = &mut self.tap {
            tap.begin_render();
        }
        match self.voice.as_mut() {
            Some(voice) => voice.render_with_delay(out, self.tap.as_mut(), output_delay),
            None => out.fill(0.0),
        }
    }
}
