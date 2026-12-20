//! Single-pass deterministic audio forensics microscope (`Bit-Monitor`, spectral brickwall &
//! MDCT-hole detector, ultrasonic envelope coherence, `ITU-R BS.1770-4` loudness & `DR14`).

use std::f64::consts::PI;
use std::sync::Arc;

use realfft::{RealFftPlanner, RealToComplex};
use rustfft::num_complex::Complex;
use rv_core::{AudioSampleFormat, ForensicsReasonCode, ForensicsVerdict, TrackForensicsReport};

use crate::convert::{SampleSlice, samples_to_f64};
use crate::dsd_pcm::DsdFirDecimator;
use crate::hdcd_deemph::HdcdDeemphasisStage;
use crate::loudness::LoudnessAnalyzer;

const FFT_SIZE: usize = 4_096;
const FFT_HOP: usize = FFT_SIZE / 2;
const FFT_BINS: usize = FFT_SIZE / 2 + 1;
const SILENT_FRAME_DB: f64 = -65.0;
const SPECTRUM_CURVE_POINTS: usize = 64;
/// Clamp ceiling for finite `f64` samples (`+2000 dBFS`) so squaring/FFT accumulation never overflows `f64::MAX`.
const MAX_FINITE_SAMPLE_ABS: f64 = 1.0e100;

#[inline]
fn sanitize_forensics_sample(s: f64) -> f64 {
    if s.is_finite() {
        s.clamp(-MAX_FINITE_SAMPLE_ABS, MAX_FINITE_SAMPLE_ABS)
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Default)]
struct WelfordPearson {
    count: u64,
    mean_a: f64,
    mean_b: f64,
    m2_a: f64,
    m2_b: f64,
    cov_ab: f64,
}

impl WelfordPearson {
    fn push(&mut self, a: f64, b: f64) {
        if !a.is_finite() || !b.is_finite() {
            return;
        }
        self.count += 1;
        let n = self.count as f64;
        let da = a - self.mean_a;
        self.mean_a += da / n;
        let db = b - self.mean_b;
        self.mean_b += db / n;
        self.m2_a += da * (a - self.mean_a);
        self.m2_b += db * (b - self.mean_b);
        self.cov_ab += da * (b - self.mean_b);
    }

    fn finish(&self) -> Option<f32> {
        if self.count < 8 || self.m2_a <= 1.0e-9 {
            return None;
        }
        if self.m2_b <= 1.0e-12 {
            return Some(0.0);
        }
        let r = (self.cov_ab / (self.m2_a * self.m2_b).sqrt()).clamp(-1.0, 1.0);
        Some(r as f32)
    }
}

/// Single-pass streaming audio forensics accumulator combining native Bit-Monitor analysis,
/// Welch spectral & MDCT-hole inspection, ultrasonic envelope coherence, and BS.1770-4 loudness.
pub struct AudioForensicsAccumulator {
    sample_rate: u32,
    channels: u16,
    sample_format: AudioSampleFormat,
    container_bits: Option<u8>,

    loudness: LoudnessAnalyzer,
    hdcd_probe: HdcdDeemphasisStage,
    f64_scratch: Vec<f64>,
    hdcd_scratch: Vec<f64>,
    dsd_scratch: Vec<f64>,

    // Native integer Bit-Monitor state (MSB = bit 0 .. LSB = bit 31).
    prev_words: Vec<u32>,
    has_prev_word: Vec<bool>,
    bit_toggles: [u64; 32],
    bit_or_mask: u32,
    active_bit_transitions: u64,
    consecutive_fullscale_runs: u64,
    prev_fullscale: Vec<bool>,

    // 4096-pt Blackman-Harris Welch PSD & frame-level forensics.
    r2c: Arc<dyn RealToComplex<f64>>,
    window: Vec<f64>,
    psd_norm: f64,
    channel_rings: Vec<Vec<f64>>,
    ring_fill: usize,
    fft_time_buf: Vec<f64>,
    fft_freq_buf: Vec<Complex<f64>>,
    fft_scratch: Vec<Complex<f64>>,
    frame_psd: Vec<f64>,
    welch_psd_sum: Vec<f64>,
    welch_frames: u64,

    // High-band MDCT hole & ultrasonic correlation accumulators.
    mdct_hole_subbands: u64,
    mdct_total_subbands: u64,
    ultrasonic_pearson: WelfordPearson,
    ultrasonic_psd_sum: f64,
    ultrasonic_frames: u64,
}

impl std::fmt::Debug for AudioForensicsAccumulator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioForensicsAccumulator")
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .field("sample_format", &self.sample_format)
            .field("container_bits", &self.container_bits)
            .field("welch_frames", &self.welch_frames)
            .finish()
    }
}

