//! Zero-allocation interleaved `f64` channel layout conversion (ITU-R BS.775-1 downmix & upmix).

use std::f64::consts::FRAC_1_SQRT_2;

use rv_core::{MultichannelOutputPolicy, StereoMatrixConfig};

use crate::eq::{DspError, sanitize_f64, sanitize_output_f64};

/// Maximum channel count stored inline in DSP stages without heap allocation.
pub const INLINE_CHANNELS: usize = 8;

/// Zero-allocation interleaved channel matrix converter.
///
/// - `in == out`: identity copy (zero arithmetic).
/// - `1 -> 2`: duplicates mono identically to L/R.
/// - `3..=8 -> 2`: power-normalized ITU-R BS.775-1 downmix excluding LFE (preserves Center equally on L/R).
/// - `2 -> N`: maps `Ch0/Ch1` and zeroes `Ch2..N`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelMixer {
    in_channels: u16,
    out_channels: u16,
    policy: MultichannelOutputPolicy,
}

impl ChannelMixer {
    /// Creates a channel mixer for `in_channels -> out_channels` using
    /// [`MultichannelOutputPolicy::AutoDownmixToDevice`].
    pub fn new(in_channels: u16, out_channels: u16) -> Result<Self, DspError> {
        Self::with_policy(
            in_channels,
            out_channels,
            MultichannelOutputPolicy::AutoDownmixToDevice,
        )
    }

    /// Creates a channel mixer with an explicit multichannel output routing policy.
    pub fn with_policy(
        source_channels: u16,
        target_channels: u16,
        policy: MultichannelOutputPolicy,
    ) -> Result<Self, DspError> {
        if source_channels == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        if target_channels == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        Ok(Self {
            in_channels: source_channels,
            out_channels: target_channels,
            policy,
        })
    }

    /// Input channel count.
    #[inline]
    pub const fn in_channels(&self) -> u16 {
        self.in_channels
    }

    /// Output channel stride.
    #[inline]
    pub const fn out_channels(&self) -> u16 {
        self.out_channels
    }

    /// Effective active output channels (e.g. `2` when [`MultichannelOutputPolicy::AlwaysStereoDownmix`]
    /// folds `> 2` source channels into stereo inside a multichannel output device buffer).
    #[inline]
    pub const fn active_output_channels(&self) -> u16 {
        match self.policy {
            MultichannelOutputPolicy::AlwaysStereoDownmix
                if self.in_channels > 2 && self.out_channels >= 2 =>
            {
                2
            }
            _ => self.out_channels,
        }
    }

    /// Configured multichannel routing policy.
    #[inline]
    pub const fn policy(&self) -> MultichannelOutputPolicy {
        self.policy
    }

    /// Returns `true` when input and output channel counts match and no stereo downmix occurs.
    #[inline]
    pub const fn is_identity(&self) -> bool {
        self.in_channels == self.out_channels
            && !matches!(
                self.policy,
                MultichannelOutputPolicy::AlwaysStereoDownmix if self.in_channels > 2
            )
    }

