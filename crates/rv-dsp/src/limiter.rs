//! `#07 增益与真峰值限制器` (`TruePeakLimiter`) — 64-bit `f64` lookahead brickwall true-peak
//! limiter with `input_gain_db`, `-6.0..-0.1 dBTP` ceiling, `4x` polyphase oversampling, and
//! realtime gain-reduction readout (`f64` dB, zero steady-state allocations).

use rv_core::GainLimiterConfig;

use crate::eq::{DspError, db_to_linear_f64, sanitize_f64, sanitize_output_f64};
use crate::loudness::{Polyphase4xCoeffs, TRUE_PEAK_TAPS_PER_PHASE, true_peak_4x_coeffs};

/// Maximum pre-allocated lookahead delay in frames (~1.5 ms up to 768 kHz -> 1152 frames).
const MAX_LOOKAHEAD_FRAMES: usize = 1_152;
const FIR_CENTER_DELAY_FRAMES: usize = 6;

/// `#07 增益与真峰值限制器` zero-allocation 64-bit true-peak lookahead limiter.
#[derive(Debug, Clone)]
pub struct TruePeakLimiter {
    channels: usize,
    sample_rate: u32,
    config: GainLimiterConfig,
    input_gain_lin: f64,
    ceiling_lin: f64,
    lookahead_frames: usize,
    attack_window_frames: usize,
    release_coeff: f64,

    // Circular lookahead audio delay line & per-frame brickwall ceiling cap.
    delay_line: Vec<f64>,
    req_ring: Vec<f64>,
    write_pos: usize,
    frame_counter: usize,

    // Fixed-capacity circular monotonic minimum queue over the lookahead attack window.
    min_q_idx: Vec<usize>,
    min_q_val: Vec<f64>,
    q_head: usize,
    q_len: usize,

    // 4x polyphase FIR true-peak interpolator state.
    tp_coeffs: &'static Polyphase4xCoeffs,
    tp_history: Vec<[f64; TRUE_PEAK_TAPS_PER_PHASE]>,
    tp_pos: usize,

    gain_env: f64,
    gain_reduction_db: f64,
}