impl AudioForensicsAccumulator {
    /// Creates a new [`AudioForensicsAccumulator`] for the source stream's native format.
    pub fn new(
        sample_rate: u32,
        channels: u16,
        sample_format: AudioSampleFormat,
        container_bits: Option<u8>,
    ) -> Self {
        let safe_sr = sample_rate.max(1);
        let safe_ch = channels.max(1);
        let ch_usize = usize::from(safe_ch);

        let loudness = LoudnessAnalyzer::new(safe_sr, safe_ch)
            .unwrap_or_else(|_| LoudnessAnalyzer::new(44_100, 1).expect("valid fallback"));
        let hdcd_probe = HdcdDeemphasisStage::new(safe_sr, safe_ch, true, false, false);

        let mut planner = RealFftPlanner::<f64>::new();
        let r2c = planner.plan_fft_forward(FFT_SIZE);
        let r2c_scratch_len = r2c.get_scratch_len();

        // 4-term Blackman-Harris window (-92 dB sidelobe rejection).
        let mut window = Vec::with_capacity(FFT_SIZE);
        let mut win_sq_sum = 0.0_f64;
        let denom = (FFT_SIZE - 1) as f64;
        for n in 0..FFT_SIZE {
            let phase = (2.0 * PI * (n as f64)) / denom;
            let w = 0.358_75 - 0.488_29 * phase.cos() + 0.141_28 * (2.0 * phase).cos()
                - 0.011_68 * (3.0 * phase).cos();
            window.push(w);
            win_sq_sum += w * w;
        }
        let psd_norm = 2.0 / (win_sq_sum * (FFT_SIZE as f64));

        Self {
            sample_rate: safe_sr,
            channels: safe_ch,
            sample_format,
            container_bits,
            loudness,
            hdcd_probe,
            f64_scratch: Vec::new(),
            hdcd_scratch: Vec::new(),
            dsd_scratch: Vec::new(),
            prev_words: vec![0; ch_usize],
            has_prev_word: vec![false; ch_usize],
            bit_toggles: [0; 32],
            bit_or_mask: 0,
            active_bit_transitions: 0,
            consecutive_fullscale_runs: 0,
            prev_fullscale: vec![false; ch_usize],
            r2c,
            window,
            psd_norm,
            channel_rings: vec![vec![0.0_f64; FFT_SIZE]; ch_usize],
            ring_fill: 0,
            fft_time_buf: vec![0.0_f64; FFT_SIZE],
            fft_freq_buf: vec![Complex::new(0.0, 0.0); FFT_BINS],
            fft_scratch: vec![Complex::new(0.0, 0.0); r2c_scratch_len],
            frame_psd: vec![0.0_f64; FFT_BINS],
            welch_psd_sum: vec![0.0_f64; FFT_BINS],
            welch_frames: 0,
            mdct_hole_subbands: 0,
            mdct_total_subbands: 0,
            ultrasonic_pearson: WelfordPearson::default(),
            ultrasonic_psd_sum: 0.0,
            ultrasonic_frames: 0,
        }
    }

    /// Feeds native decoded PCM samples (`S16`, `S24`, `S32`, `F32`, or `F64`) into Bit-Monitor,
    /// HDCD probe, Welch spectral analyzer, and ITU-R BS.1770-4 loudness analyzer.
    pub fn feed_native_samples(&mut self, slice: SampleSlice<'_>) {
        if slice.is_empty() {
            return;
        }
        let ch = usize::from(self.channels);
        let aligned = (slice.len() / ch) * ch;
        if aligned == 0 {
            return;
        }

        // 1. Native bit-level monitoring & HDCD probing for integer formats.
        match slice {
            SampleSlice::S16(s) => {
                let s = &s[..aligned];
                self.record_integer_bits(s.iter().map(|&v| ((i32::from(v)) as u32) << 16));
                if self.sample_rate == 44_100 {
                    self.hdcd_scratch.resize(aligned, 0.0);
                    self.hdcd_probe
                        .process_s16_to_f64(s, &mut self.hdcd_scratch);
                }
            }
            SampleSlice::S24(s) => {
                let s = &s[..aligned];
                self.record_integer_bits(s.iter().map(|&v| (v as u32) << 8));
            }
            SampleSlice::S32(s) => {
                let s = &s[..aligned];
                self.record_integer_bits(s.iter().map(|&v| v as u32));
            }
            SampleSlice::F32(_) | SampleSlice::F64(_) => {}
        }

        // 2. Lossless conversion to normalized f64 for loudness & spectral stages.
        self.f64_scratch.resize(aligned, 0.0);
        let written = samples_to_f64(slice, &mut self.f64_scratch);
        let f64_aligned = (written / ch) * ch;
        if f64_aligned == 0 {
            return;
        }
        let f64_buf = std::mem::take(&mut self.f64_scratch);
        self.feed_f64_aligned(&f64_buf[..f64_aligned]);
        self.f64_scratch = f64_buf;
    }

    /// Decimates raw canonical 1-bit DSD bytes via `decimator` and feeds the resulting wide-band
    /// `f64` PCM frames into spectral and loudness forensics.
    pub fn feed_dsd_bytes(&mut self, dsd_bytes: &[u8], decimator: &mut DsdFirDecimator) {
        let ch = usize::from(self.channels);
        let needed_frames = dsd_bytes.len() / ch + 8;
        self.dsd_scratch.resize(needed_frames * ch, 0.0);
        let frames_written = decimator.process_dsd_bytes(dsd_bytes, &mut self.dsd_scratch);
        if frames_written > 0 {
            let count = frames_written * ch;
            let buf = std::mem::take(&mut self.dsd_scratch);
            self.feed_f64_aligned(&buf[..count]);
            self.dsd_scratch = buf;
        }
    }

