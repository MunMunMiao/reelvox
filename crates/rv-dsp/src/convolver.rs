//! Zero-allocation Uniformly Partitioned Overlap-Save (UPOLS) fast FFT FIR convolver (`f64`).
//!
//! Uses fixed `B = 1024`-frame partitions with `N = 2048`-point real-to-complex FFTs (`realfft`),
//! yielding **0 frames of algorithmic delay**, machine-precision (`< 1e-11`) linear convolution
//! equivalence, and zero heap allocations inside [`FirConvolver::process_inplace_f64`].

use std::sync::Arc;

use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use rustfft::num_complex::Complex;
use rv_core::MAX_CONVOLVER_IR_FRAMES;

use crate::eq::{DspError, db_to_linear_f64, sanitize_f64, sanitize_output_f64};

/// Fixed partition block size (in frames) for [`FirConvolver`].
pub const CONVOLVER_PARTITION_FRAMES: usize = 1024;
const CONVOLVER_FFT_SIZE: usize = CONVOLVER_PARTITION_FRAMES * 2;
const CONVOLVER_FREQ_BINS: usize = CONVOLVER_PARTITION_FRAMES + 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConvolverTopology {
    /// Single mono IR applied identically to all active audio channels.
    MonoBroadcast,
    /// Dual-mono stereo IR (`L -> L`, `R -> R`); any channels `>= 2` pass dry.
    StereoIndependent,
    /// True-Stereo 4-channel matrix `[LL, LR, RL, RR]` for 2-channel audio:
    /// `y_L = x_L * LL + x_R * RL`, `y_R = x_L * LR + x_R * RR`.
    TrueStereo4Ch,
}

/// Zero-allocation 64-bit `f64` Uniformly Partitioned Overlap-Save FIR convolver.
pub struct FirConvolver {
    topology: ConvolverTopology,
    ir_channels: u16,
    audio_channels: u16,
    active_channels: usize,
    ir_frames: usize,
    num_partitions: usize,
    wet: f64,
    dry: f64,
    r2c: Arc<dyn RealToComplex<f64>>,
    c2r: Arc<dyn ComplexToReal<f64>>,
    /// Pre-transformed IR partition spectra: `[ir_ch][partition][bin]`, scaled by `norm * gain / N`.
    ir_spectra: Vec<Complex<f64>>,
    /// Frequency-domain delay line: `[active_ch][slot][bin]`.
    fdl: Vec<Complex<f64>>,
    fdl_pos: usize,
    /// Previous `B` input frames per active channel: `[active_ch * B]`.
    prev_x: Vec<f64>,
    /// Current `B` input frames scratch per active channel: `[active_ch * B]`.
    cur_x: Vec<f64>,
    /// Dry input backup for wet/dry mixing: `[active_ch * B]`.
    dry_buf: Vec<f64>,
    /// Pre-allocated `2B` real FFT/IFFT buffer.
    time_buf: Vec<f64>,
    /// Pre-allocated complex accumulation buffers: `[active_ch * CONVOLVER_FREQ_BINS]`.
    accum_spectra: Vec<Complex<f64>>,
    r2c_scratch: Vec<Complex<f64>>,
    c2r_scratch: Vec<Complex<f64>>,
}

impl std::fmt::Debug for FirConvolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FirConvolver")
            .field("topology", &self.topology)
            .field("ir_channels", &self.ir_channels)
            .field("audio_channels", &self.audio_channels)
            .field("ir_frames", &self.ir_frames)
            .field("num_partitions", &self.num_partitions)
            .field("wet", &self.wet)
            .finish()
    }
}

