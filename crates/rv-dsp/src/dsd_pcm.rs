//! 64-bit `f64` 1-bit DSD-to-PCM FIR decimator.
//!
//! Architecture:
//! - Stage 1 (`8:1` byte-level FIR): 128-tap Kaiser-windowed ($\beta = 10.5$) symmetric low-pass
//!   filter precomputed into a `16 × 256` `f64` lookup table (`32 KiB` L1d-resident) for
//!   branchless, zero-multiplication byte convolution of canonical MSB-first DSD bytes.
//! - Stage 2..N (`2:1` halfband FIR × 0..4 stages): symmetric linear-phase Kaiser-windowed
//!   ($\beta = 11.0$) halfband decimators (47-tap intermediate stages + 143-tap final stage)
//!   using preallocated power-of-two per-channel ring histories.
//! - Output gain alignment: linear `10^(gain_db / 20.0)` (default `+6 dB` aligns Scarlet Book
//!   `-6 dBFS` nominal DSD modulation to `0 dBFS` PCM).

use std::f64::consts::PI;
use std::sync::OnceLock;

use crate::dop::DSD_SILENCE_BYTE;
use crate::eq::{DENORMAL_FLUSH_THRESHOLD, DspError};

const STAGE1_TAPS: usize = 128;
const STAGE1_BYTES: usize = STAGE1_TAPS / 8; // 16 bytes
const STAGE1_BETA: f64 = 10.5;
// Normalized cutoff for Stage 1 (8:1 decimation): flat well past 60 kHz @ DSD64,
// >108 dB stopband well before the first halfband alias image (~237 kHz @ DSD64).
const STAGE1_CUTOFF_NORM: f64 = 0.048;

const INTERMEDIATE_HB_TAPS: usize = 47;
const INTERMEDIATE_HB_ODD_COUNT: usize = (INTERMEDIATE_HB_TAPS + 1) / 4; // 12
const INTERMEDIATE_HB_RING_CAP: usize = 64;

const FINAL_HB_TAPS: usize = 143;
const FINAL_HB_ODD_COUNT: usize = (FINAL_HB_TAPS + 1) / 4; // 36
const FINAL_HB_RING_CAP: usize = 256;

const HALFBAND_BETA: f64 = 11.0;

type Stage1Lut = [[f64; 256]; STAGE1_BYTES];

static STAGE1_LUT: OnceLock<Box<Stage1Lut>> = OnceLock::new();
static INTERMEDIATE_HB_COEFFS: OnceLock<[f64; INTERMEDIATE_HB_ODD_COUNT]> = OnceLock::new();
static FINAL_HB_COEFFS: OnceLock<[f64; FINAL_HB_ODD_COUNT]> = OnceLock::new();

#[inline]
fn bessel_i0(x: f64) -> f64 {
    let half_x = 0.5 * x;
    let mut sum = 1.0_f64;
    let mut term = 1.0_f64;
    for k in 1..=36 {
        let ratio = half_x / (k as f64);
        term *= ratio * ratio;
        sum += term;
        if term <= sum * 1.0e-16 {
            break;
        }
    }
    sum
}

fn kaiser_window_tap(n: usize, len: usize, beta: f64, inv_i0_beta: f64) -> f64 {
    let half = 0.5 * ((len - 1) as f64);
    let norm = ((n as f64) - half) / half;
    let arg = beta * (1.0 - norm * norm).max(0.0).sqrt();
    bessel_i0(arg) * inv_i0_beta
}

