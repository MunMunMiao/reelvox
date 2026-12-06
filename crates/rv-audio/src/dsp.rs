//! Click-free gain smoothing and zero-allocation RBJ peaking EQ.
//!
//! EQ coefficients are compiled into an [`EqPlan`] off the audio callback; the callback only
//! applies a plan ([`BiquadEqBank::apply_plan`]), which never allocates or frees.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum channel count stored inline inside each [`BiquadStage`] without heap allocation.
const INLINE_CHANNELS: usize = 8;

/// Stereo tile size (in frames) used for L1-resident stage fusion in [`BiquadEqBank`].
/// At 32 frames, any feedback state above `1e-20` cannot decay to `f64` subnormals (`2.2e-308`)
/// within a single tile before `sanitize_state` flushes registers cleanly to `0.0`.
const STEREO_TILE_FRAMES: usize = 32;

/// Default smoothing window (in frames, ~2.7 ms at 48 kHz) for click-free EQ / gain transitions.
pub const DEFAULT_SMOOTH_FRAMES: u32 = 128;

/// Feedback state magnitude threshold (~-400 dBFS) below which biquad registers flush to `0.0`.
///
/// Well below 24-bit (-144 dBFS) and 32-bit float (-192 dBFS) noise floors, while orders of
/// magnitude above `f32::MIN_POSITIVE` (`1.175e-38`) and `f64::MIN_POSITIVE` (`2.225e-308`),
/// preventing subnormal microcode traps on x86_64 and ARM64 silence tails.
pub const DENORMAL_FLUSH_THRESHOLD: f64 = 1.0e-20;

/// Output `f32` magnitude threshold (~-600 dBFS) flushed to `0.0` so downstream `f32` mixers
/// and resamplers never observe IEEE-754 `f32` subnormals (`< 1.175e-38`).
const F32_DENORMAL_FLUSH_THRESHOLD: f64 = 1.0e-30;

/// Gain threshold (in dB) below which a peaking band is indistinguishable from unity (`0.00001 dB`)
/// and is fast-bypassed at zero per-sample CPU cost.
pub const IDENTITY_GAIN_EPSILON_DB: f64 = 1.0e-5;

/// Invalid DSP constructor arguments.
#[derive(Debug, Error, Clone, Copy, PartialEq)]
pub enum DspError {
    #[error("channels must be a positive integer, got {0}")]
    InvalidChannels(usize),
    #[error("sampleRate must be positive, got {0}")]
    InvalidSampleRate(f64),
    #[error("EQ band freqHz ({freq_hz}) must be within (0, {nyquist})")]
    FreqOutOfRange { freq_hz: f64, nyquist: f64 },
    #[error("EQ band q ({0}) must be positive")]
    InvalidQ(f64),
    #[error("at most {max} EQ bands may be active, got {got}")]
    TooManyBands { max: usize, got: usize },
}

