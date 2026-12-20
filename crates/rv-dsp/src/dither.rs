//! Zero-allocation quantization and psychoacoustic noise-shaping dither (`TPDF` & `Shibata`).

use rv_core::DitherMode;

use crate::channel_mixer::INLINE_CHANNELS;

/// 9-tap Shibata noise-shaping coefficients for 44.1 kHz (`H(z) = 1 - sum c[k] z^{-(k+1)}`).
const SHIBATA_COEFFS_44100: [f64; 9] = [
    2.677_319_765_090_942_4,
    -2.213_012_933_731_079,
    -0.491_087_853_908_538_8,
    1.884_245_872_497_558_6,
    -1.044_577_956_199_646,
    -0.056_893_788_278_102_875,
    0.371_219_128_370_285_03,
    -0.251_283_556_222_915_65,
    0.044_622_443_616_390_23,
];

/// 9-tap Shibata noise-shaping coefficients for 48 kHz (`H(z) = 1 - sum c[k] z^{-(k+1)}`).
const SHIBATA_COEFFS_48000: [f64; 9] = [
    2.357_85, -1.533_57, -0.606_23, 1.491_74, -0.609_49, -0.255_77, 0.369_32, -0.174_31, 0.032_08,
];

const SHIBATA_TAPS: usize = 9;
const HISTORY_LEN: usize = 16;
const F32_DENORMAL_FLUSH_THRESHOLD: f64 = 1.0e-30;

/// Deterministic `Xoshiro256++` PRNG with `SplitMix64` seeder (zero heap allocations, zero syscalls).
#[derive(Debug, Clone)]
struct Xoshiro256PlusPlus {
    state: [u64; 4],
}

impl Xoshiro256PlusPlus {
    fn from_seed(seed: u64) -> Self {
        let mut sm = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut next_sm = || {
            sm = sm.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = sm;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let state = [next_sm(), next_sm(), next_sm(), next_sm()];
        // Guarantee non-zero state even in degenerate cases.
        if state == [0; 4] {
            Self {
                state: [1, 2, 3, 4],
            }
        } else {
            Self { state }
        }
    }

    #[inline(always)]
    fn next_u64(&mut self) -> u64 {
        let result = (self.state[0].wrapping_add(self.state[3]))
            .rotate_left(23)
            .wrapping_add(self.state[0]);
        let t = self.state[1] << 17;
        self.state[2] ^= self.state[0];
        self.state[3] ^= self.state[1];
        self.state[1] ^= self.state[2];
        self.state[0] ^= self.state[3];
        self.state[2] ^= t;
        self.state[3] = self.state[3].rotate_left(45);
        result
    }

    #[inline(always)]
    fn next_unit_f64(&mut self) -> f64 {
        const INV_2_53: f64 = 1.0 / ((1u64 << 53) as f64);
        ((self.next_u64() >> 11) as f64) * INV_2_53
    }

    /// 1-LSB triangular probability density dither in `(-1.0, 1.0)` LSB.
    #[inline(always)]
    fn next_tpdf(&mut self) -> f64 {
        self.next_unit_f64() - self.next_unit_f64()
    }
}

/// Zero-allocation audio quantizer with `Off`, `Tpdf`, and 9-tap `Shibata` noise shaping.
#[derive(Debug, Clone)]
pub struct DitherQuantizer {
    mode: DitherMode,
    sample_rate: u32,
    channels: usize,
    rng: Xoshiro256PlusPlus,
    history: [[f64; HISTORY_LEN]; INLINE_CHANNELS],
    head: [usize; INLINE_CHANNELS],
}

impl DitherQuantizer {
    /// Creates a new quantizer for `channels` interleaved streams at `sample_rate`.
    pub fn new(mode: DitherMode, sample_rate: u32, channels: usize, seed: u64) -> Self {
        Self {
            mode,
            sample_rate,
            channels: channels.max(1),
            rng: Xoshiro256PlusPlus::from_seed(seed),
            history: [[0.0; HISTORY_LEN]; INLINE_CHANNELS],
            head: [0; INLINE_CHANNELS],
        }
    }

    /// Configured dither mode.
    #[inline]
    pub const fn mode(&self) -> DitherMode {
        self.mode
    }

    /// Configured output sample rate in Hz.
    #[inline]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Updates dither mode and sample rate without allocating, clearing error-feedback history if changed.
    pub fn set_mode(&mut self, mode: DitherMode, sample_rate: u32) {
        if self.mode != mode || self.sample_rate != sample_rate {
            self.mode = mode;
            self.sample_rate = sample_rate;
            self.reset();
        }
    }