    /// Mixes whole interleaved frames from `src` into `dst`.
    ///
    /// Returns the number of output frames written. Performs zero heap allocations.
    pub fn process_interleaved(&self, src: &[f64], dst: &mut [f64]) -> usize {
        let in_ch = usize::from(self.in_channels);
        let out_ch = usize::from(self.out_channels);
        let frames = (src.len() / in_ch).min(dst.len() / out_ch);
        if frames == 0 {
            return 0;
        }
        let src = &src[..frames * in_ch];
        let dst = &mut dst[..frames * out_ch];

        if self.policy == MultichannelOutputPolicy::AlwaysStereoDownmix && in_ch > 2 {
            if out_ch == 1 {
                for (d, s) in dst.iter_mut().zip(src.chunks_exact(in_ch)) {
                    let (l, r) = downmix_bs775_to_stereo(s);
                    *d = 0.5 * (l + r);
                }
            } else {
                for (d, s) in dst.chunks_exact_mut(out_ch).zip(src.chunks_exact(in_ch)) {
                    let (l, r) = downmix_bs775_to_stereo(s);
                    d[0] = l;
                    d[1] = r;
                    if out_ch > 2 {
                        d[2..].fill(0.0);
                    }
                }
            }
            return frames;
        }

        if in_ch == out_ch {
            dst.copy_from_slice(src);
            return frames;
        }

        if self.policy == MultichannelOutputPolicy::MultichannelPassthrough && in_ch > 2 {
            let copy_ch = in_ch.min(out_ch);
            for (d, s) in dst.chunks_exact_mut(out_ch).zip(src.chunks_exact(in_ch)) {
                d[..copy_ch].copy_from_slice(&s[..copy_ch]);
                if out_ch > copy_ch {
                    d[copy_ch..].fill(0.0);
                }
            }
            return frames;
        }

        match (in_ch, out_ch) {
            (1, 2) => {
                let (dst_frames, _) = dst.as_chunks_mut::<2>();
                for (d, &m) in dst_frames.iter_mut().zip(src.iter()) {
                    d[0] = m;
                    d[1] = m;
                }
            }
            (1, _) => {
                for (d, &m) in dst.chunks_exact_mut(out_ch).zip(src.iter()) {
                    d.fill(0.0);
                    d[0] = m;
                    if out_ch > 1 {
                        d[1] = m;
                    }
                }
            }
            (2, 1) => {
                let (src_frames, _) = src.as_chunks::<2>();
                for (d, s) in dst.iter_mut().zip(src_frames.iter()) {
                    *d = 0.5 * (s[0] + s[1]);
                }
            }
            (2, _) => {
                let (src_frames, _) = src.as_chunks::<2>();
                for (d, s) in dst.chunks_exact_mut(out_ch).zip(src_frames.iter()) {
                    d.fill(0.0);
                    d[0] = s[0];
                    d[1] = s[1];
                }
            }
            (3..=8, 2) => {
                let (dst_frames, _) = dst.as_chunks_mut::<2>();
                for (d, s) in dst_frames.iter_mut().zip(src.chunks_exact(in_ch)) {
                    let (l, r) = downmix_bs775_to_stereo(s);
                    d[0] = l;
                    d[1] = r;
                }
            }
            (3..=8, 1) => {
                for (d, s) in dst.iter_mut().zip(src.chunks_exact(in_ch)) {
                    let (l, r) = downmix_bs775_to_stereo(s);
                    *d = 0.5 * (l + r);
                }
            }
            _ => {
                let copy_ch = in_ch.min(out_ch);
                for (d, s) in dst.chunks_exact_mut(out_ch).zip(src.chunks_exact(in_ch)) {
                    d[..copy_ch].copy_from_slice(&s[..copy_ch]);
                    if out_ch > copy_ch {
                        d[copy_ch..].fill(0.0);
                    }
                }
            }
        }
        frames
    }
}

/// Power-normalized ITU-R BS.775-1 downmix for `3..=8` channels (SMPTE/WAV/FLAC order),
/// excluding LFE (`s[3]` when `s.len() >= 6`).
#[inline]
fn downmix_bs775_to_stereo(s: &[f64]) -> (f64, f64) {
    let k = FRAC_1_SQRT_2;
    match s.len() {
        // 3.0: L, R, C
        3 => {
            const NORM_3: f64 = 0.816_496_580_927_726; // 1 / sqrt(1 + 0.5)
            let c = k * s[2];
            (NORM_3 * (s[0] + c), NORM_3 * (s[1] + c))
        }
        // 4.0: L, R, SL, SR
        4 => {
            const NORM_4: f64 = 0.816_496_580_927_726; // 1 / sqrt(1 + 0.5)
            (NORM_4 * (s[0] + k * s[2]), NORM_4 * (s[1] + k * s[3]))
        }
        // 5.0: L, R, C, SL, SR
        5 => {
            let c = k * s[2];
            (k * (s[0] + c + k * s[3]), k * (s[1] + c + k * s[4]))
        }
        // 5.1: L, R, C, LFE (ignored), SL, SR
        6 => {
            let c = k * s[2];
            (k * (s[0] + c + k * s[4]), k * (s[1] + c + k * s[5]))
        }
        // 6.1: L, R, C, LFE (ignored), BC, SL, SR
        7 => {
            const NORM_7: f64 = 2.0 / 3.0; // 1 / sqrt(1 + 0.5 + 0.25 + 0.5)
            let c = k * s[2];
            let bc = 0.5 * s[4];
            (
                NORM_7 * (s[0] + c + bc + k * s[5]),
                NORM_7 * (s[1] + c + bc + k * s[6]),
            )
        }
        // 7.1: L, R, C, LFE (ignored), BL, BR, SL, SR
        8 => {
            const NORM_8: f64 = 0.632_455_532_033_675_9; // 1 / sqrt(1 + 0.5 + 0.5 + 0.5)
            let c = k * s[2];
            (
                NORM_8 * (s[0] + c + k * s[4] + k * s[6]),
                NORM_8 * (s[1] + c + k * s[5] + k * s[7]),
            )
        }
        _ => (s[0], s[1]),
    }
}

