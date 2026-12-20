//! Bauer stereophonic-to-binaural (`bs2b`) headphone crossfeed stage (`f64`, zero-alloc).
//!
//! Models head-shadowing crossfeed (`1st`-order low-pass) paired with a complementary
//! high-shelf boost on the direct path so mono signals remain unity across all frequencies.

use std::f64::consts::PI;

use rv_core::{CrossfeedDspConfig, CrossfeedPreset};

use crate::eq::{sanitize_f64, sanitize_output_f64, sanitize_state};

/// Dual-filter Bauer (`bs2b`) stereo crossfeed processor.
#[derive(Debug, Clone, Copy)]
pub struct CrossfeedStage {
    preset: CrossfeedPreset,
    sample_rate: u32,
    b0: f64,
    b1: f64,
    a1: f64,
    z1_l: f64,
    z1_r: f64,
}

impl CrossfeedStage {
    /// Creates a new [`CrossfeedStage`] for `sample_rate` and `preset`.
    pub fn new(sample_rate: u32, preset: CrossfeedPreset) -> Self {
        let mut stage = Self {
            preset,
            sample_rate: sample_rate.max(1),
            b0: 0.0,
            b1: 0.0,
            a1: 0.0,
            z1_l: 0.0,
            z1_r: 0.0,
        };
        stage.recompute_coeffs();
        stage
    }

    /// Updates sample rate / preset and clears delay registers when transitioning out of `Off`
    /// or changing sample rate. Executes with zero heap allocations.
    pub fn set_preset(&mut self, sample_rate: u32, preset: CrossfeedPreset) {
        let clean_sr = sample_rate.max(1);
        let needs_reset = clean_sr != self.sample_rate
            || (self.preset == CrossfeedPreset::Off && preset != CrossfeedPreset::Off)
            || preset == CrossfeedPreset::Off;
        self.sample_rate = clean_sr;
        self.preset = preset;
        self.recompute_coeffs();
        if needs_reset {
            self.reset();
        }
    }

    /// Creates a new [`CrossfeedStage`] from a `#05` [`CrossfeedDspConfig`].
    pub fn from_config(sample_rate: u32, config: &CrossfeedDspConfig) -> Self {
        Self::new(sample_rate, config.effective_preset())
    }

    /// Updates sample rate and `#05` [`CrossfeedDspConfig`] with zero heap allocations.
    pub fn set_config(&mut self, sample_rate: u32, config: &CrossfeedDspConfig) {
        self.set_preset(sample_rate, config.effective_preset());
    }

    #[inline]
    pub fn preset(&self) -> CrossfeedPreset {
        self.preset
    }

    #[inline]
    pub fn is_bypassed(&self) -> bool {
        self.preset == CrossfeedPreset::Off
    }