/// One peaking-EQ band. `q` defaults to `1.414` when omitted.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EqBand {
    pub freq_hz: f64,
    pub gain_db: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReplayGainMode {
    #[default]
    Off,
    Track,
    Album,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ReplayGainSettings {
    pub mode: ReplayGainMode,
    pub preamp_db: f64,
    pub prevent_clipping: bool,
}

impl ReplayGainSettings {
    pub(crate) fn gain_db(self, tags: &BTreeMap<String, Vec<String>>) -> Option<f64> {
        let scopes: [(&str, &str); 2] = match self.mode {
            ReplayGainMode::Off => return None,
            ReplayGainMode::Track => [
                ("REPLAYGAIN_TRACK_GAIN", "REPLAYGAIN_TRACK_PEAK"),
                ("REPLAYGAIN_ALBUM_GAIN", "REPLAYGAIN_ALBUM_PEAK"),
            ],
            ReplayGainMode::Album => [
                ("REPLAYGAIN_ALBUM_GAIN", "REPLAYGAIN_ALBUM_PEAK"),
                ("REPLAYGAIN_TRACK_GAIN", "REPLAYGAIN_TRACK_PEAK"),
            ],
        };
        let parse_tag = |key: &str| {
            tags.get(key)?.iter().find_map(|raw| {
                let trimmed = raw.trim();
                let stripped = if trimmed.len() >= 2
                    && trimmed.as_bytes()[trimmed.len() - 2..].eq_ignore_ascii_case(b"db")
                {
                    trimmed[..trimmed.len() - 2].trim()
                } else {
                    trimmed
                };
                stripped
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
            })
        };
        let (peak_key, gain) = scopes
            .into_iter()
            .find_map(|(gain_key, peak_key)| parse_tag(gain_key).map(|gain| (peak_key, gain)))?;
        let mut gain = gain
            + if self.preamp_db.is_finite() {
                self.preamp_db
            } else {
                0.0
            };
        if self.prevent_clipping
            && let Some(peak) = parse_tag(peak_key).filter(|peak| *peak > 0.0)
        {
            gain = gain.min(-20.0 * peak.log10());
        }
        gain.is_finite().then_some(gain)
    }
}

/// Click-free per-frame linear gain smoother with fast unity bypass and denormal flushing.
#[derive(Debug, Clone, Copy)]
pub struct SmoothedGain {
    current: f32,
    target: f32,
    step: f32,
    frames_left: u32,
    smooth_frames: u32,
}

impl Default for SmoothedGain {
    fn default() -> Self {
        Self::new(1.0, DEFAULT_SMOOTH_FRAMES)
    }
}

impl SmoothedGain {
    pub fn new(initial_gain: f32, smooth_frames: u32) -> Self {
        let clean = sanitize_gain(initial_gain);
        Self {
            current: clean,
            target: clean,
            step: 0.0,
            frames_left: 0,
            smooth_frames: smooth_frames.max(1),
        }
    }

    pub fn from_db(gain_db: f64, smooth_frames: u32) -> Self {
        Self::new(db_to_linear_f32(gain_db), smooth_frames)
    }

    #[inline]
    pub fn current(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    #[inline]
    pub fn is_smoothing(&self) -> bool {
        self.frames_left > 0
    }

    #[inline]
    pub fn is_unity(&self) -> bool {
        self.frames_left == 0 && (self.current - 1.0).abs() <= 1.0e-6
    }

    pub fn set_immediate(&mut self, gain: f32) {
        let clean = sanitize_gain(gain);
        self.current = clean;
        self.target = clean;
        self.step = 0.0;
        self.frames_left = 0;
    }

    pub fn set_target(&mut self, target_gain: f32) {
        let clean = sanitize_gain(target_gain);
        if (clean - self.target).abs() <= 1.0e-7 && (clean != 0.0 || self.target == 0.0) {
            return;
        }
        self.target = clean;
        if (clean - self.current).abs() <= 1.0e-7 {
            self.current = clean;
            self.step = 0.0;
            self.frames_left = 0;
            return;
        }
        self.frames_left = self.smooth_frames;
        self.step = (clean - self.current) / (self.smooth_frames as f32);
    }

    pub fn set_target_db(&mut self, gain_db: f64) {
        self.set_target(db_to_linear_f32(gain_db));
    }

    /// Scales `samples` in place with zero heap allocations. Fast-bypasses unity gain.
    pub fn process_in_place(&mut self, samples: &mut [f32], channels: usize) {
        let channels = channels.max(1);
        if samples.is_empty() || self.is_unity() {
            return;
        }
        if self.frames_left == 0 {
            let gain = self.current;
            if gain == 0.0 {
                samples.fill(0.0);
                return;
            }
            for sample in samples {
                let s = if sample.is_finite() {
                    *sample * gain
                } else {
                    0.0
                };
                *sample = flush_denormal_f32(s);
            }
            return;
        }
        for frame in samples.chunks_exact_mut(channels) {
            let gain = if self.frames_left > 0 {
                self.current += self.step;
                self.frames_left -= 1;
                if self.frames_left == 0 {
                    self.current = self.target;
                    self.step = 0.0;
                }
                self.current
            } else {
                self.current
            };
            for sample in frame {
                let s = if sample.is_finite() {
                    *sample * gain
                } else {
                    0.0
                };
                *sample = flush_denormal_f32(s);
            }
        }
    }
    /// Copies whole interleaved frames from `src` into `dst`, applying the smoothed gain in a
    /// single allocation-free pass. Fast-bypasses steady unity and zero gains.
    pub fn apply_copy(&mut self, dst: &mut [f32], src: &[f32], channels: usize) {
        let channels = channels.max(1);
        let len = (dst.len().min(src.len()) / channels) * channels;
        if len == 0 {
            return;
        }
        let dst = &mut dst[..len];
        let src = &src[..len];
        if self.is_unity() {
            dst.copy_from_slice(src);
            return;
        }
        if self.frames_left == 0 {
            let gain = self.current;
            if gain == 0.0 {
                dst.fill(0.0);
                return;
            }
            for (d, &s) in dst.iter_mut().zip(src) {
                let scaled = if s.is_finite() { s * gain } else { 0.0 };
                *d = flush_denormal_f32(scaled);
            }
            return;
        }
        for (dst_frame, src_frame) in dst
            .chunks_exact_mut(channels)
            .zip(src.chunks_exact(channels))
        {
            let gain = if self.frames_left > 0 {
                self.current += self.step;
                self.frames_left -= 1;
                if self.frames_left == 0 {
                    self.current = self.target;
                    self.step = 0.0;
                }
                self.current
            } else {
                self.current
            };
            for (d, &s) in dst_frame.iter_mut().zip(src_frame) {
                let scaled = if s.is_finite() { s * gain } else { 0.0 };
                *d = flush_denormal_f32(scaled);
            }
        }
    }
}

#[inline]
fn sanitize_gain(gain: f32) -> f32 {
    if gain.is_finite() && gain >= 0.0 {
        flush_denormal_f32(gain)
    } else {
        1.0
    }
}

#[inline]
pub(crate) fn db_to_linear_f32(gain_db: f64) -> f32 {
    if !gain_db.is_finite() || gain_db.abs() <= IDENTITY_GAIN_EPSILON_DB {
        1.0
    } else {
        10.0f64.powf(gain_db / 20.0) as f32
    }
}

/// 4-lane unrolled sum of squares of finite interleaved PCM samples.
#[inline]
pub(crate) fn compute_pcm_sum_squares(samples: &[f32]) -> f64 {
    let (chunks, remainder) = samples.as_chunks::<4>();
    let mut acc0 = 0.0f64;
    let mut acc1 = 0.0f64;
    let mut acc2 = 0.0f64;
    let mut acc3 = 0.0f64;
    for chunk in chunks {
        let s0 = if chunk[0].is_finite() {
            f64::from(chunk[0])
        } else {
            0.0
        };
        let s1 = if chunk[1].is_finite() {
            f64::from(chunk[1])
        } else {
            0.0
        };
        let s2 = if chunk[2].is_finite() {
            f64::from(chunk[2])
        } else {
            0.0
        };
        let s3 = if chunk[3].is_finite() {
            f64::from(chunk[3])
        } else {
            0.0
        };
        acc0 = s0.mul_add(s0, acc0);
        acc1 = s1.mul_add(s1, acc1);
        acc2 = s2.mul_add(s2, acc2);
        acc3 = s3.mul_add(s3, acc3);
    }
    let mut sum_squares = (acc0 + acc1) + (acc2 + acc3);
    for &sample in remainder {
        if sample.is_finite() {
            let value = f64::from(sample);
            sum_squares = value.mul_add(value, sum_squares);
        }
    }
    sum_squares
}

/// Root-mean-square of interleaved PCM. Empty input is `0`.
pub fn compute_pcm_rms(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    (compute_pcm_sum_squares(samples) / samples.len() as f64).sqrt()
}

/// Applies optional ReplayGain linear preamp and optional peak limiting `[-1.0, 1.0]` in-place
/// while computing RMS in a single 4-lane unrolled pass over `samples`.
pub(crate) fn finalize_block_and_rms(
    samples: &mut [f32],
    preamp: Option<f32>,
    limit_peaks: bool,
) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let gain = preamp.filter(|g| g.is_finite() && (*g - 1.0).abs() > 1.0e-7);
    if gain.is_none() && !limit_peaks {
        return compute_pcm_rms(samples);
    }
    let scale = gain.unwrap_or(1.0);
    let has_gain = gain.is_some();
    let (chunks, remainder) = samples.as_chunks_mut::<4>();
    let mut acc0 = 0.0f64;
    let mut acc1 = 0.0f64;
    let mut acc2 = 0.0f64;
    let mut acc3 = 0.0f64;
    #[inline(always)]
    fn transform(sample: f32, scale: f32, has_gain: bool, limit_peaks: bool) -> f32 {
        let mut s = if has_gain { sample * scale } else { sample };
        if limit_peaks {
            s = s.clamp(-1.0, 1.0);
        }
        s
    }
    for chunk in chunks {
        let s0 = transform(chunk[0], scale, has_gain, limit_peaks);
        let s1 = transform(chunk[1], scale, has_gain, limit_peaks);
        let s2 = transform(chunk[2], scale, has_gain, limit_peaks);
        let s3 = transform(chunk[3], scale, has_gain, limit_peaks);
        chunk[0] = s0;
        chunk[1] = s1;
        chunk[2] = s2;
        chunk[3] = s3;
        let v0 = if s0.is_finite() { f64::from(s0) } else { 0.0 };
        let v1 = if s1.is_finite() { f64::from(s1) } else { 0.0 };
        let v2 = if s2.is_finite() { f64::from(s2) } else { 0.0 };
        let v3 = if s3.is_finite() { f64::from(s3) } else { 0.0 };
        acc0 = v0.mul_add(v0, acc0);
        acc1 = v1.mul_add(v1, acc1);
        acc2 = v2.mul_add(v2, acc2);
        acc3 = v3.mul_add(v3, acc3);
    }
    let mut sum_squares = (acc0 + acc1) + (acc2 + acc3);
    for sample in remainder {
        let s = transform(*sample, scale, has_gain, limit_peaks);
        *sample = s;
        if s.is_finite() {
            let v = f64::from(s);
            sum_squares = v.mul_add(v, sum_squares);
        }
    }
    (sum_squares / samples.len() as f64).sqrt()
}

#[derive(Debug, Clone, Copy)]
struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl BiquadCoeffs {
    const UNITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    fn peaking(freq_hz: f64, gain_db: f64, q: f64, sample_rate: f64) -> Self {
        let amp = 10.0f64.powf(gain_db / 40.0);
        let w0 = std::f64::consts::TAU * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let inv_a0 = 1.0 / (1.0 + alpha / amp);
        Self {
            b0: (1.0 + alpha * amp) * inv_a0,
            b1: (-2.0 * cos_w0) * inv_a0,
            b2: (1.0 - alpha * amp) * inv_a0,
            a1: (-2.0 * cos_w0) * inv_a0,
            a2: (1.0 - alpha / amp) * inv_a0,
        }
    }

    #[inline]
    fn approx_eq(self, other: Self) -> bool {
        (self.b0 - other.b0).abs() <= 1.0e-12
            && (self.b1 - other.b1).abs() <= 1.0e-12
            && (self.b2 - other.b2).abs() <= 1.0e-12
            && (self.a1 - other.a1).abs() <= 1.0e-12
            && (self.a2 - other.a2).abs() <= 1.0e-12
    }
}

/// Zero-allocation inline state for `<= 8` channels (mono, stereo, 5.1, 7.1), with heap
/// fallback only for `> 8` channels.
#[derive(Debug, Clone)]
enum ChannelState {
    Inline {
        z1: [f64; INLINE_CHANNELS],
        z2: [f64; INLINE_CHANNELS],
    },
    Heap {
        z1: Vec<f64>,
        z2: Vec<f64>,
    },
}

impl ChannelState {
    fn new(channels: usize) -> Self {
        if channels <= INLINE_CHANNELS {
            Self::Inline {
                z1: [0.0; INLINE_CHANNELS],
                z2: [0.0; INLINE_CHANNELS],
            }
        } else {
            Self::Heap {
                z1: vec![0.0; channels],
                z2: vec![0.0; channels],
            }
        }
    }

    fn reset(&mut self) {
        match self {
            Self::Inline { z1, z2 } => {
                z1.fill(0.0);
                z2.fill(0.0);
            }
            Self::Heap { z1, z2 } => {
                z1.fill(0.0);
                z2.fill(0.0);
            }
        }
    }

    fn has_energy(&self, channels: usize) -> bool {
        match self {
            Self::Inline { z1, z2 } => z1[..channels]
                .iter()
                .chain(z2[..channels].iter())
                .any(|v| v.abs() >= DENORMAL_FLUSH_THRESHOLD),
            Self::Heap { z1, z2 } => z1
                .iter()
                .chain(z2.iter())
                .any(|v| v.abs() >= DENORMAL_FLUSH_THRESHOLD),
        }
    }

    #[inline(always)]
    fn slices_mut(&mut self) -> (&mut [f64], &mut [f64]) {
        match self {
            Self::Inline { z1, z2 } => (z1.as_mut_slice(), z2.as_mut_slice()),
            Self::Heap { z1, z2 } => (z1.as_mut_slice(), z2.as_mut_slice()),
        }
    }
}

#[derive(Debug, Clone)]
struct CoeffRamp {
    target: BiquadCoeffs,
    step_b0: f64,
    step_b1: f64,
    step_b2: f64,
    step_a1: f64,
    step_a2: f64,
    frames_left: u32,
    retire_when_done: bool,
}

/// Transposed Direct Form II (TDF-II) biquad stage with inline state and denormal protection.
#[derive(Debug, Clone)]
struct BiquadStage {
    coeffs: BiquadCoeffs,
    ramp: Option<CoeffRamp>,
    state: ChannelState,
    retired: bool,
}

impl BiquadStage {
    fn new(coeffs: BiquadCoeffs, channels: usize) -> Self {
        Self {
            coeffs,
            ramp: None,
            state: ChannelState::new(channels),
            retired: false,
        }
    }

    fn ramp_to(&mut self, target: BiquadCoeffs, frames: u32, retire_when_done: bool) {
        self.retired = false;
        if frames == 0 || self.coeffs.approx_eq(target) {
            self.coeffs = target;
            self.ramp = None;
            self.retired = retire_when_done;
            return;
        }
        let inv = 1.0 / f64::from(frames);
        self.ramp = Some(CoeffRamp {
            target,
            step_b0: (target.b0 - self.coeffs.b0) * inv,
            step_b1: (target.b1 - self.coeffs.b1) * inv,
            step_b2: (target.b2 - self.coeffs.b2) * inv,
            step_a1: (target.a1 - self.coeffs.a1) * inv,
            step_a2: (target.a2 - self.coeffs.a2) * inv,
            frames_left: frames,
            retire_when_done,
        });
    }

    #[inline(always)]
    fn step_ramp(&mut self) -> BiquadCoeffs {
        if let Some(ramp) = &mut self.ramp {
            self.coeffs.b0 += ramp.step_b0;
            self.coeffs.b1 += ramp.step_b1;
            self.coeffs.b2 += ramp.step_b2;
            self.coeffs.a1 += ramp.step_a1;
            self.coeffs.a2 += ramp.step_a2;
            ramp.frames_left -= 1;
            if ramp.frames_left == 0 {
                self.coeffs = ramp.target;
                self.retired = ramp.retire_when_done;
                self.ramp = None;
            }
        }
        self.coeffs
    }
}

#[inline(always)]
fn sanitize_input_f64(sample: f32) -> f64 {
    if sample.is_finite() {
        f64::from(sample)
    } else {
        0.0
    }
}

#[inline(always)]
fn sanitize_state(z: f64) -> f64 {
    if !z.is_finite() || z.abs() < DENORMAL_FLUSH_THRESHOLD {
        0.0
    } else {
        z
    }
}

#[inline(always)]
fn flush_denormal_f32(sample: f32) -> f32 {
    if !sample.is_finite() || sample.abs() < 1.0e-30 {
        0.0
    } else {
        sample
    }
}

#[inline(always)]
fn sanitize_output_f32(y: f64) -> f32 {
    if !y.is_finite() || y.abs() < F32_DENORMAL_FLUSH_THRESHOLD {
        0.0
    } else {
        y.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
    }
}

/// Maximum number of active (non-unity) EQ bands. Every [`BiquadEqBank`] preallocates this
/// many stages so that applying a new [`EqPlan`] never allocates.
pub const MAX_EQ_BANDS: usize = 32;

/// Target coefficients for every active band at one sample rate, compiled off the real-time
/// thread. `Copy`, so it can cross a lock-free ring.
#[derive(Debug, Clone, Copy)]
pub struct EqPlan {
    coeffs: [BiquadCoeffs; MAX_EQ_BANDS],
    len: usize,
}

impl EqPlan {
    /// Validates `bands` and compiles the active ones for `sample_rate`.
    pub fn compile(sample_rate: f64, bands: &[EqBand]) -> Result<Self, DspError> {
        if !sample_rate.is_finite() || sample_rate <= 0.0 {
            return Err(DspError::InvalidSampleRate(sample_rate));
        }
        let nyquist = sample_rate / 2.0;
        let mut plan = Self {
            coeffs: [BiquadCoeffs::UNITY; MAX_EQ_BANDS],
            len: 0,
        };
        let mut active = 0usize;
        for band in bands {
            if band.gain_db == 0.0 {
                continue;
            }
            if !band.gain_db.is_finite() {
                return Err(DspError::InvalidQ(f64::NAN));
            }
            if !band.freq_hz.is_finite() || band.freq_hz <= 0.0 || band.freq_hz >= nyquist {
                return Err(DspError::FreqOutOfRange {
                    freq_hz: band.freq_hz,
                    nyquist,
                });
            }
            let q = band.q.unwrap_or(1.414);
            if !q.is_finite() || q <= 0.0 {
                return Err(DspError::InvalidQ(q));
            }
            if band.gain_db.abs() <= IDENTITY_GAIN_EPSILON_DB {
                continue;
            }
            if active < MAX_EQ_BANDS {
                plan.coeffs[active] =
                    BiquadCoeffs::peaking(band.freq_hz, band.gain_db, q, sample_rate);
            }
            active += 1;
        }
        if active > MAX_EQ_BANDS {
            return Err(DspError::TooManyBands {
                max: MAX_EQ_BANDS,
                got: active,
            });
        }
        plan.len = active;
        Ok(plan)
    }

    /// Number of active (non-unity) bands.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn targets(&self) -> &[BiquadCoeffs] {
        &self.coeffs[..self.len]
    }
}

