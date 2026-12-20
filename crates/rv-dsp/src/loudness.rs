//! Pure-Rust ITU-R BS.1770-4 (`EBU R128` LUFS + LRA + `4x` Sinc True Peak) and `Official DR14`.

use std::collections::{BTreeMap, VecDeque};
use std::f64::consts::PI;
use std::sync::OnceLock;

use rv_core::{LoudnessDspConfig, LoudnessNormMode};

use crate::eq::{
    DEFAULT_SMOOTH_FRAMES, DspError, SmoothedGainF64, db_to_linear_f64, sanitize_f64,
    sanitize_output_f64,
};

const BS1770_SILENCE_FLOOR_DB: f32 = -144.0;
const ABSOLUTE_GATE_LUFS: f64 = -70.0;
pub(crate) const TRUE_PEAK_PHASES: usize = 4;
pub(crate) const TRUE_PEAK_TAPS_PER_PHASE: usize = 12;
const MAX_FINITE_SAMPLE_ABS: f64 = 1.0e100;

/// Summary loudness, dynamic range, true-peak, and clipping metrics for an audio stream.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessMetrics {
    pub integrated_lufs: Option<f32>,
    pub loudness_range_lu: Option<f32>,
    pub sample_peak_dbfs: f32,
    pub true_peak_dbtp: f32,
    pub clipped_samples: u64,
    pub intersample_overs: u64,
    pub official_dr: Option<u8>,
}