impl TruePeakLimiter {
    /// Constructs a pre-allocated [`TruePeakLimiter`] for `(channels, sample_rate, config)`.
    pub fn new(
        channels: u16,
        sample_rate: u32,
        config: GainLimiterConfig,
    ) -> Result<Self, DspError> {
        let ch = usize::from(channels);
        if ch == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        if sample_rate == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }
        let mut lim = Self {
            channels: ch,
            sample_rate,
            config,
            input_gain_lin: 1.0,
            ceiling_lin: 1.0,
            lookahead_frames: 64,
            attack_window_frames: 58,
            release_coeff: 0.999,
            delay_line: vec![0.0; MAX_LOOKAHEAD_FRAMES * ch],
            req_ring: vec![1.0; MAX_LOOKAHEAD_FRAMES],
            write_pos: 0,
            frame_counter: 0,
            min_q_idx: vec![0; MAX_LOOKAHEAD_FRAMES],
            min_q_val: vec![1.0; MAX_LOOKAHEAD_FRAMES],
            q_head: 0,
            q_len: 0,
            tp_coeffs: true_peak_4x_coeffs(),
            tp_history: vec![[0.0; TRUE_PEAK_TAPS_PER_PHASE]; ch],
            tp_pos: 0,
            gain_env: 1.0,
            gain_reduction_db: 0.0,
        };
        lim.recompute_parameters(config, sample_rate, true);
        Ok(lim)
    }

    /// Updates `config` or `sample_rate` with zero heap allocations.
    pub fn update_config(&mut self, config: GainLimiterConfig, sample_rate: u32) {
        let sr = sample_rate.max(1);
        let reset_delay = sr != self.sample_rate;
        self.recompute_parameters(config, sr, reset_delay);
    }

    fn recompute_parameters(
        &mut self,
        config: GainLimiterConfig,
        sample_rate: u32,
        reset_delay: bool,
    ) {
        self.config = config;
        self.sample_rate = sample_rate;
        let in_db = if config.input_gain_db.is_finite() {
            config.input_gain_db.clamp(-36.0, 36.0)
        } else {
            0.0
        };
        let ceil_db = if config.ceiling_dbtp.is_finite() {
            config.ceiling_dbtp.clamp(-6.0, -0.1)
        } else {
            -1.0
        };
        self.input_gain_lin = db_to_linear_f64(in_db);
        // Tiny 0.02 dB safety margin for post-limiter 12-tap inter-sample reconstruction ripple.
        let margin_db = if config.oversample_4x { 0.02 } else { 0.0 };
        self.ceiling_lin = db_to_linear_f64(ceil_db - margin_db);

        let fs = f64::from(sample_rate);
        let desired_la = ((fs * 0.0015).round() as usize).clamp(24, MAX_LOOKAHEAD_FRAMES);
        self.lookahead_frames = desired_la;
        self.attack_window_frames = desired_la.saturating_sub(FIR_CENTER_DELAY_FRAMES).max(12);
        // Smooth ~80 ms release time constant.
        self.release_coeff = (-1.0 / (0.080 * fs)).exp();

        if reset_delay {
            self.reset();
        }
    }

    /// Current gain reduction magnitude in positive decibels (`0.0` when idle, e.g. `3.5` when
    /// attenuating peaks by `-3.5 dB`).
    #[inline]
    pub const fn gain_reduction_db(&self) -> f64 {
        self.gain_reduction_db
    }

    /// Current signed gain reduction in decibels (`<= 0.0`).
    #[inline]
    pub fn gain_reduction_signed_db(&self) -> f64 {
        -self.gain_reduction_db
    }

    /// Lookahead latency in audio frames.
    #[inline]
    pub const fn latency_frames(&self) -> usize {
        self.lookahead_frames
    }

    /// Clears lookahead delay buffers and resets envelope state with zero heap allocations.
    pub fn reset(&mut self) {
        self.delay_line.fill(0.0);
        self.req_ring.fill(1.0);
        self.write_pos = 0;
        self.frame_counter = 0;
        self.q_head = 0;
        self.q_len = 0;
        for hist in &mut self.tp_history {
            hist.fill(0.0);
        }
        self.tp_pos = 0;
        self.gain_env = 1.0;
        self.gain_reduction_db = 0.0;
    }

    #[inline]
    fn push_min_queue(&mut self, idx: usize, val: f64) {
        let cap = MAX_LOOKAHEAD_FRAMES;
        while self.q_len > 0 {
            let back_slot = (self.q_head + self.q_len - 1) % cap;
            if self.min_q_val[back_slot] >= val {
                self.q_len -= 1;
            } else {
                break;
            }
        }
        let insert_slot = (self.q_head + self.q_len) % cap;
        self.min_q_idx[insert_slot] = idx;
        self.min_q_val[insert_slot] = val;
        self.q_len += 1;
    }

    #[inline]
    fn pop_expired_and_front(&mut self, current_idx: usize) -> f64 {
        let cap = MAX_LOOKAHEAD_FRAMES;
        let win = self.attack_window_frames;
        while self.q_len > 0 {
            let front_idx = self.min_q_idx[self.q_head];
            if front_idx + win <= current_idx {
                self.q_head = (self.q_head + 1) % cap;
                self.q_len -= 1;
            } else {
                return self.min_q_val[self.q_head];
            }
        }
        1.0
    }

    /// Processes interleaved `f64` frames in place through the lookahead true-peak limiter with
    /// zero heap allocations.
    pub fn process_inplace_f64(&mut self, samples: &mut [f64]) {
        let ch = self.channels;
        let aligned = (samples.len() / ch) * ch;
        if aligned == 0 {
            return;
        }

        let in_gain = self.input_gain_lin;
        let ceiling = self.ceiling_lin;
        let oversample_4x = self.config.oversample_4x;
        let la = self.lookahead_frames;
        let tp_coeffs = self.tp_coeffs;
        let release_c = self.release_coeff;
        let attack_alpha = 1.0 - (-4.0 / (self.attack_window_frames as f64)).exp();

        let mut block_min_gain = 1.0_f64;

        for frame in samples[..aligned].chunks_exact_mut(ch) {
            let wp = self.write_pos;
            let tp_p = self.tp_pos;
            let mut sample_peak = 0.0_f64;
            let mut tp_peak = 0.0_f64;

            // 1. Read delayed frame before overwriting `delay_line[wp]`, and push incoming pre-gained frame.
            for (c, sample) in frame.iter_mut().enumerate() {
                let incoming = sanitize_f64(*sample) * in_gain;
                let delayed = self.delay_line[wp * ch + c];
                self.delay_line[wp * ch + c] = incoming;
                *sample = delayed;

                let abs_in = incoming.abs();
                if abs_in > sample_peak {
                    sample_peak = abs_in;
                }

                if oversample_4x {
                    let ring = &mut self.tp_history[c];
                    ring[tp_p] = incoming;
                    let mut ch_tp = abs_in;
                    for phase_row in tp_coeffs.iter().skip(1) {
                        let mut acc = 0.0_f64;
                        for (k, &coeff) in phase_row.iter().enumerate() {
                            let idx = (tp_p + 1 + k) % TRUE_PEAK_TAPS_PER_PHASE;
                            acc = coeff.mul_add(ring[idx], acc);
                        }
                        let mag = acc.abs();
                        if mag > ch_tp {
                            ch_tp = mag;
                        }
                    }
                    if ch_tp > tp_peak {
                        tp_peak = ch_tp;
                    }
                }
            }

            let delayed_cap = self.req_ring[wp];

            // Set initial sample-peak requirement for the newly written slot `wp`.
            let req_sample = if sample_peak > ceiling {
                ceiling / sample_peak
            } else {
                1.0
            };
            self.req_ring[wp] = req_sample;

            // If 4x oversampling detected an inter-sample true peak (centered 6 frames back in the
            // delay line), stamp the surrounding Sinc support slots so inter-sample reconstruction
            // cannot exceed `ceiling_dbtp`.
            let queue_req = if oversample_4x {
                let req_tp = if tp_peak > ceiling {
                    ceiling / tp_peak
                } else {
                    1.0
                };
                if req_tp < 1.0 {
                    for back in 4..=8 {
                        if back <= la {
                            let slot = (wp + la - back) % la;
                            if req_tp < self.req_ring[slot] {
                                self.req_ring[slot] = req_tp;
                            }
                        }
                    }
                }
                req_sample.min(req_tp)
            } else {
                req_sample
            };

            self.push_min_queue(self.frame_counter, queue_req);
            let window_min = self.pop_expired_and_front(self.frame_counter);

            if window_min < self.gain_env {
                self.gain_env += (window_min - self.gain_env) * attack_alpha;
                if self.gain_env < window_min {
                    self.gain_env = window_min;
                }
            } else {
                self.gain_env = release_c * self.gain_env + (1.0 - release_c) * window_min;
            }

            let applied_gain = self.gain_env.min(delayed_cap);
            if applied_gain < block_min_gain {
                block_min_gain = applied_gain;
            }

            for sample in frame.iter_mut() {
                *sample = sanitize_output_f64(*sample * applied_gain);
            }

            self.write_pos = (wp + 1) % la;
            self.tp_pos = (tp_p + 1) % TRUE_PEAK_TAPS_PER_PHASE;
            self.frame_counter = self.frame_counter.wrapping_add(1);
        }

        let block_gr_db = if block_min_gain < 1.0 - 1.0e-9 {
            (-20.0 * block_min_gain.max(1.0e-6).log10()).max(0.0)
        } else {
            0.0
        };
        // Fast attack / smooth meter decay readout.
        if block_gr_db >= self.gain_reduction_db {
            self.gain_reduction_db = block_gr_db;
        } else {
            self.gain_reduction_db = (self.gain_reduction_db * 0.85 + block_gr_db * 0.15).max(0.0);
            if self.gain_reduction_db < 1.0e-3 {
                self.gain_reduction_db = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, SQRT_2};

    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

    use super::*;
    use crate::loudness::LoudnessAnalyzer;

    #[test]
    fn true_peak_limiter_clamps_intersample_overs_below_ceiling_and_reports_gain_reduction_zero_alloc()
     {
        let cfg = GainLimiterConfig {
            input_gain_db: 3.0,
            ceiling_dbtp: -1.0,
            oversample_4x: true,
        };
        let mut limiter = TruePeakLimiter::new(2, 48_000, cfg).unwrap();

        // +3.01 dBTP inter-sample over signal (fs/4 shifted by +45 deg), plus +3 dB input gain -> ~+6 dBTP!
        let frames = 4_096usize;
        let mut signal = vec![0.0_f64; frames * 2];
        for i in 0..frames {
            let s = SQRT_2 * (FRAC_PI_2 * (i as f64) + FRAC_PI_4).sin();
            signal[i * 2] = s;
            signal[i * 2 + 1] = s;
        }

        reset_violation_count();
        assert_no_alloc(|| {
            limiter.process_inplace_f64(&mut signal);
        });
        assert_eq!(violation_count(), 0);
        assert!(
            limiter.gain_reduction_db() > 5.0,
            "expected > 5 dB gain reduction readout, got {}",
            limiter.gain_reduction_db()
        );

        let mut analyzer = LoudnessAnalyzer::new(48_000, 2).unwrap();
        analyzer.process_f64(&signal);
        let metrics = analyzer.finish();
        assert!(
            metrics.true_peak_dbtp <= -0.9,
            "expected true peak <= -1.0 dBTP (+0.1 dB tolerance), got {} dBTP",
            metrics.true_peak_dbtp
        );
    }
}