impl FirConvolver {
    /// Constructs a new [`FirConvolver`] from an interleaved `f64` impulse response.
    ///
    /// Supported `ir_channels`:
    /// - `1`: broadcast to all `audio_channels`
    /// - `2`: independent stereo (`L -> L`, `R -> R`; `audio_channels >= 2`)
    /// - `4`: True-Stereo `[LL, LR, RL, RR]` cross-matrix (`audio_channels == 2`)
    ///
    /// Rejects IRs longer than [`MAX_CONVOLVER_IR_FRAMES`] (`524_288`) with
    /// [`DspError::ImpulseResponseTooLong`].
    pub fn new(
        ir_interleaved: &[f64],
        ir_channels: u16,
        audio_channels: u16,
        mix_percent: u8,
        auto_normalize: bool,
        gain_trim_db: f64,
    ) -> Result<Self, DspError> {
        if audio_channels == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        let topology = match ir_channels {
            1 => ConvolverTopology::MonoBroadcast,
            2 => {
                if audio_channels < 2 {
                    return Err(DspError::InvalidImpulseResponse(
                        "2-channel IR requires at least 2 audio channels",
                    ));
                }
                ConvolverTopology::StereoIndependent
            }
            4 => {
                if audio_channels != 2 {
                    return Err(DspError::InvalidImpulseResponse(
                        "4-channel True-Stereo IR requires 2-channel stereo audio",
                    ));
                }
                ConvolverTopology::TrueStereo4Ch
            }
            _ => {
                return Err(DspError::InvalidImpulseResponse(
                    "IR channel count must be 1, 2, or 4",
                ));
            }
        };
        if !gain_trim_db.is_finite() {
            return Err(DspError::InvalidImpulseResponse(
                "gain_trim_db must be finite",
            ));
        }

        let ir_ch = usize::from(ir_channels);
        if ir_interleaved.is_empty() || !ir_interleaved.len().is_multiple_of(ir_ch) {
            return Err(DspError::InvalidImpulseResponse(
                "IR length must be non-empty and aligned to ir_channels",
            ));
        }
        let ir_frames = ir_interleaved.len() / ir_ch;
        if ir_frames > MAX_CONVOLVER_IR_FRAMES {
            return Err(DspError::ImpulseResponseTooLong {
                frames: ir_frames,
                max: MAX_CONVOLVER_IR_FRAMES,
            });
        }
        if ir_interleaved.iter().any(|sample| !sample.is_finite()) {
            return Err(DspError::InvalidImpulseResponse(
                "IR contains NaN or infinite samples",
            ));
        }

        let norm_scale = if auto_normalize {
            let mut sum_sq = [0.0_f64; 4];
            for frame in ir_interleaved.chunks_exact(ir_ch) {
                for (c, &s) in frame.iter().enumerate() {
                    sum_sq[c] = s.mul_add(s, sum_sq[c]);
                }
            }
            let avg_energy = match ir_ch {
                1 => sum_sq[0],
                2 => 0.5 * (sum_sq[0] + sum_sq[1]),
                4 => 0.5 * (sum_sq[0] + sum_sq[1] + sum_sq[2] + sum_sq[3]),
                _ => 1.0,
            };
            if avg_energy > 1.0e-24 {
                1.0 / avg_energy.sqrt()
            } else {
                1.0
            }
        } else {
            1.0
        };

        let total_scale = norm_scale * db_to_linear_f64(gain_trim_db) / (CONVOLVER_FFT_SIZE as f64);
        let num_partitions = ir_frames.div_ceil(CONVOLVER_PARTITION_FRAMES);

        let mut planner = RealFftPlanner::<f64>::new();
        let r2c = planner.plan_fft_forward(CONVOLVER_FFT_SIZE);
        let c2r = planner.plan_fft_inverse(CONVOLVER_FFT_SIZE);

        let mut r2c_scratch = vec![Complex::new(0.0, 0.0); r2c.get_scratch_len()];
        let c2r_scratch = vec![Complex::new(0.0, 0.0); c2r.get_scratch_len()];

        let mut ir_spectra =
            vec![Complex::new(0.0, 0.0); ir_ch * num_partitions * CONVOLVER_FREQ_BINS];
        let mut time_buf = vec![0.0_f64; CONVOLVER_FFT_SIZE];

        for c in 0..ir_ch {
            for p in 0..num_partitions {
                time_buf.fill(0.0);
                let frame_start = p * CONVOLVER_PARTITION_FRAMES;
                let frame_end = (frame_start + CONVOLVER_PARTITION_FRAMES).min(ir_frames);
                for (local_idx, frame_idx) in (frame_start..frame_end).enumerate() {
                    time_buf[local_idx] = ir_interleaved[frame_idx * ir_ch + c] * total_scale;
                }
                let out_offset = (c * num_partitions + p) * CONVOLVER_FREQ_BINS;
                let out_slice = &mut ir_spectra[out_offset..out_offset + CONVOLVER_FREQ_BINS];
                let _ = r2c.process_with_scratch(&mut time_buf, out_slice, &mut r2c_scratch);
            }
        }
        time_buf.fill(0.0);

        let active_channels = match topology {
            ConvolverTopology::MonoBroadcast => usize::from(audio_channels),
            ConvolverTopology::StereoIndependent | ConvolverTopology::TrueStereo4Ch => 2,
        };
        let wet = f64::from(mix_percent.min(100)) / 100.0;
        let dry = 1.0 - wet;

        Ok(Self {
            topology,
            ir_channels,
            audio_channels,
            active_channels,
            ir_frames,
            num_partitions,
            wet,
            dry,
            r2c,
            c2r,
            ir_spectra,
            fdl: vec![
                Complex::new(0.0, 0.0);
                active_channels * num_partitions * CONVOLVER_FREQ_BINS
            ],
            fdl_pos: 0,
            prev_x: vec![0.0_f64; active_channels * CONVOLVER_PARTITION_FRAMES],
            cur_x: vec![0.0_f64; active_channels * CONVOLVER_PARTITION_FRAMES],
            dry_buf: vec![0.0_f64; active_channels * CONVOLVER_PARTITION_FRAMES],
            time_buf,
            accum_spectra: vec![Complex::new(0.0, 0.0); active_channels * CONVOLVER_FREQ_BINS],
            r2c_scratch,
            c2r_scratch,
        })
    }