/// Cascaded RBJ peaking filters using zero-allocation TDF-II stages.
///
/// Bands with `gain_db == 0` (or `|gain_db| <= 1e-5` dB) are fast-bypassed at zero per-sample cost.
#[derive(Debug, Clone)]
pub struct BiquadEqBank {
    sample_rate: f64,
    channels: usize,
    /// Active stages in band order. Capacity is [`MAX_EQ_BANDS`].
    stages: Vec<BiquadStage>,
    /// Preallocated idle stages; `stages.len() + spare.len() == MAX_EQ_BANDS` always holds, so
    /// adding or retiring a band moves a stage between the two without (de)allocating.
    spare: Vec<BiquadStage>,
}

impl BiquadEqBank {
    pub fn new(sample_rate: f64, channels: usize, bands: &[EqBand]) -> Result<Self, DspError> {
        if !sample_rate.is_finite() || sample_rate <= 0.0 {
            return Err(DspError::InvalidSampleRate(sample_rate));
        }
        if channels == 0 {
            return Err(DspError::InvalidChannels(channels));
        }
        let plan = EqPlan::compile(sample_rate, bands)?;
        let mut stages = Vec::with_capacity(MAX_EQ_BANDS);
        stages.extend(
            plan.targets()
                .iter()
                .map(|coeffs| BiquadStage::new(*coeffs, channels)),
        );
        let mut spare = Vec::with_capacity(MAX_EQ_BANDS);
        spare.extend(
            (stages.len()..MAX_EQ_BANDS).map(|_| BiquadStage::new(BiquadCoeffs::UNITY, channels)),
        );
        Ok(Self {
            sample_rate,
            channels,
            stages,
            spare,
        })
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// Click-free live update of EQ bands.
    ///
    /// Existing stages keep their continuous TDF-II registers and linearly interpolate
    /// coefficients over [`DEFAULT_SMOOTH_FRAMES`]. Newly added bands ramp smoothly from unity,
    /// and removed/0 dB bands with stored energy ramp to unity before retiring automatically.
    pub fn update_bands(&mut self, bands: &[EqBand]) -> Result<(), DspError> {
        let plan = EqPlan::compile(self.sample_rate, bands)?;
        self.apply_plan(&plan);
        Ok(())
    }

    /// [`Self::update_bands`] with targets compiled elsewhere. Never allocates or frees, so the
    /// audio callback may call it; `plan` must have been compiled for this bank's sample rate.
    pub fn apply_plan(&mut self, plan: &EqPlan) {
        let targets = plan.targets();
        let shared_len = self.stages.len().min(targets.len());
        for (stage, target) in self.stages[..shared_len]
            .iter_mut()
            .zip(targets[..shared_len].iter().copied())
        {
            if stage.state.has_energy(self.channels) {
                stage.ramp_to(target, DEFAULT_SMOOTH_FRAMES, false);
            } else {
                stage.coeffs = target;
                stage.ramp = None;
                stage.retired = false;
            }
        }
        if targets.len() > shared_len {
            for target in targets[shared_len..].iter().copied() {
                let Some(mut stage) = self.spare.pop() else {
                    break;
                };
                stage.coeffs = BiquadCoeffs::UNITY;
                stage.ramp = None;
                stage.retired = false;
                stage.state.reset();
                stage.ramp_to(target, DEFAULT_SMOOTH_FRAMES, false);
                self.stages.push(stage);
            }
        } else if self.stages.len() > shared_len {
            for stage in &mut self.stages[shared_len..] {
                if stage.state.has_energy(self.channels) {
                    stage.ramp_to(BiquadCoeffs::UNITY, DEFAULT_SMOOTH_FRAMES, true);
                } else {
                    stage.retired = true;
                }
            }
            self.recycle_retired();
        }
    }

    /// Moves retired stages to the spare pool, keeping the order of the active ones.
    fn recycle_retired(&mut self) {
        let mut index = 0;
        while index < self.stages.len() {
            if self.stages[index].retired {
                let stage = self.stages.remove(index);
                self.spare.push(stage);
            } else {
                index += 1;
            }
        }
    }

    #[inline]
    pub fn is_bypassed(&self) -> bool {
        self.stages.is_empty()
    }

    #[inline]
    pub fn is_smoothing(&self) -> bool {
        self.stages.iter().any(|stage| stage.ramp.is_some())
    }

    #[inline]
    pub fn active_stage_count(&self) -> usize {
        self.stages.len()
    }

    pub fn reset(&mut self) {
        for stage in &mut self.stages {
            if let Some(ramp) = stage.ramp.take() {
                stage.coeffs = ramp.target;
                stage.retired = ramp.retire_when_done;
            }
            stage.state.reset();
        }
        self.recycle_retired();
    }

    /// Processes an interleaved PCM block in-place with zero heap allocations.
    #[inline]
    pub fn process_block(&mut self, samples: &mut [f32]) {
        self.process_in_place(samples);
    }

    #[inline]
    pub fn process_in_place(&mut self, samples: &mut [f32]) {
        if self.stages.is_empty() || samples.is_empty() {
            return;
        }
        self.process_active_in_place(samples);
    }

    fn process_active_in_place(&mut self, samples: &mut [f32]) {
        if self.is_smoothing() {
            self.process_ramped(samples);
            self.recycle_retired();
            return;
        }
        match self.channels {
            2 => self.process_stereo_steady(samples),
            1 => self.process_mono_steady(samples),
            _ => self.process_multichannel_steady(samples),
        }
    }

    #[inline(always)]
    fn process_stereo_tile(stages: &mut [BiquadStage], tile: &mut [[f64; 2]]) {
        // Software-pipelined 4-stage and 2-stage fused TDF-II loops:
        // - Reorders `b1 * x + z2` ahead of `(-a1) * y` to cut loop-carried recurrence
        //   latency from 3 sequential FMAs (12 cycles) down to 2 FMAs (8 cycles);
        // - Fuses 4 independent stage recurrences x 2 stereo channels = 8 parallel FMA
        //   chains in registers, saturating hardware SIMD FMA execution units.
        let mut stage_slice = stages;
        while stage_slice.len() >= 4 {
            let (quad, rest) = stage_slice.split_at_mut(4);
            stage_slice = rest;
            let (s01, s23) = quad.split_at_mut(2);
            let (s0, s1) = s01.split_at_mut(1);
            let (s2, s3) = s23.split_at_mut(1);
            let c0 = s0[0].coeffs;
            let c1 = s1[0].coeffs;
            let c2 = s2[0].coeffs;
            let c3 = s3[0].coeffs;
            let (z0_1, z0_2) = s0[0].state.slices_mut();
            let (z1_1, z1_2) = s1[0].state.slices_mut();
            let (z2_1, z2_2) = s2[0].state.slices_mut();
            let (z3_1, z3_2) = s3[0].state.slices_mut();

            let (mut a1_l, mut a2_l, mut a1_r, mut a2_r) = (z0_1[0], z0_2[0], z0_1[1], z0_2[1]);
            let (mut b1_l, mut b2_l, mut b1_r, mut b2_r) = (z1_1[0], z1_2[0], z1_1[1], z1_2[1]);
            let (mut d1_l, mut d2_l, mut d1_r, mut d2_r) = (z2_1[0], z2_2[0], z2_1[1], z2_2[1]);
            let (mut e1_l, mut e2_l, mut e1_r, mut e2_r) = (z3_1[0], z3_2[0], z3_1[1], z3_2[1]);

            for frame in tile.iter_mut() {
                let x0_l = frame[0];
                let x0_r = frame[1];
                let y0_l = c0.b0.mul_add(x0_l, a1_l);
                let y0_r = c0.b0.mul_add(x0_r, a1_r);
                let p0_1l = c0.b1.mul_add(x0_l, a2_l);
                let p0_1r = c0.b1.mul_add(x0_r, a2_r);
                a1_l = (-c0.a1).mul_add(y0_l, p0_1l);
                a1_r = (-c0.a1).mul_add(y0_r, p0_1r);
                a2_l = (-c0.a2).mul_add(y0_l, c0.b2 * x0_l);
                a2_r = (-c0.a2).mul_add(y0_r, c0.b2 * x0_r);

                let y1_l = c1.b0.mul_add(y0_l, b1_l);
                let y1_r = c1.b0.mul_add(y0_r, b1_r);
                let p1_1l = c1.b1.mul_add(y0_l, b2_l);
                let p1_1r = c1.b1.mul_add(y0_r, b2_r);
                b1_l = (-c1.a1).mul_add(y1_l, p1_1l);
                b1_r = (-c1.a1).mul_add(y1_r, p1_1r);
                b2_l = (-c1.a2).mul_add(y1_l, c1.b2 * y0_l);
                b2_r = (-c1.a2).mul_add(y1_r, c1.b2 * y0_r);

                let y2_l = c2.b0.mul_add(y1_l, d1_l);
                let y2_r = c2.b0.mul_add(y1_r, d1_r);
                let p2_1l = c2.b1.mul_add(y1_l, d2_l);
                let p2_1r = c2.b1.mul_add(y1_r, d2_r);
                d1_l = (-c2.a1).mul_add(y2_l, p2_1l);
                d1_r = (-c2.a1).mul_add(y2_r, p2_1r);
                d2_l = (-c2.a2).mul_add(y2_l, c2.b2 * y1_l);
                d2_r = (-c2.a2).mul_add(y2_r, c2.b2 * y1_r);

                let y3_l = c3.b0.mul_add(y2_l, e1_l);
                let y3_r = c3.b0.mul_add(y2_r, e1_r);
                let p3_1l = c3.b1.mul_add(y2_l, e2_l);
                let p3_1r = c3.b1.mul_add(y2_r, e2_r);
                e1_l = (-c3.a1).mul_add(y3_l, p3_1l);
                e1_r = (-c3.a1).mul_add(y3_r, p3_1r);
                e2_l = (-c3.a2).mul_add(y3_l, c3.b2 * y2_l);
                e2_r = (-c3.a2).mul_add(y3_r, c3.b2 * y2_r);

                frame[0] = y3_l;
                frame[1] = y3_r;
            }

            z0_1[0] = sanitize_state(a1_l);
            z0_2[0] = sanitize_state(a2_l);
            z0_1[1] = sanitize_state(a1_r);
            z0_2[1] = sanitize_state(a2_r);

            z1_1[0] = sanitize_state(b1_l);
            z1_2[0] = sanitize_state(b2_l);
            z1_1[1] = sanitize_state(b1_r);
            z1_2[1] = sanitize_state(b2_r);

            z2_1[0] = sanitize_state(d1_l);
            z2_2[0] = sanitize_state(d2_l);
            z2_1[1] = sanitize_state(d1_r);
            z2_2[1] = sanitize_state(d2_r);

            z3_1[0] = sanitize_state(e1_l);
            z3_2[0] = sanitize_state(e2_l);
            z3_1[1] = sanitize_state(e1_r);
            z3_2[1] = sanitize_state(e2_r);
        }

        while stage_slice.len() >= 2 {
            let (pair, rest) = stage_slice.split_at_mut(2);
            stage_slice = rest;
            let (s0, s1) = pair.split_at_mut(1);
            let c0 = s0[0].coeffs;
            let c1 = s1[0].coeffs;
            let (z0_1, z0_2) = s0[0].state.slices_mut();
            let (z1_1, z1_2) = s1[0].state.slices_mut();

            let (mut a1_l, mut a2_l, mut a1_r, mut a2_r) = (z0_1[0], z0_2[0], z0_1[1], z0_2[1]);
            let (mut b1_l, mut b2_l, mut b1_r, mut b2_r) = (z1_1[0], z1_2[0], z1_1[1], z1_2[1]);

            for frame in tile.iter_mut() {
                let x0_l = frame[0];
                let x0_r = frame[1];
                let y0_l = c0.b0.mul_add(x0_l, a1_l);
                let y0_r = c0.b0.mul_add(x0_r, a1_r);
                let p0_1l = c0.b1.mul_add(x0_l, a2_l);
                let p0_1r = c0.b1.mul_add(x0_r, a2_r);
                a1_l = (-c0.a1).mul_add(y0_l, p0_1l);
                a1_r = (-c0.a1).mul_add(y0_r, p0_1r);
                a2_l = (-c0.a2).mul_add(y0_l, c0.b2 * x0_l);
                a2_r = (-c0.a2).mul_add(y0_r, c0.b2 * x0_r);

                let y1_l = c1.b0.mul_add(y0_l, b1_l);
                let y1_r = c1.b0.mul_add(y0_r, b1_r);
                let p1_1l = c1.b1.mul_add(y0_l, b2_l);
                let p1_1r = c1.b1.mul_add(y0_r, b2_r);
                b1_l = (-c1.a1).mul_add(y1_l, p1_1l);
                b1_r = (-c1.a1).mul_add(y1_r, p1_1r);
                b2_l = (-c1.a2).mul_add(y1_l, c1.b2 * y0_l);
                b2_r = (-c1.a2).mul_add(y1_r, c1.b2 * y0_r);

                frame[0] = y1_l;
                frame[1] = y1_r;
            }

            z0_1[0] = sanitize_state(a1_l);
            z0_2[0] = sanitize_state(a2_l);
            z0_1[1] = sanitize_state(a1_r);
            z0_2[1] = sanitize_state(a2_r);

            z1_1[0] = sanitize_state(b1_l);
            z1_2[0] = sanitize_state(b2_l);
            z1_1[1] = sanitize_state(b1_r);
            z1_2[1] = sanitize_state(b2_r);
        }

        for stage in stage_slice {
            let c = stage.coeffs;
            let (z1, z2) = stage.state.slices_mut();
            let mut z1_l = z1[0];
            let mut z2_l = z2[0];
            let mut z1_r = z1[1];
            let mut z2_r = z2[1];
            for frame in tile.iter_mut() {
                let x_l = frame[0];
                let x_r = frame[1];
                let y_l = c.b0.mul_add(x_l, z1_l);
                let y_r = c.b0.mul_add(x_r, z1_r);
                let p1_l = c.b1.mul_add(x_l, z2_l);
                let p1_r = c.b1.mul_add(x_r, z2_r);
                z1_l = (-c.a1).mul_add(y_l, p1_l);
                z1_r = (-c.a1).mul_add(y_r, p1_r);
                z2_l = (-c.a2).mul_add(y_l, c.b2 * x_l);
                z2_r = (-c.a2).mul_add(y_r, c.b2 * x_r);
                frame[0] = y_l;
                frame[1] = y_r;
            }
            z1[0] = sanitize_state(z1_l);
            z2[0] = sanitize_state(z2_l);
            z1[1] = sanitize_state(z1_r);
            z2[1] = sanitize_state(z2_r);
        }
    }

    fn process_stereo_steady(&mut self, samples: &mut [f32]) {
        let (frames, _) = samples.as_chunks_mut::<2>();
        if frames.is_empty() {
            return;
        }
        let mut tile = [[0.0f64; 2]; STEREO_TILE_FRAMES];
        let (full_tiles, tail_frames) = frames.as_chunks_mut::<STEREO_TILE_FRAMES>();
        for chunk in full_tiles {
            for (dst, src) in tile.iter_mut().zip(chunk.iter()) {
                dst[0] = sanitize_input_f64(src[0]);
                dst[1] = sanitize_input_f64(src[1]);
            }
            Self::process_stereo_tile(&mut self.stages, &mut tile);
            for (dst, src) in chunk.iter_mut().zip(tile.iter()) {
                dst[0] = sanitize_output_f32(src[0]);
                dst[1] = sanitize_output_f32(src[1]);
            }
        }
        if !tail_frames.is_empty() {
            let n = tail_frames.len();
            for (dst, src) in tile[..n].iter_mut().zip(tail_frames.iter()) {
                dst[0] = sanitize_input_f64(src[0]);
                dst[1] = sanitize_input_f64(src[1]);
            }
            Self::process_stereo_tile(&mut self.stages, &mut tile[..n]);
            for (dst, src) in tail_frames.iter_mut().zip(tile[..n].iter()) {
                dst[0] = sanitize_output_f32(src[0]);
                dst[1] = sanitize_output_f32(src[1]);
            }
        }
    }

    fn process_mono_steady(&mut self, samples: &mut [f32]) {
        const MONO_TILE: usize = 32;
        let mut tile = [0.0f64; MONO_TILE];
        for chunk in samples.chunks_mut(MONO_TILE) {
            let n = chunk.len();
            for (dst, &src) in tile[..n].iter_mut().zip(chunk.iter()) {
                *dst = sanitize_input_f64(src);
            }
            for stage in &mut self.stages {
                let c = stage.coeffs;
                let (z1, z2) = stage.state.slices_mut();
                let mut s1 = z1[0];
                let mut s2 = z2[0];
                for x in &mut tile[..n] {
                    let x0 = *x;
                    let y0 = c.b0.mul_add(x0, s1);
                    let p1 = c.b1.mul_add(x0, s2);
                    s1 = (-c.a1).mul_add(y0, p1);
                    s2 = (-c.a2).mul_add(y0, c.b2 * x0);
                    *x = y0;
                }
                z1[0] = sanitize_state(s1);
                z2[0] = sanitize_state(s2);
            }
            for (dst, &src) in chunk.iter_mut().zip(tile[..n].iter()) {
                *dst = sanitize_output_f32(src);
            }
        }
    }

    fn process_multichannel_steady(&mut self, samples: &mut [f32]) {
        const MULTICHANNEL_TILE_FRAMES: usize = 32;
        let channels = self.channels;
        let aligned = (samples.len() / channels) * channels;
        if aligned == 0 {
            return;
        }
        let tile_samples = MULTICHANNEL_TILE_FRAMES * channels;
        for tile in samples[..aligned].chunks_mut(tile_samples) {
            for sample in tile.iter_mut() {
                if !sample.is_finite() {
                    *sample = 0.0;
                }
            }
            for stage in &mut self.stages {
                let c = stage.coeffs;
                let (z1, z2) = stage.state.slices_mut();
                let z1 = &mut z1[..channels];
                let z2 = &mut z2[..channels];
                for frame in tile.chunks_exact_mut(channels) {
                    for ((sample, s1), s2) in frame.iter_mut().zip(z1.iter_mut()).zip(z2.iter_mut())
                    {
                        let x0 = f64::from(*sample);
                        let y0 = c.b0.mul_add(x0, *s1);
                        let p1 = c.b1.mul_add(x0, *s2);
                        *s1 = (-c.a1).mul_add(y0, p1);
                        *s2 = (-c.a2).mul_add(y0, c.b2 * x0);
                        *sample = sanitize_output_f32(y0);
                    }
                }
                for s in z1.iter_mut().chain(z2.iter_mut()) {
                    *s = sanitize_state(*s);
                }
            }
        }
    }

    fn process_ramped(&mut self, samples: &mut [f32]) {
        let channels = self.channels;
        if channels <= INLINE_CHANNELS {
            let mut f64_frame = [0.0f64; INLINE_CHANNELS];
            for tile in samples.chunks_mut(STEREO_TILE_FRAMES * channels) {
                for frame in tile.chunks_exact_mut(channels) {
                    for (dst, &src) in f64_frame[..channels].iter_mut().zip(frame.iter()) {
                        *dst = sanitize_input_f64(src);
                    }
                    for stage in &mut self.stages {
                        if stage.retired {
                            continue;
                        }
                        let c = stage.step_ramp();
                        let (z1, z2) = stage.state.slices_mut();
                        for ((x, s1), s2) in f64_frame[..channels]
                            .iter_mut()
                            .zip(z1[..channels].iter_mut())
                            .zip(z2[..channels].iter_mut())
                        {
                            let x0 = *x;
                            let y0 = c.b0.mul_add(x0, *s1);
                            let p1 = c.b1.mul_add(x0, *s2);
                            *s1 = (-c.a1).mul_add(y0, p1);
                            *s2 = (-c.a2).mul_add(y0, c.b2 * x0);
                            *x = y0;
                        }
                    }
                    for (dst, &src) in frame.iter_mut().zip(f64_frame[..channels].iter()) {
                        *dst = sanitize_output_f32(src);
                    }
                }
                for stage in &mut self.stages {
                    let (z1, z2) = stage.state.slices_mut();
                    for s in z1[..channels].iter_mut().chain(z2[..channels].iter_mut()) {
                        *s = sanitize_state(*s);
                    }
                }
            }
            return;
        }
        for frame in samples.chunks_exact_mut(channels) {
            for sample in frame.iter_mut() {
                if !sample.is_finite() {
                    *sample = 0.0;
                }
            }
            for stage in &mut self.stages {
                if stage.retired {
                    continue;
                }
                let c = stage.step_ramp();
                let (z1, z2) = stage.state.slices_mut();
                for ((sample, s1), s2) in frame
                    .iter_mut()
                    .zip(z1[..channels].iter_mut())
                    .zip(z2[..channels].iter_mut())
                {
                    let x0 = f64::from(*sample);
                    let y0 = c.b0.mul_add(x0, *s1);
                    *s1 = sanitize_state(c.b1.mul_add(x0, (-c.a1).mul_add(y0, *s2)));
                    *s2 = sanitize_state(c.b2.mul_add(x0, -c.a2 * y0));
                    *sample = sanitize_output_f32(y0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_gain_uses_matching_peak_for_mode_and_fallback() {
        let mut tags = BTreeMap::from([
            ("REPLAYGAIN_TRACK_GAIN".to_owned(), vec!["+6 dB".to_owned()]),
            ("REPLAYGAIN_TRACK_PEAK".to_owned(), vec!["0.8".to_owned()]),
            ("REPLAYGAIN_ALBUM_GAIN".to_owned(), vec!["-8 DB".to_owned()]),
            ("REPLAYGAIN_ALBUM_PEAK".to_owned(), vec!["0.99".to_owned()]),
        ]);
        let mut settings = ReplayGainSettings {
            mode: ReplayGainMode::Album,
            preamp_db: 3.0,
            prevent_clipping: true,
        };
        assert_eq!(settings.gain_db(&tags), Some(-5.0));
        tags.remove("REPLAYGAIN_ALBUM_GAIN");
        assert!((settings.gain_db(&tags).unwrap() + 20.0 * 0.8_f64.log10()).abs() < 1.0e-8);
        settings.mode = ReplayGainMode::Track;
        settings.prevent_clipping = false;
        assert_eq!(settings.gain_db(&tags), Some(9.0));
        settings.mode = ReplayGainMode::Off;
        assert_eq!(settings.gain_db(&tags), None);
    }

    #[test]
    fn rms_of_known_square() {
        assert_eq!(compute_pcm_rms(&[]), 0.0);
        let rms = compute_pcm_rms(&[3.0, 4.0]);
        assert!((rms - (12.5f64).sqrt()).abs() < 1e-6);
    }

    #[test]
    fn biquad_validates_bypass_and_shapes_a_dual_tone() {
        assert!(matches!(
            BiquadEqBank::new(0.0, 2, &[]),
            Err(DspError::InvalidSampleRate(_))
        ));
        assert!(matches!(
            BiquadEqBank::new(f64::NAN, 2, &[]),
            Err(DspError::InvalidSampleRate(_))
        ));
        assert!(matches!(
            BiquadEqBank::new(48_000.0, 0, &[]),
            Err(DspError::InvalidChannels(0))
        ));
        assert!(matches!(
            BiquadEqBank::new(
                48_000.0,
                2,
                &[EqBand {
                    freq_hz: 25_000.0,
                    gain_db: 3.0,
                    q: None
                }]
            ),
            Err(DspError::FreqOutOfRange { .. })
        ));
        assert!(matches!(
            BiquadEqBank::new(
                48_000.0,
                2,
                &[EqBand {
                    freq_hz: 440.0,
                    gain_db: 3.0,
                    q: Some(0.0)
                }]
            ),
            Err(DspError::InvalidQ(_))
        ));
        assert!(matches!(
            BiquadEqBank::new(
                48_000.0,
                2,
                &[EqBand {
                    freq_hz: 440.0,
                    gain_db: 3.0,
                    q: Some(f64::INFINITY)
                }]
            ),
            Err(DspError::InvalidQ(_))
        ));

        let mut bypassed = BiquadEqBank::new(
            48_000.0,
            2,
            &[EqBand {
                freq_hz: 25_000.0,
                gain_db: 0.0,
                q: None,
            }],
        )
        .unwrap();
        assert!(bypassed.is_bypassed());
        let mut passthrough = [0.5, -0.5];
        bypassed.process_in_place(&mut passthrough);
        assert_eq!(passthrough, [0.5, -0.5]);
        bypassed.reset();

        let mut active = BiquadEqBank::new(
            48_000.0,
            2,
            &[EqBand {
                freq_hz: 440.0,
                gain_db: 3.0,
                q: None,
            }],
        )
        .unwrap();
        assert!(!active.is_bypassed());
        active.process_in_place(&mut [0.2, -0.2, 0.3, -0.3]);
        active.reset();

        let sample_rate = 48_000.0;
        let frames = 48_000;
        let mut flat = vec![0.0f32; frames * 2];
        for frame in 0..frames {
            let t = frame as f64 / sample_rate;
            flat[frame * 2] = (std::f64::consts::TAU * 440.0 * t).sin() as f32;
            flat[frame * 2 + 1] = (std::f64::consts::TAU * 880.0 * t).sin() as f32;
        }
        let flat_rms = compute_pcm_rms(&flat);
        let mut boosted = flat.clone();
        let mut cut = flat.clone();
        let bands_boost = [
            EqBand {
                freq_hz: 440.0,
                gain_db: 6.0,
                q: Some(1.414),
            },
            EqBand {
                freq_hz: 880.0,
                gain_db: 6.0,
                q: Some(1.414),
            },
        ];
        let bands_cut = [
            EqBand {
                freq_hz: 440.0,
                gain_db: -12.0,
                q: Some(1.414),
            },
            EqBand {
                freq_hz: 880.0,
                gain_db: -12.0,
                q: Some(1.414),
            },
        ];
        BiquadEqBank::new(sample_rate, 2, &bands_boost)
            .unwrap()
            .process_in_place(&mut boosted);
        BiquadEqBank::new(sample_rate, 2, &bands_cut)
            .unwrap()
            .process_in_place(&mut cut);
        let boosted_rms = compute_pcm_rms(&boosted);
        let cut_rms = compute_pcm_rms(&cut);
        assert!(flat_rms > 0.1, "flat {flat_rms}");
        assert!(
            boosted_rms > flat_rms * 1.5,
            "boosted {boosted_rms} flat {flat_rms}"
        );
        assert!(cut_rms < flat_rms * 0.4, "cut {cut_rms} flat {flat_rms}");
    }

    #[test]
    fn biquad_flushes_denormals_on_silence_tail_and_recovers_from_nan_inf() {
        let bands = [
            EqBand {
                freq_hz: 60.0,
                gain_db: 12.0,
                q: Some(4.0),
            },
            EqBand {
                freq_hz: 4_000.0,
                gain_db: -9.0,
                q: Some(2.0),
            },
        ];
        let mut eq = BiquadEqBank::new(48_000.0, 2, &bands).unwrap();

        // Excite feedback state, then inject NaN / Inf / subnormal inputs followed by long silence.
        let mut burst = vec![0.75f32; 512];
        burst[10] = f32::NAN;
        burst[11] = f32::INFINITY;
        burst[12] = f32::NEG_INFINITY;
        burst[13] = f32::from_bits(1); // smallest positive f32 subnormal (~1.4e-45)
        eq.process_in_place(&mut burst);
        assert!(
            burst
                .iter()
                .all(|s| s.is_finite() && (*s == 0.0 || !s.is_subnormal())),
            "corrupted input poisoned output with non-finite or subnormal samples"
        );

        let mut silence = vec![0.0f32; 2048];
        // A 60 Hz +12 dB Q=4 peaking filter has pole Q_eff = Q * 10^(12/40) ~ 7.98 (tau ~ 2,032
        // frames, ~93,600 frames to decay below 1e-20). 128 blocks of 1,024 stereo frames
        // (131,072 frames) verifies zero subnormals throughout ringdown and full flush-to-zero.
        for _ in 0..128 {
            silence.fill(0.0);
            eq.process_in_place(&mut silence);
            assert!(
                silence
                    .iter()
                    .all(|s| s.is_finite() && (*s == 0.0 || !s.is_subnormal())),
                "silence tail produced f32 subnormal"
            );
        }
        assert!(
            silence.iter().all(|&s| s == 0.0),
            "silence tail did not flush cleanly to zero"
        );
        for stage in &eq.stages {
            assert!(
                !stage.state.has_energy(2),
                "feedback registers retained residual denormal energy"
            );
        }

        // Also verify 6-channel (5.1 inline) and 10-channel (heap) single-buffer long silence
        // tails tile-flush cleanly mid-buffer without producing subnormals.
        for channels in [6usize, 10usize] {
            let mut mc_eq = BiquadEqBank::new(
                48_000.0,
                channels,
                &[EqBand {
                    freq_hz: 12_000.0,
                    gain_db: 6.0,
                    q: Some(1.414),
                }],
            )
            .unwrap();
            let mut long_buf = vec![0.0f32; 8_192 * channels];
            for sample in &mut long_buf[..channels * 16] {
                *sample = 0.8;
            }
            long_buf[channels] = f32::NAN;
            long_buf[channels + 1] = f32::INFINITY;
            mc_eq.process_in_place(&mut long_buf);
            assert!(
                long_buf
                    .iter()
                    .all(|s| s.is_finite() && (*s == 0.0 || !s.is_subnormal())),
                "multichannel ({channels}ch) leaked non-finite or subnormal samples"
            );
            assert!(
                long_buf[long_buf.len() - channels * 32..]
                    .iter()
                    .all(|&s| s == 0.0),
                "multichannel ({channels}ch) did not tile-flush mid-buffer to zero"
            );
            for stage in &mc_eq.stages {
                assert!(!stage.state.has_energy(channels));
            }
        }
    }

    #[test]
    fn biquad_smooth_update_avoids_clicks_and_retires_flat_bands() {
        let sample_rate = 48_000.0;
        let frames = 1024;
        let mut continuous = vec![0.0f32; frames * 2];
        for frame in 0..frames {
            let t = frame as f64 / sample_rate;
            let sample = (std::f64::consts::TAU * 440.0 * t).sin() as f32 * 0.4;
            continuous[frame * 2] = sample;
            continuous[frame * 2 + 1] = sample;
        }
        let mut eq = BiquadEqBank::new(sample_rate, 2, &[]).unwrap();
        assert!(eq.is_bypassed());

        let (first_half, second_half) = continuous.split_at_mut(frames);
        eq.process_in_place(first_half);
        // Engage a strong +12 dB boost mid-sine-wave and verify smooth continuity across the boundary.
        eq.update_bands(&[EqBand {
            freq_hz: 440.0,
            gain_db: 12.0,
            q: Some(1.414),
        }])
        .unwrap();
        assert!(eq.is_smoothing());
        let prev_l = first_half[first_half.len() - 2];
        eq.process_in_place(second_half);
        let boundary_step = (second_half[0] - prev_l).abs();
        assert!(
            boundary_step < 0.08,
            "unexpected click step {boundary_step} when engaging +12dB EQ"
        );
        assert!(!eq.is_smoothing());
        assert!(!eq.is_bypassed());

        // Returning to 0 dB ramps smoothly to unity and then auto-retires to zero-cost bypass.
        eq.update_bands(&[EqBand {
            freq_hz: 440.0,
            gain_db: 0.0,
            q: Some(1.414),
        }])
        .unwrap();
        assert!(eq.is_smoothing());
        let mut tail = vec![0.1f32; (DEFAULT_SMOOTH_FRAMES as usize + 16) * 2];
        eq.process_in_place(&mut tail);
        assert!(eq.is_bypassed());
        assert_eq!(eq.active_stage_count(), 0);
    }

    #[test]
    fn smoothed_gain_ramps_without_clicks_and_bypasses_unity() {
        let mut gain = SmoothedGain::new(1.0, 64);
        assert!(gain.is_unity());
        gain.set_target(0.25);
        assert!(gain.is_smoothing());
        let mut block = vec![1.0f32; 64 * 2];
        gain.process_in_place(&mut block, 2);
        assert!(!gain.is_smoothing());
        assert!((gain.current() - 0.25).abs() < 1.0e-6);
        assert!(block[0] > 0.95 && block[0] < 1.0);
        assert!((block[block.len() - 1] - 0.25).abs() < 1.0e-6);

        // apply_copy handles subnormal flushing, exact-zero mute snap from tiny gains,
        // and high channel counts (> 8) without panicking or losing ramp monotonicity.
        let mut copy_gain = SmoothedGain::new(1.0e-35, 16);
        assert_eq!(copy_gain.current(), 0.0);
        copy_gain.set_immediate(5.0e-8);
        copy_gain.set_target(0.0);
        assert_eq!(copy_gain.current(), 0.0);
        assert_eq!(copy_gain.target(), 0.0);
        assert!(!copy_gain.is_smoothing());

        let src = vec![0.5f32; 32 * 12];
        let mut dst = vec![99.0f32; 32 * 12];
        copy_gain.apply_copy(&mut dst, &src, 12);
        assert!(dst.iter().all(|&sample| sample == 0.0));

        copy_gain.set_immediate(1.0);
        copy_gain.set_target(0.25);
        copy_gain.apply_copy(&mut dst, &src, 12);
        assert!(!copy_gain.is_smoothing());
        assert!((copy_gain.current() - 0.25).abs() < 1.0e-6);
        // First 16 frames strictly decrease toward 0.5 * 0.25 = 0.125.
        for frame in 1..16 {
            assert!(
                dst[frame * 12] < dst[(frame - 1) * 12],
                "frame {frame} not monotonic: {} vs {}",
                dst[frame * 12],
                dst[(frame - 1) * 12]
            );
        }
        assert!((dst[31 * 12] - 0.125).abs() < 1.0e-6);
    }

    #[test]
    fn eq_band_serde_roundtrip() {
        let band = EqBand {
            freq_hz: 1000.0,
            gain_db: -3.5,
            q: Some(0.7),
        };
        let json = serde_json::to_string(&band).unwrap();
        assert!(json.contains("freqHz"));
        assert!(json.contains("gainDb"));
        let back: EqBand = serde_json::from_str(&json).unwrap();
        assert_eq!(back, band);
        let omitted: EqBand = serde_json::from_str(r#"{"freqHz":440,"gainDb":0}"#).unwrap();
        assert_eq!(omitted.q, None);
    }

    #[test]
    fn biquad_process_block_matches_reference_across_channels_and_ramps() {
        let bands = [
            EqBand {
                freq_hz: 120.0,
                gain_db: 5.5,
                q: Some(1.414),
            },
            EqBand {
                freq_hz: 1_200.0,
                gain_db: -4.0,
                q: Some(1.1),
            },
            EqBand {
                freq_hz: 8_500.0,
                gain_db: 3.0,
                q: Some(0.9),
            },
        ];
        for channels in [1usize, 2usize, 6usize] {
            let frames = 200;
            let mut input = vec![0.0f32; frames * channels];
            for f in 0..frames {
                for c in 0..channels {
                    let t = f as f64 / 48_000.0;
                    input[f * channels + c] =
                        ((t * 440.0 * (c + 1) as f64 * std::f64::consts::TAU).sin() * 0.3) as f32;
                }
            }
            let mut ref_eq = BiquadEqBank::new(48_000.0, channels, &bands).unwrap();
            let mut blk_eq = BiquadEqBank::new(48_000.0, channels, &bands).unwrap();
            let mut expected = input.clone();
            let mut actual = input.clone();
            ref_eq.process_in_place(&mut expected);
            blk_eq.process_block(&mut actual);
            assert_eq!(actual, expected, "steady mismatch for {channels}ch");

            // Smooth ramp update must also stay finite, click-free, and match between APIs.
            let next_bands = [EqBand {
                freq_hz: 600.0,
                gain_db: 9.0,
                q: Some(1.414),
            }];
            ref_eq.update_bands(&next_bands).unwrap();
            blk_eq.update_bands(&next_bands).unwrap();
            let mut ramp_exp = input.clone();
            let mut ramp_act = input;
            ref_eq.process_in_place(&mut ramp_exp);
            blk_eq.process_block(&mut ramp_act);
            for (e, a) in ramp_exp.iter().zip(ramp_act.iter()) {
                assert!(a.is_finite(), "non-finite ramped sample");
                assert!(
                    (e - a).abs() < 1.0e-5,
                    "ramped mismatch for {channels}ch: expected={e}, actual={a}"
                );
            }
        }
    }
}