/// `#09 立体声与声道矩阵` zero-allocation 64-bit processor (`balance_percent` `-100..=+100`,
/// `width_percent` `0..=150` M/S, `swap_lr`, `mono_fold`, independent `invert_left` & `invert_right`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StereoMatrixProcessor {
    channels: usize,
    config: StereoMatrixConfig,
    left_balance_gain: f64,
    right_balance_gain: f64,
    width_factor: f64,
}

impl StereoMatrixProcessor {
    /// Creates a new [`StereoMatrixProcessor`] for `channels` and `config`.
    pub fn new(channels: u16, config: StereoMatrixConfig) -> Result<Self, DspError> {
        let ch = usize::from(channels);
        if ch == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        let mut proc = Self {
            channels: ch,
            config,
            left_balance_gain: 1.0,
            right_balance_gain: 1.0,
            width_factor: 1.0,
        };
        proc.update_config(config);
        Ok(proc)
    }

    /// Updates matrix parameters with zero heap allocations.
    pub fn update_config(&mut self, config: StereoMatrixConfig) {
        self.config = config;
        let bal = f64::from(config.balance_percent.clamp(-100, 100)) / 100.0;
        self.left_balance_gain = if bal > 0.0 { 1.0 - bal } else { 1.0 };
        self.right_balance_gain = if bal < 0.0 { 1.0 + bal } else { 1.0 };
        self.width_factor = f64::from(config.width_percent.min(150)) / 100.0;
    }

    #[inline]
    pub const fn config(&self) -> StereoMatrixConfig {
        self.config
    }

    #[inline]
    pub const fn is_identity(&self) -> bool {
        self.config.balance_percent == 0
            && self.config.width_percent == 100
            && !self.config.swap_lr
            && !self.config.mono_fold
            && !self.config.invert_left
            && !self.config.invert_right
    }

    pub fn reset(&mut self) {}

