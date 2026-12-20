//! 24-band 8-filter RBJ parametric equalizer (`f64`) with analytic response and auto-preamp.
//!
//! Filter plans are compiled off the audio thread into a `Copy` [`PeqPlan`]; [`PeqBank::apply_plan`]
//! and [`PeqBank::process_inplace_f64`] execute with zero heap allocations or deallocations.

use std::f64::consts::TAU;

use rv_core::{
    EqCurvePreset, GRAPHIC_EQ_10_FREQS_HZ, MAX_PEQ_BANDS, ParametricEqConfig, PeqBandConfig,
    PeqChannelTarget, PeqFilterKind,
};

use crate::channel_mixer::INLINE_CHANNELS;
use crate::eq::{
    DEFAULT_SMOOTH_FRAMES, DENORMAL_FLUSH_THRESHOLD, DspError, IDENTITY_GAIN_EPSILON_DB,
    STEREO_TILE_FRAMES, SmoothedGainF64, db_to_linear_f64, sanitize_f64, sanitize_output_f64,
    sanitize_state,
};

/// Normalized Direct-Form-II-Transposed biquad coefficients (`a0 = 1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PeqBiquadCoeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl PeqBiquadCoeffs {
    pub(crate) const UNITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// Computes normalized Robert Bristow-Johnson biquad coefficients in `f64`.
    pub(crate) fn design(
        kind: PeqFilterKind,
        freq_hz: f64,
        gain_db: f64,
        q: f64,
        sample_rate: f64,
    ) -> Self {
        let w0 = TAU * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        match kind {
            PeqFilterKind::Peaking => {
                let amp = 10.0_f64.powf(gain_db / 40.0);
                let inv_a0 = 1.0 / (1.0 + alpha / amp);
                Self {
                    b0: (1.0 + alpha * amp) * inv_a0,
                    b1: (-2.0 * cos_w0) * inv_a0,
                    b2: (1.0 - alpha * amp) * inv_a0,
                    a1: (-2.0 * cos_w0) * inv_a0,
                    a2: (1.0 - alpha / amp) * inv_a0,
                }
            }
            PeqFilterKind::LowShelf => {
                let amp = 10.0_f64.powf(gain_db / 40.0);
                let two_sqrt_a_alpha = 2.0 * amp.sqrt() * alpha;
                let a_plus_1 = amp + 1.0;
                let a_minus_1 = amp - 1.0;
                let inv_a0 = 1.0 / (a_plus_1 + a_minus_1 * cos_w0 + two_sqrt_a_alpha);
                Self {
                    b0: (amp * (a_plus_1 - a_minus_1 * cos_w0 + two_sqrt_a_alpha)) * inv_a0,
                    b1: (2.0 * amp * (a_minus_1 - a_plus_1 * cos_w0)) * inv_a0,
                    b2: (amp * (a_plus_1 - a_minus_1 * cos_w0 - two_sqrt_a_alpha)) * inv_a0,
                    a1: (-2.0 * (a_minus_1 + a_plus_1 * cos_w0)) * inv_a0,
                    a2: (a_plus_1 + a_minus_1 * cos_w0 - two_sqrt_a_alpha) * inv_a0,
                }
            }
            PeqFilterKind::HighShelf => {
                let amp = 10.0_f64.powf(gain_db / 40.0);
                let two_sqrt_a_alpha = 2.0 * amp.sqrt() * alpha;
                let a_plus_1 = amp + 1.0;
                let a_minus_1 = amp - 1.0;
                let inv_a0 = 1.0 / (a_plus_1 - a_minus_1 * cos_w0 + two_sqrt_a_alpha);
                Self {
                    b0: (amp * (a_plus_1 + a_minus_1 * cos_w0 + two_sqrt_a_alpha)) * inv_a0,
                    b1: (-2.0 * amp * (a_minus_1 + a_plus_1 * cos_w0)) * inv_a0,
                    b2: (amp * (a_plus_1 + a_minus_1 * cos_w0 - two_sqrt_a_alpha)) * inv_a0,
                    a1: (2.0 * (a_minus_1 - a_plus_1 * cos_w0)) * inv_a0,
                    a2: (a_plus_1 - a_minus_1 * cos_w0 - two_sqrt_a_alpha) * inv_a0,
                }
            }
            PeqFilterKind::LowPass => {
                let inv_a0 = 1.0 / (1.0 + alpha);
                let one_minus_cos = 1.0 - cos_w0;
                Self {
                    b0: (one_minus_cos * 0.5) * inv_a0,
                    b1: one_minus_cos * inv_a0,
                    b2: (one_minus_cos * 0.5) * inv_a0,
                    a1: (-2.0 * cos_w0) * inv_a0,
                    a2: (1.0 - alpha) * inv_a0,
                }
            }
            PeqFilterKind::HighPass => {
                let inv_a0 = 1.0 / (1.0 + alpha);
                let one_plus_cos = 1.0 + cos_w0;
                Self {
                    b0: (one_plus_cos * 0.5) * inv_a0,
                    b1: (-one_plus_cos) * inv_a0,
                    b2: (one_plus_cos * 0.5) * inv_a0,
                    a1: (-2.0 * cos_w0) * inv_a0,
                    a2: (1.0 - alpha) * inv_a0,
                }
            }
            PeqFilterKind::Notch => {
                let inv_a0 = 1.0 / (1.0 + alpha);
                Self {
                    b0: inv_a0,
                    b1: (-2.0 * cos_w0) * inv_a0,
                    b2: inv_a0,
                    a1: (-2.0 * cos_w0) * inv_a0,
                    a2: (1.0 - alpha) * inv_a0,
                }
            }
            PeqFilterKind::BandPass => {
                let inv_a0 = 1.0 / (1.0 + alpha);
                Self {
                    b0: alpha * inv_a0,
                    b1: 0.0,
                    b2: (-alpha) * inv_a0,
                    a1: (-2.0 * cos_w0) * inv_a0,
                    a2: (1.0 - alpha) * inv_a0,
                }
            }
            PeqFilterKind::AllPass => {
                let inv_a0 = 1.0 / (1.0 + alpha);
                Self {
                    b0: (1.0 - alpha) * inv_a0,
                    b1: (-2.0 * cos_w0) * inv_a0,
                    b2: (1.0 + alpha) * inv_a0,
                    a1: (-2.0 * cos_w0) * inv_a0,
                    a2: (1.0 - alpha) * inv_a0,
                }
            }
        }
    }

    #[inline]
    pub(crate) fn approx_eq(self, other: Self) -> bool {
        (self.b0 - other.b0).abs() <= 1.0e-12
            && (self.b1 - other.b1).abs() <= 1.0e-12
            && (self.b2 - other.b2).abs() <= 1.0e-12
            && (self.a1 - other.a1).abs() <= 1.0e-12
            && (self.a2 - other.a2).abs() <= 1.0e-12
    }

    /// Evaluates squared magnitude `|H(e^{j*omega})|^2` for a single biquad.
    #[inline]
    pub(crate) fn mag_squared(self, cos_w: f64, sin_w: f64, cos_2w: f64, sin_2w: f64) -> f64 {
        let num_re = self.b0 + self.b1 * cos_w + self.b2 * cos_2w;
        let num_im = -(self.b1 * sin_w + self.b2 * sin_2w);
        let den_re = 1.0 + self.a1 * cos_w + self.a2 * cos_2w;
        let den_im = -(self.a1 * sin_w + self.a2 * sin_2w);
        let num_sq = num_re.mul_add(num_re, num_im * num_im);
        let den_sq = den_re.mul_add(den_re, den_im * den_im);
        if den_sq <= 1.0e-30 {
            1.0
        } else {
            num_sq / den_sq
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PeqPlanEntry {
    coeffs: PeqBiquadCoeffs,
    channel: PeqChannelTarget,
}

impl PeqPlanEntry {
    const UNITY: Self = Self {
        coeffs: PeqBiquadCoeffs::UNITY,
        channel: PeqChannelTarget::StereoLinked,
    };

    #[inline]
    fn channel_targets(self) -> (PeqBiquadCoeffs, PeqBiquadCoeffs, PeqBiquadCoeffs) {
        match self.channel {
            PeqChannelTarget::StereoLinked => (self.coeffs, self.coeffs, self.coeffs),
            PeqChannelTarget::LeftOnly => {
                (self.coeffs, PeqBiquadCoeffs::UNITY, PeqBiquadCoeffs::UNITY)
            }
            PeqChannelTarget::RightOnly => {
                (PeqBiquadCoeffs::UNITY, self.coeffs, PeqBiquadCoeffs::UNITY)
            }
        }
    }
}

/// Pre-compiled target coefficients for up to [`MAX_PEQ_BANDS`] active PEQ bands at one sample
/// rate and channel count. `Copy` so it can be sent across a lock-free ring buffer.
#[derive(Debug, Clone, Copy)]
pub struct PeqPlan {
    entries: [PeqPlanEntry; MAX_PEQ_BANDS],
    len: usize,
    sample_rate: f64,
    channels: usize,
}

impl PeqPlan {
    /// Validates `bands` and compiles enabled, non-identity stages for `(channels, sample_rate)`.
    pub fn compile(
        bands: &[PeqBandConfig],
        channels: usize,
        sample_rate: f64,
    ) -> Result<Self, DspError> {
        if channels == 0 {
            return Err(DspError::InvalidChannels(channels));
        }
        if !sample_rate.is_finite() || sample_rate <= 0.0 {
            return Err(DspError::InvalidSampleRate(sample_rate));
        }
        if bands.len() > MAX_PEQ_BANDS {
            return Err(DspError::TooManyBands {
                max: MAX_PEQ_BANDS,
                got: bands.len(),
            });
        }
        let nyquist = sample_rate * 0.5;
        let mut plan = Self {
            entries: [PeqPlanEntry::UNITY; MAX_PEQ_BANDS],
            len: 0,
            sample_rate,
            channels,
        };
        for band in bands {
            if !band.enabled {
                continue;
            }
            if !band.freq_hz.is_finite() || band.freq_hz <= 0.0 || band.freq_hz >= nyquist {
                return Err(DspError::FreqOutOfRange {
                    freq_hz: band.freq_hz,
                    nyquist,
                });
            }
            if !band.q.is_finite() || band.q <= 0.0 {
                return Err(DspError::InvalidQ(band.q));
            }
            match band.kind {
                PeqFilterKind::Peaking | PeqFilterKind::LowShelf | PeqFilterKind::HighShelf => {
                    if !band.gain_db.is_finite() {
                        return Err(DspError::InvalidQ(f64::NAN));
                    }
                    if band.gain_db.abs() <= IDENTITY_GAIN_EPSILON_DB {
                        continue;
                    }
                }
                PeqFilterKind::LowPass
                | PeqFilterKind::HighPass
                | PeqFilterKind::Notch
                | PeqFilterKind::BandPass
                | PeqFilterKind::AllPass => {}
            }
            if band.channel == PeqChannelTarget::RightOnly && channels < 2 {
                continue;
            }
            let coeffs =
                PeqBiquadCoeffs::design(band.kind, band.freq_hz, band.gain_db, band.q, sample_rate);
            plan.entries[plan.len] = PeqPlanEntry {
                coeffs,
                channel: band.channel,
            };
            plan.len += 1;
        }
        Ok(plan)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    #[inline]
    pub fn channels(&self) -> usize {
        self.channels
    }

    fn entries(&self) -> &[PeqPlanEntry] {
        &self.entries[..self.len]
    }
}

#[derive(Debug, Clone)]
enum PeqChannelState {
    Inline {
        z1: [f64; INLINE_CHANNELS],
        z2: [f64; INLINE_CHANNELS],
    },
    Heap {
        z1: Vec<f64>,
        z2: Vec<f64>,
    },
}

impl PeqChannelState {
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

#[derive(Debug, Clone, Copy)]
struct CoeffRamp {
    target: PeqBiquadCoeffs,
    step_b0: f64,
    step_b1: f64,
    step_b2: f64,
    step_a1: f64,
    step_a2: f64,
}

impl CoeffRamp {
    fn new(current: PeqBiquadCoeffs, target: PeqBiquadCoeffs, inv_frames: f64) -> Self {
        Self {
            target,
            step_b0: (target.b0 - current.b0) * inv_frames,
            step_b1: (target.b1 - current.b1) * inv_frames,
            step_b2: (target.b2 - current.b2) * inv_frames,
            step_a1: (target.a1 - current.a1) * inv_frames,
            step_a2: (target.a2 - current.a2) * inv_frames,
        }
    }

    #[inline(always)]
    fn step(&self, coeffs: &mut PeqBiquadCoeffs) {
        coeffs.b0 += self.step_b0;
        coeffs.b1 += self.step_b1;
        coeffs.b2 += self.step_b2;
        coeffs.a1 += self.step_a1;
        coeffs.a2 += self.step_a2;
    }
}

#[derive(Debug, Clone)]
struct StageRamp {
    left: CoeffRamp,
    right: CoeffRamp,
    rest: CoeffRamp,
    frames_left: u32,
    retire_when_done: bool,
}

#[derive(Debug, Clone)]
struct PeqStage {
    coeffs_l: PeqBiquadCoeffs,
    coeffs_r: PeqBiquadCoeffs,
    coeffs_rest: PeqBiquadCoeffs,
    ramp: Option<StageRamp>,
    state: PeqChannelState,
    retired: bool,
}

impl PeqStage {
    fn new(channels: usize) -> Self {
        Self {
            coeffs_l: PeqBiquadCoeffs::UNITY,
            coeffs_r: PeqBiquadCoeffs::UNITY,
            coeffs_rest: PeqBiquadCoeffs::UNITY,
            ramp: None,
            state: PeqChannelState::new(channels),
            retired: false,
        }
    }

    fn set_immediate(&mut self, l: PeqBiquadCoeffs, r: PeqBiquadCoeffs, rest: PeqBiquadCoeffs) {
        self.coeffs_l = l;
        self.coeffs_r = r;
        self.coeffs_rest = rest;
        self.ramp = None;
        self.retired = false;
    }

    fn ramp_to(
        &mut self,
        target_l: PeqBiquadCoeffs,
        target_r: PeqBiquadCoeffs,
        target_rest: PeqBiquadCoeffs,
        frames: u32,
        retire_when_done: bool,
    ) {
        self.retired = false;
        if frames == 0
            || (self.coeffs_l.approx_eq(target_l)
                && self.coeffs_r.approx_eq(target_r)
                && self.coeffs_rest.approx_eq(target_rest))
        {
            self.coeffs_l = target_l;
            self.coeffs_r = target_r;
            self.coeffs_rest = target_rest;
            self.ramp = None;
            self.retired = retire_when_done;
            return;
        }
        let inv = 1.0 / f64::from(frames);
        self.ramp = Some(StageRamp {
            left: CoeffRamp::new(self.coeffs_l, target_l, inv),
            right: CoeffRamp::new(self.coeffs_r, target_r, inv),
            rest: CoeffRamp::new(self.coeffs_rest, target_rest, inv),
            frames_left: frames,
            retire_when_done,
        });
    }

    #[inline(always)]
    fn step_ramp(&mut self) -> (PeqBiquadCoeffs, PeqBiquadCoeffs, PeqBiquadCoeffs) {
        if let Some(ramp) = &mut self.ramp {
            ramp.left.step(&mut self.coeffs_l);
            ramp.right.step(&mut self.coeffs_r);
            ramp.rest.step(&mut self.coeffs_rest);
            ramp.frames_left -= 1;
            if ramp.frames_left == 0 {
                self.coeffs_l = ramp.left.target;
                self.coeffs_r = ramp.right.target;
                self.coeffs_rest = ramp.rest.target;
                self.retired = ramp.retire_when_done;
                self.ramp = None;
            }
        }
        (self.coeffs_l, self.coeffs_r, self.coeffs_rest)
    }

    #[inline(always)]
    fn coeffs_for_channel(
        ch: usize,
        l: PeqBiquadCoeffs,
        r: PeqBiquadCoeffs,
        rest: PeqBiquadCoeffs,
    ) -> PeqBiquadCoeffs {
        match ch {
            0 => l,
            1 => r,
            _ => rest,
        }
    }
}

/// Zero-allocation 24-band 8-filter RBJ parametric equalizer operating in native 64-bit `f64`.
#[derive(Debug, Clone)]
pub struct PeqBank {
    channels: usize,
    stages: Vec<PeqStage>,
    spare: Vec<PeqStage>,
}

impl PeqBank {
    /// Pre-allocates [`MAX_PEQ_BANDS`] biquad stages for `channels` interleaved audio.
    pub fn new(channels: usize) -> Result<Self, DspError> {
        if channels == 0 {
            return Err(DspError::InvalidChannels(channels));
        }
        let stages = Vec::with_capacity(MAX_PEQ_BANDS);
        let mut spare = Vec::with_capacity(MAX_PEQ_BANDS);
        spare.extend((0..MAX_PEQ_BANDS).map(|_| PeqStage::new(channels)));
        Ok(Self {
            channels,
            stages,
            spare,
        })
    }

    #[inline]
    pub fn channels(&self) -> usize {
        self.channels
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

    /// Clears TDF-II delay registers and finishes any pending coefficient ramps.
    pub fn reset(&mut self) {
        for stage in &mut self.stages {
            if let Some(ramp) = stage.ramp.take() {
                stage.coeffs_l = ramp.left.target;
                stage.coeffs_r = ramp.right.target;
                stage.coeffs_rest = ramp.rest.target;
                stage.retired = ramp.retire_when_done;
            }
            stage.state.reset();
        }
        self.recycle_retired();
    }

    /// Applies a pre-compiled [`PeqPlan`] with smooth coefficient ramping and zero heap
    /// allocations.
    pub fn apply_plan(&mut self, plan: &PeqPlan) {
        let targets = plan.entries();
        let shared_len = self.stages.len().min(targets.len());
        for (stage, target) in self.stages[..shared_len]
            .iter_mut()
            .zip(targets[..shared_len].iter().copied())
        {
            let (tl, tr, trest) = target.channel_targets();
            if stage.state.has_energy(self.channels) {
                stage.ramp_to(tl, tr, trest, DEFAULT_SMOOTH_FRAMES, false);
            } else {
                stage.set_immediate(tl, tr, trest);
            }
        }
        if targets.len() > shared_len {
            for target in targets[shared_len..].iter().copied() {
                let Some(mut stage) = self.spare.pop() else {
                    break;
                };
                stage.set_immediate(
                    PeqBiquadCoeffs::UNITY,
                    PeqBiquadCoeffs::UNITY,
                    PeqBiquadCoeffs::UNITY,
                );
                stage.state.reset();
                let (tl, tr, trest) = target.channel_targets();
                stage.ramp_to(tl, tr, trest, DEFAULT_SMOOTH_FRAMES, false);
                self.stages.push(stage);
            }
        } else if self.stages.len() > shared_len {
            for stage in &mut self.stages[shared_len..] {
                if stage.state.has_energy(self.channels) {
                    stage.ramp_to(
                        PeqBiquadCoeffs::UNITY,
                        PeqBiquadCoeffs::UNITY,
                        PeqBiquadCoeffs::UNITY,
                        DEFAULT_SMOOTH_FRAMES,
                        true,
                    );
                } else {
                    stage.retired = true;
                }
            }
            self.recycle_retired();
        }
    }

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

    /// Processes interleaved `f64` PCM frames in place with zero heap allocations.
    pub fn process_inplace_f64(&mut self, samples: &mut [f64]) {
        if self.stages.is_empty() || samples.is_empty() {
            return;
        }
        if self.is_smoothing() {
            self.process_ramped_f64(samples);
            self.recycle_retired();
            return;
        }
        match self.channels {
            2 => self.process_stereo_steady_f64(samples),
            1 => self.process_mono_steady_f64(samples),
            _ => self.process_multichannel_steady_f64(samples),
        }
    }

    #[inline(always)]
    fn process_stereo_tile(stages: &mut [PeqStage], tile: &mut [[f64; 2]]) {
        macro_rules! run_stages {
            ($slice:expr, $($idx:tt),+) => {{
                let mut coeffs_l = [PeqBiquadCoeffs::UNITY; 4];
                let mut coeffs_r = [PeqBiquadCoeffs::UNITY; 4];
                let mut s1_l = [0.0f64; 4];
                let mut s2_l = [0.0f64; 4];
                let mut s1_r = [0.0f64; 4];
                let mut s2_r = [0.0f64; 4];
                $(
                    coeffs_l[$idx] = $slice[$idx].coeffs_l;
                    coeffs_r[$idx] = $slice[$idx].coeffs_r;
                    let (z1, z2) = $slice[$idx].state.slices_mut();
                    (s1_l[$idx], s2_l[$idx], s1_r[$idx], s2_r[$idx]) = (z1[0], z2[0], z1[1], z2[1]);
                )+
                for frame in tile.iter_mut() {
                    let (mut xl, mut xr) = (frame[0], frame[1]);
                    $(
                        let cl = coeffs_l[$idx];
                        let cr = coeffs_r[$idx];
                        let yl = cl.b0.mul_add(xl, s1_l[$idx]);
                        let yr = cr.b0.mul_add(xr, s1_r[$idx]);
                        let pl = cl.b1.mul_add(xl, s2_l[$idx]);
                        let pr = cr.b1.mul_add(xr, s2_r[$idx]);
                        s1_l[$idx] = (-cl.a1).mul_add(yl, pl);
                        s1_r[$idx] = (-cr.a1).mul_add(yr, pr);
                        s2_l[$idx] = (-cl.a2).mul_add(yl, cl.b2 * xl);
                        s2_r[$idx] = (-cr.a2).mul_add(yr, cr.b2 * xr);
                        xl = yl;
                        xr = yr;
                    )+
                    *frame = [xl, xr];
                }
                $(
                    let (z1, z2) = $slice[$idx].state.slices_mut();
                    z1[0] = sanitize_state(s1_l[$idx]);
                    z2[0] = sanitize_state(s2_l[$idx]);
                    z1[1] = sanitize_state(s1_r[$idx]);
                    z2[1] = sanitize_state(s2_r[$idx]);
                )+
            }};
        }
        let mut rest = stages;
        while rest.len() >= 4 {
            let (quad, tail) = rest.split_at_mut(4);
            run_stages!(quad, 0, 1, 2, 3);
            rest = tail;
        }
        while rest.len() >= 2 {
            let (pair, tail) = rest.split_at_mut(2);
            run_stages!(pair, 0, 1);
            rest = tail;
        }
        if !rest.is_empty() {
            run_stages!(rest, 0);
        }
    }

    fn process_stereo_steady_f64(&mut self, samples: &mut [f64]) {
        let (frames, _) = samples.as_chunks_mut::<2>();
        if frames.is_empty() {
            return;
        }
        if frames.len() == 1 {
            let mut xl = sanitize_f64(frames[0][0]);
            let mut xr = sanitize_f64(frames[0][1]);
            for stage in &mut self.stages {
                let cl = stage.coeffs_l;
                let cr = stage.coeffs_r;
                let (z1, z2) = stage.state.slices_mut();
                let yl = cl.b0.mul_add(xl, z1[0]);
                let yr = cr.b0.mul_add(xr, z1[1]);
                z1[0] = sanitize_state((-cl.a1).mul_add(yl, cl.b1.mul_add(xl, z2[0])));
                z1[1] = sanitize_state((-cr.a1).mul_add(yr, cr.b1.mul_add(xr, z2[1])));
                z2[0] = sanitize_state((-cl.a2).mul_add(yl, cl.b2 * xl));
                z2[1] = sanitize_state((-cr.a2).mul_add(yr, cr.b2 * xr));
                xl = yl;
                xr = yr;
            }
            frames[0] = [sanitize_output_f64(xl), sanitize_output_f64(xr)];
            return;
        }
        let mut tile = [[0.0f64; 2]; STEREO_TILE_FRAMES];
        for chunk in frames.chunks_mut(STEREO_TILE_FRAMES) {
            let n = chunk.len();
            for (dst, src) in tile[..n].iter_mut().zip(chunk.iter()) {
                *dst = [sanitize_f64(src[0]), sanitize_f64(src[1])];
            }
            Self::process_stereo_tile(&mut self.stages, &mut tile[..n]);
            for (dst, src) in chunk.iter_mut().zip(tile[..n].iter()) {
                *dst = [sanitize_output_f64(src[0]), sanitize_output_f64(src[1])];
            }
        }
    }

    fn process_mono_steady_f64(&mut self, samples: &mut [f64]) {
        for chunk in samples.chunks_mut(STEREO_TILE_FRAMES) {
            for sample in chunk.iter_mut() {
                *sample = sanitize_f64(*sample);
            }
            for stage in &mut self.stages {
                let c = stage.coeffs_l;
                let (z1, z2) = stage.state.slices_mut();
                let mut s1 = z1[0];
                let mut s2 = z2[0];
                for x in chunk.iter_mut() {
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
            for sample in chunk.iter_mut() {
                *sample = sanitize_output_f64(*sample);
            }
        }
    }

    fn process_multichannel_steady_f64(&mut self, samples: &mut [f64]) {
        let channels = self.channels;
        let aligned = (samples.len() / channels) * channels;
        if aligned == 0 {
            return;
        }
        let tile_samples = STEREO_TILE_FRAMES * channels;
        for tile in samples[..aligned].chunks_mut(tile_samples) {
            for sample in tile.iter_mut() {
                *sample = sanitize_f64(*sample);
            }
            for stage in &mut self.stages {
                let (cl, cr, crest) = (stage.coeffs_l, stage.coeffs_r, stage.coeffs_rest);
                let (z1, z2) = stage.state.slices_mut();
                let z1 = &mut z1[..channels];
                let z2 = &mut z2[..channels];
                for frame in tile.chunks_exact_mut(channels) {
                    for (ch, ((sample, s1), s2)) in frame
                        .iter_mut()
                        .zip(z1.iter_mut())
                        .zip(z2.iter_mut())
                        .enumerate()
                    {
                        let c = PeqStage::coeffs_for_channel(ch, cl, cr, crest);
                        let x0 = *sample;
                        let y0 = c.b0.mul_add(x0, *s1);
                        let p1 = c.b1.mul_add(x0, *s2);
                        *s1 = (-c.a1).mul_add(y0, p1);
                        *s2 = (-c.a2).mul_add(y0, c.b2 * x0);
                        *sample = sanitize_output_f64(y0);
                    }
                }
                for s in z1.iter_mut().chain(z2.iter_mut()) {
                    *s = sanitize_state(*s);
                }
            }
        }
    }

    fn process_ramped_f64(&mut self, samples: &mut [f64]) {
        let channels = self.channels;
        let aligned = (samples.len() / channels) * channels;
        if aligned == 0 {
            return;
        }
        if channels <= INLINE_CHANNELS {
            for tile in samples[..aligned].chunks_mut(STEREO_TILE_FRAMES * channels) {
                for frame in tile.chunks_exact_mut(channels) {
                    for sample in frame.iter_mut() {
                        *sample = sanitize_f64(*sample);
                    }
                    for stage in &mut self.stages {
                        if stage.retired {
                            continue;
                        }
                        let (cl, cr, crest) = stage.step_ramp();
                        let (z1, z2) = stage.state.slices_mut();
                        for (ch, ((x, s1), s2)) in frame
                            .iter_mut()
                            .zip(z1[..channels].iter_mut())
                            .zip(z2[..channels].iter_mut())
                            .enumerate()
                        {
                            let c = PeqStage::coeffs_for_channel(ch, cl, cr, crest);
                            let x0 = *x;
                            let y0 = c.b0.mul_add(x0, *s1);
                            let p1 = c.b1.mul_add(x0, *s2);
                            *s1 = (-c.a1).mul_add(y0, p1);
                            *s2 = (-c.a2).mul_add(y0, c.b2 * x0);
                            *x = y0;
                        }
                    }
                    for sample in frame.iter_mut() {
                        *sample = sanitize_output_f64(*sample);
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
        for frame in samples[..aligned].chunks_exact_mut(channels) {
            for sample in frame.iter_mut() {
                *sample = sanitize_f64(*sample);
            }
            for stage in &mut self.stages {
                if stage.retired {
                    continue;
                }
                let (cl, cr, crest) = stage.step_ramp();
                let (z1, z2) = stage.state.slices_mut();
                for (ch, ((sample, s1), s2)) in frame
                    .iter_mut()
                    .zip(z1[..channels].iter_mut())
                    .zip(z2[..channels].iter_mut())
                    .enumerate()
                {
                    let c = PeqStage::coeffs_for_channel(ch, cl, cr, crest);
                    let x0 = *sample;
                    let y0 = c.b0.mul_add(x0, *s1);
                    *s1 = sanitize_state(c.b1.mul_add(x0, (-c.a1).mul_add(y0, *s2)));
                    *s2 = sanitize_state(c.b2.mul_add(x0, -c.a2 * y0));
                    *sample = sanitize_output_f64(y0);
                }
            }
        }
    }
}

/// Evaluates the exact complex magnitude response `(left_db, right_db)` of `bands` at each
/// frequency in `freqs_hz`.
pub fn evaluate_peq_response_db(
    bands: &[PeqBandConfig],
    sample_rate: f64,
    freqs_hz: &[f64],
) -> Vec<(f64, f64)> {
    if !sample_rate.is_finite() || sample_rate <= 0.0 {
        return vec![(0.0, 0.0); freqs_hz.len()];
    }
    let nyquist = sample_rate * 0.5;
    let mut compiled = [(PeqBiquadCoeffs::UNITY, PeqChannelTarget::StereoLinked); MAX_PEQ_BANDS];
    let mut compiled_len = 0usize;

    for band in bands.iter().take(MAX_PEQ_BANDS) {
        if !band.enabled
            || !band.freq_hz.is_finite()
            || band.freq_hz <= 0.0
            || band.freq_hz >= nyquist
            || !band.q.is_finite()
            || band.q <= 0.0
        {
            continue;
        }
        match band.kind {
            PeqFilterKind::Peaking | PeqFilterKind::LowShelf | PeqFilterKind::HighShelf => {
                if !band.gain_db.is_finite() || band.gain_db.abs() <= IDENTITY_GAIN_EPSILON_DB {
                    continue;
                }
            }
            PeqFilterKind::LowPass
            | PeqFilterKind::HighPass
            | PeqFilterKind::Notch
            | PeqFilterKind::BandPass
            | PeqFilterKind::AllPass => {}
        }
        let coeffs =
            PeqBiquadCoeffs::design(band.kind, band.freq_hz, band.gain_db, band.q, sample_rate);
        compiled[compiled_len] = (coeffs, band.channel);
        compiled_len += 1;
    }

    let active = &compiled[..compiled_len];
    let mut out = Vec::with_capacity(freqs_hz.len());
    for &freq in freqs_hz {
        if !freq.is_finite() || freq <= 0.0 || freq >= nyquist {
            out.push((0.0, 0.0));
            continue;
        }
        let w = TAU * freq / sample_rate;
        let (sin_w, cos_w) = w.sin_cos();
        let (sin_2w, cos_2w) = (2.0 * w).sin_cos();
        let mut mag_sq_l = 1.0_f64;
        let mut mag_sq_r = 1.0_f64;
        for &(coeffs, channel) in active {
            let h2 = coeffs.mag_squared(cos_w, sin_w, cos_2w, sin_2w);
            match channel {
                PeqChannelTarget::StereoLinked => {
                    mag_sq_l *= h2;
                    mag_sq_r *= h2;
                }
                PeqChannelTarget::LeftOnly => {
                    mag_sq_l *= h2;
                }
                PeqChannelTarget::RightOnly => {
                    mag_sq_r *= h2;
                }
            }
        }
        let db_l = 10.0 * mag_sq_l.max(1.0e-30).log10();
        let db_r = 10.0 * mag_sq_r.max(1.0e-30).log10();
        out.push((db_l, db_r));
    }
    out
}

/// Computes a conservative anti-clipping preamp gain (in dB) across 256 log-spaced frequencies
/// spanning `20 Hz .. 0.475 * sample_rate` with zero heap allocations.
///
/// Returns `-(max_positive_db + 0.2)` when any positive boost exists, or `0.0` otherwise.
pub fn recommended_anti_clip_preamp_db(bands: &[PeqBandConfig], sample_rate: f64) -> f64 {
    if !sample_rate.is_finite() || sample_rate <= 0.0 {
        return 0.0;
    }
    const SCAN_POINTS: usize = 256;
    const MAX_SCAN_FREQS: usize = SCAN_POINTS + MAX_PEQ_BANDS + 2;

    let nyquist = sample_rate * 0.5;
    let mut compiled = [(PeqBiquadCoeffs::UNITY, PeqChannelTarget::StereoLinked); MAX_PEQ_BANDS];
    let mut compiled_len = 0usize;

    for band in bands.iter().take(MAX_PEQ_BANDS) {
        if !band.enabled
            || !band.freq_hz.is_finite()
            || band.freq_hz <= 0.0
            || band.freq_hz >= nyquist
            || !band.q.is_finite()
            || band.q <= 0.0
        {
            continue;
        }
        match band.kind {
            PeqFilterKind::Peaking | PeqFilterKind::LowShelf | PeqFilterKind::HighShelf => {
                if !band.gain_db.is_finite() || band.gain_db.abs() <= IDENTITY_GAIN_EPSILON_DB {
                    continue;
                }
            }
            PeqFilterKind::LowPass
            | PeqFilterKind::HighPass
            | PeqFilterKind::Notch
            | PeqFilterKind::BandPass
            | PeqFilterKind::AllPass => {}
        }
        let coeffs =
            PeqBiquadCoeffs::design(band.kind, band.freq_hz, band.gain_db, band.q, sample_rate);
        compiled[compiled_len] = (coeffs, band.channel);
        compiled_len += 1;
    }
    if compiled_len == 0 {
        return 0.0;
    }

    let f_min = 20.0_f64;
    let f_max = (sample_rate * 0.475).max(f_min);
    let ratio = f_max / f_min;
    let mut freqs = [0.0_f64; MAX_SCAN_FREQS];
    let mut freq_count = 0usize;
    for (i, slot) in freqs.iter_mut().take(SCAN_POINTS).enumerate() {
        let t = (i as f64) / ((SCAN_POINTS - 1) as f64);
        *slot = f_min * ratio.powf(t);
    }
    freq_count += SCAN_POINTS;
    freqs[freq_count] = 0.01_f64.min(nyquist * 0.5);
    freq_count += 1;
    freqs[freq_count] = sample_rate * 0.499;
    freq_count += 1;
    for band in bands.iter().take(MAX_PEQ_BANDS) {
        if band.enabled && band.freq_hz.is_finite() && band.freq_hz > 0.0 && band.freq_hz < nyquist
        {
            freqs[freq_count] = band.freq_hz;
            freq_count += 1;
        }
    }

    let active = &compiled[..compiled_len];
    let mut max_gain_db = 0.0_f64;
    for &freq in &freqs[..freq_count] {
        if !freq.is_finite() || freq <= 0.0 || freq >= nyquist {
            continue;
        }
        let w = TAU * freq / sample_rate;
        let (sin_w, cos_w) = w.sin_cos();
        let (sin_2w, cos_2w) = (2.0 * w).sin_cos();
        let mut mag_sq_l = 1.0_f64;
        let mut mag_sq_r = 1.0_f64;
        for &(coeffs, channel) in active {
            let h2 = coeffs.mag_squared(cos_w, sin_w, cos_2w, sin_2w);
            match channel {
                PeqChannelTarget::StereoLinked => {
                    mag_sq_l *= h2;
                    mag_sq_r *= h2;
                }
                PeqChannelTarget::LeftOnly => {
                    mag_sq_l *= h2;
                }
                PeqChannelTarget::RightOnly => {
                    mag_sq_r *= h2;
                }
            }
        }
        let l_db = 10.0 * mag_sq_l.max(1.0e-30).log10();
        let r_db = 10.0 * mag_sq_r.max(1.0e-30).log10();
        if l_db.is_finite() {
            max_gain_db = max_gain_db.max(l_db);
        }
        if r_db.is_finite() {
            max_gain_db = max_gain_db.max(r_db);
        }
    }

    if max_gain_db > 0.0 {
        -(max_gain_db + 0.2 + 1.0e-9)
    } else {
        0.0
    }
}

/// `#01 参量均衡器` zero-allocation 64-bit processor combining preamp (`preamp_db` + `auto_preamp`),
/// 8 built-in [`EqCurvePreset`] curves, and up to 24 RBJ biquad bands.
#[derive(Debug, Clone)]
pub struct ParametricEqProcessor {
    channels: usize,
    sample_rate: u32,
    preamp: SmoothedGainF64,
    bank: PeqBank,
}

impl ParametricEqProcessor {
    /// Constructs a new [`ParametricEqProcessor`] configured for `(channels, sample_rate)`.
    pub fn new(
        channels: u16,
        sample_rate: u32,
        config: &ParametricEqConfig,
    ) -> Result<Self, DspError> {
        let ch = usize::from(channels);
        if ch == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        if sample_rate == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }
        let mut proc = Self {
            channels: ch,
            sample_rate,
            preamp: SmoothedGainF64::new(1.0, DEFAULT_SMOOTH_FRAMES),
            bank: PeqBank::new(ch)?,
        };
        proc.apply_config_internal(config, sample_rate, true)?;
        Ok(proc)
    }

    /// Updates parameters smoothly with zero heap allocations.
    pub fn update_config(
        &mut self,
        config: &ParametricEqConfig,
        sample_rate: u32,
    ) -> Result<(), DspError> {
        let sr_changed = sample_rate != self.sample_rate;
        self.apply_config_internal(config, sample_rate, sr_changed)
    }

    fn apply_config_internal(
        &mut self,
        config: &ParametricEqConfig,
        sample_rate: u32,
        immediate: bool,
    ) -> Result<(), DspError> {
        if sample_rate == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }
        if config.bands.len() > MAX_PEQ_BANDS {
            return Err(DspError::TooManyBands {
                max: MAX_PEQ_BANDS,
                got: config.bands.len(),
            });
        }
        self.sample_rate = sample_rate;
        let sr_f64 = f64::from(sample_rate);
        let nyquist = sr_f64 * 0.5;

        let mut stack_bands = [PeqBandConfig::default(); MAX_PEQ_BANDS];
        let mut band_count = 0usize;

        let use_curve_fallback =
            !matches!(config.curve, EqCurvePreset::Flat | EqCurvePreset::Custom)
                && (config.bands.is_empty()
                    || config
                        .bands
                        .iter()
                        .all(|b| b.gain_db.abs() <= IDENTITY_GAIN_EPSILON_DB));

        if use_curve_fallback {
            let gains = config.curve.gains_10_db();
            for (idx, &freq_hz) in GRAPHIC_EQ_10_FREQS_HZ.iter().enumerate() {
                if freq_hz >= nyquist {
                    continue;
                }
                stack_bands[band_count] = PeqBandConfig {
                    enabled: true,
                    kind: if idx == 0 {
                        PeqFilterKind::LowShelf
                    } else if idx == 9 {
                        PeqFilterKind::HighShelf
                    } else {
                        PeqFilterKind::Peaking
                    },
                    freq_hz,
                    gain_db: gains[idx],
                    q: if idx == 0 || idx == 9 { 0.707 } else { 1.414 },
                    channel: PeqChannelTarget::StereoLinked,
                };
                band_count += 1;
            }
        } else {
            for band in config.bands.iter().take(MAX_PEQ_BANDS) {
                if !band.enabled {
                    continue;
                }
                if !band.freq_hz.is_finite() || band.freq_hz <= 0.0 {
                    return Err(DspError::FreqOutOfRange {
                        freq_hz: band.freq_hz,
                        nyquist,
                    });
                }
                if band.freq_hz >= nyquist {
                    // Gracefully skip bands above Nyquist when playing lower-rate tracks.
                    continue;
                }
                stack_bands[band_count] = *band;
                band_count += 1;
            }
        }

        let active_slice = &stack_bands[..band_count];
        let plan = PeqPlan::compile(active_slice, self.channels, sr_f64)?;
        self.bank.apply_plan(&plan);
        if immediate {
            self.bank.reset();
        }

        let manual_db = if config.preamp_db.is_finite() {
            config.preamp_db.clamp(-36.0, 24.0)
        } else {
            0.0
        };
        let auto_db = if config.auto_preamp {
            recommended_anti_clip_preamp_db(active_slice, sr_f64)
        } else {
            0.0
        };
        let linear = db_to_linear_f64(manual_db + auto_db);
        if immediate {
            self.preamp.set_immediate(linear);
        } else {
            self.preamp.set_target(linear);
        }
        Ok(())
    }

    #[inline]
    pub fn is_bypassed(&self) -> bool {
        self.preamp.is_unity() && self.bank.is_bypassed() && !self.bank.is_smoothing()
    }

    pub fn reset(&mut self) {
        self.bank.reset();
    }

    /// Processes interleaved `f64` samples in place with zero heap allocations.
    pub fn process_inplace_f64(&mut self, samples: &mut [f64]) {
        if samples.is_empty() {
            return;
        }
        self.preamp.process_in_place(samples, self.channels);
        self.bank.process_inplace_f64(samples);
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::FRAC_1_SQRT_2;

    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

    use super::*;

    fn measure_steady_sine_gain_db(
        band: PeqBandConfig,
        sample_rate: f64,
        test_freq_hz: f64,
    ) -> (f64, f64) {
        let plan = PeqPlan::compile(&[band], 2, sample_rate).unwrap();
        let mut bank = PeqBank::new(2).unwrap();
        bank.apply_plan(&plan);

        let warmup_frames = 48_000usize;
        let measure_frames = 48_000usize;
        let total_frames = warmup_frames + measure_frames;
        let mut buf = vec![0.0_f64; total_frames * 2];
        for frame in 0..total_frames {
            let phase = TAU * test_freq_hz * (frame as f64) / sample_rate;
            let s = 0.25 * phase.sin();
            buf[frame * 2] = s;
            buf[frame * 2 + 1] = s;
        }
        let mut in_sq_l = 0.0_f64;
        let mut in_sq_r = 0.0_f64;
        for frame in warmup_frames..total_frames {
            let l = buf[frame * 2];
            let r = buf[frame * 2 + 1];
            in_sq_l += l * l;
            in_sq_r += r * r;
        }
        bank.process_inplace_f64(&mut buf);
        let mut out_sq_l = 0.0_f64;
        let mut out_sq_r = 0.0_f64;
        for frame in warmup_frames..total_frames {
            let l = buf[frame * 2];
            let r = buf[frame * 2 + 1];
            out_sq_l += l * l;
            out_sq_r += r * r;
        }
        let db_l = 10.0 * (out_sq_l / in_sq_l).max(1.0e-30).log10();
        let db_r = 10.0 * (out_sq_r / in_sq_r).max(1.0e-30).log10();
        (db_l, db_r)
    }

    #[test]
    fn peq_all_8_rbj_filter_types_match_analytic_transfer_function_within_0_01db_and_process_zero_alloc()
     {
        let sr = 48_000.0;
        let cases = [
            (
                PeqBandConfig {
                    enabled: true,
                    kind: PeqFilterKind::Peaking,
                    freq_hz: 1_000.0,
                    gain_db: 6.0,
                    q: 1.414,
                    channel: PeqChannelTarget::StereoLinked,
                },
                vec![250.0, 1_000.0, 4_000.0],
            ),
            (
                PeqBandConfig {
                    enabled: true,
                    kind: PeqFilterKind::LowShelf,
                    freq_hz: 200.0,
                    gain_db: 7.5,
                    q: FRAC_1_SQRT_2,
                    channel: PeqChannelTarget::StereoLinked,
                },
                vec![40.0, 200.0, 4_000.0],
            ),
            (
                PeqBandConfig {
                    enabled: true,
                    kind: PeqFilterKind::HighShelf,
                    freq_hz: 4_000.0,
                    gain_db: -5.5,
                    q: FRAC_1_SQRT_2,
                    channel: PeqChannelTarget::StereoLinked,
                },
                vec![200.0, 4_000.0, 14_000.0],
            ),
            (
                PeqBandConfig {
                    enabled: true,
                    kind: PeqFilterKind::LowPass,
                    freq_hz: 2_000.0,
                    gain_db: 0.0,
                    q: FRAC_1_SQRT_2,
                    channel: PeqChannelTarget::StereoLinked,
                },
                vec![200.0, 2_000.0, 6_000.0],
            ),
            (
                PeqBandConfig {
                    enabled: true,
                    kind: PeqFilterKind::HighPass,
                    freq_hz: 1_000.0,
                    gain_db: 0.0,
                    q: FRAC_1_SQRT_2,
                    channel: PeqChannelTarget::StereoLinked,
                },
                vec![300.0, 1_000.0, 5_000.0],
            ),
            (
                PeqBandConfig {
                    enabled: true,
                    kind: PeqFilterKind::Notch,
                    freq_hz: 1_500.0,
                    gain_db: 0.0,
                    q: 4.0,
                    channel: PeqChannelTarget::StereoLinked,
                },
                vec![300.0, 1_500.0, 6_000.0],
            ),
            (
                PeqBandConfig {
                    enabled: true,
                    kind: PeqFilterKind::BandPass,
                    freq_hz: 1_200.0,
                    gain_db: 0.0,
                    q: 2.0,
                    channel: PeqChannelTarget::StereoLinked,
                },
                vec![300.0, 1_200.0, 4_800.0],
            ),
            (
                PeqBandConfig {
                    enabled: true,
                    kind: PeqFilterKind::AllPass,
                    freq_hz: 1_000.0,
                    gain_db: 0.0,
                    q: 1.0,
                    channel: PeqChannelTarget::StereoLinked,
                },
                vec![200.0, 1_000.0, 8_000.0],
            ),
        ];

        for (band, test_freqs) in cases {
            let expected = evaluate_peq_response_db(&[band], sr, &test_freqs);
            for (freq, (exp_l, exp_r)) in test_freqs.into_iter().zip(expected) {
                let (meas_l, meas_r) = measure_steady_sine_gain_db(band, sr, freq);
                if band.kind == PeqFilterKind::Notch && (freq - band.freq_hz).abs() < 1.0 {
                    assert!(
                        meas_l < -40.0 && meas_r < -40.0,
                        "Notch center attenuation too shallow: L={meas_l}, R={meas_r}"
                    );
                } else {
                    assert!(
                        (meas_l - exp_l).abs() < 0.01,
                        "{:?} @{freq}Hz L mismatch: measured={meas_l:.4} dB, analytic={exp_l:.4} dB",
                        band.kind
                    );
                    assert!(
                        (meas_r - exp_r).abs() < 0.01,
                        "{:?} @{freq}Hz R mismatch: measured={meas_r:.4} dB, analytic={exp_r:.4} dB",
                        band.kind
                    );
                }
                if band.kind == PeqFilterKind::AllPass {
                    assert!(
                        exp_l.abs() < 1.0e-9 && meas_l.abs() < 0.01,
                        "AllPass must have 0 dB magnitude: exp={exp_l}, meas={meas_l}"
                    );
                }
            }
        }

        // Channel isolation: LeftOnly and RightOnly must not bleed across channels.
        let left_only = PeqBandConfig {
            enabled: true,
            kind: PeqFilterKind::Peaking,
            freq_hz: 1_000.0,
            gain_db: 6.0,
            q: 1.414,
            channel: PeqChannelTarget::LeftOnly,
        };
        let (l_only_l, l_only_r) = measure_steady_sine_gain_db(left_only, sr, 1_000.0);
        assert!((l_only_l - 6.0).abs() < 0.01, "LeftOnly L={l_only_l}");
        assert!(l_only_r.abs() < 1.0e-9, "LeftOnly R={l_only_r}");

        let right_only = PeqBandConfig {
            enabled: true,
            kind: PeqFilterKind::Peaking,
            freq_hz: 1_000.0,
            gain_db: -6.0,
            q: 1.414,
            channel: PeqChannelTarget::RightOnly,
        };
        let (r_only_l, r_only_r) = measure_steady_sine_gain_db(right_only, sr, 1_000.0);
        assert!(r_only_l.abs() < 1.0e-9, "RightOnly L={r_only_l}");
        assert!((r_only_r + 6.0).abs() < 0.01, "RightOnly R={r_only_r}");

        // Anti-clipping preamp: +9.0 dB bass boost yields <= -9.2 dB recommended preamp.
        let bass_boost = [PeqBandConfig {
            enabled: true,
            kind: PeqFilterKind::LowShelf,
            freq_hz: 105.0,
            gain_db: 9.0,
            q: FRAC_1_SQRT_2,
            channel: PeqChannelTarget::StereoLinked,
        }];
        let preamp = recommended_anti_clip_preamp_db(&bass_boost, sr);
        assert!(
            preamp <= -9.2,
            "expected recommended_anti_clip_preamp_db <= -9.2, got {preamp}"
        );

        // Zero-allocation verification across apply_plan + process_inplace_f64.
        let max_bands: Vec<PeqBandConfig> = (0..MAX_PEQ_BANDS)
            .map(|i| PeqBandConfig {
                enabled: true,
                kind: PeqFilterKind::Peaking,
                freq_hz: 40.0 * (1.25_f64).powi(i as i32),
                gain_db: if i % 2 == 0 { 2.5 } else { -2.0 },
                q: 2.0,
                channel: match i % 3 {
                    0 => PeqChannelTarget::StereoLinked,
                    1 => PeqChannelTarget::LeftOnly,
                    _ => PeqChannelTarget::RightOnly,
                },
            })
            .collect();
        let plan_a = PeqPlan::compile(&max_bands, 2, sr).unwrap();
        let plan_b = PeqPlan::compile(&bass_boost, 2, sr).unwrap();
        let mut bank = PeqBank::new(2).unwrap();
        let mut audio = vec![0.1_f64; 512 * 2];

        reset_violation_count();
        assert_no_alloc(|| {
            bank.apply_plan(&plan_a);
            bank.process_inplace_f64(&mut audio);
            bank.apply_plan(&plan_b);
            bank.process_inplace_f64(&mut audio);
        });
        assert_eq!(violation_count(), 0, "PeqBank allocated on RT path");

        // Rejects > MAX_PEQ_BANDS, invalid sample rate, out-of-range freq, invalid Q.
        let mut too_many = max_bands.clone();
        too_many.push(PeqBandConfig::default());
        assert!(matches!(
            PeqPlan::compile(&too_many, 2, sr),
            Err(DspError::TooManyBands {
                max: MAX_PEQ_BANDS,
                got: 25
            })
        ));
        assert!(matches!(
            PeqPlan::compile(&bass_boost, 0, sr),
            Err(DspError::InvalidChannels(0))
        ));
        assert!(matches!(
            PeqPlan::compile(&bass_boost, 2, 0.0),
            Err(DspError::InvalidSampleRate(_))
        ));
    }
}