fn build_stage1_taps() -> [f64; STAGE1_TAPS] {
    let mut taps = [0.0_f64; STAGE1_TAPS];
    let center = 0.5 * ((STAGE1_TAPS - 1) as f64);
    let inv_i0_beta = 1.0 / bessel_i0(STAGE1_BETA);
    let two_fc = 2.0 * STAGE1_CUTOFF_NORM;

    let mut sum = 0.0_f64;
    for (n, tap) in taps.iter_mut().enumerate() {
        let x = (n as f64) - center;
        let sinc = if x.abs() < 1.0e-12 {
            two_fc
        } else {
            (PI * two_fc * x).sin() / (PI * x)
        };
        let win = kaiser_window_tap(n, STAGE1_TAPS, STAGE1_BETA, inv_i0_beta);
        *tap = sinc * win;
        sum += *tap;
    }

    let inv_sum = 1.0 / sum;
    for tap in &mut taps {
        *tap *= inv_sum;
    }
    taps
}

fn stage1_lut() -> &'static Stage1Lut {
    STAGE1_LUT.get_or_init(|| {
        let taps = build_stage1_taps();
        let mut lut = Box::new([[0.0_f64; 256]; STAGE1_BYTES]);
        for (byte_idx, byte_table) in lut.iter_mut().enumerate() {
            let base = byte_idx * 8;
            for (byte_val, entry) in byte_table.iter_mut().enumerate() {
                let mut acc = 0.0_f64;
                for bit in 0..8 {
                    let level = if ((byte_val >> (7 - bit)) & 1) != 0 {
                        1.0_f64
                    } else {
                        -1.0_f64
                    };
                    acc += taps[base + bit] * level;
                }
                *entry = acc;
            }
        }
        lut
    })
}

fn build_halfband_odd_coeffs<const N_TAPS: usize, const N_ODD: usize>() -> [f64; N_ODD] {
    let mut odd = [0.0_f64; N_ODD];
    let center = (N_TAPS - 1) / 2;
    let inv_i0_beta = 1.0 / bessel_i0(HALFBAND_BETA);

    let mut odd_sum = 0.0_f64;
    for (idx, coeff) in odd.iter_mut().enumerate() {
        let d = idx * 2 + 1;
        let sign = if idx.is_multiple_of(2) { 1.0 } else { -1.0 };
        let sinc = sign / (PI * (d as f64));
        let win = kaiser_window_tap(center + d, N_TAPS, HALFBAND_BETA, inv_i0_beta);
        *coeff = sinc * win;
        odd_sum += *coeff;
    }

    // Center tap is 0.5; both symmetric halves of odd taps must sum to 0.5 -> each side sums to 0.25.
    let scale = 0.25 / odd_sum;
    for coeff in &mut odd {
        *coeff *= scale;
    }
    odd
}

fn intermediate_hb_coeffs() -> &'static [f64] {
    INTERMEDIATE_HB_COEFFS
        .get_or_init(build_halfband_odd_coeffs::<INTERMEDIATE_HB_TAPS, INTERMEDIATE_HB_ODD_COUNT>)
}

fn final_hb_coeffs() -> &'static [f64] {
    FINAL_HB_COEFFS.get_or_init(build_halfband_odd_coeffs::<FINAL_HB_TAPS, FINAL_HB_ODD_COUNT>)
}

#[derive(Debug, Clone)]
struct HalfbandStage {
    odd_coeffs: &'static [f64],
    ring_cap: usize,
    ring_mask: usize,
    ring: Vec<f64>,
    write_pos: usize,
    phase: bool,
}

impl HalfbandStage {
    fn new(channels: usize, is_final: bool) -> Self {
        let (odd_coeffs, ring_cap) = if is_final {
            (final_hb_coeffs(), FINAL_HB_RING_CAP)
        } else {
            (intermediate_hb_coeffs(), INTERMEDIATE_HB_RING_CAP)
        };
        Self {
            odd_coeffs,
            ring_cap,
            ring_mask: ring_cap - 1,
            ring: vec![0.0_f64; channels * ring_cap],
            write_pos: 0,
            phase: false,
        }
    }

    fn reset(&mut self) {
        self.ring.fill(0.0);
        self.write_pos = 0;
        self.phase = false;
    }