    /// Clears the inline error-feedback history rings.
    pub fn reset(&mut self) {
        for ring in &mut self.history {
            ring.fill(0.0);
        }
        self.head.fill(0);
    }

    /// Quantizes normalized `[-1.0, 1.0]` `f64` interleaved samples to signed `i16`.
    ///
    /// At `sample_rate <= 48_000 Hz`, `DitherMode::Shibata` runs 9-tap psychoacoustic noise shaping;
    /// above `48_000 Hz`, `Shibata` automatically falls back to 1-LSB `Tpdf`. Zero heap allocations.
    pub fn quantize_to_i16(&mut self, src: &[f64], dst: &mut [i16]) {
        let count = src.len().min(dst.len());
        if count == 0 {
            return;
        }
        const SCALE: f64 = 32_768.0;
        const MIN_VAL: f64 = -32_768.0;
        const MAX_VAL: f64 = 32_767.0;

        let effective = self.effective_mode_for_bits(16);
        match effective {
            DitherMode::Off => {
                for (d, &s) in dst[..count].iter_mut().zip(&src[..count]) {
                    let clean = sanitize_f64(s) * SCALE;
                    *d = clean.round().clamp(MIN_VAL, MAX_VAL) as i16;
                }
            }
            DitherMode::Tpdf => {
                for (d, &s) in dst[..count].iter_mut().zip(&src[..count]) {
                    let clean = sanitize_f64(s) * SCALE;
                    let dithered = clean + self.rng.next_tpdf();
                    *d = dithered.round().clamp(MIN_VAL, MAX_VAL) as i16;
                }
            }
            DitherMode::Shibata => {
                let coeffs = if self.sample_rate <= 46_000 {
                    &SHIBATA_COEFFS_44100
                } else {
                    &SHIBATA_COEFFS_48000
                };
                let channels = self.channels;
                for (idx, (d, &s)) in dst[..count].iter_mut().zip(&src[..count]).enumerate() {
                    let ch = idx % channels;
                    let clean = sanitize_f64(s) * SCALE;
                    let tpdf = self.rng.next_tpdf();
                    if ch < INLINE_CHANNELS {
                        let head = self.head[ch];
                        let ring = &mut self.history[ch];
                        let mut fb = 0.0;
                        for (k, &c) in coeffs.iter().enumerate().take(SHIBATA_TAPS) {
                            let pos = (head + HISTORY_LEN - k) & (HISTORY_LEN - 1);
                            fb += c * ring[pos];
                        }
                        let target = clean - fb;
                        let q_unclamped = (target + tpdf).round();
                        let err = (q_unclamped - target).clamp(-2.0, 2.0);
                        let next_head = (head + 1) & (HISTORY_LEN - 1);
                        ring[next_head] = err;
                        self.head[ch] = next_head;
                        *d = q_unclamped.clamp(MIN_VAL, MAX_VAL) as i16;
                    } else {
                        *d = (clean + tpdf).round().clamp(MIN_VAL, MAX_VAL) as i16;
                    }
                }
            }
        }
    }

    /// Quantizes normalized `[-1.0, 1.0]` `f64` interleaved samples to unsigned `u16` (`0x8000` midpoint).
    pub fn quantize_to_u16(&mut self, src: &[f64], dst: &mut [u16]) {
        let count = src.len().min(dst.len());
        if count == 0 {
            return;
        }
        const SCALE: f64 = 32_768.0;
        const MIN_VAL: f64 = -32_768.0;
        const MAX_VAL: f64 = 32_767.0;

        let effective = self.effective_mode_for_bits(16);
        match effective {
            DitherMode::Off => {
                for (d, &s) in dst[..count].iter_mut().zip(&src[..count]) {
                    let clean = sanitize_f64(s) * SCALE;
                    let s16 = clean.round().clamp(MIN_VAL, MAX_VAL) as i16;
                    *d = (s16 as u16) ^ 0x8000;
                }
            }
            DitherMode::Tpdf => {
                for (d, &s) in dst[..count].iter_mut().zip(&src[..count]) {
                    let clean = sanitize_f64(s) * SCALE;
                    let s16 = (clean + self.rng.next_tpdf())
                        .round()
                        .clamp(MIN_VAL, MAX_VAL) as i16;
                    *d = (s16 as u16) ^ 0x8000;
                }
            }
            DitherMode::Shibata => {
                let coeffs = if self.sample_rate <= 46_000 {
                    &SHIBATA_COEFFS_44100
                } else {
                    &SHIBATA_COEFFS_48000
                };
                let channels = self.channels;
                for (idx, (d, &s)) in dst[..count].iter_mut().zip(&src[..count]).enumerate() {
                    let ch = idx % channels;
                    let clean = sanitize_f64(s) * SCALE;
                    let tpdf = self.rng.next_tpdf();
                    let s16 = if ch < INLINE_CHANNELS {
                        let head = self.head[ch];
                        let ring = &mut self.history[ch];
                        let mut fb = 0.0;
                        for (k, &c) in coeffs.iter().enumerate().take(SHIBATA_TAPS) {
                            let pos = (head + HISTORY_LEN - k) & (HISTORY_LEN - 1);
                            fb += c * ring[pos];
                        }
                        let target = clean - fb;
                        let q_unclamped = (target + tpdf).round();
                        let err = (q_unclamped - target).clamp(-2.0, 2.0);
                        let next_head = (head + 1) & (HISTORY_LEN - 1);
                        ring[next_head] = err;
                        self.head[ch] = next_head;
                        q_unclamped.clamp(MIN_VAL, MAX_VAL) as i16
                    } else {
                        (clean + tpdf).round().clamp(MIN_VAL, MAX_VAL) as i16
                    };
                    *d = (s16 as u16) ^ 0x8000;
                }
            }
        }
    }

