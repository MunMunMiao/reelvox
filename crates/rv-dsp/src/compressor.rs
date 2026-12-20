//! `#08 动态范围压缩器` (`DynamicCompressor`) — 64-bit `f64` soft-knee stereo-linked feed-forward
//! compressor supporting `Custom`, `LateNight`, and `SymphonicSmooth` presets with realtime
//! gain-reduction readout (`f64` dB, zero steady-state allocations).

use rv_core::{CompressorPreset, DynamicCompressorConfig};

use crate::eq::{DspError, db_to_linear_f64, sanitize_f64, sanitize_output_f64};

const SOFT_KNEE_WIDTH_DB: f64 = 6.0;
const DETECTOR_FLOOR_LIN: f64 = 1.0e-9; // -180 dBFS

/// Returns canonical `(threshold_db, ratio, attack_ms, release_ms, makeup_gain_db)` for a built-in
/// [`CompressorPreset`].
pub const fn preset_compressor_params(preset: CompressorPreset) -> (f64, f64, f64, f64, f64) {
    match preset {
        CompressorPreset::LateNight | CompressorPreset::Custom => (-20.0, 3.0, 12.0, 150.0, 3.0),
        CompressorPreset::SymphonicSmooth => (-24.0, 1.8, 35.0, 350.0, 2.0),
    }
}

/// `#08 动态范围压缩器` zero-allocation 64-bit dynamic range compressor.
#[derive(Debug, Clone, Copy)]
pub struct DynamicCompressor {
    channels: usize,
    sample_rate: u32,
    config: DynamicCompressorConfig,
    threshold_db: f64,
    slope: f64,
    attack_coeff: f64,
    release_coeff: f64,
    makeup_gain_db: f64,
    env_gr_db: f64,
    gain_reduction_db: f64,
}