    #[inline]
    fn step_channels(&mut self, channels: usize, frame_samples: &mut [f64]) -> bool {
        let wp = self.write_pos;
        let cap = self.ring_cap;
        let mask = self.ring_mask;

        for (c, &sample) in frame_samples.iter().enumerate().take(channels) {
            self.ring[c * cap + wp] = sample;
        }
        self.write_pos = (wp + 1) & mask;

        if !self.phase {
            self.phase = true;
            return false;
        }
        self.phase = false;

        let center_offset = self.odd_coeffs.len() * 2 - 1; // M = (N - 1) / 2
        let center_pos = wp.wrapping_sub(center_offset) & mask;

        for (c, out) in frame_samples.iter_mut().enumerate().take(channels) {
            let ch_ring = &self.ring[c * cap..(c + 1) * cap];
            let mut acc = 0.5 * ch_ring[center_pos];
            for (idx, &coeff) in self.odd_coeffs.iter().enumerate() {
                let d = idx * 2 + 1;
                let s_pos = ch_ring[center_pos.wrapping_add(d) & mask];
                let s_neg = ch_ring[center_pos.wrapping_sub(d) & mask];
                acc += coeff * (s_pos + s_neg);
            }
            *out = if acc.abs() < DENORMAL_FLUSH_THRESHOLD {
                0.0
            } else {
                acc
            };
        }
        true
    }
}

/// Zero-allocation 64-bit `f64` multi-stage FIR decimator for 1-bit MSB-first DSD streams.
#[derive(Debug)]
pub struct DsdFirDecimator {
    channels: u16,
    dsd_bit_rate_hz: u32,
    target_pcm_hz: u32,
    linear_gain: f64,
    stage1_lut: &'static Stage1Lut,
    stage1_ring: Vec<u8>,
    stage1_pos: usize,
    halfband_stages: Vec<HalfbandStage>,
    scratch: Vec<f64>,
}

impl DsdFirDecimator {
    /// Creates a new `DsdFirDecimator` converting `dsd_bit_rate_hz` 1-bit DSD to `target_pcm_hz`
    /// `f64` PCM with `gain_db` amplitude alignment (recommended `+6 dB` for Scarlet Book SACD).
    ///
    /// Supported decimation ratios are `8`, `16`, `32`, `64`, and `128`.
    pub fn new(
        channels: u16,
        dsd_bit_rate_hz: u32,
        target_pcm_hz: u32,
        gain_db: i8,
    ) -> Result<Self, DspError> {
        if channels == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        if dsd_bit_rate_hz == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }
        if target_pcm_hz == 0 || !dsd_bit_rate_hz.is_multiple_of(target_pcm_hz) {
            return Err(DspError::InvalidSampleRate(f64::from(target_pcm_hz)));
        }

        let ratio = dsd_bit_rate_hz / target_pcm_hz;
        let halfband_count: usize = match ratio {
            8 => 0,
            16 => 1,
            32 => 2,
            64 => 3,
            128 => 4,
            _ => return Err(DspError::InvalidSampleRate(f64::from(target_pcm_hz))),
        };

        let ch = usize::from(channels);
        let mut halfband_stages = Vec::with_capacity(halfband_count);
        for idx in 0..halfband_count {
            let is_final = idx + 1 == halfband_count;
            halfband_stages.push(HalfbandStage::new(ch, is_final));
        }

        let linear_gain = 10.0_f64.powf(f64::from(gain_db) / 20.0);