    /// Quantizes normalized `[-1.0, 1.0]` `f64` samples to signed 24-bit `i32` (`[-8_388_608, 8_388_607]`).
    ///
    /// At `>= 24-bit`, `Shibata` automatically falls back to 1-LSB `Tpdf`. Zero heap allocations.
    pub fn quantize_to_i24_i32(&mut self, src: &[f64], dst: &mut [i32]) {
        let count = src.len().min(dst.len());
        if count == 0 {
            return;
        }
        const SCALE: f64 = 8_388_608.0;
        const MIN_VAL: f64 = -8_388_608.0;
        const MAX_VAL: f64 = 8_388_607.0;

        match self.effective_mode_for_bits(24) {
            DitherMode::Off => {
                for (d, &s) in dst[..count].iter_mut().zip(&src[..count]) {
                    let clean = sanitize_f64(s) * SCALE;
                    *d = clean.round().clamp(MIN_VAL, MAX_VAL) as i32;
                }
            }
            DitherMode::Tpdf | DitherMode::Shibata => {
                for (d, &s) in dst[..count].iter_mut().zip(&src[..count]) {
                    let clean = sanitize_f64(s) * SCALE;
                    let dithered = clean + self.rng.next_tpdf();
                    *d = dithered.round().clamp(MIN_VAL, MAX_VAL) as i32;
                }
            }
        }
    }

    /// Quantizes normalized `[-1.0, 1.0]` `f64` samples to signed 32-bit `i32`.
    ///
    /// At `>= 24-bit`, `Shibata` automatically falls back to 1-LSB `Tpdf`. Zero heap allocations.
    pub fn quantize_to_i32(&mut self, src: &[f64], dst: &mut [i32]) {
        let count = src.len().min(dst.len());
        if count == 0 {
            return;
        }
        const SCALE: f64 = 2_147_483_648.0;
        const MIN_VAL: f64 = -2_147_483_648.0;
        const MAX_VAL: f64 = 2_147_483_647.0;

        match self.effective_mode_for_bits(32) {
            DitherMode::Off => {
                for (d, &s) in dst[..count].iter_mut().zip(&src[..count]) {
                    let clean = sanitize_f64(s) * SCALE;
                    *d = clean.round().clamp(MIN_VAL, MAX_VAL) as i32;
                }
            }
            DitherMode::Tpdf | DitherMode::Shibata => {
                for (d, &s) in dst[..count].iter_mut().zip(&src[..count]) {
                    let clean = sanitize_f64(s) * SCALE;
                    let dithered = clean + self.rng.next_tpdf();
                    *d = dithered.round().clamp(MIN_VAL, MAX_VAL) as i32;
                }
            }
        }
    }

    /// Converts `f64` samples to `f32`, flushing non-finite values and magnitudes `< 1e-30` to `0.0`.
    pub fn convert_to_f32(src: &[f64], dst: &mut [f32]) {
        let count = src.len().min(dst.len());
        for (d, &s) in dst[..count].iter_mut().zip(&src[..count]) {
            *d = if !s.is_finite() || s.abs() < F32_DENORMAL_FLUSH_THRESHOLD {
                0.0
            } else {
                s.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
            };
        }
    }