    #[inline]
    pub const fn ir_channels(&self) -> u16 {
        self.ir_channels
    }

    #[inline]
    pub const fn audio_channels(&self) -> u16 {
        self.audio_channels
    }

    #[inline]
    pub const fn ir_frames(&self) -> usize {
        self.ir_frames
    }

    #[inline]
    pub const fn partitions(&self) -> usize {
        self.num_partitions
    }

    /// Clears all delay lines and overlap history back to silence. Zero heap allocations.
    pub fn reset(&mut self) {
        self.fdl.fill(Complex::new(0.0, 0.0));
        self.fdl_pos = 0;
        self.prev_x.fill(0.0);
        self.cur_x.fill(0.0);
        self.dry_buf.fill(0.0);
        self.time_buf.fill(0.0);
        self.accum_spectra.fill(Complex::new(0.0, 0.0));
    }

    /// Convolves interleaved `f64` PCM frames in place with **0-frame delay** and **zero heap
    /// allocations**.
    ///
    /// Full `1024`-frame chunks advance the Overlap-Save history seamlessly; any trailing `< 1024`-frame
    /// EOF tail is zero-padded in pre-allocated scratch, convolved in one pass, and written back in
    /// place over the valid tail frames.
    pub fn process_inplace_f64(&mut self, interleaved: &mut [f64]) {
        let total_ch = usize::from(self.audio_channels);
        let aligned = (interleaved.len() / total_ch) * total_ch;
        if aligned == 0 || self.wet == 0.0 {
            return;
        }
        let chunk_samples = CONVOLVER_PARTITION_FRAMES * total_ch;
        for chunk in interleaved[..aligned].chunks_mut(chunk_samples) {
            let block_frames = chunk.len() / total_ch;
            self.process_overlap_save_block(chunk, total_ch, block_frames);
        }
    }