    fn record_integer_bits(&mut self, words: impl Iterator<Item = u32>) {
        let ch = usize::from(self.channels);
        let mut iter = words;
        while let Some(first) = iter.next() {
            self.record_channel_word(0, first);
            for c in 1..ch {
                if let Some(w) = iter.next() {
                    self.record_channel_word(c, w);
                }
            }
        }
    }

    #[inline]
    fn record_channel_word(&mut self, c: usize, word: u32) {
        self.bit_or_mask |= word;
        if self.has_prev_word[c] {
            let prev = self.prev_words[c];
            if prev != 0 || word != 0 {
                let mut diff = prev ^ word;
                while diff != 0 {
                    let tz = diff.trailing_zeros() as usize;
                    let msb_idx = 31 - tz;
                    self.bit_toggles[msb_idx] += 1;
                    diff &= diff - 1;
                }
                self.active_bit_transitions += 1;
            }
        }
        self.prev_words[c] = word;
        self.has_prev_word[c] = true;
    }

    fn feed_f64_aligned(&mut self, interleaved: &[f64]) {
        self.loudness.process_f64(interleaved);

        let ch = usize::from(self.channels);
        for frame in interleaved.chunks_exact(ch) {
            for (c, &s) in frame.iter().enumerate() {
                let clean = sanitize_forensics_sample(s);
                let is_fs = clean.abs() >= 0.999_95;
                if is_fs && self.prev_fullscale[c] {
                    self.consecutive_fullscale_runs += 1;
                }
                self.prev_fullscale[c] = is_fs;
                self.channel_rings[c][self.ring_fill] = clean;
            }
            self.ring_fill += 1;
            if self.ring_fill == FFT_SIZE {
                self.analyze_fft_frame();
                for ring in &mut self.channel_rings {
                    ring.copy_within(FFT_HOP..FFT_SIZE, 0);
                }
                self.ring_fill = FFT_HOP;
            }
        }
    }

    fn analyze_fft_frame(&mut self) {
        let ch = usize::from(self.channels);
        let mut sum_sq = 0.0_f64;
        for ring in self.channel_rings.iter().take(ch) {
            for &s in ring {
                sum_sq = s.mul_add(s, sum_sq);
            }
        }
        let mean_sq = sum_sq / ((FFT_SIZE * ch) as f64);
        let frame_rms_db = 10.0 * mean_sq.max(1.0e-18).log10();
        if frame_rms_db < SILENT_FRAME_DB {
            return;
        }

        self.frame_psd.fill(0.0);
        let inv_ch = 1.0 / (ch as f64);
        for c in 0..ch {
            for ((dst, &s), &w) in self
                .fft_time_buf
                .iter_mut()
                .zip(&self.channel_rings[c])
                .zip(&self.window)
            {
                *dst = s * w;
            }
            let _ = self.r2c.process_with_scratch(
                &mut self.fft_time_buf,
                &mut self.fft_freq_buf,
                &mut self.fft_scratch,
            );
            for (dst, &bin) in self.frame_psd.iter_mut().zip(&self.fft_freq_buf) {
                *dst += bin.norm_sqr() * self.psd_norm * inv_ch;
            }
        }

        for (acc, &p) in self.welch_psd_sum.iter_mut().zip(&self.frame_psd) {
            *acc += p;
        }
        self.welch_frames += 1;

        let nyquist = f64::from(self.sample_rate) * 0.5;
        let bin_hz = f64::from(self.sample_rate) / (FFT_SIZE as f64);

        // MDCT hole sparsity check for >= 44.1 kHz streams.
        if self.sample_rate >= 44_100 {
            let base_psd = band_mean_psd(&self.frame_psd, bin_hz, 1_000.0, 10_000.0);
            let base_db = 10.0 * base_psd.max(1.0e-18).log10();
            if base_db > -60.0 {
                // 9 x 500 Hz subbands across 15.5 .. 20.0 kHz.
                for idx in 0..9 {
                    let f_lo = 15_500.0 + (idx as f64) * 500.0;
                    let f_hi = f_lo + 500.0;
                    if f_hi > nyquist * 0.96 {
                        break;
                    }
                    let sub_psd = band_mean_psd(&self.frame_psd, bin_hz, f_lo, f_hi);
                    let sub_db = 10.0 * sub_psd.max(1.0e-18).log10();
                    self.mdct_total_subbands += 1;
                    if sub_db < base_db - 45.0 {
                        self.mdct_hole_subbands += 1;
                    }
                }
            }
        }

        // Ultrasonic envelope correlation check for >= 88.2 kHz streams.
        if self.sample_rate >= 88_200 {
            let ultra_hi = (nyquist * 0.9).min(48_000.0);
            if ultra_hi > 24_500.0 {
                let p_base = band_mean_psd(&self.frame_psd, bin_hz, 10_000.0, 20_000.0);
                let p_ultra = band_mean_psd(&self.frame_psd, bin_hz, 24_000.0, ultra_hi);
                let e_a = 10.0 * p_base.max(1.0e-18).log10();
                let e_b = 10.0 * p_ultra.max(1.0e-18).log10();
                self.ultrasonic_pearson.push(e_a, e_b);
                self.ultrasonic_psd_sum += p_ultra;
                self.ultrasonic_frames += 1;
            }
        }
    }