#[derive(Debug, Clone, Copy)]
struct Biquad2 {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Biquad2 {
    fn k_weighting_stage1(sample_rate: f64) -> Self {
        // ITU-R BS.1770-4 pre-filter (high-shelf).
        const F0: f64 = 1_681.974_450_955_533;
        const G_DB: f64 = 3.999_843_853_973_347;
        const Q: f64 = 0.707_175_236_955_419_6;

        let fc = F0.min(sample_rate * 0.45);
        let k = (PI * fc / sample_rate).tan();
        let vh = 10.0_f64.powf(G_DB / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let k_sq = k * k;
        let inv_a0 = 1.0 / (1.0 + k / Q + k_sq);

        Self {
            b0: (vh + vb * k / Q + k_sq) * inv_a0,
            b1: (2.0 * (k_sq - vh)) * inv_a0,
            b2: (vh - vb * k / Q + k_sq) * inv_a0,
            a1: (2.0 * (k_sq - 1.0)) * inv_a0,
            a2: (1.0 - k / Q + k_sq) * inv_a0,
        }
    }

    fn k_weighting_stage2(sample_rate: f64) -> Self {
        // ITU-R BS.1770-4 RLB weighting (high-pass).
        const F0: f64 = 38.135_470_876_024_44;
        const Q: f64 = 0.500_327_037_323_877_3;

        let fc = F0.min(sample_rate * 0.45);
        let k = (PI * fc / sample_rate).tan();
        let k_sq = k * k;
        let inv_a0 = 1.0 / (1.0 + k / Q + k_sq);

        Self {
            b0: inv_a0,
            b1: -2.0 * inv_a0,
            b2: inv_a0,
            a1: (2.0 * (k_sq - 1.0)) * inv_a0,
            a2: (1.0 - k / Q + k_sq) * inv_a0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

impl BiquadState {
    #[inline(always)]
    fn step(&mut self, c: Biquad2, x: f64) -> f64 {
        let y = c.b0.mul_add(x, self.z1);
        let p1 = c.b1.mul_add(x, self.z2);
        self.z1 = (-c.a1).mul_add(y, p1);
        self.z2 = (-c.a2).mul_add(y, c.b2 * x);
        y
    }
}

fn bessel_i0(x: f64) -> f64 {
    let half_x = 0.5 * x;
    let mut sum = 1.0_f64;
    let mut term = 1.0_f64;
    for k in 1..=36 {
        let ratio = half_x / f64::from(k);
        term *= ratio * ratio;
        sum += term;
        if term <= sum * 1.0e-16 {
            break;
        }
    }
    sum
}

pub(crate) type Polyphase4xCoeffs = [[f64; TRUE_PEAK_TAPS_PER_PHASE]; TRUE_PEAK_PHASES];
static TRUE_PEAK_COEFFS: OnceLock<Polyphase4xCoeffs> = OnceLock::new();

pub(crate) fn true_peak_4x_coeffs() -> &'static Polyphase4xCoeffs {
    TRUE_PEAK_COEFFS.get_or_init(|| {
        const BETA: f64 = 6.5;
        const HALF_WIDTH: f64 = 6.0;
        let inv_i0 = 1.0 / bessel_i0(BETA);
        let mut table = [[0.0_f64; TRUE_PEAK_TAPS_PER_PHASE]; TRUE_PEAK_PHASES];

        // Phase 0 evaluates at the exact integer sample (tap 5).
        table[0][5] = 1.0;

        for (phase, row) in table.iter_mut().enumerate().skip(1) {
            let frac = (phase as f64) / (TRUE_PEAK_PHASES as f64);
            let mut sum = 0.0_f64;
            for (k, tap) in row.iter_mut().enumerate() {
                let t = (k as f64 - 5.0) - frac;
                let norm = t / HALF_WIDTH;
                let win = if norm.abs() < 1.0 {
                    bessel_i0(BETA * (1.0 - norm * norm).sqrt()) * inv_i0
                } else {
                    0.0
                };
                let sinc = if t.abs() < 1.0e-12 {
                    1.0
                } else {
                    (PI * t).sin() / (PI * t)
                };
                *tap = sinc * win;
                sum += *tap;
            }
            let inv_sum = 1.0 / sum;
            for tap in row.iter_mut() {
                *tap *= inv_sum;
            }
        }
        table
    })
}

fn channel_weights(channels: usize) -> Vec<f64> {
    const SURROUND_GAIN: f64 = 1.412_537_544_622_754_4; // 10^(1.5 / 10)
    match channels {
        1 => vec![1.0],
        2 => vec![1.0, 1.0],
        3 => vec![1.0, 1.0, 1.0],
        4 => vec![1.0, 1.0, SURROUND_GAIN, SURROUND_GAIN],
        5 => vec![1.0, 1.0, 1.0, SURROUND_GAIN, SURROUND_GAIN],
        6 => vec![1.0, 1.0, 1.0, 0.0, SURROUND_GAIN, SURROUND_GAIN],
        _ => (0..channels)
            .map(|c| match c {
                0..=2 => 1.0,
                3 => 0.0,
                _ => SURROUND_GAIN,
            })
            .collect(),
    }
}

#[derive(Debug, Clone, Copy)]
struct DrBlockStats {
    rms_aes17: f64,
    peak: f64,
}

/// Single-pass streaming ITU-R BS.1770-4 loudness, 4x True Peak, and Official DR14 analyzer.
#[derive(Debug, Clone)]
pub struct LoudnessAnalyzer {
    sample_rate: u32,
    channels: usize,
    weights: Vec<f64>,
    stage1_c: Biquad2,
    stage2_c: Biquad2,
    stage1_st: Vec<BiquadState>,
    stage2_st: Vec<BiquadState>,

    // 100 ms sub-blocks for 400 ms LUFS & 3.0 s LRA.
    step_frames: usize,
    step_fill: usize,
    step_sq_acc: Vec<f64>,
    recent_100ms: VecDeque<f64>,
    blocks_400ms: Vec<f64>,
    blocks_3s_lra: Vec<f64>,

    // 4x polyphase true-peak state (per channel, 12-sample ring).
    tp_coeffs: &'static Polyphase4xCoeffs,
    tp_history: Vec<[f64; TRUE_PEAK_TAPS_PER_PHASE]>,
    tp_pos: usize,
    sample_peak_lin: f64,
    true_peak_lin: f64,
    clipped_samples: u64,
    intersample_overs: u64,

    // Official DR14 (3.0-second per-channel blocks).
    dr_block_frames: usize,
    dr_fill: usize,
    dr_sq_acc: Vec<f64>,
    dr_peak_acc: Vec<f64>,
    dr_blocks: Vec<Vec<DrBlockStats>>,
    total_frames: u64,
}

impl LoudnessAnalyzer {
    /// Creates a new [`LoudnessAnalyzer`] for `(sample_rate, channels)`.
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self, DspError> {
        let ch = usize::from(channels);
        if ch == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        if sample_rate == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }
        let fs = f64::from(sample_rate);
        let step_frames = (sample_rate / 10).max(1) as usize;
        let dr_block_frames = (sample_rate.saturating_mul(3)).max(1) as usize;

        Ok(Self {
            sample_rate,
            channels: ch,
            weights: channel_weights(ch),
            stage1_c: Biquad2::k_weighting_stage1(fs),
            stage2_c: Biquad2::k_weighting_stage2(fs),
            stage1_st: vec![BiquadState::default(); ch],
            stage2_st: vec![BiquadState::default(); ch],
            step_frames,
            step_fill: 0,
            step_sq_acc: vec![0.0; ch],
            recent_100ms: VecDeque::with_capacity(32),
            blocks_400ms: Vec::new(),
            blocks_3s_lra: Vec::new(),
            tp_coeffs: true_peak_4x_coeffs(),
            tp_history: vec![[0.0; TRUE_PEAK_TAPS_PER_PHASE]; ch],
            tp_pos: 0,
            sample_peak_lin: 0.0,
            true_peak_lin: 0.0,
            clipped_samples: 0,
            intersample_overs: 0,
            dr_block_frames,
            dr_fill: 0,
            dr_sq_acc: vec![0.0; ch],
            dr_peak_acc: vec![0.0; ch],
            dr_blocks: vec![Vec::new(); ch],
            total_frames: 0,
        })
    }

    #[inline]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    #[inline]
    pub const fn channels(&self) -> usize {
        self.channels
    }

    /// Feeds interleaved `f64` PCM frames into the analyzer.
    pub fn process_f64(&mut self, interleaved: &[f64]) {
        let ch = self.channels;
        let aligned = (interleaved.len() / ch) * ch;
        if aligned == 0 {
            return;
        }
        let tp_coeffs = self.tp_coeffs;

        for frame in interleaved[..aligned].chunks_exact(ch) {
            self.total_frames += 1;
            let pos = self.tp_pos;

            for (c, &raw) in frame.iter().enumerate() {
                let x = sanitize_f64(raw).clamp(-MAX_FINITE_SAMPLE_ABS, MAX_FINITE_SAMPLE_ABS);
                let abs_x = x.abs();
                if abs_x > self.sample_peak_lin {
                    self.sample_peak_lin = abs_x;
                }
                if abs_x > 1.0 + 1.0e-9 {
                    self.clipped_samples += 1;
                }

                // True-peak 4x polyphase interpolation on unweighted signal.
                let ring = &mut self.tp_history[c];
                ring[pos] = x;
                let mut frame_tp = abs_x;
                for phase_row in tp_coeffs.iter().skip(1) {
                    let mut acc = 0.0_f64;
                    for (k, &coeff) in phase_row.iter().enumerate() {
                        // Oldest sample at (pos + 1 + k) % 12.
                        let idx = (pos + 1 + k) % TRUE_PEAK_TAPS_PER_PHASE;
                        acc = coeff.mul_add(ring[idx], acc);
                    }
                    let mag = acc.abs();
                    if mag > frame_tp {
                        frame_tp = mag;
                    }
                }
                if frame_tp > self.true_peak_lin {
                    self.true_peak_lin = frame_tp;
                }
                if frame_tp > 1.0 {
                    self.intersample_overs += 1;
                }

                // K-weighting filter cascade for BS.1770-4 loudness.
                let y1 = self.stage1_st[c].step(self.stage1_c, x);
                let y2 = self.stage2_st[c].step(self.stage2_c, y1);
                self.step_sq_acc[c] = y2.mul_add(y2, self.step_sq_acc[c]);

                // Official DR14 (unweighted AES-17 RMS & peak per 3s block).
                self.dr_sq_acc[c] = x.mul_add(x, self.dr_sq_acc[c]);
                if abs_x > self.dr_peak_acc[c] {
                    self.dr_peak_acc[c] = abs_x;
                }
            }

            self.tp_pos = (pos + 1) % TRUE_PEAK_TAPS_PER_PHASE;

            self.step_fill += 1;
            if self.step_fill == self.step_frames {
                self.commit_100ms_subblock();
            }

            self.dr_fill += 1;
            if self.dr_fill == self.dr_block_frames {
                self.commit_dr_block(self.dr_block_frames);
            }
        }
    }

    fn commit_100ms_subblock(&mut self) {
        let inv_n = 1.0 / (self.step_frames as f64);
        let mut weighted_energy = 0.0_f64;
        for c in 0..self.channels {
            weighted_energy += self.weights[c] * (self.step_sq_acc[c] * inv_n);
            self.step_sq_acc[c] = 0.0;
        }
        self.step_fill = 0;

        if self.recent_100ms.len() == 30 {
            self.recent_100ms.pop_front();
        }
        self.recent_100ms.push_back(weighted_energy);

        let len = self.recent_100ms.len();
        if len >= 4 {
            let z_400 = 0.25 * self.recent_100ms.iter().skip(len - 4).sum::<f64>();
            self.blocks_400ms.push(z_400);
        }
        if len == 30 {
            let z_3s = self.recent_100ms.iter().sum::<f64>() / 30.0;
            self.blocks_3s_lra.push(z_3s);
        }
    }

    fn commit_dr_block(&mut self, block_frames: usize) {
        let inv_n = 1.0 / (block_frames as f64);
        for c in 0..self.channels {
            // AES-17 RMS calibration: 0 dBFS sine -> 0 dB RMS.
            let rms_aes17 = (2.0 * self.dr_sq_acc[c] * inv_n).sqrt();
            let peak = self.dr_peak_acc[c];
            self.dr_blocks[c].push(DrBlockStats { rms_aes17, peak });
            self.dr_sq_acc[c] = 0.0;
            self.dr_peak_acc[c] = 0.0;
        }
        self.dr_fill = 0;
    }

    /// Finalizes the measurement pass (flushing true-peak tail and partial DR block if needed)
    /// and returns [`LoudnessMetrics`].
    pub fn finish(mut self) -> LoudnessMetrics {
        // Flush 6 zero-frames through the 12-tap polyphase filter so trailing peaks are captured.
        if self.total_frames > 0 {
            let tp_coeffs = self.tp_coeffs;
            for _ in 0..(TRUE_PEAK_TAPS_PER_PHASE / 2) {
                let pos = self.tp_pos;
                for c in 0..self.channels {
                    let ring = &mut self.tp_history[c];
                    ring[pos] = 0.0;
                    for phase_row in tp_coeffs.iter().skip(1) {
                        let mut acc = 0.0_f64;
                        for (k, &coeff) in phase_row.iter().enumerate() {
                            let idx = (pos + 1 + k) % TRUE_PEAK_TAPS_PER_PHASE;
                            acc = coeff.mul_add(ring[idx], acc);
                        }
                        let mag = acc.abs();
                        if mag > self.true_peak_lin {
                            self.true_peak_lin = mag;
                        }
                        if mag > 1.0 {
                            self.intersample_overs += 1;
                        }
                    }
                }
                self.tp_pos = (pos + 1) % TRUE_PEAK_TAPS_PER_PHASE;
            }
        }

        // Partial DR block fallback if track is < 3s (or trailing >= 1s segment).
        if self.dr_fill > 0 && self.dr_blocks.first().is_some_and(Vec::is_empty) {
            let remaining = self.dr_fill;
            self.commit_dr_block(remaining);
        }

        let integrated_lufs = compute_gated_lufs(&self.blocks_400ms);
        let loudness_range_lu = compute_lra(&self.blocks_3s_lra);
        let official_dr = compute_official_dr(&self.dr_blocks);

        LoudnessMetrics {
            integrated_lufs,
            loudness_range_lu,
            sample_peak_dbfs: linear_to_db_f32(self.sample_peak_lin),
            true_peak_dbtp: linear_to_db_f32(self.true_peak_lin.max(self.sample_peak_lin)),
            clipped_samples: self.clipped_samples,
            intersample_overs: self.intersample_overs,
            official_dr,
        }
    }
}

#[inline]
fn energy_to_lufs(energy: f64) -> f64 {
    if energy <= 1.0e-18 {
        -180.0
    } else {
        -0.691 + 10.0 * energy.log10()
    }
}

#[inline]
fn linear_to_db_f32(mag: f64) -> f32 {
    if mag <= 1.0e-12 {
        BS1770_SILENCE_FLOOR_DB
    } else {
        (20.0 * mag.log10()) as f32
    }
}

fn compute_gated_lufs(blocks_400ms: &[f64]) -> Option<f32> {
    let abs_threshold = 10.0_f64.powf((ABSOLUTE_GATE_LUFS + 0.691) / 10.0);
    let mut abs_sum = 0.0_f64;
    let mut abs_count = 0usize;
    for &z in blocks_400ms {
        if z >= abs_threshold {
            abs_sum += z;
            abs_count += 1;
        }
    }
    if abs_count == 0 {
        return None;
    }
    let abs_mean = abs_sum / (abs_count as f64);
    let rel_threshold_lufs = energy_to_lufs(abs_mean) - 10.0;
    let rel_threshold = 10.0_f64.powf((rel_threshold_lufs + 0.691) / 10.0);

    let mut rel_sum = 0.0_f64;
    let mut rel_count = 0usize;
    for &z in blocks_400ms {
        if z >= rel_threshold {
            rel_sum += z;
            rel_count += 1;
        }
    }
    if rel_count == 0 {
        return None;
    }
    let lufs = energy_to_lufs(rel_sum / (rel_count as f64));
    Some(lufs as f32)
}

fn compute_lra(blocks_3s: &[f64]) -> Option<f32> {
    let abs_threshold = 10.0_f64.powf((ABSOLUTE_GATE_LUFS + 0.691) / 10.0);
    let abs_passed: Vec<f64> = blocks_3s
        .iter()
        .copied()
        .filter(|&z| z >= abs_threshold)
        .collect();
    if abs_passed.is_empty() {
        return None;
    }
    let ungated_mean = abs_passed.iter().sum::<f64>() / (abs_passed.len() as f64);
    let rel_threshold_lufs = energy_to_lufs(ungated_mean) - 20.0;
    let rel_threshold = 10.0_f64.powf((rel_threshold_lufs + 0.691) / 10.0);

    let mut lufs_vals: Vec<f64> = abs_passed
        .into_iter()
        .filter(|&z| z >= rel_threshold)
        .map(energy_to_lufs)
        .collect();
    if lufs_vals.len() < 2 {
        return lufs_vals.first().map(|_| 0.0);
    }
    lufs_vals.sort_by(f64::total_cmp);
    let n = lufs_vals.len();
    let idx_10 = ((n - 1) as f64 * 0.10).round() as usize;
    let idx_95 = ((n - 1) as f64 * 0.95).round() as usize;
    Some((lufs_vals[idx_95] - lufs_vals[idx_10]).max(0.0) as f32)
}

fn compute_official_dr(channel_blocks: &[Vec<DrBlockStats>]) -> Option<u8> {
    let mut dr_sum = 0.0_f64;
    let mut dr_channels = 0usize;

    for blocks in channel_blocks {
        if blocks.is_empty() {
            continue;
        }
        let mut peaks: Vec<f64> = blocks.iter().map(|b| b.peak).collect();
        peaks.sort_by(f64::total_cmp);
        let ref_peak = if peaks.len() >= 2 {
            peaks[peaks.len() - 2]
        } else {
            peaks[0]
        };
        if ref_peak <= 1.0e-12 {
            continue;
        }

        let mut rms_list: Vec<f64> = blocks.iter().map(|b| b.rms_aes17).collect();
        rms_list.sort_by(|a, b| b.total_cmp(a));
        let top_count = (rms_list.len() as f64 * 0.20).ceil().max(1.0) as usize;
        let top_rms =
            (rms_list[..top_count].iter().map(|r| r * r).sum::<f64>() / (top_count as f64)).sqrt();
        if top_rms <= 1.0e-12 {
            continue;
        }
        let dr_ch = (20.0 * (ref_peak / top_rms).log10()).max(0.0);
        dr_sum += dr_ch;
        dr_channels += 1;
    }

    if dr_channels == 0 {
        None
    } else {
        let avg = (dr_sum / (dr_channels as f64)).round().clamp(0.0, 60.0);
        Some(avg as u8)
    }
}

/// Per-track ReplayGain and BS.1770-4 loudness metadata consumed by `#06 响度归一化`
/// ([`LoudnessNormalizer`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TrackLoudnessContext {
    pub track_gain_db: Option<f64>,
    pub track_peak_linear: Option<f64>,
    pub album_gain_db: Option<f64>,
    pub album_peak_linear: Option<f64>,
    pub integrated_lufs: Option<f64>,
    pub true_peak_dbtp: Option<f64>,
}

impl TrackLoudnessContext {
    /// Parses ReplayGain / R128 tags and optional pre-analyzed BS.1770-4 metrics.
    pub fn from_tags_and_metrics(
        tags: &BTreeMap<String, Vec<String>>,
        integrated_lufs: Option<f64>,
        true_peak_dbtp: Option<f64>,
    ) -> Self {
        let parse_num = |keys: &[&str], strip_unit: &[&str]| -> Option<f64> {
            for &k in keys {
                let vals = tags.get(k).or_else(|| {
                    tags.iter()
                        .find(|(tk, _)| tk.eq_ignore_ascii_case(k))
                        .map(|(_, v)| v)
                });
                let Some(vals) = vals else {
                    continue;
                };
                for raw in vals {
                    let mut s = raw.trim();
                    for &u in strip_unit {
                        if s.len() >= u.len()
                            && s.as_bytes()[s.len() - u.len()..].eq_ignore_ascii_case(u.as_bytes())
                        {
                            s = s[..s.len() - u.len()].trim();
                        }
                    }
                    if let Ok(v) = s.parse::<f64>()
                        && v.is_finite()
                    {
                        return Some(v);
                    }
                }
            }
            None
        };

        let r128_q78_to_db =
            |key: &str| -> Option<f64> { parse_num(&[key], &[]).map(|q| q / 256.0) };

        let track_gain_db = parse_num(&["REPLAYGAIN_TRACK_GAIN"], &["dB", "LU"])
            .or_else(|| r128_q78_to_db("R128_TRACK_GAIN").map(|g| g + 5.0));
        let track_peak_linear = parse_num(&["REPLAYGAIN_TRACK_PEAK"], &[]).filter(|&p| p > 0.0);
        let album_gain_db = parse_num(&["REPLAYGAIN_ALBUM_GAIN"], &["dB", "LU"])
            .or_else(|| r128_q78_to_db("R128_ALBUM_GAIN").map(|g| g + 5.0));
        let album_peak_linear = parse_num(&["REPLAYGAIN_ALBUM_PEAK"], &[]).filter(|&p| p > 0.0);
        let tag_lufs = parse_num(
            &["REPLAYGAIN_TRACK_LOUDNESS", "LOUDNESS_LUFS"],
            &["LUFS", "dB"],
        );

        Self {
            track_gain_db,
            track_peak_linear,
            album_gain_db,
            album_peak_linear,
            integrated_lufs: integrated_lufs.filter(|v| v.is_finite()).or(tag_lufs),
            true_peak_dbtp: true_peak_dbtp.filter(|v| v.is_finite()),
        }
    }
}

/// `#06 响度归一化` zero-allocation 64-bit processor (`Track`, `Album`, `EbuR128Target`,
/// `fallback_gain_db`, and `prevent_clipping`).
#[derive(Debug, Clone, Copy)]
pub struct LoudnessNormalizer {
    channels: usize,
    gain: SmoothedGainF64,
    prevent_clipping: bool,
    applied_gain_db: f64,
}

impl LoudnessNormalizer {
    /// Creates a new [`LoudnessNormalizer`] for `channels`, `config`, and `context`.
    pub fn new(
        channels: u16,
        config: &LoudnessDspConfig,
        context: TrackLoudnessContext,
    ) -> Result<Self, DspError> {
        let ch = usize::from(channels);
        if ch == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        let gain_db = Self::resolve_gain_db(config, context);
        Ok(Self {
            channels: ch,
            gain: SmoothedGainF64::new(db_to_linear_f64(gain_db), DEFAULT_SMOOTH_FRAMES),
            prevent_clipping: config.prevent_clipping && config.mode != LoudnessNormMode::Off,
            applied_gain_db: gain_db,
        })
    }