    /// Processes interleaved `f64` PCM frames in place with zero heap allocations.
    pub fn process_inplace_f64(&mut self, samples: &mut [f64]) {
        if samples.is_empty() || self.is_identity() {
            return;
        }
        let ch = self.channels;
        if ch == 1 {
            if self.config.invert_left {
                for s in samples.iter_mut() {
                    *s = sanitize_output_f64(-sanitize_f64(*s));
                }
            }
            return;
        }

        let aligned = (samples.len() / ch) * ch;
        let swap_lr = self.config.swap_lr;
        let mono_fold = self.config.mono_fold || self.config.width_percent == 0;
        let apply_width = !mono_fold && self.config.width_percent != 100;
        let w = self.width_factor;
        let gl = self.left_balance_gain;
        let gr = self.right_balance_gain;
        let sign_l = if self.config.invert_left { -1.0 } else { 1.0 };
        let sign_r = if self.config.invert_right { -1.0 } else { 1.0 };

        for frame in samples[..aligned].chunks_exact_mut(ch) {
            let mut l = sanitize_f64(frame[0]);
            let mut r = sanitize_f64(frame[1]);
            if swap_lr {
                std::mem::swap(&mut l, &mut r);
            }
            if mono_fold {
                let mid = 0.5 * (l + r);
                l = mid;
                r = mid;
            } else if apply_width {
                let mid = 0.5 * (l + r);
                let side = 0.5 * (l - r) * w;
                l = mid + side;
                r = mid - side;
            }
            l = (l * gl) * sign_l;
            r = (r * gr) * sign_r;
            frame[0] = sanitize_output_f64(l);
            frame[1] = sanitize_output_f64(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

    use super::*;

    #[test]
    fn validates_zero_channels_and_identity() {
        assert!(matches!(
            ChannelMixer::new(0, 2),
            Err(DspError::InvalidChannels(0))
        ));
        assert!(matches!(
            ChannelMixer::new(2, 0),
            Err(DspError::InvalidChannels(0))
        ));
        assert!(ChannelMixer::new(2, 2).unwrap().is_identity());
        assert!(!ChannelMixer::new(6, 2).unwrap().is_identity());
    }

    #[test]
    fn mono_to_stereo_and_stereo_to_multichannel_and_5_1_downmix_zero_alloc() {
        let mono_to_stereo = ChannelMixer::new(1, 2).unwrap();
        let mono_in = [0.25, -0.75, 0.5];
        let mut stereo_out = [0.0; 6];

        let six_to_two = ChannelMixer::new(6, 2).unwrap();
        // Frame 0: Center-only 1.0; Frame 1: LFE-only 1.0.
        let five_one_in = [
            0.0, 0.0, 1.0, 0.0, 0.0, 0.0, // C = 1.0
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, // LFE = 1.0
        ];
        let mut five_one_out = [99.0; 4];

        let stereo_to_8 = ChannelMixer::new(2, 8).unwrap();
        let stereo_in = [0.4, -0.6];
        let mut eight_out = [99.0; 8];

        reset_violation_count();
        assert_no_alloc(|| {
            assert_eq!(
                mono_to_stereo.process_interleaved(&mono_in, &mut stereo_out),
                3
            );
            assert_eq!(
                six_to_two.process_interleaved(&five_one_in, &mut five_one_out),
                2
            );
            assert_eq!(
                stereo_to_8.process_interleaved(&stereo_in, &mut eight_out),
                1
            );
        });
        assert_eq!(violation_count(), 0);

        assert_eq!(stereo_out, [0.25, 0.25, -0.75, -0.75, 0.5, 0.5]);

        // Center maps equally to L and R with amplitude > 0.3; LFE is excluded.
        assert!((five_one_out[0] - five_one_out[1]).abs() < 1.0e-12);
        assert!(five_one_out[0] > 0.3);
        assert_eq!(five_one_out[2], 0.0);
        assert_eq!(five_one_out[3], 0.0);

        // Stereo -> 8 places L/R on Ch0/Ch1 and zeroes Ch2..Ch8.
        assert_eq!(eight_out[0], 0.4);
        assert_eq!(eight_out[1], -0.6);
        assert!(eight_out[2..].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn multichannel_policy_honors_always_stereo_and_passthrough() {
        let always_stereo =
            ChannelMixer::with_policy(6, 6, MultichannelOutputPolicy::AlwaysStereoDownmix).unwrap();
        assert!(!always_stereo.is_identity());
        assert_eq!(always_stereo.out_channels(), 6);
        assert_eq!(always_stereo.active_output_channels(), 2);

        let auto_6_to_6 =
            ChannelMixer::with_policy(6, 6, MultichannelOutputPolicy::AutoDownmixToDevice).unwrap();
        assert!(auto_6_to_6.is_identity());
        assert_eq!(auto_6_to_6.active_output_channels(), 6);

        let passthrough =
            ChannelMixer::with_policy(6, 6, MultichannelOutputPolicy::MultichannelPassthrough)
                .unwrap();
        assert!(passthrough.is_identity());
        assert_eq!(passthrough.active_output_channels(), 6);

        let passthrough_6_to_2 =
            ChannelMixer::with_policy(6, 2, MultichannelOutputPolicy::MultichannelPassthrough)
                .unwrap();
        assert!(!passthrough_6_to_2.is_identity());
        assert_eq!(passthrough_6_to_2.active_output_channels(), 2);

        // 5.1 input: L=0.2, R=-0.1, C=0.8, LFE=0.9 (excluded by BS.775), SL=0.4, SR=-0.4
        let five_one_in = [0.2, -0.1, 0.8, 0.9, 0.4, -0.4];
        let mut out_always_stereo = [99.0; 6];
        let mut out_auto = [0.0; 6];
        let mut out_passthrough = [0.0; 6];
        let mut out_passthrough_2ch = [0.0; 2];

        reset_violation_count();
        assert_no_alloc(|| {
            assert_eq!(
                always_stereo.process_interleaved(&five_one_in, &mut out_always_stereo),
                1
            );
            assert_eq!(
                auto_6_to_6.process_interleaved(&five_one_in, &mut out_auto),
                1
            );
            assert_eq!(
                passthrough.process_interleaved(&five_one_in, &mut out_passthrough),
                1
            );
            assert_eq!(
                passthrough_6_to_2.process_interleaved(&five_one_in, &mut out_passthrough_2ch),
                1
            );
        });
        assert_eq!(violation_count(), 0);

        let (expected_l, expected_r) = downmix_bs775_to_stereo(&five_one_in);
        assert!((out_always_stereo[0] - expected_l).abs() < 1.0e-14);
        assert!((out_always_stereo[1] - expected_r).abs() < 1.0e-14);
        assert_eq!(&out_always_stereo[2..], &[0.0, 0.0, 0.0, 0.0]);

        assert_eq!(out_auto, five_one_in);
        assert_eq!(out_passthrough, five_one_in);
        assert_eq!(out_passthrough_2ch, [0.2, -0.1]);
    }
}