    /// Finalizes the single-pass forensics audit and builds a [`TrackForensicsReport`].
    pub fn finish(
        mut self,
        track_id: i64,
        file_size: i64,
        file_mtime: i64,
        analyzed_at: String,
        md5_check: Option<(Option<String>, Option<String>, Option<bool>)>,
        decode_error: Option<String>,
    ) -> TrackForensicsReport {
        // Flush a short stream (< 4096 frames) if no Welch frame completed yet.
        if self.welch_frames == 0 && self.ring_fill >= 512 {
            for ring in &mut self.channel_rings {
                ring[self.ring_fill..FFT_SIZE].fill(0.0);
            }
            self.analyze_fft_frame();
        }

        let spectral = self.summarize_spectrum();
        let loudness = self.loudness.finish();
        let hdcd_packets_detected = self.hdcd_probe.hdcd_packets_seen();

        // 1. Bit-Monitor summary.
        let mut bit_activity_permille = [0_u16; 32];
        let denom = self.active_bit_transitions.max(1);
        for (dst, &count) in bit_activity_permille.iter_mut().zip(&self.bit_toggles) {
            *dst = ((count.saturating_mul(1_000)) / denom).min(1_000) as u16;
        }

        let container_bit_depth = self.container_bits.or(match self.sample_format {
            AudioSampleFormat::S16 => Some(16),
            AudioSampleFormat::S24 => Some(24),
            AudioSampleFormat::S32 => Some(32),
            AudioSampleFormat::F32 => Some(32),
            AudioSampleFormat::F64 => Some(64),
            AudioSampleFormat::Dsd1 => Some(1),
        });

        let (effective_bit_depth, zero_lsb_count) = if matches!(
            self.sample_format,
            AudioSampleFormat::S16 | AudioSampleFormat::S24 | AudioSampleFormat::S32
        ) && self.active_bit_transitions > 0
            && self.bit_or_mask != 0
        {
            let depth = container_bit_depth
                .unwrap_or(match self.sample_format {
                    AudioSampleFormat::S16 => 16,
                    AudioSampleFormat::S24 => 24,
                    _ => 32,
                })
                .clamp(1, 32);
            let mut trailing_zeros = 0_u8;
            for b in (0..usize::from(depth)).rev() {
                let bit_mask = 1_u32 << (31 - b);
                if self.bit_toggles[b] == 0 && (self.bit_or_mask & bit_mask) == 0 {
                    trailing_zeros = trailing_zeros.saturating_add(1);
                } else {
                    break;
                }
            }
            (Some(depth.saturating_sub(trailing_zeros)), trailing_zeros)
        } else {
            (container_bit_depth, 0)
        };

        // 2. Spectral summary (brickwall, MDCT holes, natural rolloff, 64-pt curve).
        let mdct_hole_ratio_permille = (self.mdct_hole_subbands * 1_000)
            .checked_div(self.mdct_total_subbands)
            .map_or(0, |v| v.min(1_000) as u16);

        let ultrasonic_coherence = self.ultrasonic_pearson.finish();
        let ultrasonic_mean_db = if self.ultrasonic_frames > 0 {
            10.0 * (self.ultrasonic_psd_sum / (self.ultrasonic_frames as f64))
                .max(1.0e-18)
                .log10()
        } else {
            -180.0
        };
        let ultrasonic_present = self.ultrasonic_frames > 0 && ultrasonic_mean_db > -110.0;
        let ultrasonic_uncorrelated = self.sample_rate >= 88_200
            && ultrasonic_present
            && ultrasonic_coherence.is_some_and(|r| r < 0.08);

        let (expected_md5, actual_md5, md5_valid) = md5_check.unwrap_or((None, None, None));

        // 3. Verdict & reason classification (strictly honoring Review Focus #1).
        let mut reasons = Vec::new();
        if decode_error.is_some() {
            reasons.push(ForensicsReasonCode::StreamDecodeError);
        }
        if md5_valid == Some(false) {
            reasons.push(ForensicsReasonCode::Md5Mismatch);
        }

        let is_padded_24bit = matches!(
            self.sample_format,
            AudioSampleFormat::S16 | AudioSampleFormat::S24 | AudioSampleFormat::S32
        ) && container_bit_depth.is_some_and(|bits| bits >= 24)
            && zero_lsb_count >= 6
            && self.active_bit_transitions > 0;
        if is_padded_24bit {
            reasons.push(ForensicsReasonCode::LowerBitsZeroPadded);
        }

        let has_brickwall_in_lossy_band = spectral.brickwall_hz.is_some_and(|fc| {
            if self.sample_rate >= 88_200 {
                (15_000..=19_500).contains(&fc)
            } else {
                (15_000..=20_600).contains(&fc)
            }
        });
        let has_brickwall_upsampled = self.sample_rate >= 88_200
            && spectral
                .brickwall_hz
                .is_some_and(|fc| (15_000..=21_200).contains(&fc));

        let has_mdct_holes = self.sample_rate >= 44_100 && mdct_hole_ratio_permille >= 320;
        if spectral.brickwall_hz.is_some() {
            reasons.push(ForensicsReasonCode::BrickwallCutoff);
        }
        if has_mdct_holes {
            reasons.push(ForensicsReasonCode::HighBandMdctHoles);
        }
        if ultrasonic_uncorrelated {
            reasons.push(ForensicsReasonCode::UltrasonicNoiseUncorrelated);
        }
        if hdcd_packets_detected >= 2 {
            reasons.push(ForensicsReasonCode::HdcdDetected);
        }
        if loudness.clipped_samples > 100 || self.consecutive_fullscale_runs > 100 {
            reasons.push(ForensicsReasonCode::SevereClipping);
        }
        if spectral.natural_analog_rolloff && spectral.brickwall_hz.is_none() && !has_mdct_holes {
            reasons.push(ForensicsReasonCode::NaturalAnalogRolloff);
        }

        let (verdict, confidence_percent) = if decode_error.is_some() || md5_valid == Some(false) {
            (ForensicsVerdict::CorruptedStream, 99)
        } else if has_brickwall_in_lossy_band || has_mdct_holes {
            let conf = if has_brickwall_in_lossy_band && has_mdct_holes {
                96
            } else {
                88
            };
            (ForensicsVerdict::SuspectLossyTranscode, conf)
        } else if self.sample_rate >= 88_200 && (has_brickwall_upsampled || ultrasonic_uncorrelated)
        {
            let conf = if has_brickwall_upsampled && ultrasonic_uncorrelated {
                95
            } else {
                86
            };
            (ForensicsVerdict::SuspectUpsampledHiRes, conf)
        } else if is_padded_24bit {
            (ForensicsVerdict::PaddedBitDepth, 98)
        } else {
            let conf = if md5_valid == Some(true) { 99 } else { 90 };
            (ForensicsVerdict::VerifiedLossless, conf)
        };

        TrackForensicsReport {
            track_id,
            file_size,
            file_mtime,
            verdict,
            confidence_percent,
            reasons,
            sample_rate: self.sample_rate,
            channels: self.channels,
            container_bit_depth,
            effective_bit_depth,
            zero_lsb_count,
            bit_activity_permille,
            hdcd_packets_detected,
            effective_bandwidth_hz: spectral.effective_bandwidth_hz,
            rolloff_slope_db_per_khz: spectral.rolloff_slope_db_per_khz,
            mdct_hole_ratio_permille,
            ultrasonic_coherence,
            spectrum_curve_db: spectral.curve_db,
            official_dr: loudness.official_dr,
            integrated_lufs: loudness.integrated_lufs,
            loudness_range_lu: loudness.loudness_range_lu,
            sample_peak_dbfs: loudness.sample_peak_dbfs,
            true_peak_dbtp: loudness.true_peak_dbtp,
            clipped_samples: loudness.clipped_samples,
            intersample_overs: loudness.intersample_overs,
            expected_md5,
            actual_md5,
            md5_valid,
            decode_error,
            analyzed_at,
        }
    }