        Ok(Self {
            channels,
            dsd_bit_rate_hz,
            target_pcm_hz,
            linear_gain,
            stage1_lut: stage1_lut(),
            stage1_ring: vec![DSD_SILENCE_BYTE; ch * STAGE1_BYTES],
            stage1_pos: 0,
            halfband_stages,
            scratch: vec![0.0_f64; ch],
        })
    }

    /// Output PCM sample rate in Hz.
    #[inline]
    pub const fn target_sample_rate(&self) -> u32 {
        self.target_pcm_hz
    }

    /// Input 1-bit DSD clock rate in Hz.
    #[inline]
    pub const fn dsd_bit_rate(&self) -> u32 {
        self.dsd_bit_rate_hz
    }

    /// Configured channel count.
    #[inline]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// Resets all FIR filter delay lines back to zero-DC silence (`0x69` / `0.0`).
    pub fn reset(&mut self) {
        self.stage1_ring.fill(DSD_SILENCE_BYTE);
        self.stage1_pos = 0;
        for stage in &mut self.halfband_stages {
            stage.reset();
        }
        self.scratch.fill(0.0);
    }

    /// Decimates canonical MSB-first byte-interleaved 1-bit DSD bytes into interleaved `f64` PCM.
    ///
    /// Returns the number of PCM frames written to `out_interleaved_f64`. Performs zero heap
    /// allocations.
    pub fn process_dsd_bytes(
        &mut self,
        msb_interleaved_dsd: &[u8],
        out_interleaved_f64: &mut [f64],
    ) -> usize {
        let ch = usize::from(self.channels);
        if ch == 0 {
            return 0;
        }
        let byte_frames = msb_interleaved_dsd.len() / ch;
        let max_out_frames = out_interleaved_f64.len() / ch;
        if byte_frames == 0 || max_out_frames == 0 {
            return 0;
        }

        let lut = self.stage1_lut;
        let mut frames_written = 0usize;

        for frame_bytes in msb_interleaved_dsd[..byte_frames * ch].chunks_exact(ch) {
            let will_emit = self.halfband_stages.iter().all(|stage| stage.phase);
            if will_emit && frames_written >= max_out_frames {
                break;
            }

            let wp = self.stage1_pos;
            let oldest = (wp + 1) & 15;
            for (c, &byte_in) in frame_bytes.iter().enumerate() {
                let ch_ring = &mut self.stage1_ring[c * STAGE1_BYTES..(c + 1) * STAGE1_BYTES];
                ch_ring[wp] = byte_in;
                let mut acc = 0.0_f64;
                for (k, table) in lut.iter().enumerate() {
                    let b = ch_ring[(oldest + k) & 15];
                    acc += table[usize::from(b)];
                }
                self.scratch[c] = acc;
            }
            self.stage1_pos = oldest;

            let mut emitted = true;
            for stage in &mut self.halfband_stages {
                if !stage.step_channels(ch, &mut self.scratch) {
                    emitted = false;
                    break;
                }
            }

            if emitted {
                let out_frame =
                    &mut out_interleaved_f64[frames_written * ch..(frames_written + 1) * ch];
                for (dst, &val) in out_frame.iter_mut().zip(self.scratch.iter()) {
                    let scaled = val * self.linear_gain;
                    *dst = if scaled.abs() < DENORMAL_FLUSH_THRESHOLD {
                        0.0
                    } else {
                        scaled
                    };
                }
                frames_written += 1;
            }
        }

        frames_written
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

    use super::*;

    /// Synthesizes a 2nd-order Candy Sigma-Delta Modulator (STF = 1, NTF = (1 - z^-1)^2)
    /// into MSB-first packed mono DSD bytes (`len_bytes * 8` 1-bit samples).
    fn synthesize_2nd_order_sdm_sine(
        dsd_rate_hz: u32,
        freq_hz: f64,
        amplitude_linear: f64,
        num_bytes: usize,
    ) -> Vec<u8> {
        let mut s1 = 0.0_f64;
        let mut s2 = 0.0_f64;
        let mut prev_q = 0.0_f64;
        let mut out = Vec::with_capacity(num_bytes);
        let phase_inc = TAU * freq_hz / f64::from(dsd_rate_hz);
        let mut sample_idx = 0usize;

        for _ in 0..num_bytes {
            let mut byte = 0u8;
            for bit in 0..8 {
                let x = amplitude_linear * (phase_inc * (sample_idx as f64)).sin();
                s1 += x - prev_q;
                s2 += s1 - prev_q;
                let q = if s2 >= 0.0 { 1.0 } else { -1.0 };
                prev_q = q;
                if q > 0.0 {
                    byte |= 1 << (7 - bit);
                }
                sample_idx += 1;
            }
            out.push(byte);
        }
        out
    }

    /// Computes equivalent DSD-rate impulse response of Stage 1 + cascaded halfbands
    /// (for stopband verification above 50 kHz up to DSD Nyquist).
    fn cascaded_equivalent_impulse_response(halfband_stages: usize) -> Vec<f64> {
        let mut ir = build_stage1_taps().to_vec();
        for idx in 0..halfband_stages {
            let is_final = idx + 1 == halfband_stages;
            let odd = if is_final {
                final_hb_coeffs()
            } else {
                intermediate_hb_coeffs()
            };
            let n_taps = odd.len() * 4 - 1;
            let center = (n_taps - 1) / 2;
            let mut hb_full = vec![0.0_f64; n_taps];
            hb_full[center] = 0.5;
            for (k, &c) in odd.iter().enumerate() {
                let d = k * 2 + 1;
                hb_full[center + d] = c;
                hb_full[center - d] = c;
            }

            // Upsample this halfband stage to the input DSD rate by inserting (stride - 1) zeros.
            let stride = 8usize << idx;
            let upsampled_len = (hb_full.len() - 1) * stride + 1;
            let mut upsampled = vec![0.0_f64; upsampled_len];
            for (i, &v) in hb_full.iter().enumerate() {
                upsampled[i * stride] = v;
            }

            // Convolve current IR with upsampled halfband stage.
            let mut next_ir = vec![0.0_f64; ir.len() + upsampled.len() - 1];
            for (i, &a) in ir.iter().enumerate() {
                if a == 0.0 {
                    continue;
                }
                for (j, &b) in upsampled.iter().enumerate() {
                    if b != 0.0 {
                        next_ir[i + j] += a * b;
                    }
                }
            }
            ir = next_ir;
        }
        ir
    }

    #[test]
    fn validates_channels_and_supported_decimation_ratios() {
        assert!(matches!(
            DsdFirDecimator::new(0, 2_822_400, 88_200, 6),
            Err(DspError::InvalidChannels(0))
        ));
        assert!(matches!(
            DsdFirDecimator::new(2, 0, 88_200, 6),
            Err(DspError::InvalidSampleRate(_))
        ));
        assert!(matches!(
            DsdFirDecimator::new(2, 2_822_400, 44_100 * 16, 6), // ratio 4 unsupported
            Err(DspError::InvalidSampleRate(_))
        ));
        assert!(matches!(
            DsdFirDecimator::new(2, 2_822_400, 11_025, 6), // ratio 256 unsupported
            Err(DspError::InvalidSampleRate(_))
        ));

        for (dsd, pcm) in [
            (2_822_400, 352_800),  // ÷8
            (2_822_400, 176_400),  // ÷16
            (2_822_400, 88_200),   // ÷32
            (5_644_800, 88_200),   // ÷64
            (22_579_200, 176_400), // ÷128
            (3_072_000, 96_000),   // ÷32 (48k family)
        ] {
            let dec = DsdFirDecimator::new(2, dsd, pcm, 6).unwrap();
            assert_eq!(dec.target_sample_rate(), pcm);
        }
    }

    #[test]
    fn dsd_fir_decimator_reconstructs_1khz_sdm_sine_with_100db_ultrasonic_rejection_and_zero_alloc()
    {
        const DSD_RATE: u32 = 2_822_400;
        const PCM_RATE: u32 = 88_200;

        // 1) Synthesize ~0.12s of 2nd-order SDM 1-bit DSD64 (-6 dBFS 1 kHz sine).
        let num_bytes = 44_000; // 44,000 byte-frames = 11,000 PCM frames @ 88.2 kHz
        let mono_dsd = synthesize_2nd_order_sdm_sine(DSD_RATE, 1_000.0, 0.5, num_bytes);
        let mut stereo_dsd = Vec::with_capacity(num_bytes * 2);
        for &b in &mono_dsd {
            stereo_dsd.push(b);
            stereo_dsd.push(b);
        }

        let mut decimator = DsdFirDecimator::new(2, DSD_RATE, PCM_RATE, 6).unwrap();
        let mut pcm_out = vec![0.0_f64; 12_000 * 2];

        reset_violation_count();
        let frames_written =
            assert_no_alloc(|| decimator.process_dsd_bytes(&stereo_dsd, &mut pcm_out));
        assert_eq!(violation_count(), 0);
        assert_eq!(frames_written, num_bytes / 4);

        // Skip initial filter group delay (~100 frames) and measure steady-state 1 kHz peak & THD.
        let skip = 200usize;
        let steady = &pcm_out[skip * 2..frames_written * 2];
        let mut max_abs = 0.0_f64;
        for (idx, &sample) in steady.iter().enumerate() {
            if idx % 2 == 0 {
                max_abs = max_abs.max(sample.abs());
            } else {
                // Stereo L/R must be identical for identical input channels.
                assert!((sample - steady[idx - 1]).abs() < 1.0e-14);
            }
        }
        let peak_db = 20.0 * max_abs.log10();
        assert!(
            peak_db.abs() <= 0.15,
            "expected +6 dB aligned peak near 0 dBFS ± 0.15 dB, got {peak_db:.4} dB (amp={max_abs:.6})"
        );

        // 2) Verify ultrasonic stopband rejection > 100 dB above 50 kHz on equivalent impulse response.
        let ir = cascaded_equivalent_impulse_response(2);
        let dc_gain: f64 = ir.iter().sum();
        assert!((dc_gain - 1.0).abs() < 1.0e-12);

        // Sample frequency grid across [50 kHz .. 1.4112 MHz] (plus critical image neighborhoods).
        let mut worst_stopband_mag = 0.0_f64;
        let mut worst_freq_hz = 0.0_f64;
        let num_freq_bins = 2048usize;
        for bin in 0..=num_freq_bins {
            let freq_hz = 50_000.0
                + (bin as f64 / num_freq_bins as f64) * (f64::from(DSD_RATE) * 0.5 - 50_000.0);
            let w = TAU * freq_hz / f64::from(DSD_RATE);
            let (mut re, mut im) = (0.0_f64, 0.0_f64);
            for (n, &h) in ir.iter().enumerate() {
                let angle = w * (n as f64);
                re += h * angle.cos();
                im -= h * angle.sin();
            }
            let mag = re.hypot(im);
            if mag > worst_stopband_mag {
                worst_stopband_mag = mag;
                worst_freq_hz = freq_hz;
            }
        }
        let stopband_db = 20.0 * worst_stopband_mag.max(1.0e-15).log10();
        assert!(
            stopband_db < -100.0,
            "expected >100 dB ultrasonic stopband rejection above 50 kHz, got {stopband_db:.2} dB at {worst_freq_hz:.1} Hz"
        );

        // 3) Verify an actual ultrasonic 60 kHz SDM tone aliases by < -100 dB (at 88.2k - 60k = 28.2k)
        // in runtime decimation, confirming the 8:1 + halfband cascade rejects ultrasonic tones cleanly.
        decimator.reset();
        let ultra_bytes = 262_144usize; // 65,536 PCM frames @ 88.2 kHz
        let ultrasonic_dsd = synthesize_2nd_order_sdm_sine(DSD_RATE, 60_000.0, 0.5, ultra_bytes);
        let mut stereo_ultra = Vec::with_capacity(ultrasonic_dsd.len() * 2);
        for &b in &ultrasonic_dsd {
            stereo_ultra.push(b);
            stereo_ultra.push(b);
        }
        let mut ultra_out = vec![0.0_f64; (ultra_bytes / 4) * 2];
        let ultra_frames = decimator.process_dsd_bytes(&stereo_ultra, &mut ultra_out);
        let steady_ultra = &ultra_out[skip * 2..ultra_frames * 2];
        let n_frames = steady_ultra.len() / 2;
        let alias_w = TAU * 28_200.0 / f64::from(PCM_RATE);
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for frame_idx in 0..n_frames {
            // Hann window for clean single-tone DFT estimate
            let w_hann = 0.5 * (1.0 - (TAU * (frame_idx as f64) / (n_frames as f64)).cos());
            let s = steady_ultra[frame_idx * 2] * w_hann;
            let angle = alias_w * (frame_idx as f64);
            re += s * angle.cos();
            im -= s * angle.sin();
        }
        // Coherent gain of Hann window is 0.5, real tone split between +/- bins adds another 0.5 -> 4/N
        let alias_amp = (4.0 / (n_frames as f64)) * re.hypot(im);
        let alias_db = 20.0 * alias_amp.max(1.0e-15).log10();
        assert!(
            alias_db < -100.0,
            "expected 60 kHz ultrasonic SDM alias @ 28.2 kHz to be attenuated >100 dB, got {alias_db:.2} dB"
        );
    }

    #[test]
    fn dsd_fir_decimator_dsd128_dsd256_dsd512_gain_and_peak_behavior() {
        let cases = [
            (5_644_800_u32, 88_200_u32, 8192_usize), // DSD128 -> 88.2k (64:1)
            (5_644_800_u32, 176_400_u32, 8192_usize), // DSD128 -> 176.4k (32:1)
            (11_289_600_u32, 88_200_u32, 16384_usize), // DSD256 -> 88.2k (128:1)
            (11_289_600_u32, 176_400_u32, 16384_usize), // DSD256 -> 176.4k (64:1)
            (22_579_200_u32, 176_400_u32, 32768_usize), // DSD512 -> 176.4k (128:1)
            (22_579_200_u32, 352_800_u32, 32768_usize), // DSD512 -> 352.8k (64:1)
        ];

        for (dsd_hz, pcm_hz, mono_bytes) in cases {
            let sdm = synthesize_2nd_order_sdm_sine(dsd_hz, 1_000.0, 0.5, mono_bytes);
            let mut dec0 = DsdFirDecimator::new(1, dsd_hz, pcm_hz, 0).unwrap();
            let mut dec6 = DsdFirDecimator::new(1, dsd_hz, pcm_hz, 6).unwrap();

            let ratio_bytes = (dsd_hz / pcm_hz / 8) as usize;
            let mut out0 = vec![0.0_f64; mono_bytes / ratio_bytes + 4];
            let mut out6 = vec![0.0_f64; mono_bytes / ratio_bytes + 4];
            let n0 = dec0.process_dsd_bytes(&sdm, &mut out0);
            let n6 = dec6.process_dsd_bytes(&sdm, &mut out6);
            assert_eq!(n0, n6);
            assert!(n0 > 32, "rate {dsd_hz} -> {pcm_hz} emitted {n0} frames");

            let skip = (n0 / 4).min(64);
            let peak0 = out0[skip..n0]
                .iter()
                .map(|s| s.abs())
                .fold(0.0_f64, f64::max);
            let peak6 = out6[skip..n6]
                .iter()
                .map(|s| s.abs())
                .fold(0.0_f64, f64::max);
            let ratio_db = 20.0 * (peak6 / peak0.max(1e-12)).log10();
            assert!(
                (ratio_db - 6.0).abs() < 0.05,
                "{dsd_hz}->{pcm_hz} gain_db=6 vs 0 ratio={ratio_db:.4} dB"
            );
            assert!(
                peak6 > 0.90 && peak6 <= 1.05,
                "{dsd_hz}->{pcm_hz} +6dB peak={peak6:.4} out of expected 0 dBFS window"
            );
            assert!(
                peak0 > 0.45 && peak0 <= 0.53,
                "{dsd_hz}->{pcm_hz} 0dB peak={peak0:.4} out of expected -6 dBFS window"
            );
        }
    }
}