    /// Updates loudness configuration or track context smoothly with zero heap allocations.
    pub fn update_config(&mut self, config: &LoudnessDspConfig, context: TrackLoudnessContext) {
        let gain_db = Self::resolve_gain_db(config, context);
        self.applied_gain_db = gain_db;
        self.prevent_clipping = config.prevent_clipping && config.mode != LoudnessNormMode::Off;
        self.gain.set_target(db_to_linear_f64(gain_db));
    }

    /// Computes the resolved loudness adjustment in dB.
    pub fn resolve_gain_db(config: &LoudnessDspConfig, ctx: TrackLoudnessContext) -> f64 {
        let fallback = if config.fallback_gain_db.is_finite() {
            config.fallback_gain_db.clamp(-24.0, 24.0)
        } else {
            0.0
        };
        let (mut gain_db, peak_lin) = match config.mode {
            LoudnessNormMode::Off => return 0.0,
            LoudnessNormMode::Track => {
                let g = ctx
                    .track_gain_db
                    .or_else(|| ctx.integrated_lufs.map(|lufs| -18.0 - lufs))
                    .or(ctx.album_gain_db)
                    .unwrap_or(fallback);
                let pk = ctx
                    .track_peak_linear
                    .or_else(|| ctx.true_peak_dbtp.map(db_to_linear_f64))
                    .or(ctx.album_peak_linear);
                (g, pk)
            }
            LoudnessNormMode::Album => {
                let g = ctx
                    .album_gain_db
                    .or(ctx.track_gain_db)
                    .or_else(|| ctx.integrated_lufs.map(|lufs| -18.0 - lufs))
                    .unwrap_or(fallback);
                let pk = ctx
                    .album_peak_linear
                    .or(ctx.track_peak_linear)
                    .or_else(|| ctx.true_peak_dbtp.map(db_to_linear_f64));
                (g, pk)
            }
            LoudnessNormMode::EbuR128Target { target_lufs_tenths } => {
                let tenths = if config.target_lufs_tenths != -180 && target_lufs_tenths == -180 {
                    config.target_lufs_tenths
                } else {
                    target_lufs_tenths
                };
                let target_lufs = f64::from(tenths.clamp(-360, -60)) / 10.0;
                let g = if let Some(lufs) = ctx.integrated_lufs {
                    target_lufs - lufs
                } else if let Some(rg_track) = ctx.track_gain_db {
                    rg_track + (target_lufs - (-18.0))
                } else if let Some(rg_album) = ctx.album_gain_db {
                    rg_album + (target_lufs - (-18.0))
                } else {
                    fallback
                };
                let pk = ctx
                    .true_peak_dbtp
                    .map(db_to_linear_f64)
                    .or(ctx.track_peak_linear);
                (g, pk)
            }
        };

        if !gain_db.is_finite() {
            gain_db = 0.0;
        }
        gain_db = gain_db.clamp(-36.0, 24.0);
        if config.prevent_clipping {
            if let Some(pk) = peak_lin.filter(|&p| p.is_finite() && p > 0.0) {
                gain_db = gain_db.min(-20.0 * pk.log10());
            } else if gain_db > 0.0 {
                // Even without peak tags, cap blind positive boost and protect via soft knee below.
                gain_db = gain_db.min(12.0);
            }
        }
        gain_db
    }

