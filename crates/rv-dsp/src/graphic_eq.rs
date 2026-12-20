//! `#02 图形均衡器` (`GraphicEqProcessor`) — 10-band & 31-band ISO constant-Q biquad cascade
//! with preamp and 8 built-in [`EqCurvePreset`] curves (`f64`, zero steady-state allocations).

use rv_core::{
    EqCurvePreset, GRAPHIC_EQ_10_FREQS_HZ, GRAPHIC_EQ_31_FREQS_HZ, GraphicEqBandCount,
    GraphicEqConfig, PeqFilterKind,
};

use crate::channel_mixer::INLINE_CHANNELS;
use crate::eq::{
    DEFAULT_SMOOTH_FRAMES, DENORMAL_FLUSH_THRESHOLD, DspError, IDENTITY_GAIN_EPSILON_DB,
    SmoothedGainF64, db_to_linear_f64, sanitize_f64, sanitize_output_f64, sanitize_state,
};
use crate::peq::PeqBiquadCoeffs;

/// Maximum number of bands in `#02 图形均衡器` (31-band ISO 1/3-octave mode).
pub const MAX_GRAPHIC_EQ_BANDS: usize = 31;

/// Constant-Q factor for 1-octave (10-band) graphic EQ (`sqrt(2)`).
const Q_10_BAND: f64 = std::f64::consts::SQRT_2;
/// Constant-Q factor for 1/3-octave (31-band) graphic EQ (`sqrt(2^(1/3)) / (2^(1/3) - 1)`).
const Q_31_BAND: f64 = 4.318_477_006_207_928;

#[derive(Debug, Clone)]
enum GeqChannelState {
    Inline {
        z1: [f64; INLINE_CHANNELS],
        z2: [f64; INLINE_CHANNELS],
    },
    Heap {
        z1: Vec<f64>,
        z2: Vec<f64>,
    },
}

impl GeqChannelState {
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
struct GeqRamp {
    target: PeqBiquadCoeffs,
    step_b0: f64,
    step_b1: f64,
    step_b2: f64,
    step_a1: f64,
    step_a2: f64,
    frames_left: u32,
}

#[derive(Debug, Clone)]
struct GeqStage {
    coeffs: PeqBiquadCoeffs,
    ramp: Option<GeqRamp>,
    state: GeqChannelState,
    active: bool,
}

impl GeqStage {
    fn new(channels: usize) -> Self {
        Self {
            coeffs: PeqBiquadCoeffs::UNITY,
            ramp: None,
            state: GeqChannelState::new(channels),
            active: false,
        }
    }

    fn set_target(&mut self, target: PeqBiquadCoeffs, immediate: bool, channels: usize) {
        let is_unity = target.approx_eq(PeqBiquadCoeffs::UNITY);
        if immediate || !self.state.has_energy(channels) || self.coeffs.approx_eq(target) {
            self.coeffs = target;
            self.ramp = None;
            self.active = !is_unity;
            if is_unity {
                self.state.reset();
            }
            return;
        }
        let inv = 1.0 / f64::from(DEFAULT_SMOOTH_FRAMES);
        self.active = true;
        self.ramp = Some(GeqRamp {
            target,
            step_b0: (target.b0 - self.coeffs.b0) * inv,
            step_b1: (target.b1 - self.coeffs.b1) * inv,
            step_b2: (target.b2 - self.coeffs.b2) * inv,
            step_a1: (target.a1 - self.coeffs.a1) * inv,
            step_a2: (target.a2 - self.coeffs.a2) * inv,
            frames_left: DEFAULT_SMOOTH_FRAMES,
        });
    }