    #[inline]
    const fn effective_mode_for_bits(&self, bits: u8) -> DitherMode {
        match self.mode {
            DitherMode::Off => DitherMode::Off,
            DitherMode::Tpdf => DitherMode::Tpdf,
            DitherMode::Shibata => {
                if bits <= 16 && self.sample_rate <= 48_000 {
                    DitherMode::Shibata
                } else {
                    DitherMode::Tpdf
                }
            }
        }
    }
}

#[inline(always)]
fn sanitize_f64(sample: f64) -> f64 {
    if sample.is_finite() { sample } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

    use super::*;

    /// Computes Welch averaged bin power spectrum over `blocks` non-overlapping blocks of `block_len`
    /// samples (`block_len = 4410` at `44_100 Hz` puts every 10 Hz / 1 kHz harmonic on exact bins).
    fn welch_psd_db(samples: &[f64], block_len: usize, blocks: usize) -> Vec<f64> {
        let bins = block_len / 2;
        let mut avg_power = vec![0.0f64; bins];
        for b in 0..blocks {
            let chunk = &samples[b * block_len..(b + 1) * block_len];
            for (k, power_bin) in avg_power.iter_mut().enumerate().take(bins).skip(1) {
                let mut re = 0.0f64;
                let mut im = 0.0f64;
                let step = std::f64::consts::TAU * k as f64 / block_len as f64;
                for (n, &x) in chunk.iter().enumerate() {
                    let angle = step * n as f64;
                    re += x * angle.cos();
                    im -= x * angle.sin();
                }
                *power_bin += (re * re + im * im) / (block_len as f64 * block_len as f64);
            }
        }
        for p in &mut avg_power {
            *p /= blocks as f64;
        }
        avg_power
            .into_iter()
            .map(|p| 10.0 * p.max(1.0e-30).log10())
            .collect()
    }

    #[test]
    fn minus_90_dbfs_1khz_dither_acoustic_properties_and_zero_alloc() {
        let sample_rate = 44_100u32;
        let block_len = 4_410usize; // 10 Hz bin spacing: 1 kHz = bin 100, 2..5 kHz = bins 200..500
        let blocks = 16usize;
        let total = block_len * blocks;
        let amp = 10.0f64.powf(-90.0 / 20.0);

        let src: Vec<f64> = (0..total)
            .map(|i| {
                amp * (std::f64::consts::TAU * 1_000.0 * (i as f64 / f64::from(sample_rate))).sin()
            })
            .collect();

        let mut out_off = vec![0i16; total];
        let mut out_tpdf = vec![0i16; total];
        let mut out_shibata = vec![0i16; total];

        let mut q_off = DitherQuantizer::new(DitherMode::Off, sample_rate, 1, 0x1234_5678);
        let mut q_tpdf = DitherQuantizer::new(DitherMode::Tpdf, sample_rate, 1, 0x1234_5678);
        let mut q_shibata = DitherQuantizer::new(DitherMode::Shibata, sample_rate, 1, 0x1234_5678);

        reset_violation_count();
        assert_no_alloc(|| {
            q_off.quantize_to_i16(&src, &mut out_off);
            q_tpdf.quantize_to_i16(&src, &mut out_tpdf);
            q_shibata.quantize_to_i16(&src, &mut out_shibata);
        });
        assert_eq!(violation_count(), 0);

        let to_f64 =
            |v: &[i16]| -> Vec<f64> { v.iter().map(|&s| f64::from(s) / 32_768.0).collect() };

        let psd_off = welch_psd_db(&to_f64(&out_off), block_len, blocks);
        let psd_tpdf = welch_psd_db(&to_f64(&out_tpdf), block_len, blocks);
        let psd_shibata = welch_psd_db(&to_f64(&out_shibata), block_len, blocks);

        // Harmonic bins: 2 kHz..=11 kHz (bins 200, 300, ..., 1100), vs nearby non-harmonic floor.
        let max_spur_above_floor = |psd: &[f64]| -> f64 {
            let floor_bins: Vec<f64> = (150..1200)
                .filter(|b| b % 100 != 0)
                .map(|b| psd[b])
                .collect();
            let mean_floor = floor_bins.iter().sum::<f64>() / floor_bins.len() as f64;
            let max_harm = (2..=11)
                .map(|h| psd[h * 100])
                .fold(f64::NEG_INFINITY, f64::max);
            max_harm - mean_floor
        };

        let off_spur = max_spur_above_floor(&psd_off);
        let tpdf_spur = max_spur_above_floor(&psd_tpdf);
        assert!(
            off_spur > 10.0,
            "Off dither should show >10 dB harmonic spurs, got {off_spur:.2} dB"
        );
        assert!(
            tpdf_spur < 2.0,
            "TPDF dither should eliminate harmonic spurs (<2 dB), got {tpdf_spur:.2} dB"
        );

        // Measure average linear noise power in 2..=5 kHz (bins 200..=500, excluding 1 kHz fundamental).
        let avg_band_db = |psd: &[f64]| -> f64 {
            let sum_lin: f64 = (200..=500).map(|b| 10.0f64.powf(psd[b] / 10.0)).sum();
            10.0 * (sum_lin / 301.0).log10()
        };
        let tpdf_2_5k = avg_band_db(&psd_tpdf);
        let shibata_2_5k = avg_band_db(&psd_shibata);
        let improvement = tpdf_2_5k - shibata_2_5k;
        assert!(
            improvement >= 8.0,
            "Shibata 2-5 kHz noise reduction must be >= 8 dB vs TPDF, got {improvement:.2} dB"
        );
    }

    #[test]
    fn quantize_all_targets_and_fallbacks_are_zero_alloc_and_bounded() {
        let mut q = DitherQuantizer::new(DitherMode::Shibata, 96_000, 2, 42);
        let src = [-1.5, -1.0, -1.0e-35, 0.0, 0.5, 1.0, 1.5, f64::NAN];
        let mut out_i16 = [0i16; 8];
        let mut out_u16 = [0u16; 8];
        let mut out_i24 = [0i32; 8];
        let mut out_i32 = [0i32; 8];
        let mut out_f32 = [0.0f32; 8];

        reset_violation_count();
        assert_no_alloc(|| {
            q.quantize_to_i16(&src, &mut out_i16);
            q.quantize_to_u16(&src, &mut out_u16);
            q.quantize_to_i24_i32(&src, &mut out_i24);
            q.quantize_to_i32(&src, &mut out_i32);
            DitherQuantizer::convert_to_f32(&src, &mut out_f32);
        });
        assert_eq!(violation_count(), 0);

        assert_eq!(out_i16[0], i16::MIN);
        assert_eq!(out_i16[6], i16::MAX);
        assert_eq!(out_u16[0], 0);
        assert_eq!(out_u16[6], u16::MAX);
        assert_eq!(out_i24[0], -8_388_608);
        assert_eq!(out_i24[6], 8_388_607);
        assert_eq!(out_i32[0], i32::MIN);
        assert_eq!(out_i32[6], i32::MAX);
        assert_eq!(out_f32[2], 0.0);
        assert_eq!(out_f32[7], 0.0);

        q.set_mode(DitherMode::Off, 48_000);
        assert_eq!(q.mode(), DitherMode::Off);
        assert_eq!(q.sample_rate(), 48_000);
        q.quantize_to_i24_i32(&[-1.0, 0.0, 1.0], &mut out_i24[..3]);
        assert_eq!(out_i24[..3], [-8_388_608, 0, 8_388_607]);
    }

    #[test]
    fn shibata_50000_frames_dc_near_full_scale_remains_stable_at_44k_and_48k() {
        for sample_rate in [44_100u32, 48_000u32] {
            for dc in [0.9999_f64, -0.9999_f64] {
                let mut q = DitherQuantizer::new(DitherMode::Shibata, sample_rate, 2, 0xCAFE_BABE);
                let src = vec![dc; 50_000 * 2];
                let mut dst = vec![0i16; 50_000 * 2];
                reset_violation_count();
                assert_no_alloc(|| {
                    q.quantize_to_i16(&src, &mut dst);
                });
                assert_eq!(violation_count(), 0);

                // Verify outputs remain pinned cleanly near full-scale without limit-cycle wrap/oscillation.
                let expected = (dc * 32_768.0).round();
                let tail = &dst[dst.len() - 2000..];
                assert!(
                    tail.iter()
                        .all(|&s| (f64::from(s) - expected).abs() <= 16.0),
                    "Shibata diverged at {sample_rate} Hz DC={dc}: min={}, max={}",
                    tail.iter().copied().min().unwrap(),
                    tail.iter().copied().max().unwrap()
                );
                // Verify internal error-feedback history stayed bounded within [-2.0, 2.0].
                for ring in &q.history {
                    assert!(ring.iter().all(|e| e.is_finite() && e.abs() <= 2.0));
                }
            }
        }
    }
}