    fn summarize_spectrum(&self) -> SpectralSummary {
        let nyquist = f64::from(self.sample_rate) * 0.5;
        let bin_hz = f64::from(self.sample_rate) / (FFT_SIZE as f64);

        if self.welch_frames == 0 {
            return SpectralSummary {
                effective_bandwidth_hz: 0,
                rolloff_slope_db_per_khz: 0.0,
                brickwall_hz: None,
                natural_analog_rolloff: false,
                curve_db: vec![-144.0_f32; SPECTRUM_CURVE_POINTS],
            };
        }

        let inv_frames = 1.0 / (self.welch_frames as f64);
        let avg_psd: Vec<f64> = self.welch_psd_sum.iter().map(|&s| s * inv_frames).collect();

        // Build 64 log-spaced points from 20 Hz to min(nyquist, 48 kHz).
        let f_max = nyquist.clamp(40.0, 48_000.0);
        let ratio = f_max / 20.0;
        let mut curve_db = Vec::with_capacity(SPECTRUM_CURVE_POINTS);
        for i in 0..SPECTRUM_CURVE_POINTS {
            let f_lo = if i == 0 {
                20.0
            } else {
                20.0 * ratio.powf(((i as f64) - 0.5) / ((SPECTRUM_CURVE_POINTS - 1) as f64))
            };
            let f_hi = if i + 1 == SPECTRUM_CURVE_POINTS {
                f_max
            } else {
                20.0 * ratio.powf(((i as f64) + 0.5) / ((SPECTRUM_CURVE_POINTS - 1) as f64))
            };
            let mean = band_mean_psd(&avg_psd, bin_hz, f_lo, f_hi);
            let db = (10.0 * mean.max(1.0e-18).log10()) as f32;
            curve_db.push(db);
        }

        let base_psd = band_mean_psd(&avg_psd, bin_hz, 1_000.0, 10_000.0_f64.min(nyquist * 0.9));
        let base_db = 10.0 * base_psd.max(1.0e-18).log10();

        // Brickwall cliff scan across 15.0 ..= 20.6 kHz (or up to 21.2 kHz for >=88.2k),
        // strictly excluding >= 21.5 kHz normal Nyquist anti-aliasing filters.
        let mut brickwall_hz: Option<u32> = None;
        let mut steepest_brickwall_slope = 0.0_f64;

        if self.sample_rate >= 44_100 && base_db > -70.0 {
            let max_fc = if self.sample_rate >= 88_200 {
                21_200_u32
            } else {
                20_600_u32
            };
            let mut fc_hz = 15_000_u32;
            while fc_hz <= max_fc {
                let fc = f64::from(fc_hz);
                let low_lo = (fc - 1_000.0).max(1_000.0);
                let low_hi = fc;
                let high_lo = fc + 500.0;
                let high_hi = (fc + 1_500.0).min(nyquist - 50.0);
                if high_hi > high_lo + 250.0 {
                    let p_low = 10.0
                        * band_mean_psd(&avg_psd, bin_hz, low_lo, low_hi)
                            .max(1.0e-18)
                            .log10();
                    let p_high = 10.0
                        * band_mean_psd(&avg_psd, bin_hz, high_lo, high_hi)
                            .max(1.0e-18)
                            .log10();
                    let drop_db = p_low - p_high;
                    let span_khz = (0.5 * (high_lo + high_hi) - 0.5 * (low_lo + low_hi)) / 1_000.0;
                    let slope = -drop_db / span_khz.max(0.5);
                    if p_low > base_db - 42.0
                        && p_low > -85.0
                        && drop_db >= 38.0
                        && slope <= -28.0
                        && (brickwall_hz.is_none() || slope < steepest_brickwall_slope)
                    {
                        brickwall_hz = Some(fc_hz);
                        steepest_brickwall_slope = slope;
                    }
                }
                fc_hz += 250;
            }
        }

        // Smooth analog roll-off check (10-12 kHz vs 16-20 kHz) when no brickwall cliff is found.
        let mut natural_analog_rolloff = false;
        let mut gentle_slope_db_per_khz = 0.0_f64;
        if nyquist > 18_000.0 && base_db > -70.0 {
            let p_mid = 10.0
                * band_mean_psd(&avg_psd, bin_hz, 10_000.0, 12_000.0)
                    .max(1.0e-18)
                    .log10();
            let top_hi = 20_000.0_f64.min(nyquist * 0.92);
            let p_top = 10.0
                * band_mean_psd(&avg_psd, bin_hz, 16_000.0, top_hi)
                    .max(1.0e-18)
                    .log10();
            let drop = p_mid - p_top;
            let span_khz = (0.5 * (16_000.0 + top_hi) - 11_000.0) / 1_000.0;
            let slope = -drop / span_khz.max(1.0);
            gentle_slope_db_per_khz = slope;
            if brickwall_hz.is_none()
                && (3.0..=30.0).contains(&drop)
                && (-12.0..=-0.35).contains(&slope)
            {
                natural_analog_rolloff = true;
            }
        }

        let effective_bandwidth_hz = if let Some(fc) = brickwall_hz {
            fc
        } else {
            let step = 500.0;
            let mut found = 0_u32;
            let mut f_hi = nyquist;
            while f_hi >= 1_500.0 {
                let f_lo = (f_hi - step).max(500.0);
                let p_band = 10.0
                    * band_mean_psd(&avg_psd, bin_hz, f_lo, f_hi)
                        .max(1.0e-18)
                        .log10();
                if p_band >= base_db - 45.0 && p_band > -100.0 {
                    found = f_hi.round() as u32;
                    break;
                }
                f_hi -= step;
            }
            found
        };

        let rolloff_slope_db_per_khz = if brickwall_hz.is_some() {
            steepest_brickwall_slope as f32
        } else {
            gentle_slope_db_per_khz as f32
        };

        SpectralSummary {
            effective_bandwidth_hz,
            rolloff_slope_db_per_khz,
            brickwall_hz,
            natural_analog_rolloff,
            curve_db,
        }
    }
}