    #[inline(always)]
    fn step_coeffs(&mut self) -> PeqBiquadCoeffs {
        if let Some(r) = &mut self.ramp {
            self.coeffs.b0 += r.step_b0;
            self.coeffs.b1 += r.step_b1;
            self.coeffs.b2 += r.step_b2;
            self.coeffs.a1 += r.step_a1;
            self.coeffs.a2 += r.step_a2;
            r.frames_left -= 1;
            if r.frames_left == 0 {
                self.coeffs = r.target;
                self.active = !r.target.approx_eq(PeqBiquadCoeffs::UNITY);
                self.ramp = None;
            }
        }
        self.coeffs
    }
}

/// Interpolates a 10-band [`EqCurvePreset`] onto the 31 ISO 1/3-octave frequencies on the stack
/// with zero heap allocations.
pub fn preset_gains_31_stack(preset: EqCurvePreset) -> [f64; 31] {
    if matches!(preset, EqCurvePreset::Flat | EqCurvePreset::Custom) {
        return [0.0; 31];
    }
    let g10 = preset.gains_10_db();
    let mut out = [0.0_f64; 31];
    for (dst, &f) in out.iter_mut().zip(GRAPHIC_EQ_31_FREQS_HZ.iter()) {
        if f <= GRAPHIC_EQ_10_FREQS_HZ[0] {
            *dst = g10[0];
            continue;
        }
        if f >= GRAPHIC_EQ_10_FREQS_HZ[9] {
            *dst = g10[9];
            continue;
        }
        for i in 0..9 {
            let f0 = GRAPHIC_EQ_10_FREQS_HZ[i];
            let f1 = GRAPHIC_EQ_10_FREQS_HZ[i + 1];
            if f >= f0 && f <= f1 {
                let t = (f.ln() - f0.ln()) / (f1.ln() - f0.ln());
                *dst = ((g10[i] + (g10[i + 1] - g10[i]) * t) * 10.0).round() / 10.0;
                break;
            }
        }
    }
    out
}

/// `#02 图形均衡器` zero-allocation 64-bit constant-Q graphic equalizer (`10 段` / `31 段`).
#[derive(Debug, Clone)]
pub struct GraphicEqProcessor {
    channels: usize,
    sample_rate: u32,
    band_count: GraphicEqBandCount,
    preamp: SmoothedGainF64,
    stages: Vec<GeqStage>,
    active_bands: usize,
}

impl GraphicEqProcessor {
    /// Creates a new [`GraphicEqProcessor`] pre-allocated for up to 31 constant-Q bands.
    pub fn new(
        channels: u16,
        sample_rate: u32,
        config: &GraphicEqConfig,
    ) -> Result<Self, DspError> {
        let ch = usize::from(channels);
        if ch == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        if sample_rate == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }
        let mut stages = Vec::with_capacity(MAX_GRAPHIC_EQ_BANDS);
        for _ in 0..MAX_GRAPHIC_EQ_BANDS {
            stages.push(GeqStage::new(ch));
        }
        let mut proc = Self {
            channels: ch,
            sample_rate,
            band_count: config.band_count,
            preamp: SmoothedGainF64::new(1.0, DEFAULT_SMOOTH_FRAMES),
            stages,
            active_bands: 0,
        };
        proc.apply_config_internal(config, sample_rate, true)?;
        Ok(proc)
    }

    /// Updates band count, curve/gains, or sample rate with zero heap allocations.
    pub fn update_config(
        &mut self,
        config: &GraphicEqConfig,
        sample_rate: u32,
    ) -> Result<(), DspError> {
        let immediate = sample_rate != self.sample_rate || config.band_count != self.band_count;
        self.apply_config_internal(config, sample_rate, immediate)
    }

    fn apply_config_internal(
        &mut self,
        config: &GraphicEqConfig,
        sample_rate: u32,
        immediate: bool,
    ) -> Result<(), DspError> {
        if sample_rate == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }
        self.sample_rate = sample_rate;
        self.band_count = config.band_count;
        let sr = f64::from(sample_rate);
        let nyquist = sr * 0.5;

        let preamp_db = if config.preamp_db.is_finite() {
            config.preamp_db.clamp(-36.0, 24.0)
        } else {
            0.0
        };
        let preamp_lin = db_to_linear_f64(preamp_db);
        if immediate {
            self.preamp.set_immediate(preamp_lin);
        } else {
            self.preamp.set_target(preamp_lin);
        }

