//! The real-time side of playback: everything the device callback (or the headless drain) runs.
//!
//! [`RtOutput::render`] and its typed variants pop `f64` samples from lock-free rings (`rtrb`),
//! read atomics, run the 64-bit `f64` [`DspStage`] (ordered `DspNodeChain` or legacy EQ/ReplayGain),
//! blend seamless `Crossfade` / `Automix` voice overlaps, downsample to `f32` for [`TapWriter`]
//! only when an [`AudioTapLease`](crate::AudioTapLease) is mounted, apply 64-bit gain smoothing,
//! and quantize/dither directly into the target hardware buffer. Zero heap allocations, zero locks,
//! and zero syscalls occur on the callback.

use std::f64::consts::{FRAC_PI_2, TAU};
use std::num::{NonZeroU16, NonZeroU32};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering, fence};
use std::time::{Duration, Instant};

use cpal::Sample as _;
use rtrb::{Consumer, Producer, PushError};
use rv_core::DitherMode;
use rv_dsp::{
    BiquadEqBank, DEFAULT_SMOOTH_FRAMES, DitherQuantizer, DspNodeChain, EqPlan, INLINE_CHANNELS,
    SmoothedGainF64, compute_pcm_rms_f64, finalize_block_and_rms_f64,
};

use super::dsp_chain::{CallbackDspPlan, SharedDspMeters};
use super::telemetry::GLOBAL_BUFFER_UNDERRUNS;
use crate::tap::{AudioTapHub, TapStreamState, TapWriter, next_tap_generation};

/// Samples processed per DSP pass (aligned down to whole frames; 512 stereo frames).
pub(super) const DSP_BLOCK_SAMPLES: usize = 1024;

/// Voices the engine may hand over before the renderer adopts them.
pub(super) const VOICE_INBOX_CAPACITY: usize = 8;

/// Voices the renderer can hand back for freeing; larger than the inbox so adopting queued
/// voices, retiring `fading_out`, and retiring `pending_gapless` never finds this ring full.
const VOICE_RETIRED_CAPACITY: usize = 2 * VOICE_INBOX_CAPACITY + 6;

/// Seek handoffs a voice holds before the renderer adopts them.
pub(super) const SWAP_CAPACITY: usize = 8;

/// Rings a voice can hand back after seeks; larger than [`SWAP_CAPACITY`] for the same reason.
pub(super) const RETIRED_RING_CAPACITY: usize = 2 * SWAP_CAPACITY;

/// Compiled EQ plans in flight to one voice. The renderer applies only the newest.
pub(super) const EQ_PLAN_CAPACITY: usize = 4;

/// Compiled callback DSP plans in flight to one voice. The renderer applies only the newest.
pub(super) const DSP_PLAN_CAPACITY: usize = 8;

/// Retired `Box<DspNodeChain>` allocations handed back to the feeder thread for off-RT `drop`.
pub(super) const RETIRED_DSP_CHAIN_CAPACITY: usize = 2 * DSP_PLAN_CAPACITY + 4;

/// Protocol-specific hardware silence pattern emitted on `BitPerfectRaw` voices during switch
/// delays, pause, underrun, or idle stream tail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::player) enum RawSilenceProtocol {
    /// Zeroed integer PCM words (`0x0000_0000`).
    PcmZero,
    /// Native 1-bit DSD zero-DC idle byte pattern (`0x6969_6969`).
    NativeDsd0x69,
    /// DSD over PCM (DoP v1.1) alternating `0x05`/`0xFA` markers with `0x6969` DSD silence.
    DopAlternating0x05Fa0x69 { msb_aligned_in_32: bool },
}

/// Hardware wire encoding used when copying `u32` `BitPerfectRaw` words into driver DMA buffers.
#[cfg(any(target_os = "windows", target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::player) enum RawWireEncoding {
    /// 4 bytes per sample, little-endian `u32` (WASAPI/ALSA `S32_LE`, 24-in-32 MSB/LSB, DSDU32_LE).
    Le32,
    /// 4 bytes per sample, big-endian `u32` (ALSA `DSDU32_BE`).
    #[cfg(any(target_os = "linux", test))]
    Be32,
    /// 3 bytes per sample, packed 24-bit little-endian from top 24 bits `[1..4]` (ALSA `S24_3LE`, WASAPI 24/24).
    Packed24Msb,
    /// 2 bytes per sample, little-endian from top 16 bits (16-bit PCM).
    Int16Top,
    /// 2 bytes per sample, little-endian from low 16 bits (ALSA `DSDU16_LE`).
    #[cfg(any(target_os = "linux", test))]
    Le16Low,
    /// 2 bytes per sample, big-endian from low 16 bits (ALSA `DSDU16_BE`).
    #[cfg(any(target_os = "linux", test))]
    Be16Low,
}

#[cfg(any(target_os = "windows", target_os = "linux", test))]
impl RawWireEncoding {
    #[inline]
    pub(in crate::player) const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Le32 => 4,
            #[cfg(any(target_os = "linux", test))]
            Self::Be32 => 4,
            Self::Packed24Msb => 3,
            Self::Int16Top => 2,
            #[cfg(any(target_os = "linux", test))]
            Self::Le16Low | Self::Be16Low => 2,
        }
    }
}

/// Overlap curve & spectral transition style for `SeamlessMode::Crossfade` and `Automix`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CrossfadeCurve {
    /// Equal-power cosine/sine overlap (`SeamlessMode::Crossfade`).
    EqualPower,
    /// Basic smart overlap (`AutomixStyle::Basic`).
    AutomixBasic,
    /// 220 Hz bass-swap + equal-power mid/high blend (`AutomixStyle::Multiband`).
    AutomixMultiband,
    /// Exponential low-pass outgoing + high-pass incoming sweep (`AutomixStyle::FilterSweep`).
    AutomixFilterSweep,
}

/// How a new voice replaces or chains onto the currently playing voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VoiceHandoff {
    Immediate,
    GaplessAfterCurrent,
    Crossfade {
        /// Output frame index on the outgoing voice at which overlap begins (or earlier if the
        /// outgoing voice reaches `feeder_eof` with `<= overlap_frames` remaining).
        trigger_at_frame: u64,
        /// Duration of the overlap in device output frames (`>= 1`).
        overlap_frames: u64,
        curve: CrossfadeCurve,
    },
}

impl VoiceHandoff {
    #[inline]
    pub(super) const fn is_chained(self) -> bool {
        matches!(self, Self::GaplessAfterCurrent | Self::Crossfade { .. })
    }
}

/// Voice plus handoff policy sent from `OutputPort` into `RtOutput`.
pub(super) struct VoiceSubmission {
    pub(super) voice: Box<Voice>,
    pub(super) handoff: VoiceHandoff,
    pub(super) gapless_epoch: u64,
}

#[inline]
pub(super) const fn encode_dither_mode(mode: DitherMode) -> u8 {
    match mode {
        DitherMode::Off => 0,
        DitherMode::Tpdf => 1,
        DitherMode::Shibata => 2,
    }
}

#[inline]
pub(super) const fn decode_dither_mode(raw: u8) -> DitherMode {
    match raw {
        0 => DitherMode::Off,
        2 => DitherMode::Shibata,
        _ => DitherMode::Tpdf,
    }
}

/// State one voice shares between the engine (output thread), its feeder and the callback.
pub(super) struct PlaybackControl {
    /// Native / cached voices seek in place by swapping in a new ring; FFmpeg voices reopen instead.
    pub(super) seekable: bool,
    pub(super) paused: AtomicBool,
    /// Set by the feeder (or prefill) once the decoder hits EOF while buffered frames may remain.
    pub(super) feeder_eof: AtomicBool,
    /// `(requested ring generation << 1) | ended`, so that ending the voice and requesting an
    /// in-place seek cannot both win: see [`Self::request_swap`] and [`Self::try_end`].
    state: AtomicU64,
    /// Output frames rendered since the start of the track (scaled by `tempo_bits` into track time).
    pub(super) frame_position: AtomicU64,
    /// Effective tempo factor (`f64` bits; `1.0` normal, `0.75` for `0.75x` WSOLA, etc.).
    tempo_bits: AtomicU64,
    pub(super) channels: NonZeroU16,
    pub(super) sample_rate: NonZeroU32,
}

impl PlaybackControl {
    pub(super) fn new(
        seekable: bool,
        paused: bool,
        frame_position: u64,
        channels: NonZeroU16,
        sample_rate: NonZeroU32,
    ) -> Self {
        Self::with_tempo(seekable, paused, frame_position, 1.0, channels, sample_rate)
    }

    pub(super) fn with_tempo(
        seekable: bool,
        paused: bool,
        frame_position: u64,
        tempo: f64,
        channels: NonZeroU16,
        sample_rate: NonZeroU32,
    ) -> Self {
        let clean_tempo = sanitize_tempo(tempo);
        Self {
            seekable,
            paused: AtomicBool::new(paused),
            feeder_eof: AtomicBool::new(false),
            state: AtomicU64::new(0),
            frame_position: AtomicU64::new(frame_position),
            tempo_bits: AtomicU64::new(clean_tempo.to_bits()),
            channels,
            sample_rate,
        }
    }

    #[inline]
    pub(super) fn start_frame_for_seconds(seconds: f64, sample_rate: u32, tempo: f64) -> u64 {
        let t = sanitize_tempo(tempo);
        ((seconds.max(0.0) * f64::from(sample_rate.max(1))) / t)
            .round()
            .max(0.0) as u64
    }

    #[inline]
    pub(super) fn set_tempo(&self, tempo: f64) {
        self.tempo_bits
            .store(sanitize_tempo(tempo).to_bits(), Ordering::Release);
    }

    #[inline]
    pub(super) fn tempo(&self) -> f64 {
        sanitize_tempo(f64::from_bits(self.tempo_bits.load(Ordering::Acquire)))
    }

    pub(super) fn ended(&self) -> bool {
        self.state.load(Ordering::Acquire) & 1 == 1
    }

    #[cfg(test)]
    pub(super) fn swap_generation(&self) -> u64 {
        self.state.load(Ordering::Acquire) >> 1
    }

    /// Retires the voice: the renderer outputs silence for it from now on.
    pub(super) fn end(&self) {
        self.state.fetch_or(1, Ordering::AcqRel);
    }