    fn process_overlap_save_block(
        &mut self,
        block: &mut [f64],
        total_ch: usize,
        block_frames: usize,
    ) {
        let active_ch = self.active_channels;
        let num_p = self.num_partitions;
        let wet = self.wet;
        let dry = self.dry;

        // 1. Deinterleave input frames into cur_x (zero-padded for EOF tails < 1024) and save dry.
        for c in 0..active_ch {
            let cur_slice = &mut self.cur_x
                [c * CONVOLVER_PARTITION_FRAMES..(c + 1) * CONVOLVER_PARTITION_FRAMES];
            let dry_slice = &mut self.dry_buf
                [c * CONVOLVER_PARTITION_FRAMES..(c + 1) * CONVOLVER_PARTITION_FRAMES];
            for f in 0..block_frames {
                let s = sanitize_f64(block[f * total_ch + c]);
                cur_slice[f] = s;
                dry_slice[f] = s;
            }
            if block_frames < CONVOLVER_PARTITION_FRAMES {
                cur_slice[block_frames..CONVOLVER_PARTITION_FRAMES].fill(0.0);
                dry_slice[block_frames..CONVOLVER_PARTITION_FRAMES].fill(0.0);
            }
        }

        // 2. Compute forward R2C FFT of [prev_x | cur_x] into current FDL slot for each active channel.
        for c in 0..active_ch {
            let prev_slice =
                &self.prev_x[c * CONVOLVER_PARTITION_FRAMES..(c + 1) * CONVOLVER_PARTITION_FRAMES];
            let cur_slice =
                &self.cur_x[c * CONVOLVER_PARTITION_FRAMES..(c + 1) * CONVOLVER_PARTITION_FRAMES];
            self.time_buf[..CONVOLVER_PARTITION_FRAMES].copy_from_slice(prev_slice);
            self.time_buf[CONVOLVER_PARTITION_FRAMES..CONVOLVER_FFT_SIZE]
                .copy_from_slice(cur_slice);

            let slot_offset = (c * num_p + self.fdl_pos) * CONVOLVER_FREQ_BINS;
            let fdl_slot = &mut self.fdl[slot_offset..slot_offset + CONVOLVER_FREQ_BINS];
            let _ =
                self.r2c
                    .process_with_scratch(&mut self.time_buf, fdl_slot, &mut self.r2c_scratch);
        }

        // 3. Partitioned frequency-domain MAC.
        self.accum_spectra.fill(Complex::new(0.0, 0.0));
        match self.topology {
            ConvolverTopology::MonoBroadcast => {
                for c in 0..active_ch {
                    let accum = &mut self.accum_spectra
                        [c * CONVOLVER_FREQ_BINS..(c + 1) * CONVOLVER_FREQ_BINS];
                    for p in 0..num_p {
                        let slot = (self.fdl_pos + num_p - p) % num_p;
                        let x_off = (c * num_p + slot) * CONVOLVER_FREQ_BINS;
                        let h_off = p * CONVOLVER_FREQ_BINS;
                        let x_spec = &self.fdl[x_off..x_off + CONVOLVER_FREQ_BINS];
                        let h_spec = &self.ir_spectra[h_off..h_off + CONVOLVER_FREQ_BINS];
                        for ((acc, &x), &h) in accum.iter_mut().zip(x_spec).zip(h_spec) {
                            *acc += x * h;
                        }
                    }
                }
            }
            ConvolverTopology::StereoIndependent => {
                for c in 0..2 {
                    let accum = &mut self.accum_spectra
                        [c * CONVOLVER_FREQ_BINS..(c + 1) * CONVOLVER_FREQ_BINS];
                    for p in 0..num_p {
                        let slot = (self.fdl_pos + num_p - p) % num_p;
                        let x_off = (c * num_p + slot) * CONVOLVER_FREQ_BINS;
                        let h_off = (c * num_p + p) * CONVOLVER_FREQ_BINS;
                        let x_spec = &self.fdl[x_off..x_off + CONVOLVER_FREQ_BINS];
                        let h_spec = &self.ir_spectra[h_off..h_off + CONVOLVER_FREQ_BINS];
                        for ((acc, &x), &h) in accum.iter_mut().zip(x_spec).zip(h_spec) {
                            *acc += x * h;
                        }
                    }
                }
            }
            ConvolverTopology::TrueStereo4Ch => {
                let (accum_l, accum_r) = self.accum_spectra.split_at_mut(CONVOLVER_FREQ_BINS);
                for p in 0..num_p {
                    let slot = (self.fdl_pos + num_p - p) % num_p;
                    let xl_off = slot * CONVOLVER_FREQ_BINS;
                    let xr_off = (num_p + slot) * CONVOLVER_FREQ_BINS;
                    let x_l = &self.fdl[xl_off..xl_off + CONVOLVER_FREQ_BINS];
                    let x_r = &self.fdl[xr_off..xr_off + CONVOLVER_FREQ_BINS];

                    // IR paths: 0 = LL (L->L), 1 = LR (L->R), 2 = RL (R->L), 3 = RR (R->R)
                    let h_ll_off = p * CONVOLVER_FREQ_BINS;
                    let h_lr_off = (num_p + p) * CONVOLVER_FREQ_BINS;
                    let h_rl_off = (2 * num_p + p) * CONVOLVER_FREQ_BINS;
                    let h_rr_off = (3 * num_p + p) * CONVOLVER_FREQ_BINS;

                    let h_ll = &self.ir_spectra[h_ll_off..h_ll_off + CONVOLVER_FREQ_BINS];
                    let h_lr = &self.ir_spectra[h_lr_off..h_lr_off + CONVOLVER_FREQ_BINS];
                    let h_rl = &self.ir_spectra[h_rl_off..h_rl_off + CONVOLVER_FREQ_BINS];
                    let h_rr = &self.ir_spectra[h_rr_off..h_rr_off + CONVOLVER_FREQ_BINS];

                    for bin in 0..CONVOLVER_FREQ_BINS {
                        let xl = x_l[bin];
                        let xr = x_r[bin];
                        accum_l[bin] += xl * h_ll[bin] + xr * h_rl[bin];
                        accum_r[bin] += xl * h_lr[bin] + xr * h_rr[bin];
                    }
                }
            }
        }

        // 4. Inverse C2R FFT and write valid [B .. B + block_frames] Overlap-Save slice back in place.
        for c in 0..active_ch {
            let accum =
                &mut self.accum_spectra[c * CONVOLVER_FREQ_BINS..(c + 1) * CONVOLVER_FREQ_BINS];
            accum[0].im = 0.0;
            accum[CONVOLVER_FREQ_BINS - 1].im = 0.0;
            let _ = self
                .c2r
                .process_with_scratch(accum, &mut self.time_buf, &mut self.c2r_scratch);
            let dry_slice =
                &self.dry_buf[c * CONVOLVER_PARTITION_FRAMES..(c + 1) * CONVOLVER_PARTITION_FRAMES];
            let wet_slice = &self.time_buf
                [CONVOLVER_PARTITION_FRAMES..CONVOLVER_PARTITION_FRAMES + block_frames];
            for f in 0..block_frames {
                let mixed = dry * dry_slice[f] + wet * wet_slice[f];
                block[f * total_ch + c] = sanitize_output_f64(mixed);
            }
        }

        // 5. Advance history and FDL pointer.
        self.prev_x.copy_from_slice(&self.cur_x);
        self.fdl_pos = (self.fdl_pos + 1) % num_p;
    }
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

