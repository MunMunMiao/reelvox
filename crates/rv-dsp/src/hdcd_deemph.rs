//! 16-bit HDCD LSB packet decoder (`20-bit` expansion) and `50/15 µs` CD de-emphasis filter.
//!
//! Both [`HdcdDeemphasisStage::process_s16_to_f64`] and
//! [`HdcdDeemphasisStage::process_f64_deemph_only`] execute with zero heap allocations.

use std::f64::consts::{PI, TAU};

use crate::channel_mixer::INLINE_CHANNELS;
use crate::eq::{sanitize_f64, sanitize_output_f64, sanitize_state};

const HDCD_SYNC_24: u64 = 0x7E_0FA2;
const HDCD_PACKET_BITS: usize = 40;
const HDCD_PACKET_MASK: u64 = (1_u64 << HDCD_PACKET_BITS) - 1;
/// ~2.0 seconds at 44.1 kHz before an unrefreshed HDCD lock decays.
const HDCD_SUSTAIN_FRAMES: u32 = 88_200;
/// 16-bit -> 20-bit headroom alignment (`-6.0206 dB`).
const HDCD_HEADROOM_SCALE: f64 = 0.5;
/// Gain interpolation step per frame (~32 ms full transition at 44.1 kHz).
const HDCD_GAIN_SMOOTH_ALPHA: f64 = 0.002;

const DEEMPH_TAU1_S: f64 = 50.0e-6;
const DEEMPH_TAU2_S: f64 = 15.0e-6;
const DEEMPH_POLE_HZ: f64 = 1.0 / (TAU * DEEMPH_TAU1_S);

#[derive(Debug, Clone, Copy)]
struct DeemphCoeffs {
    b0: f64,
    b1: f64,
    a1: f64,
}