    pub(super) fn position(&self) -> f64 {
        (self.frame_position.load(Ordering::Relaxed) as f64 / f64::from(self.sample_rate.get()))
            * self.tempo()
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

#[inline]
fn sanitize_tempo(tempo: f64) -> f64 {
    if tempo.is_finite() && tempo > 0.05 {
        tempo.clamp(0.125, 8.0)
    } else {
        1.0
    }
}

/// The reading end of a voice's `f64` PCM ring (plus optional paired `f32` `PreDsp` tap ring when
/// a feeder-level `DspNodeChain` is active). The feeder drops its producer at track EOF.
pub(super) struct RingReader {
    pcm: Consumer<f64>,
    pre_dsp_f32: Option<Consumer<f32>>,
}

impl RingReader {
    #[cfg(test)]
    pub(super) fn new(pcm: Consumer<f64>) -> Self {
        Self {
            pcm,
            pre_dsp_f32: None,
        }
    }

    pub(super) fn with_pre_dsp(pcm: Consumer<f64>, pre_dsp_f32: Option<Consumer<f32>>) -> Self {
        Self { pcm, pre_dsp_f32 }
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
    pub(super) preamp: Option<f64>,
    pub(super) limit_peaks: bool,
}

/// A prefilled ring that replaces a voice's ring on an in-place seek.
pub(super) struct RingSwap {
    pub(super) generation: u64,
    pub(super) ring: RingReader,
    pub(super) start_frame: u64,
    pub(super) gain: SwapGain,
}

/// Reading end of a bit-perfect `u32` hardware word ring plus its paired read-only `f32`
/// visualizer tap ring. Dropping `RawRingReader` off-RT retires both rings cleanly.
pub(in crate::player) struct RawRingReader {
    pub(in crate::player) words: Consumer<u32>,
    pub(in crate::player) tap_f32: Option<Consumer<f32>>,
}

impl RawRingReader {
    pub(in crate::player) fn new(words: Consumer<u32>, tap_f32: Option<Consumer<f32>>) -> Self {
        Self { words, tap_f32 }
    }

    fn drained_at_end(&self) -> bool {
        if !self.words.is_abandoned() {
            return false;
        }
        fence(Ordering::Acquire);
        self.words.is_empty()
    }
}

/// A prefilled `u32` word ring that replaces a `BitPerfectRaw` voice's ring on an in-place seek.
pub(in crate::player) struct RawRingSwap {
    pub(in crate::player) generation: u64,
    pub(in crate::player) ring: RawRingReader,
    pub(in crate::player) start_frame: u64,
}

/// Fixed-size 64-bit `f64` DSP block: ordered UI v2 `DspNodeChain` (or legacy ReplayGain + EQ),
/// 128-frame click-free chain transition crossfade, clipping monitor, RMS, and `PreDsp` /
/// `Post-DSP` tap downcast scratch.
pub(super) struct DspStage {
    eq: BiquadEqBank,
    preamp: Option<f64>,
    limit_peaks: bool,
    curr_workspace_active: bool,
    curr_chain: Option<Box<DspNodeChain>>,
    prev_workspace_active: bool,
    prev_chain: Option<Box<DspNodeChain>>,
    dsp_meters: Option<Arc<SharedDspMeters>>,
    crossfade_frames_left: u32,
    crossfade_total_frames: u32,
    clipping_detected: Arc<AtomicBool>,
    rms: Arc<AtomicU64>,
    block_rms: f64,
    has_external_pre_dsp: bool,
    block_inline: [f64; DSP_BLOCK_SAMPLES],
    pub(super) block_overflow: Vec<f64>,
    pre_dsp_inline: [f64; DSP_BLOCK_SAMPLES],
    pre_dsp_overflow: Vec<f64>,
    prev_inline: [f64; DSP_BLOCK_SAMPLES],
    prev_overflow: Vec<f64>,
    tap_inline: [f32; DSP_BLOCK_SAMPLES],
    tap_overflow: Vec<f32>,
    pre_tap_inline: [f32; DSP_BLOCK_SAMPLES],
    pre_tap_overflow: Vec<f32>,
    capacity: usize,
    pos: usize,
    filled: usize,
    channels: usize,
}

impl DspStage {
    pub(super) fn new(
        eq: BiquadEqBank,
        preamp: Option<f64>,
        limit_peaks: bool,
        rms: Arc<AtomicU64>,
        channels: usize,
    ) -> Self {
        Self::with_workspace(
            eq,
            preamp,
            limit_peaks,
            rms,
            channels,
            48_000,
            Arc::new(AtomicBool::new(false)),
            None,
            None,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "constructed off-RT once per voice with pre-allocated scratch arrays"
    )]
    pub(super) fn with_workspace(
        eq: BiquadEqBank,
        preamp: Option<f64>,
        limit_peaks: bool,
        rms: Arc<AtomicU64>,
        channels: usize,
        _sample_rate: u32,
        clipping_detected: Arc<AtomicBool>,
        dsp_meters: Option<Arc<SharedDspMeters>>,
        initial_plan: Option<CallbackDspPlan>,
    ) -> Self {
        let channels = channels.max(1);
        let (
            capacity,
            block_overflow,
            pre_dsp_overflow,
            prev_overflow,
            tap_overflow,
            pre_tap_overflow,
        ) = if channels <= INLINE_CHANNELS {
            (
                ((DSP_BLOCK_SAMPLES / channels).max(1)) * channels,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
        } else {
            let capacity = 512 * channels;
            (
                capacity,
                vec![0.0; capacity],
                vec![0.0; capacity],
                vec![0.0; capacity],
                vec![0.0; capacity],
                vec![0.0; capacity],
            )
        };
        let (curr_workspace_active, curr_chain) = match initial_plan {
            Some(plan) => (plan.workspace_active, plan.chain),
            None => (false, None),
        };
        Self {
            eq,
            preamp: preamp.filter(|gain| gain.is_finite()),
            limit_peaks,
            curr_workspace_active,
            curr_chain,
            prev_workspace_active: false,
            prev_chain: None,
            dsp_meters,
            crossfade_frames_left: 0,
            crossfade_total_frames: DEFAULT_SMOOTH_FRAMES,
            clipping_detected,
            rms,
            block_rms: 0.0,
            has_external_pre_dsp: false,
            block_inline: [0.0; DSP_BLOCK_SAMPLES],
            block_overflow,
            pre_dsp_inline: [0.0; DSP_BLOCK_SAMPLES],
            pre_dsp_overflow,
            prev_inline: [0.0; DSP_BLOCK_SAMPLES],
            prev_overflow,
            tap_inline: [0.0; DSP_BLOCK_SAMPLES],
            tap_overflow,
            pre_tap_inline: [0.0; DSP_BLOCK_SAMPLES],
            pre_tap_overflow,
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
    pub(super) fn input(&mut self) -> &mut [f64] {
        let capacity = self.capacity;
        if self.block_overflow.is_empty() {
            &mut self.block_inline[..capacity]
        } else {
            &mut self.block_overflow[..capacity]
        }
    }

    /// Direct `f32` pre-DSP tap buffer filled when a feeder-level `DspNodeChain` is active.
    pub(super) fn pre_tap_input(&mut self, len: usize) -> &mut [f32] {
        let cap = len.min(self.capacity);
        if self.block_overflow.is_empty() {
            &mut self.pre_tap_inline[..cap]
        } else {
            &mut self.pre_tap_overflow[..cap]
        }
    }

    fn process_workspace_chain(
        chain_opt: Option<&mut Box<DspNodeChain>>,
        meters: Option<&Arc<SharedDspMeters>>,
        block: &mut [f64],
        clipping_hit: &mut bool,
    ) {
        if let Some(chain) = chain_opt {
            chain.process_fixed_inplace_f64(block);
            if let Some(m) = meters {
                m.publish_from_chain(chain);
            }
        }
        for sample in block.iter_mut() {
            let s = if sample.is_finite() { *sample } else { 0.0 };
            if s.abs() > 1.0 {
                *clipping_hit = true;
            }
            *sample = if s.abs() >= 1.0e-30 { s } else { 0.0 };
        }
    }

    fn process_legacy_chain(
        eq: &mut BiquadEqBank,
        preamp: Option<f64>,
        limit_peaks: bool,
        block: &mut [f64],
        clipping_hit: &mut bool,
    ) {
        if let Some(gain) = preamp.filter(|gain| (*gain - 1.0).abs() > 1.0e-12) {
            for sample in block.iter_mut() {
                *sample *= gain;
            }
        }
        if !eq.is_bypassed() {
            eq.process_block_f64(block);
        }
        for sample in block.iter() {
            if !sample.is_finite() || sample.abs() > 1.0 {
                *clipping_hit = true;
                break;
            }
        }
        let _ = finalize_block_and_rms_f64(block, None, limit_peaks);
    }

    /// Processes the first `len` samples of [`Self::input`] in place (`len` is whole frames).
    /// Zero heap allocations.
    pub(super) fn commit(&mut self, len: usize) {
        self.commit_with_pre_dsp(len, false);
    }

    /// Processes the first `len` samples of [`Self::input`] in place (`len` is whole frames),
    /// preserving any external `PreDsp` tap samples when `has_external_pre_dsp` is `true`.
    /// Zero heap allocations.
    pub(super) fn commit_with_pre_dsp(&mut self, len: usize, has_external_pre_dsp: bool) {
        let channels = self.channels;
        let len = (len / channels) * channels;
        self.has_external_pre_dsp = has_external_pre_dsp;
        if len == 0 {
            self.filled = 0;
            self.pos = 0;
            self.block_rms = 0.0;
            return;
        }
        let (block, pre_dsp, prev_buf) = if self.block_overflow.is_empty() {
            (
                &mut self.block_inline[..len],
                &mut self.pre_dsp_inline[..len],
                &mut self.prev_inline[..len],
            )
        } else {
            (
                &mut self.block_overflow[..len],
                &mut self.pre_dsp_overflow[..len],
                &mut self.prev_overflow[..len],
            )
        };

        // Snapshot PreDsp samples before callback-stage DSP touches `block`.
        pre_dsp.copy_from_slice(block);

        let mut clipping_hit = false;
        if self.crossfade_frames_left > 0 {
            prev_buf.copy_from_slice(pre_dsp);
            if self.prev_workspace_active {
                Self::process_workspace_chain(
                    self.prev_chain.as_mut(),
                    None,
                    prev_buf,
                    &mut clipping_hit,
                );
            } else {
                Self::process_legacy_chain(
                    &mut self.eq,
                    self.preamp,
                    self.limit_peaks,
                    prev_buf,
                    &mut clipping_hit,
                );
            }

            if self.curr_workspace_active {
                Self::process_workspace_chain(
                    self.curr_chain.as_mut(),
                    self.dsp_meters.as_ref(),
                    block,
                    &mut clipping_hit,
                );
            } else {
                Self::process_legacy_chain(
                    &mut self.eq,
                    self.preamp,
                    self.limit_peaks,
                    block,
                    &mut clipping_hit,
                );
            }

            let frames = len / channels;
            let total = self.crossfade_total_frames.max(1);
            for frame in 0..frames {
                if self.crossfade_frames_left == 0 {
                    break;
                }
                let done = total - self.crossfade_frames_left + 1;
                let alpha = f64::from(done) / f64::from(total);
                let inv = 1.0 - alpha;
                let base = frame * channels;
                for c in 0..channels {
                    block[base + c] = prev_buf[base + c].mul_add(inv, block[base + c] * alpha);
                }
                self.crossfade_frames_left -= 1;
            }
            self.block_rms = compute_pcm_rms_f64(block);
        } else if self.curr_workspace_active {
            Self::process_workspace_chain(
                self.curr_chain.as_mut(),
                self.dsp_meters.as_ref(),
                block,
                &mut clipping_hit,
            );
            self.block_rms = compute_pcm_rms_f64(block);
        } else {
            let eq_bypassed = self.eq.is_bypassed();
            self.block_rms = if eq_bypassed {
                if let Some(gain) = self.preamp.filter(|gain| (*gain - 1.0).abs() > 1.0e-12) {
                    for sample in block.iter_mut() {
                        *sample *= gain;
                    }
                }
                for sample in block.iter() {
                    if !sample.is_finite() || sample.abs() > 1.0 {
                        clipping_hit = true;
                        break;
                    }
                }
                finalize_block_and_rms_f64(block, None, self.limit_peaks)
            } else {
                Self::process_legacy_chain(
                    &mut self.eq,
                    self.preamp,
                    self.limit_peaks,
                    block,
                    &mut clipping_hit,
                );
                compute_pcm_rms_f64(block)
            };
        }

        if clipping_hit {
            self.clipping_detected.store(true, Ordering::Release);
        }
        self.filled = len;
        self.pos = 0;
    }

    /// The processed `f64` samples not yet consumed.
    pub(super) fn pending(&self) -> &[f64] {
        if self.block_overflow.is_empty() {
            &self.block_inline[self.pos..self.filled]
        } else {
            &self.block_overflow[self.pos..self.filled]
        }
    }

    /// Downcasts `count` samples from [`Self::pending`] and `pre_dsp` into `f32` without heap
    /// allocation for [`TapWriter`]. Returns `(pending_f64, pre_dsp_f32, post_dsp_f32)`.
    fn pending_and_tap_f32(&mut self, count: usize) -> (&[f64], &[f32], &[f32]) {
        let end = self.pos + count;
        let (src, pre_src, dst, pre_dst) = if self.block_overflow.is_empty() {
            (
                &self.block_inline[self.pos..end],
                &self.pre_dsp_inline[self.pos..end],
                &mut self.tap_inline[..count],
                &mut self.pre_tap_inline[self.pos..end],
            )
        } else {
            (
                &self.block_overflow[self.pos..end],
                &self.pre_dsp_overflow[self.pos..end],
                &mut self.tap_overflow[..count],
                &mut self.pre_tap_overflow[self.pos..end],
            )
        };
        if !self.has_external_pre_dsp {
            DitherQuantizer::convert_to_f32(pre_src, pre_dst);
        }
        DitherQuantizer::convert_to_f32(src, dst);
        (src, pre_dst, dst)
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

    /// Applies a pre-compiled [`CallbackDspPlan`] with zero heap allocations, handing any
    /// displaced `Box<DspNodeChain>` back over `retired_chains` to be freed off-RT.
    pub(in crate::player) fn apply_callback_plan(
        &mut self,
        plan: CallbackDspPlan,
        retired_chains: &mut Producer<Box<DspNodeChain>>,
    ) {
        if let Some(old_prev) = self.prev_chain.take() {
            hand_back(retired_chains, old_prev);
        }
        self.prev_chain = self.curr_chain.take();
        self.prev_workspace_active = self.curr_workspace_active;
        self.curr_chain = plan.chain;
        self.curr_workspace_active = plan.workspace_active;
        self.crossfade_total_frames = DEFAULT_SMOOTH_FRAMES;
        self.crossfade_frames_left = DEFAULT_SMOOTH_FRAMES;
    }

    /// Drops the processed block and the filter memory: the next sample starts a new position.
    fn restart(&mut self, gain: SwapGain) {
        self.preamp = gain.preamp.filter(|preamp| preamp.is_finite());
        self.limit_peaks = gain.limit_peaks;
        self.pos = 0;
        self.filled = 0;
        self.block_rms = 0.0;
        self.has_external_pre_dsp = false;
        self.crossfade_frames_left = 0;
        self.eq.reset();
        if let Some(c) = self.curr_chain.as_mut() {
            c.reset();
        }
        if let Some(p) = self.prev_chain.as_mut() {
            p.reset();
        }
        self.rms.store(0.0f64.to_bits(), Ordering::Relaxed);
    }
}

pub(super) struct RenderOutcome {
    written: usize,
    ended_naturally: bool,
}

/// Audio payload inside a playing [`Voice`].
pub(in crate::player) enum VoicePayload {
    /// Standard 64-bit `f64` PCM path with ReplayGain/workspace DSP, live PEQ, crossfeed, gain
    /// smoothing, and dither.
    Float64Pcm {
        ring: RingReader,
        swaps: Consumer<RingSwap>,
        retired_rings: Producer<RingReader>,
        eq_plans: Consumer<EqPlan>,
        dsp_plans: Consumer<CallbackDspPlan>,
        retired_dsp_chains: Producer<Box<DspNodeChain>>,
        dsp: Box<DspStage>,
        gain_bits: Arc<AtomicU64>,
        gain_smoother: SmoothedGainF64,
    },
    /// Bit-perfect raw hardware word path (`DoP`, `NativeDsd`, or bit-perfect `IntegerPcm`).
    /// Bypasses all DSP, EQ, ReplayGain, volume scaling, and dither, while forwarding a read-only
    /// `f32` preview tap ring to visualizers.
    BitPerfectRaw {
        ring: RawRingReader,
        swaps: Consumer<RawRingSwap>,
        retired_rings: Producer<RawRingReader>,
        tap_channels: usize,
        tap_sample_rate: u32,
        tap_frame_rem: u64,
        protocol: RawSilenceProtocol,
        leading_silence_frames: u64,
        channels: usize,
    },
}

/// The callback-side half of one playing track.
pub(super) struct Voice {
    control: Arc<PlaybackControl>,
    payload: VoicePayload,
    underruns: Arc<AtomicU64>,
    generation: u64,
    voice_id: u64,
    /// Bumped when a new voice or a seek ring arrives, so the tap flushes stale samples.
    tap_generation: u64,
    /// Whether a sample has been rendered: before the first one an empty ring is a slow start,
    /// not an underrun.
    started: bool,
    /// True when the voice qualifies for bit-perfect integer output (skipping dither).
    bit_perfect_eligible: Arc<AtomicBool>,
}

/// Engine-side ends of a `Float64Pcm` voice's rings, returned by [`Voice::new`].
pub(super) struct VoiceRings {
    pub(super) swaps: Producer<RingSwap>,
    pub(super) retired_rings: Consumer<RingReader>,
    pub(super) eq_plans: Producer<EqPlan>,
    pub(in crate::player) dsp_plans: Producer<CallbackDspPlan>,
    pub(in crate::player) retired_dsp_chains: Consumer<Box<DspNodeChain>>,
}

/// Engine-side ends of a `BitPerfectRaw` voice's rings, returned by [`Voice::new_bit_perfect_raw`].
pub(in crate::player) struct RawVoiceRings {
    pub(in crate::player) swaps: Producer<RawRingSwap>,
    pub(in crate::player) retired_rings: Consumer<RawRingReader>,
}

impl Voice {
    pub(super) fn new(
        control: Arc<PlaybackControl>,
        ring: RingReader,
        dsp: DspStage,
        gain_bits: Arc<AtomicU64>,
        underruns: Arc<AtomicU64>,
        voice_id: u64,
        bit_perfect_eligible: Arc<AtomicBool>,
    ) -> (Box<Self>, VoiceRings) {
        let (swaps_tx, swaps) = rtrb::RingBuffer::new(SWAP_CAPACITY);
        let (retired_rings, retired_rx) = rtrb::RingBuffer::new(RETIRED_RING_CAPACITY);
        let (eq_tx, eq_plans) = rtrb::RingBuffer::new(EQ_PLAN_CAPACITY);
        let (dsp_tx, dsp_plans) = rtrb::RingBuffer::new(DSP_PLAN_CAPACITY);
        let (retired_dsp_chains, retired_dsp_rx) =
            rtrb::RingBuffer::new(RETIRED_DSP_CHAIN_CAPACITY);
        let initial_gain = f64::from_bits(gain_bits.load(Ordering::Relaxed));
        let voice = Box::new(Self {
            control,
            payload: VoicePayload::Float64Pcm {
                ring,
                swaps,
                retired_rings,
                eq_plans,
                dsp_plans,
                retired_dsp_chains,
                dsp: Box::new(dsp),
                gain_bits,
                gain_smoother: SmoothedGainF64::new(initial_gain, DEFAULT_SMOOTH_FRAMES),
            },
            underruns,
            generation: 0,
            voice_id,
            tap_generation: next_tap_generation(),
            started: false,
            bit_perfect_eligible,
        });
        (
            voice,
            VoiceRings {
                swaps: swaps_tx,
                retired_rings: retired_rx,
                eq_plans: eq_tx,
                dsp_plans: dsp_tx,
                retired_dsp_chains: retired_dsp_rx,
            },
        )
    }

    pub(in crate::player) fn new_bit_perfect_raw(
        control: Arc<PlaybackControl>,
        ring: RawRingReader,
        tap_channels: usize,
        tap_sample_rate: u32,
        protocol: RawSilenceProtocol,
        leading_silence_frames: u64,
        underruns: Arc<AtomicU64>,
        voice_id: u64,
    ) -> (Box<Self>, RawVoiceRings) {
        let (swaps_tx, swaps) = rtrb::RingBuffer::new(SWAP_CAPACITY);
        let (retired_rings, retired_rx) = rtrb::RingBuffer::new(RETIRED_RING_CAPACITY);
        let channels = usize::from(control.channels.get()).max(1);
        // Keep DoP switch silence at an even frame count so `0x05`/`0xFA` framing lands directly on
        // the `0x05` even-frame start of track frame 0.
        let aligned_leading = match protocol {
            RawSilenceProtocol::DopAlternating0x05Fa0x69 { .. }
                if leading_silence_frames > 0 && leading_silence_frames % 2 == 1 =>
            {
                leading_silence_frames.saturating_add(1)
            }
            _ => leading_silence_frames,
        };
        let voice = Box::new(Self {
            control,
            payload: VoicePayload::BitPerfectRaw {
                ring,
                swaps,
                retired_rings,
                tap_channels: tap_channels.max(1),
                tap_sample_rate: tap_sample_rate.max(1),
                tap_frame_rem: 0,
                protocol,
                leading_silence_frames: aligned_leading,
                channels,
            },
            underruns,
            generation: 0,
            voice_id,
            tap_generation: next_tap_generation(),
            started: false,
            bit_perfect_eligible: Arc::new(AtomicBool::new(true)),
        });
        (
            voice,
            RawVoiceRings {
                swaps: swaps_tx,
                retired_rings: retired_rx,
            },
        )
    }

    pub(super) fn channels(&self) -> usize {
        match &self.payload {
            VoicePayload::Float64Pcm { dsp, .. } => dsp.channels(),
            VoicePayload::BitPerfectRaw { channels, .. } => *channels,
        }
    }

    pub(super) fn sample_rate(&self) -> u32 {
        self.control.sample_rate.get()
    }

    pub(super) fn raw_protocol(&self) -> Option<(RawSilenceProtocol, usize)> {
        match &self.payload {
            VoicePayload::BitPerfectRaw {
                protocol, channels, ..
            } => Some((*protocol, *channels)),
            VoicePayload::Float64Pcm { .. } => None,
        }
    }

    /// Once `feeder_eof` is set on a `Float64Pcm` voice, returns the exact number of unread frames
    /// remaining across `ring.pcm` and `dsp.pending()`.
    fn remaining_eof_frames(&self) -> Option<u64> {
        if !self.control.feeder_eof.load(Ordering::Acquire) {
            return None;
        }
        let VoicePayload::Float64Pcm { ring, dsp, .. } = &self.payload else {
            return None;
        };
        let ch = dsp.channels().max(1);
        let samples = ring.pcm.slots().saturating_add(dsp.pending().len());
        Some((samples / ch) as u64)
    }

    /// Switches to the newest ring an in-place seek handed over, if any.
    fn adopt_swaps(&mut self) {
        match &mut self.payload {
            VoicePayload::Float64Pcm {
                ring,
                swaps,
                retired_rings,
                dsp,
                ..
            } => {
                let mut adopted = None;
                while retired_rings.slots() > 0 {
                    let Ok(swap) = swaps.pop() else {
                        break;
                    };
                    let previous = std::mem::replace(ring, swap.ring);
                    hand_back(retired_rings, previous);
                    self.generation = swap.generation;
                    self.control
                        .frame_position
                        .store(swap.start_frame, Ordering::Relaxed);
                    adopted = Some(swap.gain);
                }
                if let Some(gain) = adopted {
                    dsp.restart(gain);
                    self.tap_generation = next_tap_generation();
                }
            }
            VoicePayload::BitPerfectRaw {
                ring,
                swaps,
                retired_rings,
                tap_frame_rem,
                ..
            } => {
                let mut swapped = false;
                while retired_rings.slots() > 0 {
                    let Ok(swap) = swaps.pop() else {
                        break;
                    };
                    let previous = std::mem::replace(ring, swap.ring);
                    hand_back(retired_rings, previous);
                    self.generation = swap.generation;
                    self.control
                        .frame_position
                        .store(swap.start_frame, Ordering::Relaxed);
                    swapped = true;
                }
                if swapped {
                    *tap_frame_rem = 0;
                    self.tap_generation = next_tap_generation();
                }
            }
        }
    }

    fn apply_newest_eq_plan(&mut self) {
        if let VoicePayload::Float64Pcm { eq_plans, dsp, .. } = &mut self.payload {
            let mut newest = None;
            while let Ok(plan) = eq_plans.pop() {
                newest = Some(plan);
            }
            if let Some(plan) = newest {
                dsp.apply_plan(&plan);
            }
        }
    }

    fn apply_newest_dsp_plan(&mut self) {
        if let VoicePayload::Float64Pcm {
            dsp_plans,
            retired_dsp_chains,
            dsp,
            ..
        } = &mut self.payload
        {
            while retired_dsp_chains.slots() >= 2 {
                let Ok(plan) = dsp_plans.pop() else {
                    break;
                };
                dsp.apply_callback_plan(plan, retired_dsp_chains);
            }
        }
    }

    /// Refills the DSP block from the ring. `false` when the ring has no whole frame.
    fn refill(&mut self) -> bool {
        self.apply_newest_eq_plan();
        self.apply_newest_dsp_plan();
        let VoicePayload::Float64Pcm { ring, dsp, .. } = &mut self.payload else {
            return false;
        };
        let channels = dsp.channels();
        let available = (ring.pcm.slots() / channels) * channels;
        let input = dsp.input();
        let wanted = available.min(input.len());
        if wanted == 0 {
            return false;
        }
        let (read, _) = ring.pcm.pop_partial_slice(&mut input[..wanted]);
        let read = read.len();
        let has_ext_pre = if let Some(pre_rx) = ring.pre_dsp_f32.as_mut() {
            let pre_dst = dsp.pre_tap_input(read);
            let (pre_read, _) = pre_rx.pop_partial_slice(pre_dst);
            let got = pre_read.len();
            if got < read {
                pre_dst[got..read].fill(0.0);
            }
            true
        } else {
            false
        };
        dsp.commit_with_pre_dsp(read, has_ext_pre);
        read > 0
    }

    /// Renders whole `f64` frames into `out` for unit tests.
    #[cfg(test)]
    pub(super) fn render(&mut self, out: &mut [f64], tap: Option<&mut TapWriter>) {
        let _ = self.render_f64_with_delay(out, tap, Duration::ZERO);
    }

    /// Renders raw `u32` words for unit tests.
    #[cfg(test)]
    pub(super) fn render_raw(
        &mut self,
        out: &mut [u32],
        tap: Option<&mut TapWriter>,
        dop_expect_fa: &mut bool,
    ) -> RenderOutcome {
        self.render_raw_u32_with_delay(out, tap, Duration::ZERO, dop_expect_fa)
    }

    fn render_f64_with_delay(
        &mut self,
        out: &mut [f64],
        mut tap: Option<&mut TapWriter>,
        output_delay: Duration,
    ) -> RenderOutcome {
        self.adopt_swaps();
        let channels = self.channels();
        let frames_len = (out.len() / channels) * channels;
        out[frames_len..].fill(0.0);
        let out = &mut out[..frames_len];
        let sample_rate = self.sample_rate();
        let VoicePayload::Float64Pcm { gain_bits, .. } = &self.payload else {
            out.fill(0.0);
            if let Some(writer) = tap.as_deref_mut() {
                writer.set_stream_state(TapStreamState::Silent);
            }
            return RenderOutcome {
                written: out.len(),
                ended_naturally: false,
            };
        };
        let target_gain = f64::from_bits(gain_bits.load(Ordering::Relaxed));
        if self.control.ended() || self.control.paused.load(Ordering::Acquire) {
            if let VoicePayload::Float64Pcm { gain_smoother, .. } = &mut self.payload {
                gain_smoother.set_immediate(target_gain);
            }
            out.fill(0.0);
            if let Some(writer) = tap.as_deref_mut() {
                writer.set_stream_state(TapStreamState::Silent);
            }
            return RenderOutcome {
                written: out.len(),
                ended_naturally: false,
            };
        }
        if let VoicePayload::Float64Pcm { gain_smoother, .. } = &mut self.payload {
            if !self.started {
                gain_smoother.set_immediate(target_gain);
            } else {
                gain_smoother.set_target(target_gain);
            }
        }
        let clamped_delay = TapWriter::clamp_sync_delay(output_delay, sample_rate);
        let tap_active = tap.as_deref().is_some_and(TapWriter::has_consumers);
        let base_play_at = if !clamped_delay.is_zero() && tap_active {
            Some(Instant::now() + clamped_delay)
        } else {
            None
        };
        let rate = u64::from(sample_rate.max(1));
        let mut written = 0;
        while written < out.len() {
            let need_refill = match &self.payload {
                VoicePayload::Float64Pcm { dsp, .. } => dsp.is_drained(),
                VoicePayload::BitPerfectRaw { .. } => false,
            };
            if need_refill && !self.refill() {
                let drained = match &self.payload {
                    VoicePayload::Float64Pcm { ring, .. } => ring.drained_at_end(),
                    VoicePayload::BitPerfectRaw { .. } => true,
                };
                if drained {
                    let ended = self.control.try_end(self.generation);
                    return RenderOutcome {
                        written,
                        ended_naturally: ended,
                    };
                } else if self.started {
                    self.underruns.fetch_add(1, Ordering::Relaxed);
                    GLOBAL_BUFFER_UNDERRUNS.fetch_add(1, Ordering::Relaxed);
                }
                out[written..].fill(0.0);
                if let Some(writer) = tap.as_deref_mut() {
                    writer.set_stream_state(TapStreamState::Silent);
                }
                return RenderOutcome {
                    written: out.len(),
                    ended_naturally: false,
                };
            }
            let VoicePayload::Float64Pcm {
                dsp, gain_smoother, ..
            } = &mut self.payload
            else {
                break;
            };
            let avail = dsp.pending().len();
            let take = avail.min(out.len() - written);
            let target = &mut out[written..written + take];
            if tap_active {
                let (pending_f64, pre_tap_f32, post_tap_f32) = dsp.pending_and_tap_f32(take);
                gain_smoother.apply_copy(target, pending_f64, channels);
                if let Some(writer) = tap.as_deref_mut() {
                    writer.set_stream_state(TapStreamState::Active);
                    let chunk_play_at = base_play_at.map(|base| {
                        let offset_frames = (written / channels) as u64;
                        base + Duration::from_nanos(
                            offset_frames.saturating_mul(1_000_000_000) / rate,
                        )
                    });
                    writer.push_samples_with_pre_dsp_timed(
                        Some(pre_tap_f32),
                        post_tap_f32,
                        channels,
                        sample_rate,
                        gain_smoother.current() as f32,
                        self.voice_id,
                        self.tap_generation,
                        chunk_play_at,
                    );
                }
            } else {
                let pending_f64 = dsp.pending();
                gain_smoother.apply_copy(target, &pending_f64[..take], channels);
                if let Some(writer) = tap.as_deref_mut() {
                    writer.set_stream_state(TapStreamState::Active);
                }
            }
            dsp.consume(take);
            self.control
                .frame_position
                .fetch_add((take / channels) as u64, Ordering::Relaxed);
            self.started = true;
            written += take;
        }
        RenderOutcome {
            written,
            ended_naturally: false,
        }
    }

    fn render_raw_u32_with_delay(
        &mut self,
        out: &mut [u32],
        mut tap: Option<&mut TapWriter>,
        output_delay: Duration,
        dop_expect_fa: &mut bool,
    ) -> RenderOutcome {
        self.adopt_swaps();
        let sample_rate = self.sample_rate();
        let voice_id = self.voice_id;
        let tap_generation = self.tap_generation;
        let generation = self.generation;
        let VoicePayload::BitPerfectRaw {
            ring,
            tap_channels,
            tap_sample_rate,
            tap_frame_rem,
            protocol,
            leading_silence_frames,
            channels,
            ..
        } = &mut self.payload
        else {
            out.fill(0);
            if let Some(writer) = tap.as_deref_mut() {
                writer.set_stream_state(TapStreamState::Silent);
            }
            return RenderOutcome {
                written: out.len(),
                ended_naturally: false,
            };
        };

        let ch = (*channels).max(1);
        let frames_len = (out.len() / ch) * ch;
        out[frames_len..].fill(0);
        let out = &mut out[..frames_len];
        let protocol_copy = *protocol;

        if self.control.ended() || self.control.paused.load(Ordering::Acquire) {
            fill_raw_silence_words(out, ch, protocol_copy, dop_expect_fa);
            if let Some(writer) = tap.as_deref_mut() {
                writer.set_stream_state(TapStreamState::Silent);
            }
            return RenderOutcome {
                written: out.len(),
                ended_naturally: false,
            };
        }

        let mut written = 0usize;

        if *leading_silence_frames > 0 {
            let total_frames = (out.len() / ch) as u64;
            let silence_frames = total_frames.min(*leading_silence_frames);
            let silence_words = (silence_frames as usize).saturating_mul(ch);
            fill_raw_silence_words(&mut out[..silence_words], ch, protocol_copy, dop_expect_fa);
            *leading_silence_frames -= silence_frames;
            written += silence_words;
            if let Some(writer) = tap.as_deref_mut() {
                writer.set_stream_state(TapStreamState::Silent);
            }
            if written >= out.len() {
                return RenderOutcome {
                    written,
                    ended_naturally: false,
                };
            }
        }

        let remaining = out.len() - written;
        let available_words = (ring.words.slots() / ch) * ch;
        let take = available_words.min(remaining);
        let mut popped_words = 0usize;
        if take > 0 {
            let (read, _) = ring
                .words
                .pop_partial_slice(&mut out[written..written + take]);
            popped_words = read.len();
            if popped_words > 0 {
                if let RawSilenceProtocol::DopAlternating0x05Fa0x69 { msb_aligned_in_32 } =
                    protocol_copy
                {
                    let shift: u32 = if msb_aligned_in_32 { 24 } else { 16 };
                    let mask: u32 = !(0xFF_u32 << shift);
                    for frame in read.chunks_exact_mut(ch) {
                        let marker: u32 = if *dop_expect_fa { 0xFA } else { 0x05 };
                        *dop_expect_fa = !*dop_expect_fa;
                        for word in frame {
                            *word = (*word & mask) | (marker << shift);
                        }
                    }
                }
                let popped_frames = (popped_words / ch) as u64;
                self.control
                    .frame_position
                    .fetch_add(popped_frames, Ordering::Relaxed);
                self.started = true;
                forward_raw_tap(
                    ring.tap_f32.as_mut(),
                    *tap_channels,
                    *tap_sample_rate,
                    tap_frame_rem,
                    popped_frames,
                    sample_rate,
                    tap.as_deref_mut(),
                    output_delay,
                    voice_id,
                    tap_generation,
                );
                written += popped_words;
            }
        }

        if written < out.len() {
            if ring.drained_at_end() {
                let ended = self.control.try_end(generation);
                return RenderOutcome {
                    written,
                    ended_naturally: ended,
                };
            } else if self.started && popped_words < remaining {
                self.underruns.fetch_add(1, Ordering::Relaxed);
                GLOBAL_BUFFER_UNDERRUNS.fetch_add(1, Ordering::Relaxed);
            }
            fill_raw_silence_words(&mut out[written..], ch, protocol_copy, dop_expect_fa);
            if let Some(writer) = tap {
                writer.set_stream_state(TapStreamState::Silent);
            }
            return RenderOutcome {
                written: out.len(),
                ended_naturally: false,
            };
        }

        RenderOutcome {
            written,
            ended_naturally: false,
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "zero-allocation RT tap forwarder avoids heap wrapper"
)]
fn forward_raw_tap(
    tap_rx: Option<&mut Consumer<f32>>,
    tap_channels: usize,
    tap_sample_rate: u32,
    tap_frame_rem: &mut u64,
    rendered_hw_frames: u64,
    hw_sample_rate: u32,
    mut tap_writer: Option<&mut TapWriter>,
    output_delay: Duration,
    voice_id: u64,
    tap_generation: u64,
) {
    let Some(rx) = tap_rx else {
        if let Some(writer) = tap_writer {
            writer.set_stream_state(TapStreamState::Silent);
        }
        return;
    };
    let numer = rendered_hw_frames
        .saturating_mul(u64::from(tap_sample_rate.max(1)))
        .saturating_add(*tap_frame_rem);
    let denom = u64::from(hw_sample_rate.max(1));
    let target_frames = (numer / denom) as usize;
    *tap_frame_rem = numer % denom;

    let ch = tap_channels.max(1);
    let max_samples = target_frames.saturating_mul(ch);
    let available = (rx.slots() / ch) * ch;
    let mut remaining = max_samples.min(available);

    let clamped_delay = TapWriter::clamp_sync_delay(output_delay, tap_sample_rate);
    let play_at = if !clamped_delay.is_zero() {
        Some(Instant::now() + clamped_delay)
    } else {
        None
    };

    if let Some(writer) = tap_writer.as_deref_mut() {
        writer.set_stream_state(TapStreamState::Active);
    }

    let step = ((DSP_BLOCK_SAMPLES / ch).max(1)) * ch;
    let mut scratch = [0.0_f32; DSP_BLOCK_SAMPLES];
    let mut pushed_frames = 0_u64;
    let tap_active = tap_writer.as_deref().is_some_and(TapWriter::has_consumers);
    while remaining > 0 {
        let take = remaining.min(step);
        let (read, _) = rx.pop_partial_slice(&mut scratch[..take]);
        if read.is_empty() {
            break;
        }
        if tap_active && let Some(writer) = tap_writer.as_deref_mut() {
            let chunk_play_at = play_at.map(|base| {
                base + Duration::from_nanos(
                    pushed_frames.saturating_mul(1_000_000_000) / u64::from(tap_sample_rate.max(1)),
                )
            });
            writer.push_samples_timed(
                read,
                ch,
                tap_sample_rate,
                1.0,
                voice_id,
                tap_generation,
                chunk_play_at,
            );
        }
        pushed_frames = pushed_frames.saturating_add((read.len() / ch) as u64);
        remaining -= read.len();
    }
}

#[inline]
pub(in crate::player) fn fill_raw_silence_words(
    out: &mut [u32],
    channels: usize,
    protocol: RawSilenceProtocol,
    dop_expect_fa: &mut bool,
) {
    let ch = channels.max(1);
    match protocol {
        RawSilenceProtocol::PcmZero => {
            out.fill(0);
        }
        RawSilenceProtocol::NativeDsd0x69 => {
            out.fill(0x6969_6969);
        }
        RawSilenceProtocol::DopAlternating0x05Fa0x69 { msb_aligned_in_32 } => {
            for frame in out.chunks_exact_mut(ch) {
                let marker: u8 = if *dop_expect_fa { 0xFA } else { 0x05 };
                *dop_expect_fa = !*dop_expect_fa;
                let word = if msb_aligned_in_32 {
                    (u32::from(marker) << 24) | 0x0069_6900
                } else {
                    (u32::from(marker) << 16) | 0x0000_6969
                };
                frame.fill(word);
            }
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

struct PendingNextVoice {
    voice: Box<Voice>,
    handoff: VoiceHandoff,
}

struct FadingOutVoice {
    voice: Box<Voice>,
    total_frames: u64,
    elapsed_frames: u64,
    curve: CrossfadeCurve,
    lp_out: [f64; INLINE_CHANNELS],
    lp_in: [f64; INLINE_CHANNELS],
}

/// The callback's state: active voice, optional crossfade/automix outgoing tail voice, optional
/// pre-queued next voice, and rings shared with the engine. Owned by the `cpal` callback closure
/// or the headless drain thread.
pub(super) struct RtOutput {
    voice: Option<Box<Voice>>,
    fading_out: Option<FadingOutVoice>,
    pending_gapless: Option<PendingNextVoice>,
    inbox: Consumer<VoiceSubmission>,
    retired: Producer<Box<Voice>>,
    clear_gapless: Arc<AtomicBool>,
    gapless_epoch: Arc<AtomicU64>,
    tap: Option<TapWriter>,
    dither_mode: Arc<AtomicU8>,
    dither: DitherQuantizer,
    channels: usize,
    sample_rate: u32,
    last_raw_protocol: Option<(RawSilenceProtocol, usize)>,
    dop_expect_fa: bool,
}

/// The engine's ends of an [`RtOutput`]'s rings.
pub(super) struct VoiceRingEnds {
    pub(super) inbox: Producer<VoiceSubmission>,
    pub(super) retired: Consumer<Box<Voice>>,
    pub(super) clear_gapless: Arc<AtomicBool>,
    pub(super) gapless_epoch: Arc<AtomicU64>,
}

/// Builds a renderer for one stream. `tap_hub` installs a fresh consumer for that stream, so the
/// mounted leases keep receiving blocks across a device reopen.
pub(super) fn rt_output(
    tap_hub: Option<&Arc<AudioTapHub>>,
    dither_mode: Arc<AtomicU8>,
    channels: usize,
    sample_rate: u32,
) -> (VoiceRingEnds, RtOutput) {
    let (inbox_tx, inbox) = rtrb::RingBuffer::new(VOICE_INBOX_CAPACITY);
    let (retired, retired_rx) = rtrb::RingBuffer::new(VOICE_RETIRED_CAPACITY);
    let clear_gapless = Arc::new(AtomicBool::new(false));
    let gapless_epoch = Arc::new(AtomicU64::new(0));
    let initial_mode = decode_dither_mode(dither_mode.load(Ordering::Relaxed));
    let channels = channels.max(1);
    let sample_rate = sample_rate.max(1);
    (
        VoiceRingEnds {
            inbox: inbox_tx,
            retired: retired_rx,
            clear_gapless: Arc::clone(&clear_gapless),
            gapless_epoch: Arc::clone(&gapless_epoch),
        },
        RtOutput {
            voice: None,
            fading_out: None,
            pending_gapless: None,
            inbox,
            retired,
            clear_gapless,
            gapless_epoch,
            tap: tap_hub.map(|hub| hub.install_stream()),
            dither_mode,
            dither: DitherQuantizer::new(
                initial_mode,
                sample_rate,
                channels,
                0x5256_4155_4449_4F31,
            ),
            channels,
            sample_rate,
            last_raw_protocol: None,
            dop_expect_fa: false,
        },
    )
}

impl RtOutput {
    /// Adopts queued voices from the inbox (`Immediate` preempts active, fading, and queued
    /// voices; `GaplessAfterCurrent` / `Crossfade` waits in `pending_gapless` unless current is
    /// absent/ended, while discarding any stale chained voice whose `gapless_epoch` was cancelled).
    pub(super) fn adopt(&mut self) {
        if self.clear_gapless.load(Ordering::Acquire) {
            if self.pending_gapless.is_some() {
                if self.retired.slots() == 0 {
                    return;
                }
                if let Some(gapless) = self.pending_gapless.take() {
                    hand_back(&mut self.retired, gapless.voice);
                }
            }
            self.clear_gapless.store(false, Ordering::Release);
        }
        while self.retired.slots() >= 3 {
            let Ok(sub) = self.inbox.pop() else {
                break;
            };
            let current_epoch = self.gapless_epoch.load(Ordering::Acquire);
            let clear_pending = self.clear_gapless.load(Ordering::Acquire);
            if sub.handoff.is_chained() && (sub.gapless_epoch != current_epoch || clear_pending) {
                hand_back(&mut self.retired, sub.voice);
                continue;
            }
            match sub.handoff {
                VoiceHandoff::Immediate => {
                    if let Some(prev_gapless) = self.pending_gapless.take() {
                        hand_back(&mut self.retired, prev_gapless.voice);
                    }
                    if let Some(prev_fade) = self.fading_out.take() {
                        prev_fade.voice.control.end();
                        hand_back(&mut self.retired, prev_fade.voice);
                    }
                    let next_raw = sub.voice.raw_protocol();
                    if let Some(previous) = self.voice.replace(sub.voice) {
                        hand_back(&mut self.retired, previous);
                    }
                    self.sync_raw_state(next_raw);
                }
                VoiceHandoff::GaplessAfterCurrent | VoiceHandoff::Crossfade { .. } => {
                    if self.voice.is_none()
                        || self.voice.as_ref().is_some_and(|v| v.control.ended())
                    {
                        if let Some(prev_gapless) = self.pending_gapless.take() {
                            hand_back(&mut self.retired, prev_gapless.voice);
                        }
                        let next_raw = sub.voice.raw_protocol();
                        if let Some(previous) = self.voice.replace(sub.voice) {
                            hand_back(&mut self.retired, previous);
                        }
                        self.sync_raw_state(next_raw);
                    } else if let Some(prev_gapless) =
                        self.pending_gapless.replace(PendingNextVoice {
                            voice: sub.voice,
                            handoff: sub.handoff,
                        })
                    {
                        hand_back(&mut self.retired, prev_gapless.voice);
                    }
                }
            }
        }
    }

    fn sync_raw_state(&mut self, next_raw: Option<(RawSilenceProtocol, usize)>) {
        if self.last_raw_protocol != next_raw {
            self.dop_expect_fa = false;
        }
        self.last_raw_protocol = next_raw;
    }

    /// Checks whether a queued `VoiceHandoff::Crossfade` should begin overlapping with `self.voice`.
    fn maybe_start_crossfade(&mut self) {
        let Some(pending) = self.pending_gapless.as_ref() else {
            return;
        };
        let VoiceHandoff::Crossfade {
            trigger_at_frame,
            overlap_frames,
            curve,
        } = pending.handoff
        else {
            return;
        };
        if self.retired.slots() < 2 {
            return;
        }
        let Some(cur) = self.voice.as_ref() else {
            return;
        };
        if cur.control.ended() || cur.control.paused.load(Ordering::Acquire) {
            return;
        }
        // Crossfade/Automix only runs on matching-format `Float64Pcm` pairs.
        if cur.raw_protocol().is_some()
            || pending.voice.raw_protocol().is_some()
            || cur.channels() != pending.voice.channels()
            || cur.sample_rate() != pending.voice.sample_rate()
        {
            return;
        }
        let cur_frame = cur.control.frame_position.load(Ordering::Relaxed);
        let remaining_hit = cur
            .remaining_eof_frames()
            .is_some_and(|rem| rem <= overlap_frames);
        if cur_frame < trigger_at_frame && !remaining_hit {
            return;
        }

        let Some(next_pending) = self.pending_gapless.take() else {
            return;
        };
        if let Some(old_fade) = self.fading_out.take() {
            old_fade.voice.control.end();
            hand_back(&mut self.retired, old_fade.voice);
        }
        let Some(outgoing) = self.voice.replace(next_pending.voice) else {
            return;
        };
        self.sync_raw_state(None);
        let eff_overlap = outgoing
            .remaining_eof_frames()
            .map_or(overlap_frames, |rem| rem.min(overlap_frames))
            .max(1);
        self.fading_out = Some(FadingOutVoice {
            voice: outgoing,
            total_frames: eff_overlap,
            elapsed_frames: 0,
            curve,
            lp_out: [0.0; INLINE_CHANNELS],
            lp_in: [0.0; INLINE_CHANNELS],
        });
    }

    /// Blends `self.fading_out` (outgoing track tail) into `incoming` (`out[..written]`) in place
    /// with zero heap allocations.
    fn mix_fading_out_into(&mut self, incoming: &mut [f64], output_delay: Duration) {
        let Some(fade) = self.fading_out.as_mut() else {
            return;
        };
        let ch = fade.voice.channels().max(1);
        let sr = f64::from(fade.voice.sample_rate().max(1));
        let aligned = (incoming.len() / ch) * ch;
        if aligned == 0 {
            return;
        }

        let mut retire_fade = false;
        let step = ((DSP_BLOCK_SAMPLES / ch).max(1)) * ch;
        let mut tail_buf = [0.0_f64; DSP_BLOCK_SAMPLES];
        let bass_alpha = (1.0 - (-TAU * 220.0 / sr).exp()).clamp(0.0001, 0.9999);

        let mut offset = 0usize;
        while offset < aligned {
            let take = (aligned - offset).min(step);
            tail_buf[..take].fill(0.0);
            let outcome =
                fade.voice
                    .render_f64_with_delay(&mut tail_buf[..take], None, output_delay);
            let frames = take / ch;
            let total = fade.total_frames.max(1) as f64;

            for f in 0..frames {
                if fade.elapsed_frames >= fade.total_frames {
                    retire_fade = true;
                    break;
                }
                let t = (fade.elapsed_frames as f64 / total).clamp(0.0, 1.0);
                let g_out = (t * FRAC_PI_2).cos();
                let g_in = (t * FRAC_PI_2).sin();
                let base = f * ch;
                let dst_base = offset + base;

                match fade.curve {
                    CrossfadeCurve::EqualPower | CrossfadeCurve::AutomixBasic => {
                        for c in 0..ch {
                            let s_out = tail_buf[base + c];
                            let s_in = incoming[dst_base + c];
                            incoming[dst_base + c] = s_out.mul_add(g_out, s_in * g_in);
                        }
                    }
                    CrossfadeCurve::AutomixMultiband => {
                        let bass_out_g = (1.0 - (t * 1.5)).clamp(0.0, 1.0);
                        let bass_in_g = ((t - 0.333) * 1.5).clamp(0.0, 1.0);
                        for c in 0..ch {
                            let s_out = tail_buf[base + c];
                            let s_in = incoming[dst_base + c];
                            let c_idx = c.min(INLINE_CHANNELS - 1);
                            fade.lp_out[c_idx] += bass_alpha * (s_out - fade.lp_out[c_idx]);
                            fade.lp_in[c_idx] += bass_alpha * (s_in - fade.lp_in[c_idx]);
                            let low_out = fade.lp_out[c_idx];
                            let high_out = s_out - low_out;
                            let low_in = fade.lp_in[c_idx];
                            let high_in = s_in - low_in;
                            incoming[dst_base + c] = low_out.mul_add(
                                bass_out_g,
                                low_in.mul_add(bass_in_g, high_out.mul_add(g_out, high_in * g_in)),
                            );
                        }
                    }
                    CrossfadeCurve::AutomixFilterSweep => {
                        let fc_out = 18_000.0 * (280.0_f64 / 18_000.0).powf(t);
                        let fc_in = 1_200.0 * (20.0_f64 / 1_200.0).powf(t);
                        let a_out =
                            (1.0 - (-TAU * fc_out.min(0.45 * sr) / sr).exp()).clamp(0.0001, 0.9999);
                        let a_in =
                            (1.0 - (-TAU * fc_in.min(0.45 * sr) / sr).exp()).clamp(0.0001, 0.9999);
                        for c in 0..ch {
                            let s_out = tail_buf[base + c];
                            let s_in = incoming[dst_base + c];
                            let c_idx = c.min(INLINE_CHANNELS - 1);
                            fade.lp_out[c_idx] += a_out * (s_out - fade.lp_out[c_idx]);
                            fade.lp_in[c_idx] += a_in * (s_in - fade.lp_in[c_idx]);
                            let swept_out = fade.lp_out[c_idx];
                            let swept_in = s_in - fade.lp_in[c_idx];
                            incoming[dst_base + c] = swept_out.mul_add(g_out, swept_in * g_in);
                        }
                    }
                }
                fade.elapsed_frames += 1;
            }

            if outcome.ended_naturally || fade.elapsed_frames >= fade.total_frames {
                retire_fade = true;
                break;
            }
            offset += take;
        }

        if retire_fade
            && self.retired.slots() > 0
            && let Some(done) = self.fading_out.take()
        {
            done.voice.control.end();
            hand_back(&mut self.retired, done.voice);
        }
    }

    /// Promotes `pending_gapless` or adopts a newly arrived voice after the active voice hits EOF.
    /// Returns `true` if a live non-ended voice is now installed in `self.voice`.
    pub(super) fn promote_or_adopt_after_end(&mut self) -> bool {
        if self.clear_gapless.load(Ordering::Acquire) {
            self.adopt();
            return self.voice.as_ref().is_some_and(|v| !v.control.ended());
        }
        if let Some(next_pending) = self.pending_gapless.take()
            && self.retired.slots() > 0
        {
            let next_raw = next_pending.voice.raw_protocol();
            if let Some(prev) = self.voice.replace(next_pending.voice) {
                hand_back(&mut self.retired, prev);
            }
            self.sync_raw_state(next_raw);
            self.adopt();
            return self.voice.as_ref().is_some_and(|v| !v.control.ended());
        }
        self.adopt();
        if self.voice.as_ref().is_some_and(|v| !v.control.ended()) {
            return true;
        }
        if let Some(next_pending) = self.pending_gapless.take()
            && self.retired.slots() > 0
        {
            let next_raw = next_pending.voice.raw_protocol();
            if let Some(prev) = self.voice.replace(next_pending.voice) {
                hand_back(&mut self.retired, prev);
            }
            self.sync_raw_state(next_raw);
            return self.voice.as_ref().is_some_and(|v| !v.control.ended());
        }
        false
    }

    /// Configures fallback protocol silence for raw hardware streams before the first voice
    /// arrives (e.g. during initial DoP/NativeDSD device warmup).
    pub(in crate::player) fn set_idle_raw_protocol(
        &mut self,
        protocol: RawSilenceProtocol,
        channels: usize,
    ) {
        self.last_raw_protocol = Some((protocol, channels.max(1)));
        self.dop_expect_fa = false;
    }

    /// `(channels, sample rate)` of the voice being played.
    pub(super) fn format(&self) -> Option<(usize, u32)> {
        self.voice
            .as_ref()
            .map(|voice| (voice.channels(), voice.sample_rate()))
    }

    fn sync_dither_config(&mut self) {
        let user_mode = decode_dither_mode(self.dither_mode.load(Ordering::Relaxed));
        let bit_perfect = self.fading_out.is_none()
            && self
                .voice
                .as_ref()
                .is_some_and(|v| v.bit_perfect_eligible.load(Ordering::Relaxed));
        let effective = if bit_perfect {
            DitherMode::Off
        } else {
            user_mode
        };
        let sr = self
            .voice
            .as_ref()
            .map_or(self.sample_rate, |v| v.sample_rate());
        self.dither.set_mode(effective, sr);
    }

    fn chunk_step(&self) -> usize {
        let ch = self
            .voice
            .as_ref()
            .map_or(self.channels, |v| v.channels())
            .max(1);
        ((DSP_BLOCK_SAMPLES / ch).max(1)) * ch
    }

    /// Renders `f64` samples for the active voice without crossing into a queued next voice,
    /// blending any active `Crossfade` / `Automix` outgoing voice tail.
    fn render_current_segment(&mut self, out: &mut [f64], output_delay: Duration) -> (usize, bool) {
        self.maybe_start_crossfade();
        let Some(voice) = self.voice.as_mut() else {
            out.fill(0.0);
            return (out.len(), false);
        };
        let is_paused = voice.control.paused.load(Ordering::Acquire);
        let outcome = voice.render_f64_with_delay(out, self.tap.as_mut(), output_delay);
        if !is_paused && outcome.written > 0 && self.fading_out.is_some() {
            self.mix_fading_out_into(&mut out[..outcome.written], output_delay);
        }
        (outcome.written, outcome.ended_naturally)
    }

    /// Renders `f64` samples with True Gapless / Crossfade / Automix splicing and zero heap
    /// allocation.
    pub(super) fn render_f64_with_delay(&mut self, out: &mut [f64], output_delay: Duration) {
        self.adopt();
        if let Some(tap) = &mut self.tap {
            tap.begin_render();
        }
        self.render_f64_body(out, output_delay);
    }

    fn render_f64_body(&mut self, out: &mut [f64], output_delay: Duration) {
        let mut offset = 0usize;
        while offset < out.len() {
            let Some(voice) = self.voice.as_ref() else {
                out[offset..].fill(0.0);
                return;
            };
            let step_delay = if offset == 0 {
                output_delay
            } else {
                let ch = voice.channels().max(1);
                let sr = u64::from(voice.sample_rate().max(1));
                let offset_frames = (offset / ch) as u64;
                output_delay
                    + Duration::from_nanos(offset_frames.saturating_mul(1_000_000_000) / sr)
            };
            let (written, ended_naturally) =
                self.render_current_segment(&mut out[offset..], step_delay);
            offset += written;
            if ended_naturally && offset < out.len() {
                if self.promote_or_adopt_after_end() {
                    continue;
                }
                out[offset..].fill(0.0);
                if let Some(writer) = self.tap.as_mut() {
                    writer.set_stream_state(TapStreamState::Silent);
                }
                return;
            }
            return;
        }
    }

    /// Renders `f32` samples with zero heap allocations (used by tests and `F32` hardware streams).
    #[cfg(test)]
    pub(super) fn render(&mut self, out: &mut [f32]) {
        self.render_with_delay(out, Duration::ZERO);
    }

    /// Renders `f32` samples into `out` with output latency delay and zero heap allocations.
    pub(super) fn render_with_delay(&mut self, out: &mut [f32], output_delay: Duration) {
        self.adopt();
        if let Some(tap) = &mut self.tap {
            tap.begin_render();
        }
        let step = self.chunk_step().min(DSP_BLOCK_SAMPLES);
        let ch = self
            .voice
            .as_ref()
            .map_or(self.channels, |v| v.channels())
            .max(1);
        let sr = u64::from(
            self.voice
                .as_ref()
                .map_or(self.sample_rate, |v| v.sample_rate())
                .max(1),
        );
        let mut scratch = [0.0f64; DSP_BLOCK_SAMPLES];
        let mut rendered_frames = 0u64;
        for chunk in out.chunks_mut(step) {
            let chunk_delay = output_delay
                + Duration::from_nanos(rendered_frames.saturating_mul(1_000_000_000) / sr);
            self.render_f64_body(&mut scratch[..chunk.len()], chunk_delay);
            DitherQuantizer::convert_to_f32(&scratch[..chunk.len()], chunk);
            rendered_frames = rendered_frames.saturating_add((chunk.len() / ch) as u64);
        }
    }

    /// Renders and quantizes per-voice segments inside `out`, re-syncing `self.dither` across
    /// any mid-period gapless splice with zero heap allocations.
    fn render_quantized_with_delay<T>(
        &mut self,
        out: &mut [T],
        output_delay: Duration,
        mut quantize: impl FnMut(&mut DitherQuantizer, &[f64], &mut [T]),
    ) {
        self.adopt();
        if let Some(tap) = &mut self.tap {
            tap.begin_render();
        }
        let step = self.chunk_step().min(DSP_BLOCK_SAMPLES);
        let mut scratch = [0.0f64; DSP_BLOCK_SAMPLES];
        let mut rendered_frames = 0u64;
        for chunk in out.chunks_mut(step) {
            let len = chunk.len();
            let mut seg_off = 0usize;
            while seg_off < len {
                self.maybe_start_crossfade();
                self.sync_dither_config();
                let ch = self
                    .voice
                    .as_ref()
                    .map_or(self.channels, |v| v.channels())
                    .max(1);
                let sr = u64::from(
                    self.voice
                        .as_ref()
                        .map_or(self.sample_rate, |v| v.sample_rate())
                        .max(1),
                );
                let seg_delay = output_delay
                    + Duration::from_nanos(
                        rendered_frames
                            .saturating_add((seg_off / ch) as u64)
                            .saturating_mul(1_000_000_000)
                            / sr,
                    );
                let (written, ended_naturally) =
                    self.render_current_segment(&mut scratch[seg_off..len], seg_delay);
                if written > 0 {
                    quantize(
                        &mut self.dither,
                        &scratch[seg_off..seg_off + written],
                        &mut chunk[seg_off..seg_off + written],
                    );
                }
                seg_off += written;
                if ended_naturally && seg_off < len {
                    if self.promote_or_adopt_after_end() {
                        continue;
                    }
                    scratch[seg_off..len].fill(0.0);
                    self.sync_dither_config();
                    quantize(
                        &mut self.dither,
                        &scratch[seg_off..len],
                        &mut chunk[seg_off..len],
                    );
                    if let Some(writer) = self.tap.as_mut() {
                        writer.set_stream_state(TapStreamState::Silent);
                    }
                    break;
                }
                break;
            }
            let ch = self
                .voice
                .as_ref()
                .map_or(self.channels, |v| v.channels())
                .max(1);
            rendered_frames = rendered_frames.saturating_add((len / ch) as u64);
        }
    }

    /// Renders and dithers into `i16` hardware buffer with zero heap allocations.
    pub(super) fn render_i16_with_delay(&mut self, out: &mut [i16], output_delay: Duration) {
        self.render_quantized_with_delay(out, output_delay, |dither, src, dst| {
            dither.quantize_to_i16(src, dst);
        });
    }

    /// Renders and dithers into `u16` hardware buffer with zero heap allocations.
    pub(super) fn render_u16_with_delay(&mut self, out: &mut [u16], output_delay: Duration) {
        self.render_quantized_with_delay(out, output_delay, |dither, src, dst| {
            dither.quantize_to_u16(src, dst);
        });
    }

    /// Renders and dithers into `cpal::I24` hardware buffer with zero heap allocations.
    pub(super) fn render_i24_with_delay(&mut self, out: &mut [cpal::I24], output_delay: Duration) {
        let mut q24 = [0i32; DSP_BLOCK_SAMPLES];
        self.render_quantized_with_delay(out, output_delay, |dither, src, dst| {
            dither.quantize_to_i24_i32(src, &mut q24[..src.len()]);
            for (slot, &sample) in dst.iter_mut().zip(&q24[..src.len()]) {
                *slot = cpal::I24::new(sample).unwrap_or(cpal::I24::EQUILIBRIUM);
            }
        });
    }

    /// Renders and dithers into `i32` hardware buffer with zero heap allocations, OR forwards
    /// `VoicePayload::BitPerfectRaw` directly without DSP/EQ/volume/dither mutation.
    pub(super) fn render_i32_with_delay(&mut self, out: &mut [i32], output_delay: Duration) {
        self.adopt();
        if self.is_raw_mode() {
            if let Some(tap) = &mut self.tap {
                tap.begin_render();
            }
            let ch = self
                .voice
                .as_ref()
                .map_or(self.channels, |v| v.channels())
                .max(1);
            let sr = u64::from(
                self.voice
                    .as_ref()
                    .map_or(self.sample_rate, |v| v.sample_rate())
                    .max(1),
            );
            let step = ((DSP_BLOCK_SAMPLES / ch).max(1)) * ch;
            let mut raw = [0_u32; DSP_BLOCK_SAMPLES];
            let mut rendered_frames = 0_u64;
            for chunk in out.chunks_mut(step) {
                let len = chunk.len();
                let chunk_delay = output_delay
                    + Duration::from_nanos(rendered_frames.saturating_mul(1_000_000_000) / sr);
                self.render_raw_u32_body(&mut raw[..len], chunk_delay);
                for (dst, &word) in chunk.iter_mut().zip(&raw[..len]) {
                    *dst = word as i32;
                }
                rendered_frames = rendered_frames.saturating_add((len / ch) as u64);
            }
            return;
        }
        self.render_quantized_with_delay(out, output_delay, |dither, src, dst| {
            dither.quantize_to_i32(src, dst);
        });
    }

    #[inline]
    fn is_raw_mode(&self) -> bool {
        self.voice
            .as_ref()
            .is_some_and(|v| v.raw_protocol().is_some())
            || (self.voice.is_none() && self.last_raw_protocol.is_some())
    }

    /// Renders `BitPerfectRaw` `u32` words directly with zero DSP, EQ, ReplayGain, volume scaling,
    /// dither, or heap allocation.
    #[cfg(any(target_os = "linux", test))]
    pub(in crate::player) fn render_raw_u32_with_delay(
        &mut self,
        out: &mut [u32],
        output_delay: Duration,
    ) {
        self.adopt();
        if let Some(tap) = &mut self.tap {
            tap.begin_render();
        }
        self.render_raw_u32_body(out, output_delay);
    }

    fn render_raw_u32_body(&mut self, out: &mut [u32], output_delay: Duration) {
        let mut offset = 0usize;
        while offset < out.len() {
            let Some(raw_proto) = self.voice.as_ref().and_then(|v| v.raw_protocol()) else {
                let (proto, ch) = self
                    .last_raw_protocol
                    .unwrap_or((RawSilenceProtocol::PcmZero, self.channels));
                let aligned = ((out.len() - offset) / ch.max(1)) * ch.max(1);
                fill_raw_silence_words(
                    &mut out[offset..offset + aligned],
                    ch,
                    proto,
                    &mut self.dop_expect_fa,
                );
                out[offset + aligned..].fill(0);
                if let Some(writer) = self.tap.as_mut() {
                    writer.set_stream_state(TapStreamState::Silent);
                }
                return;
            };
            self.last_raw_protocol = Some(raw_proto);
            let step_delay = if offset == 0 {
                output_delay
            } else {
                let ch = raw_proto.1.max(1);
                let sr = u64::from(
                    self.voice
                        .as_ref()
                        .map_or(self.sample_rate, |v| v.sample_rate())
                        .max(1),
                );
                let offset_frames = (offset / ch) as u64;
                output_delay
                    + Duration::from_nanos(offset_frames.saturating_mul(1_000_000_000) / sr)
            };
            let outcome = {
                let Some(voice) = self.voice.as_mut() else {
                    continue;
                };
                voice.render_raw_u32_with_delay(
                    &mut out[offset..],
                    self.tap.as_mut(),
                    step_delay,
                    &mut self.dop_expect_fa,
                )
            };
            offset += outcome.written;
            if outcome.ended_naturally && offset < out.len() {
                if self.promote_or_adopt_after_end() {
                    continue;
                }
                let (proto, ch) = raw_proto;
                let aligned = ((out.len() - offset) / ch.max(1)) * ch.max(1);
                fill_raw_silence_words(
                    &mut out[offset..offset + aligned],
                    ch,
                    proto,
                    &mut self.dop_expect_fa,
                );
                out[offset + aligned..].fill(0);
                if let Some(writer) = self.tap.as_mut() {
                    writer.set_stream_state(TapStreamState::Silent);
                }
                return;
            }
            return;
        }
    }

    /// Renders `BitPerfectRaw` words directly into a packed hardware byte buffer (for WASAPI/ALSA
    /// exclusive streams) with zero heap allocation.
    #[cfg(any(target_os = "windows", target_os = "linux", test))]
    pub(in crate::player) fn render_raw_bytes_with_delay(
        &mut self,
        out: &mut [u8],
        encoding: RawWireEncoding,
        output_delay: Duration,
    ) {
        self.adopt();
        if let Some(tap) = &mut self.tap {
            tap.begin_render();
        }
        let bps = encoding.bytes_per_sample();
        let total_samples = out.len() / bps;
        let ch = self
            .voice
            .as_ref()
            .map_or(self.channels, |v| v.channels())
            .max(1);
        let sr = u64::from(
            self.voice
                .as_ref()
                .map_or(self.sample_rate, |v| v.sample_rate())
                .max(1),
        );
        let step = ((DSP_BLOCK_SAMPLES / ch).max(1)) * ch;
        let mut raw = [0_u32; DSP_BLOCK_SAMPLES];
        let mut rendered_samples = 0usize;
        while rendered_samples < total_samples {
            let take = (total_samples - rendered_samples).min(step);
            let chunk_frames = (rendered_samples / ch) as u64;
            let chunk_delay = output_delay
                + Duration::from_nanos(chunk_frames.saturating_mul(1_000_000_000) / sr);
            self.render_raw_u32_body(&mut raw[..take], chunk_delay);
            let byte_off = rendered_samples * bps;
            let dst = &mut out[byte_off..byte_off + take * bps];
            for (word, slot) in raw[..take].iter().zip(dst.chunks_exact_mut(bps)) {
                match encoding {
                    RawWireEncoding::Le32 => slot.copy_from_slice(&word.to_le_bytes()),
                    #[cfg(any(target_os = "linux", test))]
                    RawWireEncoding::Be32 => slot.copy_from_slice(&word.to_be_bytes()),
                    RawWireEncoding::Packed24Msb => {
                        let le = word.to_le_bytes();
                        slot.copy_from_slice(&le[1..4]);
                    }
                    RawWireEncoding::Int16Top => {
                        let top = ((*word >> 16) as u16).to_le_bytes();
                        slot.copy_from_slice(&top);
                    }
                    #[cfg(any(target_os = "linux", test))]
                    RawWireEncoding::Le16Low => {
                        let low = ((*word & 0xFFFF) as u16).to_le_bytes();
                        slot.copy_from_slice(&low);
                    }
                    #[cfg(any(target_os = "linux", test))]
                    RawWireEncoding::Be16Low => {
                        let low = ((*word & 0xFFFF) as u16).to_be_bytes();
                        slot.copy_from_slice(&low);
                    }
                }
            }
            rendered_samples += take;
        }
        let trailing = total_samples * bps;
        if trailing < out.len() {
            out[trailing..].fill(0);
        }
    }

    /// Renders into fallback `cpal` sample formats (`i8`/`u8`/`u24`/`u32`/`i64`/`u64`) with zero
    /// heap allocations.
    pub(super) fn render_sample_with_delay<T>(&mut self, out: &mut [T], output_delay: Duration)
    where
        T: cpal::Sample + cpal::FromSample<f32>,
    {
        self.adopt();
        if let Some(tap) = &mut self.tap {
            tap.begin_render();
        }
        let step = self.chunk_step().min(DSP_BLOCK_SAMPLES);
        let ch = self
            .voice
            .as_ref()
            .map_or(self.channels, |v| v.channels())
            .max(1);
        let sr = u64::from(
            self.voice
                .as_ref()
                .map_or(self.sample_rate, |v| v.sample_rate())
                .max(1),
        );
        let mut scratch_f64 = [0.0f64; DSP_BLOCK_SAMPLES];
        let mut scratch_f32 = [0.0f32; DSP_BLOCK_SAMPLES];
        let mut rendered_frames = 0u64;
        for chunk in out.chunks_mut(step) {
            let chunk_delay = output_delay
                + Duration::from_nanos(rendered_frames.saturating_mul(1_000_000_000) / sr);
            let len = chunk.len();
            self.render_f64_body(&mut scratch_f64[..len], chunk_delay);
            DitherQuantizer::convert_to_f32(&scratch_f64[..len], &mut scratch_f32[..len]);
            for (dst, &sample) in chunk.iter_mut().zip(&scratch_f32[..len]) {
                *dst = cpal::Sample::from_sample(sample);
            }
            rendered_frames = rendered_frames.saturating_add((len / ch) as u64);
        }
    }
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::assert_no_alloc;

    use super::*;

    #[test]
    fn bit_perfect_raw_render_dop_and_native_dsd_is_zero_alloc_and_preserves_dop_silence_markers_on_underrun_or_pause()
     {
        let ch = NonZeroU16::new(2).unwrap();
        let sr = NonZeroU32::new(176_400).unwrap();

        // 1. DoP voice: 2 leading switch-delay frames + 2 real DoP frames, then pause & underrun.
        let control = Arc::new(PlaybackControl::new(true, false, 0, ch, sr));
        let (mut words_tx, words_rx) = rtrb::RingBuffer::new(32);
        let (mut tap_tx, tap_rx) = rtrb::RingBuffer::new(64);
        let underruns = Arc::new(AtomicU64::new(0));
        let (voice, _rings) = Voice::new_bit_perfect_raw(
            Arc::clone(&control),
            RawRingReader::new(words_rx, Some(tap_rx)),
            2,
            44_100,
            RawSilenceProtocol::DopAlternating0x05Fa0x69 {
                msb_aligned_in_32: true,
            },
            2, // 2 leading DoP silence frames
            Arc::clone(&underruns),
            1,
        );

        let real_words = [
            0x05AA_5500_u32,
            0x05AA_5500_u32,
            0xFA12_3400_u32,
            0xFA12_3400_u32,
        ];
        for w in real_words {
            words_tx.push(w).unwrap();
        }
        for _ in 0..8 {
            tap_tx.push(0.25_f32).unwrap();
        }

        let hub = Arc::new(AudioTapHub::new());
        let mut tap_writer = hub.install_stream();
        let tap = crate::tap::AudioTap::new(Arc::clone(&hub));
        let _lease = tap.subscribe();

        let dither = Arc::new(AtomicU8::new(0));
        let (mut ends, mut rt) = rt_output(Some(&hub), dither, 2, 176_400);
        ends.inbox
            .push(VoiceSubmission {
                voice,
                handoff: VoiceHandoff::Immediate,
                gapless_epoch: 0,
            })
            .ok();
        let _ = ends;

        let mut out_dop = [0_u32; 12];
        assert_no_alloc(|| {
            rt.render_raw_u32_with_delay(&mut out_dop, Duration::ZERO);
        });
        assert_eq!(out_dop[0..2], [0x0569_6900, 0x0569_6900]);
        assert_eq!(out_dop[2..4], [0xFA69_6900, 0xFA69_6900]);
        assert_eq!(out_dop[4..8], real_words);
        assert_eq!(out_dop[8..10], [0x0569_6900, 0x0569_6900]);
        assert_eq!(out_dop[10..12], [0xFA69_6900, 0xFA69_6900]);
        assert!(underruns.load(Ordering::Relaxed) >= 1);

        words_tx.push(0x0599_8800).unwrap();
        words_tx.push(0x0599_8800).unwrap();
        control.paused.store(true, Ordering::Release);
        let mut paused_out = [0_u32; 4];
        assert_no_alloc(|| {
            rt.render_raw_u32_with_delay(&mut paused_out, Duration::ZERO);
        });
        assert_eq!(
            paused_out,
            [0x0569_6900, 0x0569_6900, 0xFA69_6900, 0xFA69_6900]
        );
        assert_eq!(words_rx_remaining(&words_tx), 2);

        let (mut dsd_tx, dsd_rx) = rtrb::RingBuffer::new(16);
        let dsd_sr = NonZeroU32::new(88_200).unwrap();
        let dsd_ctrl = Arc::new(PlaybackControl::new(true, false, 0, ch, dsd_sr));
        let (mut dsd_voice, _) = Voice::new_bit_perfect_raw(
            Arc::clone(&dsd_ctrl),
            RawRingReader::new(dsd_rx, None),
            2,
            88_200,
            RawSilenceProtocol::NativeDsd0x69,
            1,
            Arc::new(AtomicU64::new(0)),
            2,
        );
        let dsd_word_l = 0xAA55_FF00_u32;
        let dsd_word_r = 0x1122_3344_u32;
        dsd_tx.push(dsd_word_l).unwrap();
        dsd_tx.push(dsd_word_r).unwrap();

        let mut dsd_out = [0_u32; 6];
        let mut unused_dop = false;
        assert_no_alloc(|| {
            let _ = dsd_voice.render_raw(&mut dsd_out, Some(&mut tap_writer), &mut unused_dop);
        });
        assert_eq!(
            dsd_out,
            [
                0x6969_6969,
                0x6969_6969,
                dsd_word_l,
                dsd_word_r,
                0x6969_6969,
                0x6969_6969
            ]
        );

        for (enc, expected_len) in [
            (RawWireEncoding::Le32, 16),
            (RawWireEncoding::Be32, 16),
            (RawWireEncoding::Packed24Msb, 12),
            (RawWireEncoding::Int16Top, 8),
            (RawWireEncoding::Le16Low, 8),
            (RawWireEncoding::Be16Low, 8),
        ] {
            let (byte_ends, mut byte_rt) = rt_output(None, Arc::new(AtomicU8::new(0)), 2, 176_400);
            byte_rt.set_idle_raw_protocol(
                RawSilenceProtocol::DopAlternating0x05Fa0x69 {
                    msb_aligned_in_32: true,
                },
                2,
            );
            let _ = byte_ends;
            let mut packed = [0_u8; 16];
            assert_no_alloc(|| {
                byte_rt.render_raw_bytes_with_delay(
                    &mut packed[..expected_len],
                    enc,
                    Duration::ZERO,
                );
            });
            if enc == RawWireEncoding::Packed24Msb {
                assert_eq!(
                    &packed[..12],
                    &[
                        0x69, 0x69, 0x05, 0x69, 0x69, 0x05, 0x69, 0x69, 0xFA, 0x69, 0x69, 0xFA
                    ]
                );
            }
        }
    }

    fn words_rx_remaining(tx: &Producer<u32>) -> usize {
        tx.buffer().capacity() - tx.slots()
    }

    #[test]
    fn dop_marker_alternation_survives_odd_frame_underrun_pause_and_switch_silence() {
        let ch = NonZeroU16::new(2).unwrap();
        let sr = NonZeroU32::new(176_400).unwrap();
        let (mut words_tx, words_rx) = rtrb::RingBuffer::new(32);
        let control = Arc::new(PlaybackControl::new(true, false, 0, ch, sr));
        let underruns = Arc::new(AtomicU64::new(0));
        let (voice, _) = Voice::new_bit_perfect_raw(
            Arc::clone(&control),
            RawRingReader::new(words_rx, None),
            2,
            176_400,
            RawSilenceProtocol::DopAlternating0x05Fa0x69 {
                msb_aligned_in_32: true,
            },
            3,
            Arc::clone(&underruns),
            2,
        );
        words_tx.push(0x05AA_5500_u32).unwrap();
        words_tx.push(0x05AA_5500_u32).unwrap();
        words_tx.push(0xFA12_3400_u32).unwrap();
        words_tx.push(0xFA12_3400_u32).unwrap();

        let dither = Arc::new(AtomicU8::new(0));
        let (mut ends, mut rt) = rt_output(None, dither, 2, 176_400);
        ends.inbox
            .push(VoiceSubmission {
                voice,
                handoff: VoiceHandoff::Immediate,
                gapless_epoch: 0,
            })
            .ok();
        let _ = ends;

        let mut b1 = [0_u32; 10];
        rt.render_raw_u32_with_delay(&mut b1, Duration::ZERO);
        control.paused.store(true, Ordering::Release);
        let mut b2 = [0_u32; 6];
        rt.render_raw_u32_with_delay(&mut b2, Duration::ZERO);
        control.paused.store(false, Ordering::Release);
        let mut b3 = [0_u32; 4];
        rt.render_raw_u32_with_delay(&mut b3, Duration::ZERO);

        let mut markers = Vec::new();
        for block in [b1.as_slice(), b2.as_slice(), b3.as_slice()] {
            for frame in block.as_chunks::<2>().0 {
                markers.push(((frame[0] >> 24) & 0xFF) as u8);
            }
        }
        assert_eq!(
            markers,
            vec![0x05, 0xFA, 0x05, 0xFA, 0x05, 0xFA, 0x05, 0xFA, 0x05, 0xFA],
            "DoP markers must strictly alternate 0x05/0xFA across odd-frame pause & underrun"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn rt_output_ordered_dsp_node_chain_swap_fade_crossfade_automix_and_pre_dsp_tap_is_zero_alloc()
    {
        use super::super::dsp_chain::{
            SharedDspMeters, TrackLoudnessMeta, compile_callback_dsp_plan,
        };
        use crate::tap::{AudioTap, AudioTapSnapshot, TapPoint};
        use assert_no_alloc::{reset_violation_count, violation_count};
        use rv_core::{
            CompressorPreset, CrossfeedDspConfig, CrossfeedPreset, DspChainNode,
            DspProcessorConfig, DspWorkspaceSettings, DynamicCompressorConfig, EqCurvePreset,
            GainLimiterConfig, GraphicEqBandCount, GraphicEqConfig, MAX_PEQ_BANDS,
            ParametricEqConfig, PeqBandConfig, PeqChannelTarget, PeqFilterKind, StereoMatrixConfig,
        };

        let ch = NonZeroU16::new(2).unwrap();
        let sr = NonZeroU32::new(48_000).unwrap();
        let bands_a: Vec<PeqBandConfig> = (0..MAX_PEQ_BANDS)
            .map(|i| PeqBandConfig {
                enabled: true,
                kind: match i % 8 {
                    0 => PeqFilterKind::Peaking,
                    1 => PeqFilterKind::LowShelf,
                    2 => PeqFilterKind::HighShelf,
                    3 => PeqFilterKind::LowPass,
                    4 => PeqFilterKind::HighPass,
                    5 => PeqFilterKind::Notch,
                    6 => PeqFilterKind::BandPass,
                    _ => PeqFilterKind::AllPass,
                },
                freq_hz: 40.0 * 1.25_f64.powi(i as i32),
                gain_db: if i % 2 == 0 { 3.5 } else { -2.5 },
                q: 1.2,
                channel: match i % 3 {
                    0 => PeqChannelTarget::StereoLinked,
                    1 => PeqChannelTarget::LeftOnly,
                    _ => PeqChannelTarget::RightOnly,
                },
            })
            .collect();

        let ws_a = DspWorkspaceSettings {
            enabled: true,
            nodes: vec![
                DspChainNode {
                    id: "peq".to_owned(),
                    enabled: true,
                    processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
                        curve: EqCurvePreset::Custom,
                        auto_preamp: false,
                        preamp_db: -4.0,
                        bands: bands_a,
                    }),
                },
                DspChainNode {
                    id: "geq".to_owned(),
                    enabled: true,
                    processor: DspProcessorConfig::GraphicEq(GraphicEqConfig {
                        band_count: GraphicEqBandCount::Bands31,
                        curve: EqCurvePreset::BassBoost,
                        preamp_db: 0.0,
                        ..GraphicEqConfig::default()
                    }),
                },
                DspChainNode {
                    id: "cf".to_owned(),
                    enabled: true,
                    processor: DspProcessorConfig::Crossfeed(CrossfeedDspConfig {
                        preset: CrossfeedPreset::DefaultBs2b,
                        cutoff_hz: 700,
                        feed_tenths_db: 45,
                    }),
                },
                DspChainNode {
                    id: "comp".to_owned(),
                    enabled: true,
                    processor: DspProcessorConfig::DynamicCompressor(DynamicCompressorConfig {
                        preset: CompressorPreset::LateNight,
                        ..DynamicCompressorConfig::default()
                    }),
                },
                DspChainNode {
                    id: "lim".to_owned(),
                    enabled: true,
                    processor: DspProcessorConfig::GainLimiter(GainLimiterConfig {
                        input_gain_db: 2.0,
                        ceiling_dbtp: -0.5,
                        oversample_4x: true,
                    }),
                },
            ],
            ..DspWorkspaceSettings::default()
        };

        let ws_b = DspWorkspaceSettings {
            enabled: true,
            nodes: vec![DspChainNode {
                id: "stereo".to_owned(),
                enabled: true,
                processor: DspProcessorConfig::StereoMatrix(StereoMatrixConfig {
                    balance_percent: 15,
                    width_percent: 120,
                    swap_lr: false,
                    mono_fold: true,
                    invert_left: true,
                    invert_right: false,
                }),
            }],
            ..DspWorkspaceSettings::default()
        };

        let ws_bypass = DspWorkspaceSettings {
            enabled: false,
            nodes: ws_b.nodes.clone(),
            ..DspWorkspaceSettings::default()
        };

        let meters = Arc::new(SharedDspMeters::default());
        meters.configure_from_nodes(&ws_a);
        let meta = TrackLoudnessMeta::default();
        let plan_a = compile_callback_dsp_plan(&ws_a, 2, 48_000, &meta).unwrap();
        let plan_b = compile_callback_dsp_plan(&ws_b, 2, 48_000, &meta).unwrap();
        let plan_bypass = compile_callback_dsp_plan(&ws_bypass, 2, 48_000, &meta).unwrap();

        let (mut pcm_tx, pcm_rx) = rtrb::RingBuffer::new(8192 * 2);
        let (mut pcm2_tx, pcm2_rx) = rtrb::RingBuffer::new(8192 * 2);
        for frame in 0..4096 {
            let s = 0.7 * (frame as f64 * 0.05).sin();
            pcm_tx.push(s).unwrap();
            pcm_tx.push(-s * 0.5).unwrap();
            pcm2_tx.push(s * 0.5).unwrap();
            pcm2_tx.push(s * 0.5).unwrap();
        }

        let clipping_flag = Arc::new(AtomicBool::new(false));
        let dsp_stage = DspStage::with_workspace(
            BiquadEqBank::new(48_000.0, 2, &[]).unwrap(),
            None,
            false,
            Arc::new(AtomicU64::new(0)),
            2,
            48_000,
            Arc::clone(&clipping_flag),
            Some(Arc::clone(&meters)),
            Some(plan_a),
        );
        let control = Arc::new(PlaybackControl::new(true, false, 0, ch, sr));
        let (voice, mut rings) = Voice::new(
            control,
            RingReader::new(pcm_rx),
            dsp_stage,
            Arc::new(AtomicU64::new(1.0_f64.to_bits())),
            Arc::new(AtomicU64::new(0)),
            42,
            Arc::new(AtomicBool::new(false)),
        );

        let dsp_stage2 = DspStage::new(
            BiquadEqBank::new(48_000.0, 2, &[]).unwrap(),
            None,
            false,
            Arc::new(AtomicU64::new(0)),
            2,
        );
        let control2 = Arc::new(PlaybackControl::new(true, false, 0, ch, sr));
        let (voice2, _rings2) = Voice::new(
            control2,
            RingReader::new(pcm2_rx),
            dsp_stage2,
            Arc::new(AtomicU64::new(1.0_f64.to_bits())),
            Arc::new(AtomicU64::new(0)),
            43,
            Arc::new(AtomicBool::new(false)),
        );

        let hub = Arc::new(AudioTapHub::new());
        hub.set_stream_silent();
        let tap = AudioTap::new(Arc::clone(&hub));
        let _lease = tap.subscribe();
        let dither = Arc::new(AtomicU8::new(DitherMode::Tpdf as u8));
        let (mut ends, mut rt) = rt_output(Some(&hub), dither, 2, 48_000);
        ends.inbox
            .push(VoiceSubmission {
                voice,
                handoff: VoiceHandoff::Immediate,
                gapless_epoch: 0,
            })
            .unwrap();
        ends.inbox
            .push(VoiceSubmission {
                voice: voice2,
                handoff: VoiceHandoff::Crossfade {
                    trigger_at_frame: 1024,
                    overlap_frames: 512,
                    curve: CrossfadeCurve::AutomixFilterSweep,
                },
                gapless_epoch: 0,
            })
            .unwrap();
        let _keep_tx = (pcm_tx, pcm2_tx);

        let mut out_f32 = [0.0_f32; 512 * 2];
        let mut out_i16 = [0_i16; 512 * 2];

        rt.render(&mut out_f32);

        reset_violation_count();
        assert_no_alloc(|| {
            // 1. Steady 24-band PEQ + 31-band GEQ + Crossfeed + Compressor + 4x TruePeak Limiter.
            rt.render(&mut out_f32);
            // 2. Push new chain plan (crossfading 128 frames + trigger AutomixFilterSweep overlap).
            let _ = rings.dsp_plans.push(plan_b);
            rt.render_i16_with_delay(&mut out_i16, Duration::ZERO);
            // 3. Push Bypass plan + complete crossfade retirement into `ends.retired`.
            let _ = rings.dsp_plans.push(plan_bypass);
            rt.render(&mut out_f32);
        });
        assert_eq!(
            violation_count(),
            0,
            "RtOutput callback allocated during ordered DspNodeChain, crossfade, or PreDsp tap"
        );

        // Drain retired chains & retired voices off-RT cleanly.
        while let Ok(retired_chain) = rings.retired_dsp_chains.pop() {
            drop(retired_chain);
        }
        while let Ok(retired_voice) = ends.retired.pop() {
            drop(retired_voice);
        }

        let mut pre_snap = AudioTapSnapshot::default();
        let mut post_snap = AudioTapSnapshot::default();
        tap.read_snapshot(TapPoint::PreDsp, 256, &mut pre_snap);
        tap.read_snapshot(TapPoint::PreFader, 256, &mut post_snap);
        assert!(!pre_snap.samples.is_empty());
        assert_eq!(pre_snap.samples.len(), post_snap.samples.len());
    }
}