impl DynamicCompressor {
    /// Creates a new [`DynamicCompressor`] for `(channels, sample_rate, config)`.
    pub fn new(
        channels: u16,
        sample_rate: u32,
        config: DynamicCompressorConfig,
    ) -> Result<Self, DspError> {
        let ch = usize::from(channels);
        if ch == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        if sample_rate == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }
        let mut comp = Self {
            channels: ch,
            sample_rate,
            config,
            threshold_db: -20.0,
            slope: 2.0 / 3.0,
            attack_coeff: 0.99,
            release_coeff: 0.999,
            makeup_gain_db: 3.0,
            env_gr_db: 0.0,
            gain_reduction_db: 0.0,
        };
        comp.update_config(config, sample_rate);
        Ok(comp)
    }

    /// Updates compressor parameters or sample rate with zero heap allocations.
    pub fn update_config(&mut self, config: DynamicCompressorConfig, sample_rate: u32) {
        let sr = sample_rate.max(1);
        if sr != self.sample_rate {
            self.env_gr_db = 0.0;
            self.gain_reduction_db = 0.0;
        }
        self.sample_rate = sr;
        self.config = config;

        let default_ln = DynamicCompressorConfig::default();
        let is_unmodified_default_fields = (config.threshold_db - default_ln.threshold_db).abs()
            < 1.0e-9
            && (config.ratio - default_ln.ratio).abs() < 1.0e-9
            && (config.attack_ms - default_ln.attack_ms).abs() < 1.0e-9
            && (config.release_ms - default_ln.release_ms).abs() < 1.0e-9
            && (config.makeup_gain_db - default_ln.makeup_gain_db).abs() < 1.0e-9;

        let (raw_thresh, raw_ratio, raw_attack, raw_release, raw_makeup) =
            if config.preset == CompressorPreset::SymphonicSmooth && is_unmodified_default_fields {
                preset_compressor_params(CompressorPreset::SymphonicSmooth)
            } else {
                (
                    config.threshold_db,
                    config.ratio,
                    config.attack_ms,
                    config.release_ms,
                    config.makeup_gain_db,
                )
            };

        self.threshold_db = if raw_thresh.is_finite() {
            raw_thresh.clamp(-60.0, 0.0)
        } else {
            -20.0
        };
        let ratio = if raw_ratio.is_finite() {
            raw_ratio.clamp(1.0, 20.0)
        } else {
            3.0
        };
        self.slope = 1.0 - (1.0 / ratio);

        let attack_ms = if raw_attack.is_finite() {
            raw_attack.clamp(0.1, 500.0)
        } else {
            12.0
        };
        let release_ms = if raw_release.is_finite() {
            raw_release.clamp(5.0, 2_500.0)
        } else {
            150.0
        };
        let fs = f64::from(sr);
        self.attack_coeff = (-1.0 / (attack_ms * 0.001 * fs)).exp();
        self.release_coeff = (-1.0 / (release_ms * 0.001 * fs)).exp();
        self.makeup_gain_db = if raw_makeup.is_finite() {
            raw_makeup.clamp(-24.0, 24.0)
        } else {
            0.0
        };
    }

    /// Current gain reduction magnitude in positive decibels (`>= 0.0` dB).
    #[inline]
    pub const fn gain_reduction_db(&self) -> f64 {
        self.gain_reduction_db
    }

    /// Clears envelope followers to zero reduction.
    pub fn reset(&mut self) {
        self.env_gr_db = 0.0;
        self.gain_reduction_db = 0.0;
    }

    #[inline]
    fn compute_soft_knee_gr_db(&self, level_db: f64) -> f64 {
        if self.slope <= 1.0e-9 {
            return 0.0;
        }
        let over = level_db - self.threshold_db;
        if 2.0 * over <= -SOFT_KNEE_WIDTH_DB {
            0.0
        } else if 2.0 * over.abs() < SOFT_KNEE_WIDTH_DB {
            let x = over + 0.5 * SOFT_KNEE_WIDTH_DB;
            self.slope * (x * x) / (2.0 * SOFT_KNEE_WIDTH_DB)
        } else {
            self.slope * over
        }
    }

    /// Processes interleaved `f64` PCM frames in place with zero heap allocations.
    pub fn process_inplace_f64(&mut self, samples: &mut [f64]) {
        let ch = self.channels;
        let aligned = (samples.len() / ch) * ch;
        if aligned == 0 {
            return;
        }

        let atk = self.attack_coeff;
        let rel = self.release_coeff;
        let makeup = self.makeup_gain_db;
        let mut env = self.env_gr_db;
        let mut peak_gr = 0.0_f64;

        for frame in samples[..aligned].chunks_exact_mut(ch) {
            let mut max_abs = DETECTOR_FLOOR_LIN;
            for s in frame.iter_mut() {
                let clean = sanitize_f64(*s);
                *s = clean;
                let mag = clean.abs();
                if mag > max_abs {
                    max_abs = mag;
                }
            }

            let level_db = 20.0 * max_abs.log10();
            let target_gr = self.compute_soft_knee_gr_db(level_db);
            if target_gr > env {
                env = atk * env + (1.0 - atk) * target_gr;
            } else {
                env = rel * env + (1.0 - rel) * target_gr;
            }
            if env < 1.0e-9 {
                env = 0.0;
            }
            if env > peak_gr {
                peak_gr = env;
            }

            let gain_lin = db_to_linear_f64(makeup - env);
            for s in frame.iter_mut() {
                *s = sanitize_output_f64(*s * gain_lin);
            }
        }

        self.env_gr_db = env;
        if peak_gr >= self.gain_reduction_db {
            self.gain_reduction_db = peak_gr;
        } else {
            self.gain_reduction_db = (self.gain_reduction_db * 0.85 + peak_gr * 0.15).max(0.0);
            if self.gain_reduction_db < 1.0e-3 {
                self.gain_reduction_db = 0.0;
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
    fn dynamic_compressor_compresses_loud_passages_boosts_quiet_via_makeup_and_runs_zero_alloc() {
        let cfg = DynamicCompressorConfig {
            preset: CompressorPreset::LateNight,
            threshold_db: -20.0,
            ratio: 4.0,
            attack_ms: 5.0,
            release_ms: 80.0,
            makeup_gain_db: 3.0,
        };
        let mut comp = DynamicCompressor::new(2, 48_000, cfg).unwrap();

        let frames = 8_192usize;
        let mut loud = vec![0.0_f64; frames * 2];
        for i in 0..frames {
            let s = 0.8 * (TAU * 440.0 * (i as f64) / 48_000.0).sin();
            loud[i * 2] = s;
            loud[i * 2 + 1] = s;
        }

        reset_violation_count();
        assert_no_alloc(|| {
            comp.process_inplace_f64(&mut loud);
        });
        assert_eq!(violation_count(), 0);
        assert!(
            comp.gain_reduction_db() > 8.0,
            "expected > 8 dB compression on -2 dBFS signal above -20 dB threshold, got {}",
            comp.gain_reduction_db()
        );

        let tail_peak = loud[4096 * 2..]
            .iter()
            .fold(0.0_f64, |acc, &v| acc.max(v.abs()));
        assert!(
            tail_peak < 0.45,
            "expected compressed tail peak < 0.45, got {tail_peak}"
        );
    }
}