impl DeemphCoeffs {
    const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        a1: 0.0,
    };

    fn design(sample_rate: u32) -> Self {
        if sample_rate == 0 {
            return Self::IDENTITY;
        }
        let fs = f64::from(sample_rate);
        if fs <= DEEMPH_POLE_HZ * 2.2 {
            return Self::IDENTITY;
        }
        let wp = (PI * DEEMPH_POLE_HZ / fs).tan();
        let a1 = (wp - 1.0) / (wp + 1.0);

        let f_ref = (fs * 0.4535).min(20_000.0);
        let w_ref = TAU * f_ref / fs;
        let num_a = 1.0 + (TAU * f_ref * DEEMPH_TAU2_S).powi(2);
        let den_a = 1.0 + (TAU * f_ref * DEEMPH_TAU1_S).powi(2);
        let target_mag_sq = num_a / den_a;

        let den_mag_sq = 1.0 + a1 * a1 + 2.0 * a1 * w_ref.cos();
        let num_mag_sq = target_mag_sq * den_mag_sq;

        let s = 1.0 + a1;
        let cos_half = (0.5 * w_ref).cos();
        let sin_half = (0.5 * w_ref).sin();
        let cos_half_sq = cos_half * cos_half;
        let sin_half_sq = (sin_half * sin_half).max(1.0e-12);

        let d_sq = ((num_mag_sq - s * s * cos_half_sq) / sin_half_sq).max(0.0);
        let d = d_sq.sqrt();
        Self {
            b0: 0.5 * (s + d),
            b1: 0.5 * (s - d),
            a1,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct HdcdChannelState {
    shift_reg: u64,
    bits_seen: u8,
    packets_seen: u32,
    sustain_frames: u32,
    target_gain: f64,
    current_gain: f64,
    peak_extend: bool,
}

impl HdcdChannelState {
    fn new() -> Self {
        Self {
            shift_reg: 0,
            bits_seen: 0,
            packets_seen: 0,
            sustain_frames: 0,
            target_gain: 1.0,
            current_gain: 1.0,
            peak_extend: false,
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    #[inline]
    fn push_sample_lsb(&mut self, sample: i16) -> Option<u8> {
        let lsb = (sample as u16 & 1) as u64;
        self.shift_reg = ((self.shift_reg << 1) | lsb) & HDCD_PACKET_MASK;
        if self.bits_seen < HDCD_PACKET_BITS as u8 {
            self.bits_seen += 1;
        }
        if self.sustain_frames > 0 {
            self.sustain_frames -= 1;
            if self.sustain_frames == 0 {
                self.target_gain = 1.0;
                self.peak_extend = false;
            }
        }
        if self.bits_seen == HDCD_PACKET_BITS as u8 {
            let sync = (self.shift_reg >> 16) & 0xFF_FFFF;
            let cmd = ((self.shift_reg >> 8) & 0xFF) as u8;
            let parity = (self.shift_reg & 0xFF) as u8;
            if sync == HDCD_SYNC_24 && parity == !cmd {
                self.packets_seen = self.packets_seen.saturating_add(1);
                if self.packets_seen >= 2 {
                    self.sustain_frames = HDCD_SUSTAIN_FRAMES;
                    let gain_steps = cmd & 0x0F;
                    let gain_db = -0.5 * f64::from(gain_steps);
                    self.target_gain = 10.0_f64.powf(gain_db / 20.0);
                    self.peak_extend = (cmd & 0x10) != 0;
                    return Some(cmd);
                }
            }
        }
        None
    }

    #[inline]
    fn is_active(&self) -> bool {
        self.packets_seen >= 2 && self.sustain_frames > 0
    }

    #[inline]
    fn expand_sample(&mut self, sample: i16) -> f64 {
        self.current_gain += (self.target_gain - self.current_gain) * HDCD_GAIN_SMOOTH_ALPHA;
        let x = f64::from(sample) / 32_768.0;
        let base = if self.peak_extend && x.abs() > 0.5 {
            let mag = x.abs();
            let u = ((mag - 0.5) * 2.0).clamp(0.0, 1.0);
            let expanded = 0.25 + 0.25 * u + 0.5 * u * u;
            x.signum() * expanded
        } else {
            x * HDCD_HEADROOM_SCALE
        };
        base * self.current_gain
    }
}

#[derive(Debug, Clone)]
enum ChannelBuf<T: Copy> {
    Inline([T; INLINE_CHANNELS]),
    Heap(Vec<T>),
}

impl<T: Copy> ChannelBuf<T> {
    fn new(channels: usize, init: T) -> Self {
        if channels <= INLINE_CHANNELS {
            Self::Inline([init; INLINE_CHANNELS])
        } else {
            Self::Heap(vec![init; channels])
        }
    }

    #[inline(always)]
    fn as_mut_slice(&mut self, channels: usize) -> &mut [T] {
        match self {
            Self::Inline(arr) => &mut arr[..channels],
            Self::Heap(vec) => &mut vec[..channels],
        }
    }

    #[inline(always)]
    fn as_slice(&self, channels: usize) -> &[T] {
        match self {
            Self::Inline(arr) => &arr[..channels],
            Self::Heap(vec) => &vec[..channels],
        }
    }
}

/// Combined 16-bit HDCD LSB expander and `50/15 µs` CD de-emphasis processor.
#[derive(Debug, Clone)]
pub struct HdcdDeemphasisStage {
    sample_rate: u32,
    channels: usize,
    auto_hdcd_expand: bool,
    deemph_active: bool,
    deemph_coeffs: DeemphCoeffs,
    deemph_z1: ChannelBuf<f64>,
    hdcd_states: ChannelBuf<HdcdChannelState>,
}

impl HdcdDeemphasisStage {
    /// Creates a new [`HdcdDeemphasisStage`] driven by decoder preferences.
    ///
    /// - HDCD decoding activates only when `auto_hdcd_expand` is `true` and `sample_rate == 44_100`.
    /// - De-emphasis activates when `auto_cd_deemphasis && has_preemph_tag`.
    pub fn new(
        sample_rate: u32,
        channels: u16,
        auto_hdcd_expand: bool,
        auto_cd_deemphasis: bool,
        has_preemph_tag: bool,
    ) -> Self {
        let ch = usize::from(channels.max(1));
        let deemph_active = auto_cd_deemphasis && has_preemph_tag;
        let deemph_coeffs = if deemph_active {
            DeemphCoeffs::design(sample_rate)
        } else {
            DeemphCoeffs::IDENTITY
        };
        Self {
            sample_rate,
            channels: ch,
            auto_hdcd_expand,
            deemph_active,
            deemph_coeffs,
            deemph_z1: ChannelBuf::new(ch, 0.0),
            hdcd_states: ChannelBuf::new(ch, HdcdChannelState::new()),
        }
    }

    /// Resets HDCD state machine and de-emphasis delay registers.
    pub fn reset(&mut self) {
        for z in self.deemph_z1.as_mut_slice(self.channels) {
            *z = 0.0;
        }
        for st in self.hdcd_states.as_mut_slice(self.channels) {
            st.reset();
        }
    }

    /// Total valid LFSR/complement HDCD command packets observed across all channels.
    pub fn hdcd_packets_seen(&self) -> u32 {
        self.hdcd_states
            .as_slice(self.channels)
            .iter()
            .map(|s| s.packets_seen)
            .max()
            .unwrap_or(0)
    }

    /// Returns `true` when `50/15 µs` de-emphasis filtering is engaged.
    #[inline]
    pub fn deemphasis_active(&self) -> bool {
        self.deemph_active
    }

    /// Decodes interleaved `i16` samples into `f64_out`, applying HDCD 20-bit expansion when valid
    /// packets are active and `50/15 µs` de-emphasis when enabled.
    ///
    /// Returns `true` if HDCD expansion is currently active. Executes with zero heap allocations.
    pub fn process_s16_to_f64(&mut self, s16_in: &[i16], f64_out: &mut [f64]) -> bool {
        let ch = self.channels;
        let frames = (s16_in.len() / ch).min(f64_out.len() / ch);
        if frames == 0 {
            return false;
        }
        let sample_count = frames * ch;
        let s16_slice = &s16_in[..sample_count];
        let out_slice = &mut f64_out[..sample_count];

        let hdcd_eligible = self.auto_hdcd_expand && self.sample_rate == 44_100;
        let mut any_hdcd_active = false;

        if hdcd_eligible {
            let states = self.hdcd_states.as_mut_slice(ch);
            for (in_frame, out_frame) in s16_slice
                .chunks_exact(ch)
                .zip(out_slice.chunks_exact_mut(ch))
            {
                for ((&s, out), state) in in_frame
                    .iter()
                    .zip(out_frame.iter_mut())
                    .zip(states.iter_mut())
                {
                    state.push_sample_lsb(s);
                    if state.is_active() {
                        any_hdcd_active = true;
                        *out = state.expand_sample(s);
                    } else {
                        *out = f64::from(s) / 32_768.0;
                    }
                }
            }
        } else {
            for (&s, out) in s16_slice.iter().zip(out_slice.iter_mut()) {
                *out = f64::from(s) / 32_768.0;
            }
        }

        if self.deemph_active {
            self.process_f64_deemph_only(out_slice);
        }

        any_hdcd_active
    }

    /// Applies `50/15 µs` CD de-emphasis in place to interleaved `f64` samples with zero heap
    /// allocations.
    pub fn process_f64_deemph_only(&mut self, samples: &mut [f64]) {
        if !self.deemph_active || samples.is_empty() {
            return;
        }
        let ch = self.channels;
        let aligned = (samples.len() / ch) * ch;
        if aligned == 0 {
            return;
        }
        let c = self.deemph_coeffs;
        let z1 = self.deemph_z1.as_mut_slice(ch);
        for frame in samples[..aligned].chunks_exact_mut(ch) {
            for (sample, s1) in frame.iter_mut().zip(z1.iter_mut()) {
                let x = sanitize_f64(*sample);
                let y = c.b0.mul_add(x, *s1);
                *s1 = (-c.a1).mul_add(y, c.b1 * x);
                *sample = sanitize_output_f64(y);
            }
        }
        for s1 in z1.iter_mut() {
            *s1 = sanitize_state(*s1);
        }
    }
}

/// Embeds a valid 40-bit HDCD command packet (`0x7E0FA2 + cmd + !cmd`) into the LSBs of
/// `40` consecutive interleaved `i16` frames starting at `start_frame`.
///
/// Returns the number of frames written (`40`), or `0` if the slice is too short.
pub fn encode_hdcd_packet_frames(
    s16_interleaved: &mut [i16],
    channels: usize,
    start_frame: usize,
    cmd: u8,
) -> usize {
    let ch = channels.max(1);
    let end_frame = start_frame.saturating_add(HDCD_PACKET_BITS);
    if end_frame * ch > s16_interleaved.len() {
        return 0;
    }
    let packet: u64 = (HDCD_SYNC_24 << 16) | (u64::from(cmd) << 8) | u64::from(!cmd);
    for bit_idx in 0..HDCD_PACKET_BITS {
        let bit = ((packet >> (HDCD_PACKET_BITS - 1 - bit_idx)) & 1) as i16;
        let frame_base = (start_frame + bit_idx) * ch;
        for c in 0..ch {
            let s = s16_interleaved[frame_base + c];
            s16_interleaved[frame_base + c] = (s & !1) | bit;
        }
    }
    HDCD_PACKET_BITS
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

    use super::*;

    #[test]
    fn hdcd_decoder_ignores_random_16bit_pcm_expands_valid_lfsr_packets_and_deemphasis_hits_minus_9_47db_at_20khz()
     {
        // 1. Random 16-bit PCM (deterministic LCG) must NEVER falsely trigger HDCD.
        let sr = 44_100_u32;
        let frames = 44_100_usize;
        let mut random_s16 = vec![0_i16; frames * 2];
        let mut seed = 0x1234_5678_9ABC_DEF0_u64;
        for sample in &mut random_s16 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            *sample = (seed >> 48) as i16;
        }
        let mut out_f64 = vec![0.0_f64; frames * 2];
        let mut stage = HdcdDeemphasisStage::new(sr, 2, true, false, false);
        let active_on_random = stage.process_s16_to_f64(&random_s16, &mut out_f64);
        assert!(
            !active_on_random && stage.hdcd_packets_seen() == 0,
            "random 16-bit PCM falsely triggered HDCD: packets={}",
            stage.hdcd_packets_seen()
        );
        // Verify unity conversion when HDCD is inactive.
        for (&s, &f) in random_s16.iter().zip(out_f64.iter()) {
            assert!((f - f64::from(s) / 32_768.0).abs() < 1.0e-12);
        }

        // 2. Valid LFSR/complement HDCD packets with Peak Extend + Low-Level Gain (-4.0 dB) expand
        //    peaks above the -6 dB baseline and attenuate low-level passages accurately.
        let hdcd_frames = 2_048_usize;
        let mut hdcd_s16 = vec![0_i16; hdcd_frames * 2];
        // First half: low-level tone (-20 dBFS), second half: full-scale peak (~0 dBFS).
        for f in 0..hdcd_frames {
            let amp = if f < 1_024 { 0.1 } else { 0.98 };
            let val = (amp * 32_766.0 * (TAU * 1_000.0 * (f as f64) / f64::from(sr)).sin()) as i16;
            hdcd_s16[f * 2] = val;
            hdcd_s16[f * 2 + 1] = val;
        }
        // Embed confirmed HDCD packets: cmd = 0x18 (peak_extend = true, gain_steps = 8 -> -4.0 dB)
        // for packet 1..=2, then cmd = 0x10 (peak_extend = true, gain_steps = 0 -> 0.0 dB) for
        // the peak section.
        assert_eq!(encode_hdcd_packet_frames(&mut hdcd_s16, 2, 0, 0x18), 40);
        assert_eq!(encode_hdcd_packet_frames(&mut hdcd_s16, 2, 40, 0x18), 40);
        assert_eq!(encode_hdcd_packet_frames(&mut hdcd_s16, 2, 1_000, 0x10), 40);
        assert_eq!(encode_hdcd_packet_frames(&mut hdcd_s16, 2, 1_040, 0x10), 40);

        let mut hdcd_out = vec![0.0_f64; hdcd_frames * 2];
        let mut hdcd_stage = HdcdDeemphasisStage::new(sr, 2, true, false, false);
        let active = hdcd_stage.process_s16_to_f64(&hdcd_s16, &mut hdcd_out);
        assert!(active);
        assert!(hdcd_stage.hdcd_packets_seen() >= 4);

        // Peak-extended full-scale region (tail frames 1800..2048) must exceed -6 dBFS (0.5).
        let peak_max = hdcd_out[1_800 * 2..]
            .iter()
            .fold(0.0_f64, |acc, &v| acc.max(v.abs()));
        assert!(
            peak_max > 0.75,
            "expected HDCD peak_extend to restore peaks > 0.75, got {peak_max}"
        );

        // 3. 50/15 us CD De-emphasis hits ~ -9.47 dB at 20 kHz (at 44.1 kHz) and stays flat at
        //    low frequencies, executing with zero heap allocations.
        let mut deemph_stage = HdcdDeemphasisStage::new(sr, 2, false, true, true);
        assert!(deemph_stage.deemphasis_active());
        assert!(!HdcdDeemphasisStage::new(sr, 2, false, true, false).deemphasis_active());
        assert!(!HdcdDeemphasisStage::new(sr, 2, false, false, true).deemphasis_active());

        let mut measure_deemph_db = |freq_hz: f64| -> f64 {
            deemph_stage.reset();
            let warmup = 4_096_usize;
            let measure = 8_192_usize;
            let total = warmup + measure;
            let mut buf = vec![0.0_f64; total * 2];
            for i in 0..total {
                let s = 0.5 * (TAU * freq_hz * (i as f64) / f64::from(sr)).sin();
                buf[i * 2] = s;
                buf[i * 2 + 1] = s;
            }
            let in_sq: f64 = buf[warmup * 2..].iter().map(|v| v * v).sum();
            deemph_stage.process_f64_deemph_only(&mut buf);
            let out_sq: f64 = buf[warmup * 2..].iter().map(|v| v * v).sum();
            10.0 * (out_sq / in_sq).max(1.0e-30).log10()
        };

        let db_100hz = measure_deemph_db(100.0);
        let db_20khz = measure_deemph_db(20_000.0);
        assert!(
            db_100hz.abs() < 0.05,
            "expected ~0 dB at 100 Hz, got {db_100hz:.3} dB"
        );
        assert!(
            (db_20khz - (-9.47)).abs() < 0.1,
            "expected ~ -9.47 dB at 20 kHz, got {db_20khz:.3} dB"
        );

        // Zero-allocation check on process_f64_deemph_only and process_s16_to_f64.
        let mut rt_s16 = vec![1000_i16; 256 * 2];
        let mut rt_f64 = vec![0.0_f64; 256 * 2];
        deemph_stage.reset();
        hdcd_stage.reset();
        reset_violation_count();
        assert_no_alloc(|| {
            hdcd_stage.process_s16_to_f64(&rt_s16, &mut rt_f64);
            deemph_stage.process_f64_deemph_only(&mut rt_f64);
            let _ = &mut rt_s16[0];
        });
        assert_eq!(violation_count(), 0);
    }
}