    /// Resets filter state registers to `0.0`.
    pub fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z1_r = 0.0;
    }

    fn recompute_coeffs(&mut self) {
        let (cutoff_hz, feed_db) = match self.preset {
            CrossfeedPreset::Off => {
                self.b0 = 0.0;
                self.b1 = 0.0;
                self.a1 = 0.0;
                return;
            }
            CrossfeedPreset::DefaultBs2b => (700.0, 4.5),
            CrossfeedPreset::ChuMoy => (700.0, 6.0),
            CrossfeedPreset::JanMeier => (650.0, 9.5),
            CrossfeedPreset::Custom {
                cutoff_hz,
                feed_tenths_db,
            } => (
                f64::from(cutoff_hz.clamp(300, 2_000)),
                f64::from(feed_tenths_db.clamp(10, 150)) / 10.0,
            ),
        };

        let fs = f64::from(self.sample_rate);
        let fc = cutoff_hz.min(fs * 0.45);
        let k = 10.0_f64.powf(feed_db / 20.0);
        let g_cross = 1.0 / (1.0 + k);

        let w = (PI * fc / fs).tan();
        let inv = 1.0 / (1.0 + w);
        self.b0 = g_cross * w * inv;
        self.b1 = self.b0;
        self.a1 = (w - 1.0) * inv;
    }

    /// Processes interleaved stereo `[L, R, L, R, ...]` `f64` samples in place with zero heap
    /// allocations.
    pub fn process_stereo_inplace_f64(&mut self, interleaved_lr: &mut [f64]) {
        if self.preset == CrossfeedPreset::Off || interleaved_lr.len() < 2 {
            return;
        }
        let (frames, _) = interleaved_lr.as_chunks_mut::<2>();
        if frames.is_empty() {
            return;
        }
        let (b0, b1, a1) = (self.b0, self.b1, self.a1);
        let mut z1_l = self.z1_l;
        let mut z1_r = self.z1_r;

        for frame in frames {
            let xl = sanitize_f64(frame[0]);
            let xr = sanitize_f64(frame[1]);

            let lp_l = b0.mul_add(xl, z1_l);
            z1_l = (-a1).mul_add(lp_l, b1 * xl);

            let lp_r = b0.mul_add(xr, z1_r);
            z1_r = (-a1).mul_add(lp_r, b1 * xr);

            let out_l = (xl - lp_l) + lp_r;
            let out_r = (xr - lp_r) + lp_l;
            frame[0] = sanitize_output_f64(out_l);
            frame[1] = sanitize_output_f64(out_r);
        }

        self.z1_l = sanitize_state(z1_l);
        self.z1_r = sanitize_state(z1_r);
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

    use super::*;

    fn measure_left_only_rms(
        preset: CrossfeedPreset,
        sample_rate: u32,
        freq_hz: f64,
    ) -> (f64, f64) {
        let mut stage = CrossfeedStage::new(sample_rate, preset);
        let warmup = 4_096usize;
        let measure = 8_192usize;
        let total = warmup + measure;
        let mut buf = vec![0.0_f64; total * 2];
        for i in 0..total {
            buf[i * 2] = 0.8 * (TAU * freq_hz * (i as f64) / f64::from(sample_rate)).sin();
            buf[i * 2 + 1] = 0.0;
        }
        stage.process_stereo_inplace_f64(&mut buf);
        let mut sum_l = 0.0_f64;
        let mut sum_r = 0.0_f64;
        for i in warmup..total {
            let l = buf[i * 2];
            let r = buf[i * 2 + 1];
            sum_l += l * l;
            sum_r += r * r;
        }
        (
            (sum_l / measure as f64).sqrt(),
            (sum_r / measure as f64).sqrt(),
        )
    }

    #[test]
    fn bs2b_crossfeed_blends_lows_compensates_highs_and_runs_zero_alloc() {
        let sr = 48_000;
        let (low_l, low_r) = measure_left_only_rms(CrossfeedPreset::DefaultBs2b, sr, 100.0);
        let (high_l, high_r) = measure_left_only_rms(CrossfeedPreset::DefaultBs2b, sr, 10_000.0);

        // Low frequencies blend strongly into the opposite channel (~37% of input).
        assert!(
            low_r > 0.18 && low_r < low_l,
            "expected substantial low-freq crossfeed blend: low_l={low_l}, low_r={low_r}"
        );
        // High frequencies roll off on the crossfeed path and compensate on the direct path.
        assert!(
            high_r < low_r * 0.15,
            "expected high-freq crossfeed rolloff: low_r={low_r}, high_r={high_r}"
        );
        assert!(
            high_l > low_l * 1.4,
            "expected direct high-shelf compensation: low_l={low_l}, high_l={high_l}"
        );

        // ChuMoy (6.0 dB) vs JanMeier (9.5 dB): JanMeier has lower crossfeed ratio than ChuMoy.
        let (_, cm_low_r) = measure_left_only_rms(CrossfeedPreset::ChuMoy, sr, 100.0);
        let (_, jm_low_r) = measure_left_only_rms(CrossfeedPreset::JanMeier, sr, 100.0);
        assert!(cm_low_r > jm_low_r);

        // Correlated mono input stays flat across frequencies (H_dir + H_cross = 1).
        let mut mono_stage = CrossfeedStage::new(
            sr,
            CrossfeedPreset::Custom {
                cutoff_hz: 650,
                feed_tenths_db: 70,
            },
        );
        let mut mono = vec![0.0_f64; 2048 * 2];
        for i in 0..2048 {
            let s = 0.5 * (TAU * 150.0 * (i as f64) / f64::from(sr)).sin()
                + 0.3 * (TAU * 9_000.0 * (i as f64) / f64::from(sr)).sin();
            mono[i * 2] = s;
            mono[i * 2 + 1] = s;
        }
        let mono_orig = mono.clone();
        mono_stage.process_stereo_inplace_f64(&mut mono);
        for (a, b) in mono.iter().zip(mono_orig.iter()) {
            assert!((a - b).abs() < 1.0e-12, "mono altered: {a} vs {b}");
        }

        // Zero-allocation on set_preset + process_stereo_inplace_f64.
        let mut stage = CrossfeedStage::new(sr, CrossfeedPreset::DefaultBs2b);
        let mut audio = vec![0.25_f64; 512 * 2];
        reset_violation_count();
        assert_no_alloc(|| {
            stage.set_preset(sr, CrossfeedPreset::JanMeier);
            stage.process_stereo_inplace_f64(&mut audio);
            stage.set_preset(sr, CrossfeedPreset::Off);
            stage.process_stereo_inplace_f64(&mut audio);
        });
        assert_eq!(violation_count(), 0);
    }
}