    #[inline]
    pub const fn applied_gain_db(&self) -> f64 {
        self.applied_gain_db
    }

    #[inline]
    pub fn is_bypassed(&self) -> bool {
        self.gain.is_unity() && !self.prevent_clipping
    }

    pub fn reset(&mut self) {
        self.gain.set_immediate(self.gain.target());
    }

    /// Processes interleaved `f64` PCM frames in place with zero heap allocations.
    pub fn process_inplace_f64(&mut self, samples: &mut [f64]) {
        if samples.is_empty() {
            return;
        }
        self.gain.process_in_place(samples, self.channels);
        if self.prevent_clipping {
            const KNEE: f64 = 0.985;
            const HEAD: f64 = 1.0 - KNEE;
            for sample in samples.iter_mut() {
                let s = sanitize_f64(*sample);
                let mag = s.abs();
                if mag > KNEE {
                    let excess = (mag - KNEE) / HEAD;
                    *sample = sanitize_output_f64(s.signum() * (KNEE + HEAD * excess.tanh()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;

    #[test]
    fn loudness_analyzer_matches_ebu_3341_lufs_catches_plus_3dbtp_intersample_peaks_and_computes_official_dr14()
     {
        // 1. EBU Tech 3341: 1 kHz stereo sine wave at -23.0 dBFS peak (RMS -26.01 dBFS/ch)
        //    must measure -23.0 LUFS within ±0.1 LU.
        let sr = 48_000_u32;
        let frames_1s = sr as usize;
        let amp_ebu = 10.0_f64.powf(-23.0 / 20.0);
        let mut ebu_buf = Vec::with_capacity(frames_1s * 2);
        for i in 0..frames_1s {
            let s = amp_ebu * (TAU * 1_000.0 * (i as f64) / f64::from(sr)).sin();
            ebu_buf.push(s);
            ebu_buf.push(s);
        }
        let mut analyzer = LoudnessAnalyzer::new(sr, 2).unwrap();
        analyzer.process_f64(&ebu_buf);
        let ebu_metrics = analyzer.finish();
        let lufs = ebu_metrics.integrated_lufs.expect("LUFS present");
        assert!(
            (lufs - (-23.0)).abs() < 0.1,
            "expected -23.0 LUFS ±0.1 LU, got {lufs:.4} LUFS"
        );

        // 2. +45° Nyquist/2 (fs/4) sine wave scaled so sample peaks are ±1.0 (0.0 dBFS)
        //    produces inter-sample true peak of sqrt(2) = +3.01 dBTP!
        let isp_len = 4_096_usize;
        let mut isp_buf = Vec::with_capacity(isp_len * 2);
        let scale = std::f64::consts::SQRT_2;
        for i in 0..isp_len {
            let env = if i < 64 {
                0.5 * (1.0 - (PI * (i as f64) / 64.0).cos())
            } else if i >= isp_len - 64 {
                0.5 * (1.0 - (PI * ((isp_len - 1 - i) as f64) / 64.0).cos())
            } else {
                1.0
            };
            let s = env
                * scale
                * (std::f64::consts::FRAC_PI_2 * (i as f64) + std::f64::consts::FRAC_PI_4).sin();
            isp_buf.push(s);
            isp_buf.push(s);
        }
        let mut isp_analyzer = LoudnessAnalyzer::new(44_100, 2).unwrap();
        isp_analyzer.process_f64(&isp_buf);
        let isp_metrics = isp_analyzer.finish();
        assert!(
            isp_metrics.sample_peak_dbfs.abs() < 0.01,
            "expected 0.0 dBFS sample peak, got {}",
            isp_metrics.sample_peak_dbfs
        );
        assert!(
            (isp_metrics.true_peak_dbtp - 3.01).abs() < 0.1,
            "expected +3.01 dBTP inter-sample peak, got {}",
            isp_metrics.true_peak_dbtp
        );
        assert!(isp_metrics.intersample_overs > 0);
        assert_eq!(isp_metrics.clipped_samples, 0);

        // 3. Official DR14: 4 x 3-second blocks where top 20% block has AES-17 RMS -14 dB
        //    relative to the 2nd-highest block peak (peak = 1.0, sine amp = 10^(-14/20)).
        let block_frames = (sr * 3) as usize;
        let top_amp = 10.0_f64.powf(-14.0 / 20.0); // AES-17 RMS = top_amp -> -14 dB vs 1.0 peak!
        let quiet_amp = 10.0_f64.powf(-22.0 / 20.0);
        let mut dr_buf = vec![0.0_f64; block_frames * 5 * 2];
        for b in 0..5 {
            let amp = if b == 0 { top_amp } else { quiet_amp };
            for i in 0..block_frames {
                let idx = b * block_frames + i;
                let s = amp * (TAU * 440.0 * (i as f64) / f64::from(sr)).sin();
                dr_buf[idx * 2] = s;
                dr_buf[idx * 2 + 1] = s;
            }
            // Inject 1.0 peak transients in 2 blocks so 2nd-highest block peak is 1.0.
            if b < 2 {
                let peak_idx = b * block_frames + 1000;
                dr_buf[peak_idx * 2] = 1.0;
                dr_buf[peak_idx * 2 + 1] = 1.0;
            }
        }
        let mut dr_analyzer = LoudnessAnalyzer::new(sr, 2).unwrap();
        dr_analyzer.process_f64(&dr_buf);
        let dr_metrics = dr_analyzer.finish();
        assert_eq!(dr_metrics.official_dr, Some(14));
    }

    #[test]
    fn loudness_analyzer_keeps_metrics_finite_on_extreme_f64_samples() {
        let mut analyzer = LoudnessAnalyzer::new(48_000, 2).unwrap();
        let mut extreme = Vec::with_capacity(48_000 * 2);
        for i in 0..48_000 {
            extreme.push(if i % 2 == 0 { 1.0e200 } else { -1.0e200 });
            extreme.push(0.5e200);
        }
        analyzer.process_f64(&extreme);
        let metrics = analyzer.finish();
        assert!(metrics.sample_peak_dbfs.is_finite());
        assert!(metrics.true_peak_dbtp.is_finite());
        assert!(metrics.integrated_lufs.is_some_and(f32::is_finite));
        if let Some(lra) = metrics.loudness_range_lu {
            assert!(lra.is_finite());
        }
    }
}