    use super::*;

    fn direct_convolve_1d(x: &[f64], h: &[f64]) -> Vec<f64> {
        let mut y = vec![0.0_f64; x.len()];
        for n in 0..x.len() {
            let mut acc = 0.0_f64;
            let max_k = h.len().min(n + 1);
            for k in 0..max_k {
                acc += x[n - k] * h[k];
            }
            y[n] = acc;
        }
        y
    }

    fn make_deterministic_signal(len: usize, seed_init: u64) -> Vec<f64> {
        let mut seed = seed_init;
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let norm = ((seed >> 11) as f64) / ((1_u64 << 53) as f64);
            out.push(norm * 1.6 - 0.8);
        }
        out
    }

    #[test]
    fn fir_convolver_matches_direct_time_domain_convolution_to_1e_11_supports_4ch_true_stereo_rejects_oversized_ir_and_runs_zero_alloc()
     {
        // 1. Reject IR > MAX_CONVOLVER_IR_FRAMES (524,288) cleanly.
        let oversized = vec![0.0_f64; MAX_CONVOLVER_IR_FRAMES + 1];
        assert!(matches!(
            FirConvolver::new(&oversized, 1, 2, 100, false, 0.0),
            Err(DspError::ImpulseResponseTooLong {
                frames: 524_289,
                max: MAX_CONVOLVER_IR_FRAMES
            })
        ));
        drop(oversized);

        let ir_len = 8_192_usize; // 8 partitions of 1024 frames
        let signal_frames = 3 * 1024 + 333; // 3 full blocks + partial <1024 EOF tail

        // 2. 1ch broadcast IR -> 2ch audio.
        let ir_1ch = make_deterministic_signal(ir_len, 0x1111_2222_3333_4444);
        let x_l = make_deterministic_signal(signal_frames, 0xAAAA_BBBB_CCCC_DDDD);
        let x_r = make_deterministic_signal(signal_frames, 0xDEAD_BEEF_CAFE_BABE);
        let mut audio_1ch = Vec::with_capacity(signal_frames * 2);
        for i in 0..signal_frames {
            audio_1ch.push(x_l[i]);
            audio_1ch.push(x_r[i]);
        }
        let ref_l_1ch = direct_convolve_1d(&x_l, &ir_1ch);
        let ref_r_1ch = direct_convolve_1d(&x_r, &ir_1ch);

        let mut conv_1ch = FirConvolver::new(&ir_1ch, 1, 2, 100, false, 0.0).unwrap();
        assert_eq!(conv_1ch.partitions(), 8);
        conv_1ch.process_inplace_f64(&mut audio_1ch);
        let mut max_err_1ch = 0.0_f64;
        for i in 0..signal_frames {
            max_err_1ch = max_err_1ch
                .max((audio_1ch[i * 2] - ref_l_1ch[i]).abs())
                .max((audio_1ch[i * 2 + 1] - ref_r_1ch[i]).abs());
        }
        assert!(
            max_err_1ch < 1.0e-11,
            "1ch multi-partition error {max_err_1ch} >= 1e-11"
        );

        // 3. 2ch independent IR -> 2ch audio.
        let ir_l = make_deterministic_signal(ir_len, 0x1010_2020_3030_4040);
        let ir_r = make_deterministic_signal(ir_len, 0x5050_6060_7070_8080);
        let mut ir_2ch = Vec::with_capacity(ir_len * 2);
        for i in 0..ir_len {
            ir_2ch.push(ir_l[i]);
            ir_2ch.push(ir_r[i]);
        }
        let mut audio_2ch = Vec::with_capacity(signal_frames * 2);
        for i in 0..signal_frames {
            audio_2ch.push(x_l[i]);
            audio_2ch.push(x_r[i]);
        }
        let ref_l_2ch = direct_convolve_1d(&x_l, &ir_l);
        let ref_r_2ch = direct_convolve_1d(&x_r, &ir_r);

        let mut conv_2ch = FirConvolver::new(&ir_2ch, 2, 2, 100, false, 0.0).unwrap();
        conv_2ch.process_inplace_f64(&mut audio_2ch);
        let mut max_err_2ch = 0.0_f64;
        for i in 0..signal_frames {
            max_err_2ch = max_err_2ch
                .max((audio_2ch[i * 2] - ref_l_2ch[i]).abs())
                .max((audio_2ch[i * 2 + 1] - ref_r_2ch[i]).abs());
        }
        assert!(
            max_err_2ch < 1.0e-11,
            "2ch multi-partition error {max_err_2ch} >= 1e-11"
        );

        // 4. 4ch True-Stereo [LL, LR, RL, RR] -> 2ch audio.
        let h_ll = make_deterministic_signal(ir_len, 0x0101_0202_0303_0404);
        let h_lr = make_deterministic_signal(ir_len, 0x0505_0606_0707_0808);
        let h_rl = make_deterministic_signal(ir_len, 0x0909_0A0A_0B0B_0C0C);
        let h_rr = make_deterministic_signal(ir_len, 0x0D0D_0E0E_0F0F_1010);
        let mut ir_4ch = Vec::with_capacity(ir_len * 4);
        for i in 0..ir_len {
            ir_4ch.push(h_ll[i]);
            ir_4ch.push(h_lr[i]);
            ir_4ch.push(h_rl[i]);
            ir_4ch.push(h_rr[i]);
        }
        let y_ll = direct_convolve_1d(&x_l, &h_ll);
        let y_rl = direct_convolve_1d(&x_r, &h_rl);
        let y_lr = direct_convolve_1d(&x_l, &h_lr);
        let y_rr = direct_convolve_1d(&x_r, &h_rr);

        let mut audio_4ch = Vec::with_capacity(signal_frames * 2);
        for i in 0..signal_frames {
            audio_4ch.push(x_l[i]);
            audio_4ch.push(x_r[i]);
        }
        let mut conv_4ch = FirConvolver::new(&ir_4ch, 4, 2, 100, false, 0.0).unwrap();
        // Split into full 1024-frame blocks + trailing 333-frame EOF tail under assert_no_alloc!
        let split_at = 2 * 1024 * 2;
        reset_violation_count();
        assert_no_alloc(|| {
            conv_4ch.process_inplace_f64(&mut audio_4ch[..split_at]);
            conv_4ch.process_inplace_f64(&mut audio_4ch[split_at..]);
        });
        assert_eq!(violation_count(), 0);

        let mut max_err_4ch = 0.0_f64;
        for i in 0..signal_frames {
            let exp_l = y_ll[i] + y_rl[i];
            let exp_r = y_lr[i] + y_rr[i];
            max_err_4ch = max_err_4ch
                .max((audio_4ch[i * 2] - exp_l).abs())
                .max((audio_4ch[i * 2 + 1] - exp_r).abs());
        }
        assert!(
            max_err_4ch < 1.0e-11,
            "4ch True-Stereo error {max_err_4ch} >= 1e-11"
        );

        // 5. Verify auto_normalize + wet/dry mix + reset zero-alloc.
        let mut unit_4ch = vec![0.0_f64; 16 * 4];
        unit_4ch[0] = 2.0; // LL = 2.0
        unit_4ch[3] = 2.0; // RR = 2.0
        let mut norm_conv = FirConvolver::new(&unit_4ch, 4, 2, 50, true, 0.0).unwrap();
        let mut test_block = vec![0.5_f64; 1024 * 2];
        reset_violation_count();
        assert_no_alloc(|| {
            norm_conv.process_inplace_f64(&mut test_block);
            norm_conv.reset();
        });
        assert_eq!(violation_count(), 0);
        // After auto_normalize, 2.0 impulse normalizes to 1.0, so 50% dry + 50% wet == 0.5.
        assert!((test_block[0] - 0.5).abs() < 1.0e-12);
    }
}