        let mut active_count = 0usize;
        match config.band_count {
            GraphicEqBandCount::Bands10 => {
                let use_preset =
                    !matches!(config.curve, EqCurvePreset::Flat | EqCurvePreset::Custom)
                        && config
                            .gains_10_db
                            .iter()
                            .all(|g| g.abs() <= IDENTITY_GAIN_EPSILON_DB);
                let gains = if use_preset {
                    config.curve.gains_10_db()
                } else {
                    config.gains_10_db
                };
                for (i, (&freq_hz, &gain_db)) in
                    GRAPHIC_EQ_10_FREQS_HZ.iter().zip(gains.iter()).enumerate()
                {
                    let clean_gain = if gain_db.is_finite() {
                        gain_db.clamp(-24.0, 24.0)
                    } else {
                        0.0
                    };
                    let target =
                        if freq_hz >= nyquist || clean_gain.abs() <= IDENTITY_GAIN_EPSILON_DB {
                            PeqBiquadCoeffs::UNITY
                        } else {
                            PeqBiquadCoeffs::design(
                                PeqFilterKind::Peaking,
                                freq_hz,
                                clean_gain,
                                Q_10_BAND,
                                sr,
                            )
                        };
                    self.stages[i].set_target(target, immediate, self.channels);
                    if self.stages[i].active {
                        active_count += 1;
                    }
                }
                for stage in &mut self.stages[10..] {
                    stage.set_target(PeqBiquadCoeffs::UNITY, immediate, self.channels);
                    if stage.active {
                        active_count += 1;
                    }
                }
            }
            GraphicEqBandCount::Bands31 => {
                let use_preset =
                    !matches!(config.curve, EqCurvePreset::Flat | EqCurvePreset::Custom)
                        && (config.gains_31_db.is_empty()
                            || config
                                .gains_31_db
                                .iter()
                                .all(|g| g.abs() <= IDENTITY_GAIN_EPSILON_DB));
                let preset_gains = if use_preset {
                    preset_gains_31_stack(config.curve)
                } else {
                    [0.0; 31]
                };
                for (i, &freq_hz) in GRAPHIC_EQ_31_FREQS_HZ.iter().enumerate() {
                    let raw_gain = if use_preset {
                        preset_gains[i]
                    } else {
                        config.gains_31_db.get(i).copied().unwrap_or(0.0)
                    };
                    let clean_gain = if raw_gain.is_finite() {
                        raw_gain.clamp(-24.0, 24.0)
                    } else {
                        0.0
                    };
                    let target =
                        if freq_hz >= nyquist || clean_gain.abs() <= IDENTITY_GAIN_EPSILON_DB {
                            PeqBiquadCoeffs::UNITY
                        } else {
                            PeqBiquadCoeffs::design(
                                PeqFilterKind::Peaking,
                                freq_hz,
                                clean_gain,
                                Q_31_BAND,
                                sr,
                            )
                        };
                    self.stages[i].set_target(target, immediate, self.channels);
                    if self.stages[i].active {
                        active_count += 1;
                    }
                }
            }
        }
        self.active_bands = active_count;
        Ok(())
    }

    #[inline]
    pub fn is_bypassed(&self) -> bool {
        self.preamp.is_unity() && self.active_bands == 0
    }

    pub fn reset(&mut self) {
        let mut active = 0usize;
        for stage in &mut self.stages {
            if let Some(r) = stage.ramp.take() {
                stage.coeffs = r.target;
                stage.active = !r.target.approx_eq(PeqBiquadCoeffs::UNITY);
            }
            stage.state.reset();
            if stage.active {
                active += 1;
            }
        }
        self.active_bands = active;
    }

    /// Processes interleaved `f64` PCM frames in place with zero heap allocations.
    pub fn process_inplace_f64(&mut self, samples: &mut [f64]) {
        let ch = self.channels;
        let aligned = (samples.len() / ch) * ch;
        if aligned == 0 {
            return;
        }
        self.preamp.process_in_place(&mut samples[..aligned], ch);
        if self.active_bands == 0 {
            return;
        }

        let any_ramp = self.stages.iter().any(|s| s.ramp.is_some());
        if any_ramp {
            let mut still_active = 0usize;
            for frame in samples[..aligned].chunks_exact_mut(ch) {
                for s in frame.iter_mut() {
                    *s = sanitize_f64(*s);
                }
                for stage in &mut self.stages {
                    if !stage.active {
                        continue;
                    }
                    let c = stage.step_coeffs();
                    let (z1, z2) = stage.state.slices_mut();
                    for ((sample, s1), s2) in frame
                        .iter_mut()
                        .zip(z1[..ch].iter_mut())
                        .zip(z2[..ch].iter_mut())
                    {
                        let x0 = *sample;
                        let y0 = c.b0.mul_add(x0, *s1);
                        let p1 = c.b1.mul_add(x0, *s2);
                        *s1 = (-c.a1).mul_add(y0, p1);
                        *s2 = (-c.a2).mul_add(y0, c.b2 * x0);
                        *sample = y0;
                    }
                }
                for s in frame.iter_mut() {
                    *s = sanitize_output_f64(*s);
                }
            }
            for stage in &mut self.stages {
                let (z1, z2) = stage.state.slices_mut();
                for s in z1[..ch].iter_mut().chain(z2[..ch].iter_mut()) {
                    *s = sanitize_state(*s);
                }
                if stage.active {
                    still_active += 1;
                }
            }
            self.active_bands = still_active;
            return;
        }

        for stage in &mut self.stages {
            if !stage.active {
                continue;
            }
            let c = stage.coeffs;
            let (z1, z2) = stage.state.slices_mut();
            let z1 = &mut z1[..ch];
            let z2 = &mut z2[..ch];
            for frame in samples[..aligned].chunks_exact_mut(ch) {
                for ((sample, s1), s2) in frame.iter_mut().zip(z1.iter_mut()).zip(z2.iter_mut()) {
                    let x0 = sanitize_f64(*sample);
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

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

    use super::*;

    #[test]
    fn graphic_eq_10_and_31_band_presets_and_sliders_run_zero_alloc() {
        let mut cfg = GraphicEqConfig {
            band_count: GraphicEqBandCount::Bands10,
            curve: EqCurvePreset::BassBoost,
            preamp_db: -2.0,
            ..GraphicEqConfig::default()
        };
        let mut eq = GraphicEqProcessor::new(2, 48_000, &cfg).unwrap();
        assert!(!eq.is_bypassed());

        let frames = 4_096usize;
        let mut low_buf = vec![0.0_f64; frames * 2];
        let mut high_buf = vec![0.0_f64; frames * 2];
        for i in 0..frames {
            let t = i as f64 / 48_000.0;
            let s_low = 0.25 * (TAU * 63.0 * t).sin();
            let s_high = 0.25 * (TAU * 8_000.0 * t).sin();
            low_buf[i * 2] = s_low;
            low_buf[i * 2 + 1] = s_low;
            high_buf[i * 2] = s_high;
            high_buf[i * 2 + 1] = s_high;
        }

        cfg.band_count = GraphicEqBandCount::Bands31;
        cfg.curve = EqCurvePreset::BassBoost;

        reset_violation_count();
        assert_no_alloc(|| {
            eq.process_inplace_f64(&mut low_buf);
            eq.reset();
            eq.process_inplace_f64(&mut high_buf);
            eq.update_config(&cfg, 48_000).unwrap();
            eq.process_inplace_f64(&mut low_buf);
        });
        assert_eq!(violation_count(), 0);

        let rms_low: f64 = (low_buf[2048..].iter().map(|s| s * s).sum::<f64>()
            / (low_buf.len() - 2048) as f64)
            .sqrt();
        let rms_high: f64 = (high_buf[2048..].iter().map(|s| s * s).sum::<f64>()
            / (high_buf.len() - 2048) as f64)
            .sqrt();
        assert!(
            rms_low > rms_high * 1.5,
            "BassBoost should boost 63 Hz over 8 kHz: low={rms_low}, high={rms_high}"
        );
    }
}