struct SpectralSummary {
    effective_bandwidth_hz: u32,
    rolloff_slope_db_per_khz: f32,
    brickwall_hz: Option<u32>,
    natural_analog_rolloff: bool,
    curve_db: Vec<f32>,
}

fn band_mean_psd(psd: &[f64], bin_hz: f64, f_lo: f64, f_hi: f64) -> f64 {
    let max_bin = psd.len().saturating_sub(1);
    let b_lo = ((f_lo / bin_hz).floor() as usize).clamp(1, max_bin);
    let b_hi = ((f_hi / bin_hz).ceil() as usize).clamp(b_lo, max_bin);
    let count = b_hi - b_lo + 1;
    let sum: f64 = psd[b_lo..=b_hi].iter().sum();
    sum / (count as f64)
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;

    fn next_rand(seed: &mut u64) -> f64 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let u = ((*seed >> 11) as f64) / ((1_u64 << 53) as f64);
        u * 2.0 - 1.0
    }

    fn synthesize_multitone_band(
        sample_rate: u32,
        frames: usize,
        min_hz: f64,
        max_hz: f64,
        step_hz: f64,
        amp_fn: impl Fn(f64) -> f64,
    ) -> Vec<f64> {
        let mut freqs = Vec::new();
        let mut f = min_hz;
        while f <= max_hz {
            freqs.push((f, amp_fn(f)));
            f += step_hz;
        }
        let inv_norm = 0.85 / (freqs.len() as f64).max(1.0);
        let mut out = vec![0.0_f64; frames * 2];
        for i in 0..frames {
            let t = (i as f64) / f64::from(sample_rate);
            let mut sum = 0.0_f64;
            for (k, &(freq, gain)) in freqs.iter().enumerate() {
                let phase = (k as f64) * 1.13;
                sum += gain * (TAU * freq * t + phase).sin();
            }
            let val = sum * inv_norm;
            out[i * 2] = val;
            out[i * 2 + 1] = val;
        }
        out
    }

    #[test]
    fn forensics_accumulator_catches_16_in_24_zero_padding_brickwall_and_mdct_holes_and_fake_hires_noise_while_keeping_vintage_analog_rolloff_verified()
     {
        let now = "2026-12-13T00:00:00Z".to_owned();

        // 1. True 24-bit wideband signal -> VerifiedLossless (effective_bit_depth == Some(24)).
        let sr_48k = 48_000_u32;
        let frames_1s = sr_48k as usize;
        let wideband_f64 =
            synthesize_multitone_band(sr_48k, frames_1s, 200.0, 23_000.0, 250.0, |_| 1.0);
        let mut seed = 0xCAFE_BABE_1234_5678_u64;
        let wideband_s24: Vec<i32> = wideband_f64
            .iter()
            .map(|&v| {
                let dither = next_rand(&mut seed) * 32.0;
                ((v * 8_000_000.0 + dither).round() as i32).clamp(-8_388_608, 8_388_607)
            })
            .collect();
        let mut acc1 = AudioForensicsAccumulator::new(sr_48k, 2, AudioSampleFormat::S24, Some(24));
        acc1.feed_native_samples(SampleSlice::S24(&wideband_s24));
        let rep1 = acc1.finish(1, 1000, 100, now.clone(), None, None);
        assert_eq!(rep1.verdict, ForensicsVerdict::VerifiedLossless);
        assert_eq!(rep1.effective_bit_depth, Some(24));
        assert_eq!(rep1.zero_lsb_count, 0);
        assert_eq!(rep1.spectrum_curve_db.len(), 64);

        // 2. 16-bit PCM left-shifted 8 bits in S24 -> PaddedBitDepth (effective_bit_depth == 16, zero_lsb_count == 8).
        let padded_s24: Vec<i32> = wideband_f64
            .iter()
            .map(|&v| {
                let s16 = (v * 30_000.0).round() as i16;
                i32::from(s16) << 8
            })
            .collect();
        let mut acc2 = AudioForensicsAccumulator::new(sr_48k, 2, AudioSampleFormat::S24, Some(24));
        acc2.feed_native_samples(SampleSlice::S24(&padded_s24));
        let rep2 = acc2.finish(2, 1000, 100, now.clone(), None, None);
        assert_eq!(rep2.verdict, ForensicsVerdict::PaddedBitDepth);
        assert_eq!(rep2.effective_bit_depth, Some(16));
        assert_eq!(rep2.zero_lsb_count, 8);
        assert!(
            rep2.reasons
                .contains(&ForensicsReasonCode::LowerBitsZeroPadded)
        );

        // 3a. 16.0 kHz brickwall transcode -> SuspectLossyTranscode.
        let sr_44k = 44_100_u32;
        let brickwall_f64 =
            synthesize_multitone_band(sr_44k, sr_44k as usize, 200.0, 15_800.0, 250.0, |_| 1.0);
        let mut acc3a = AudioForensicsAccumulator::new(sr_44k, 2, AudioSampleFormat::F64, Some(16));
        acc3a.feed_native_samples(SampleSlice::F64(&brickwall_f64));
        let rep3a = acc3a.finish(3, 1000, 100, now.clone(), None, None);
        assert_eq!(rep3a.verdict, ForensicsVerdict::SuspectLossyTranscode);
        assert!(
            rep3a
                .reasons
                .contains(&ForensicsReasonCode::BrickwallCutoff)
        );

        // 3b. 20.0 kHz MDCT-holed transcode (>= 320‰ dropouts in 15.5..20.0 kHz) -> SuspectLossyTranscode.
        let frames_mdct = sr_44k as usize * 2;
        let base_only =
            synthesize_multitone_band(sr_44k, frames_mdct, 200.0, 15_000.0, 300.0, |_| 1.0);
        let high_band =
            synthesize_multitone_band(sr_44k, frames_mdct, 15_600.0, 19_900.0, 300.0, |_| 1.0);
        let mut mdct_f64 = vec![0.0_f64; frames_mdct * 2];
        // Drop 15.5..20.0 kHz for 40% of 8192-sample passages (simulating masked MDCT subband dropouts).
        for f in 0..frames_mdct {
            let passage_idx = f / 8_192;
            let keep_high = (passage_idx % 5) >= 2;
            let high_scale = if keep_high { 0.45 } else { 0.0 };
            mdct_f64[f * 2] = 0.65 * base_only[f * 2] + high_scale * high_band[f * 2];
            mdct_f64[f * 2 + 1] = mdct_f64[f * 2];
        }
        let mut acc3b = AudioForensicsAccumulator::new(sr_44k, 2, AudioSampleFormat::F64, Some(16));
        acc3b.feed_native_samples(SampleSlice::F64(&mdct_f64));
        let rep3b = acc3b.finish(4, 1000, 100, now.clone(), None, None);
        assert_eq!(rep3b.verdict, ForensicsVerdict::SuspectLossyTranscode);
        assert!(rep3b.mdct_hole_ratio_permille >= 320);
        assert!(
            rep3b
                .reasons
                .contains(&ForensicsReasonCode::HighBandMdctHoles)
        );

        // 4. 192 kHz with amplitude-modulated 44.1 kHz music + stationary uncorrelated 24-48 kHz white noise -> SuspectUpsampledHiRes.
        let sr_192k = 192_000_u32;
        let frames_192k = sr_192k as usize / 2; // 0.5 s = ~46 Welch frames
        let base_music =
            synthesize_multitone_band(sr_192k, frames_192k, 300.0, 20_000.0, 400.0, |_| 1.0);
        // Generate stationary white noise high-passed into 24-48 kHz (difference of consecutive samples
        // + 36 kHz carrier modulation keeps energy focused above 24 kHz).
        let mut noise_seed = 0x9999_8888_7777_6666_u64;
        let mut hires_fake = vec![0.0_f64; frames_192k * 2];
        for f in 0..frames_192k {
            // Modulate music envelope at 6 Hz so 10-20 kHz varies strongly while 24-48 kHz stays stationary.
            let env =
                0.25 + 0.75 * (0.5 + 0.5 * (TAU * 6.0 * (f as f64) / f64::from(sr_192k)).sin());
            let w = next_rand(&mut noise_seed);
            let ultra = w * (TAU * 36_000.0 * (f as f64) / f64::from(sr_192k)).cos();
            let s = 0.65 * env * base_music[f * 2] + 0.03 * ultra;
            hires_fake[f * 2] = s;
            hires_fake[f * 2 + 1] = s;
        }
        let mut acc4 = AudioForensicsAccumulator::new(sr_192k, 2, AudioSampleFormat::F64, Some(24));
        acc4.feed_native_samples(SampleSlice::F64(&hires_fake));
        let rep4 = acc4.finish(5, 1000, 100, now.clone(), None, None);
        assert_eq!(rep4.verdict, ForensicsVerdict::SuspectUpsampledHiRes);
        assert!(
            rep4.reasons
                .contains(&ForensicsReasonCode::UltrasonicNoiseUncorrelated)
        );

        // 5. Vintage analog tape roll-off (-9 dB/oct above 12 kHz, no brickwall, no MDCT holes)
        //    MUST remain VerifiedLossless with ForensicsReasonCode::NaturalAnalogRolloff!
        let analog_f64 =
            synthesize_multitone_band(sr_44k, sr_44k as usize, 200.0, 21_500.0, 250.0, |freq| {
                if freq <= 12_000.0 {
                    1.0
                } else {
                    let octaves = (freq / 12_000.0).log2();
                    10.0_f64.powf((-9.0 * octaves) / 20.0)
                }
            });
        let mut acc5 = AudioForensicsAccumulator::new(sr_44k, 2, AudioSampleFormat::F64, Some(24));
        acc5.feed_native_samples(SampleSlice::F64(&analog_f64));
        let rep5 = acc5.finish(6, 1000, 100, now, None, None);
        assert_eq!(
            rep5.verdict,
            ForensicsVerdict::VerifiedLossless,
            "vintage analog rolloff falsely flagged: reasons={:?}, slope={}, bw={}, mdct={}",
            rep5.reasons,
            rep5.rolloff_slope_db_per_khz,
            rep5.effective_bandwidth_hz,
            rep5.mdct_hole_ratio_permille
        );
        assert!(
            rep5.reasons
                .contains(&ForensicsReasonCode::NaturalAnalogRolloff),
            "expected NaturalAnalogRolloff reason, got {:?}",
            rep5.reasons
        );
    }
}
