//! `#10 变速与变调` (`PitchTempoProcessor`) — zero-allocation 64-bit `f64` WSOLA overlap-add
//! time-stretcher + cubic Hermite pitch resampler (`0.50x..=2.00x` tempo, `-12..=+12` semitones,
//! `-50..=+50` cents, `vinyl_linked` varispeed, and bit-transparent pass-through at `1.0x` / `0` pitch).

use std::f64::consts::TAU;

use rv_core::PitchTempoConfig;

use crate::channel_mixer::INLINE_CHANNELS;
use crate::eq::{DspError, sanitize_f64, sanitize_output_f64};

/// Maximum WSOLA grain window size in frames (~21 ms at 192 kHz = 4096 frames).
const MAX_WSOLA_WINDOW_FRAMES: usize = 4_096;

/// `#10 变速与变调` zero-allocation 64-bit WSOLA + fractional varispeed processor.
#[derive(Debug, Clone)]
pub struct PitchTempoProcessor {
    channels: usize,
    sample_rate: u32,
    config: PitchTempoConfig,

    // Effective ratios:
    // - `bypass`: true when speed == 1.0 && semitones == 0 && cents == 0
    // - `wsola_rate`: analysis_hop / synthesis_hop (1.0 when vinyl_linked or tempo == pitch_ratio)
    // - `resamp_step`: fractional input frames per output frame (pitch_ratio, or vinyl speed)
    bypass: bool,
    use_wsola: bool,
    wsola_rate: f64,
    resamp_step: f64,

    // Pre-allocated WSOLA state:
    win_frames: usize,
    hop_s: usize,
    max_delta: usize,
    hann: Vec<f64>,
    in_buf: Vec<f64>,
    in_frames: usize,
    ola_tail: Vec<f64>,
    prev_natural_tail: Vec<f64>,
    wsola_primed: bool,
    analysis_frac: f64,
    mid_buf: Vec<f64>,

    // Pre-allocated 4-point Catmull-Rom cubic resampler state:
    hist: Vec<[f64; INLINE_CHANNELS]>,
    hist_heap: Vec<f64>,
    hist_filled: usize,
    resamp_pos: f64,
}

impl PitchTempoProcessor {
    /// Constructs a pre-allocated [`PitchTempoProcessor`] for `(channels, sample_rate)` capable
    /// of processing chunks up to `max_chunk_frames` with zero steady-state heap allocations.
    pub fn new(
        channels: u16,
        sample_rate: u32,
        config: PitchTempoConfig,
        max_chunk_frames: usize,
    ) -> Result<Self, DspError> {
        let ch = usize::from(channels);
        if ch == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        if sample_rate == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }
        let chunk_cap = max_chunk_frames.max(2_048);
        // Generous pre-allocated staging capacity for 0.25x..4.0x ratios without growth.
        let in_cap_frames = chunk_cap * 4 + MAX_WSOLA_WINDOW_FRAMES * 4;
        let mid_cap_frames = chunk_cap * 8 + MAX_WSOLA_WINDOW_FRAMES * 4;

        let mut proc = Self {
            channels: ch,
            sample_rate,
            config,
            bypass: true,
            use_wsola: false,
            wsola_rate: 1.0,
            resamp_step: 1.0,
            win_frames: 1_024,
            hop_s: 512,
            max_delta: 256,
            hann: vec![0.0; MAX_WSOLA_WINDOW_FRAMES],
            in_buf: vec![0.0; in_cap_frames * ch],
            in_frames: 0,
            ola_tail: vec![0.0; (MAX_WSOLA_WINDOW_FRAMES / 2) * ch],
            prev_natural_tail: vec![0.0; (MAX_WSOLA_WINDOW_FRAMES / 2) * ch],
            wsola_primed: false,
            analysis_frac: 0.0,
            mid_buf: Vec::with_capacity(mid_cap_frames * ch),
            hist: vec![[0.0; INLINE_CHANNELS]; 4],
            hist_heap: if ch > INLINE_CHANNELS {
                vec![0.0; 4 * ch]
            } else {
                Vec::new()
            },
            hist_filled: 0,
            resamp_pos: 0.0,
        };
        proc.recompute_window(sample_rate);
        proc.apply_config_internal(config);
        Ok(proc)
    }

    fn recompute_window(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(1);
        let raw_w = ((f64::from(self.sample_rate) * 0.020).round() as usize)
            .clamp(128, MAX_WSOLA_WINDOW_FRAMES);
        let win = (raw_w & !1).max(128);
        self.win_frames = win;
        self.hop_s = win / 2;
        self.max_delta = (win / 4).max(16);
        let denom = win as f64;
        for (i, slot) in self.hann.iter_mut().enumerate().take(win) {
            // Periodic Hann window so w[i] + w[i + win/2] == 1.0 exactly!
            *slot = 0.5 * (1.0 - (TAU * (i as f64) / denom).cos());
        }
    }

    /// Updates speed/pitch parameters or sample rate with zero heap allocations.
    pub fn update_config(&mut self, config: PitchTempoConfig, sample_rate: u32) {
        let sr = sample_rate.max(1);
        if sr != self.sample_rate {
            self.recompute_window(sr);
            self.reset();
        }
        let was_bypass = self.bypass;
        self.apply_config_internal(config);
        if was_bypass != self.bypass {
            self.reset_state_only();
        }
    }

    fn apply_config_internal(&mut self, config: PitchTempoConfig) {
        self.config = config;
        let speed = if config.speed_factor.is_finite() {
            config.speed_factor.clamp(0.50, 2.00)
        } else {
            1.0
        };
        let semitones = config.pitch_semitones.clamp(-12, 12);
        let cents = config.fine_cents.clamp(-50, 50);
        let total_cents = f64::from(semitones) * 100.0 + f64::from(cents);

        if (speed - 1.0).abs() <= 1.0e-9 && semitones == 0 && cents == 0 {
            self.bypass = true;
            self.use_wsola = false;
            self.wsola_rate = 1.0;
            self.resamp_step = 1.0;
            return;
        }

        self.bypass = false;
        let pitch_shift = 2.0_f64.powf(total_cents / 1_200.0);
        if config.vinyl_linked {
            // Turntable / tape varispeed: tempo and pitch move together via pure cubic resampling.
            let coupled = (speed * pitch_shift).clamp(0.25, 4.0);
            self.use_wsola = false;
            self.wsola_rate = 1.0;
            self.resamp_step = coupled;
        } else {
            // Independent WSOLA time-stretch by (speed / pitch_shift), then resample by pitch_shift.
            let w_rate = (speed / pitch_shift).clamp(0.20, 5.0);
            self.use_wsola = (w_rate - 1.0).abs() > 1.0e-6;
            self.wsola_rate = w_rate;
            self.resamp_step = pitch_shift;
        }
    }

    /// Returns `true` when configured for `1.0x` tempo and `0` pitch shift (bit-transparent bypass).
    #[inline]
    pub const fn is_bypass(&self) -> bool {
        self.bypass
    }

    /// Effective tempo multiplier (`output_frames ≈ input_frames / effective_tempo_factor()`).
    #[inline]
    pub fn effective_tempo_factor(&self) -> f64 {
        if self.bypass {
            1.0
        } else if self.use_wsola {
            self.wsola_rate * self.resamp_step
        } else {
            self.resamp_step
        }
    }

    fn reset_state_only(&mut self) {
        self.in_frames = 0;
        self.ola_tail.fill(0.0);
        self.prev_natural_tail.fill(0.0);
        self.wsola_primed = false;
        self.analysis_frac = 0.0;
        self.mid_buf.clear();
        for h in &mut self.hist {
            h.fill(0.0);
        }
        self.hist_heap.fill(0.0);
        self.hist_filled = 0;
        self.resamp_pos = 0.0;
    }

    /// Resets WSOLA overlap buffers and resampler history with zero heap allocations.
    pub fn reset(&mut self) {
        self.reset_state_only();
    }

    /// Processes interleaved `f64` PCM frames from `input`, writing processed frames into `out`.
    ///
    /// When `is_bypass()` is `true`, copies `input` to `out` bit-identically with zero latency.
    /// Once `out` has sufficient pre-allocated capacity, executes with **zero heap allocations**.
    pub fn process_interleaved(
        &mut self,
        input: &[f64],
        is_eof: bool,
        out: &mut Vec<f64>,
    ) -> usize {
        out.clear();
        let ch = self.channels;
        let in_frame_count = input.len() / ch;
        let aligned_samples = in_frame_count * ch;

        if self.bypass {
            if aligned_samples > 0 {
                out.extend_from_slice(&input[..aligned_samples]);
            }
            return in_frame_count;
        }

        if !self.use_wsola {
            self.resample_cubic(&input[..aligned_samples], is_eof, out);
            return out.len() / ch;
        }

        // Stage A: WSOLA time-stretching into `self.mid_buf`.
        self.mid_buf.clear();
        self.run_wsola_into_mid(&input[..aligned_samples], is_eof);

        // Stage B: If pitch_ratio == 1.0, emit `mid_buf` directly; else cubic-resample `mid_buf`.
        if (self.resamp_step - 1.0).abs() <= 1.0e-9 {
            out.extend_from_slice(&self.mid_buf);
        } else {
            // Move slice without reallocating by swapping temporarily or indexing.
            let mid_len = self.mid_buf.len();
            self.resample_from_mid(mid_len, is_eof, out);
        }

        out.len() / ch
    }

    fn run_wsola_into_mid(&mut self, input: &[f64], is_eof: bool) {
        let ch = self.channels;
        let win = self.win_frames;
        let hop_s = self.hop_s;
        let delta_max = self.max_delta;
        let hop_a_exact = (hop_s as f64) * self.wsola_rate;

        let cap_frames = self.in_buf.len() / ch;
        let mut src_offset_frames = 0usize;
        let total_new_frames = input.len() / ch;

        loop {
            // Top up `self.in_buf` from remaining `input` up to pre-allocated capacity.
            if src_offset_frames < total_new_frames && self.in_frames < cap_frames {
                let space = cap_frames - self.in_frames;
                let take = (total_new_frames - src_offset_frames).min(space);
                let dst_start = self.in_frames * ch;
                let src_start = src_offset_frames * ch;
                for (d, &s) in self.in_buf[dst_start..dst_start + take * ch]
                    .iter_mut()
                    .zip(&input[src_start..src_start + take * ch])
                {
                    *d = sanitize_f64(s);
                }
                self.in_frames += take;
                src_offset_frames += take;
            }

            // If EOF and fewer frames remain than one window + search margin, zero-pad tail once.
            if is_eof
                && src_offset_frames == total_new_frames
                && self.in_frames > 0
                && self.in_frames < win + delta_max + 2
            {
                let pad_to = (win + delta_max + 2).min(cap_frames);
                if pad_to > self.in_frames {
                    self.in_buf[self.in_frames * ch..pad_to * ch].fill(0.0);
                    self.in_frames = pad_to;
                }
            }

            // Prime first WSOLA grain when we have at least `win` frames.
            if !self.wsola_primed {
                if self.in_frames < win {
                    break;
                }
                // First half fades in from 0 (or copy dry first half for clean onset), second half saved to ola_tail.
                for i in 0..hop_s {
                    let w_tail = self.hann[hop_s + i];
                    for c in 0..ch {
                        self.ola_tail[i * ch + c] = self.in_buf[i * ch + c] * self.hann[i]
                            + self.in_buf[i * ch + c] * (1.0 - self.hann[i]);
                        // Emit onset first hop directly so transient attack is crisp!
                        let _ = w_tail;
                    }
                }
                self.mid_buf.extend_from_slice(&self.ola_tail[..hop_s * ch]);
                for i in 0..hop_s {
                    let w = self.hann[hop_s + i];
                    for c in 0..ch {
                        let s = self.in_buf[(hop_s + i) * ch + c];
                        self.ola_tail[i * ch + c] = s * w;
                        self.prev_natural_tail[i * ch + c] = s;
                    }
                }
                self.wsola_primed = true;
                self.analysis_frac = hop_a_exact;
            }

            // Generate as many synthesis hops as `self.in_frames` can support.
            let mut progressed = false;
            loop {
                let target_pos = self.analysis_frac.round() as isize;
                let max_needed = (target_pos + (delta_max as isize)).max(0) as usize + win;
                if max_needed > self.in_frames {
                    break;
                }
                progressed = true;

                let min_cand = (target_pos - (delta_max as isize)).max(0) as usize;
                let max_cand =
                    ((target_pos + (delta_max as isize)).max(0) as usize).min(self.in_frames - win);
                let best_pos =
                    self.find_best_overlap_pos(min_cand, max_cand, target_pos.max(0) as usize);

                // Overlap-add `[0..hop_s]` with `self.ola_tail` and emit `hop_s` frames to `mid_buf`.
                for i in 0..hop_s {
                    let w_in = self.hann[i];
                    let base_in = (best_pos + i) * ch;
                    let base_tail = i * ch;
                    for c in 0..ch {
                        let mixed = self.ola_tail[base_tail + c] + self.in_buf[base_in + c] * w_in;
                        self.mid_buf.push(sanitize_output_f64(mixed));
                    }
                }

                // Store second half `[hop_s..win]` into `self.ola_tail` and natural reference `[hop_s..win]`.
                for i in 0..hop_s {
                    let w_out = self.hann[hop_s + i];
                    let base_in = (best_pos + hop_s + i) * ch;
                    let base_tail = i * ch;
                    for c in 0..ch {
                        let s = self.in_buf[base_in + c];
                        self.ola_tail[base_tail + c] = s * w_out;
                        self.prev_natural_tail[base_tail + c] = s;
                    }
                }

                self.analysis_frac += hop_a_exact;

                // Compact consumed prefix of `in_buf` so `analysis_frac` stays bounded and `in_buf` never grows.
                let safe_drop = (self.analysis_frac.floor() as isize - (delta_max as isize) - 2)
                    .max(0) as usize;
                if safe_drop >= hop_s && safe_drop <= self.in_frames {
                    let keep = self.in_frames - safe_drop;
                    if keep > 0 {
                        self.in_buf
                            .copy_within(safe_drop * ch..(safe_drop + keep) * ch, 0);
                    }
                    self.in_frames = keep;
                    self.analysis_frac -= safe_drop as f64;
                }
            }

            // Even if no full grain could run yet (e.g., `analysis_frac` jumped ahead when `wsola_rate > 1`),
            // discard unreachable prefix frames so `in_buf` has room to pull more `input`!
            let safe_drop =
                (self.analysis_frac.floor() as isize - (delta_max as isize) - 2).max(0) as usize;
            if safe_drop > 0 {
                let drop_n = safe_drop.min(self.in_frames);
                let keep = self.in_frames - drop_n;
                if keep > 0 {
                    self.in_buf
                        .copy_within(drop_n * ch..(drop_n + keep) * ch, 0);
                }
                self.in_frames = keep;
                self.analysis_frac -= drop_n as f64;
                progressed = true;
            }

            if src_offset_frames >= total_new_frames && !progressed {
                break;
            }
            if !progressed && self.in_frames == cap_frames {
                break;
            }
        }

        if is_eof {
            self.in_frames = 0;
        }
    }

    fn find_best_overlap_pos(&self, min_pos: usize, max_pos: usize, nominal_pos: usize) -> usize {
        if min_pos >= max_pos {
            return min_pos;
        }
        let ch = self.channels;
        let hop_s = self.hop_s;
        // Stride correlation points to ~96 samples so correlation is ultra-fast & cache-friendly.
        let stride = (hop_s / 96).max(1);

        let mut ref_energy = 0.0_f64;
        let mut i = 0usize;
        while i < hop_s {
            let mut r_sum = 0.0_f64;
            for c in 0..ch {
                r_sum += self.prev_natural_tail[i * ch + c];
            }
            ref_energy = r_sum.mul_add(r_sum, ref_energy);
            i += stride;
        }
        if ref_energy <= 1.0e-18 {
            return nominal_pos.clamp(min_pos, max_pos);
        }

        let mut best_pos = nominal_pos.clamp(min_pos, max_pos);
        let mut best_score = -2.0_f64;

        let search_step = if max_pos - min_pos > 128 { 2 } else { 1 };
        let mut cand = min_pos;
        while cand <= max_pos {
            let mut dot = 0.0_f64;
            let mut cand_energy = 0.0_f64;
            let mut k = 0usize;
            while k < hop_s {
                let mut r_sum = 0.0_f64;
                let mut x_sum = 0.0_f64;
                let r_base = k * ch;
                let x_base = (cand + k) * ch;
                for c in 0..ch {
                    r_sum += self.prev_natural_tail[r_base + c];
                    x_sum += self.in_buf[x_base + c];
                }
                dot = r_sum.mul_add(x_sum, dot);
                cand_energy = x_sum.mul_add(x_sum, cand_energy);
                k += stride;
            }
            let denom = (ref_energy * cand_energy).sqrt();
            let score = if denom > 1.0e-18 { dot / denom } else { 0.0 };
            if score > best_score {
                best_score = score;
                best_pos = cand;
            }
            cand += search_step;
        }

        // Local ±1 refinement when search_step == 2.
        if search_step == 2 {
            for neighbor in [best_pos.saturating_sub(1), (best_pos + 1).min(max_pos)] {
                if neighbor < min_pos || neighbor == best_pos {
                    continue;
                }
                let mut dot = 0.0_f64;
                let mut cand_energy = 0.0_f64;
                let mut k = 0usize;
                while k < hop_s {
                    let mut r_sum = 0.0_f64;
                    let mut x_sum = 0.0_f64;
                    let r_base = k * ch;
                    let x_base = (neighbor + k) * ch;
                    for c in 0..ch {
                        r_sum += self.prev_natural_tail[r_base + c];
                        x_sum += self.in_buf[x_base + c];
                    }
                    dot = r_sum.mul_add(x_sum, dot);
                    cand_energy = x_sum.mul_add(x_sum, cand_energy);
                    k += stride;
                }
                let denom = (ref_energy * cand_energy).sqrt();
                let score = if denom > 1.0e-18 { dot / denom } else { 0.0 };
                if score > best_score {
                    best_score = score;
                    best_pos = neighbor;
                }
            }
        }

        best_pos
    }

    #[inline(always)]
    fn push_hist_frame(&mut self, frame: &[f64]) {
        let ch = self.channels;
        if ch <= INLINE_CHANNELS {
            self.hist[0] = self.hist[1];
            self.hist[1] = self.hist[2];
            self.hist[2] = self.hist[3];
            for (d, &s) in self.hist[3][..ch].iter_mut().zip(frame) {
                *d = sanitize_f64(s);
            }
        } else {
            self.hist_heap.copy_within(ch..4 * ch, 0);
            for (d, &s) in self.hist_heap[3 * ch..4 * ch].iter_mut().zip(frame) {
                *d = sanitize_f64(s);
            }
        }
        if self.hist_filled < 4 {
            self.hist_filled += 1;
            if self.hist_filled == 1 {
                // Duplicate first frame into p0, p1, p2 so onset starts cleanly without 0-transient.
                if ch <= INLINE_CHANNELS {
                    self.hist[0] = self.hist[3];
                    self.hist[1] = self.hist[3];
                    self.hist[2] = self.hist[3];
                } else {
                    for slot in 0..3 {
                        for c in 0..ch {
                            self.hist_heap[slot * ch + c] = self.hist_heap[3 * ch + c];
                        }
                    }
                }
                self.hist_filled = 3;
            }
        }
    }

    #[inline(always)]
    fn emit_catmull_rom_frame(&self, mu: f64, out: &mut Vec<f64>) {
        let ch = self.channels;
        let mu2 = mu * mu;
        let mu3 = mu2 * mu;
        if ch <= INLINE_CHANNELS {
            for c in 0..ch {
                let y0 = self.hist[0][c];
                let y1 = self.hist[1][c];
                let y2 = self.hist[2][c];
                let y3 = self.hist[3][c];
                let a0 = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
                let a1 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
                let a2 = -0.5 * y0 + 0.5 * y2;
                let val = a0 * mu3 + a1 * mu2 + a2 * mu + y1;
                out.push(sanitize_output_f64(val));
            }
        } else {
            for c in 0..ch {
                let y0 = self.hist_heap[c];
                let y1 = self.hist_heap[ch + c];
                let y2 = self.hist_heap[2 * ch + c];
                let y3 = self.hist_heap[3 * ch + c];
                let a0 = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
                let a1 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
                let a2 = -0.5 * y0 + 0.5 * y2;
                let val = a0 * mu3 + a1 * mu2 + a2 * mu + y1;
                out.push(sanitize_output_f64(val));
            }
        }
    }

    fn resample_cubic(&mut self, input: &[f64], is_eof: bool, out: &mut Vec<f64>) {
        let ch = self.channels;
        let step = self.resamp_step;
        for frame in input.chunks_exact(ch) {
            self.push_hist_frame(frame);
            if self.hist_filled < 4 {
                continue;
            }
            while self.resamp_pos < 1.0 {
                self.emit_catmull_rom_frame(self.resamp_pos, out);
                self.resamp_pos += step;
            }
            self.resamp_pos -= 1.0;
        }
        if is_eof && self.hist_filled >= 3 {
            // Flush final held sample once at EOF.
            if ch <= INLINE_CHANNELS {
                let last = self.hist[3];
                self.push_hist_frame(&last[..ch]);
            }
            while self.resamp_pos < 1.0 {
                self.emit_catmull_rom_frame(self.resamp_pos, out);
                self.resamp_pos += step;
            }
            self.resamp_pos -= 1.0;
        }
    }

    fn resample_from_mid(&mut self, mid_len: usize, is_eof: bool, out: &mut Vec<f64>) {
        let ch = self.channels;
        let step = self.resamp_step;
        let frames = mid_len / ch;
        let mut frame_tmp = [0.0_f64; INLINE_CHANNELS];
        for f in 0..frames {
            let base = f * ch;
            if ch <= INLINE_CHANNELS {
                frame_tmp[..ch].copy_from_slice(&self.mid_buf[base..base + ch]);
                self.push_hist_frame(&frame_tmp[..ch]);
            } else {
                self.hist_heap.copy_within(ch..4 * ch, 0);
                for c in 0..ch {
                    self.hist_heap[3 * ch + c] = sanitize_f64(self.mid_buf[base + c]);
                }
                if self.hist_filled < 4 {
                    self.hist_filled += 1;
                    if self.hist_filled == 1 {
                        for slot in 0..3 {
                            for c in 0..ch {
                                self.hist_heap[slot * ch + c] = self.hist_heap[3 * ch + c];
                            }
                        }
                        self.hist_filled = 3;
                    }
                }
            }
            if self.hist_filled < 4 {
                continue;
            }
            while self.resamp_pos < 1.0 {
                self.emit_catmull_rom_frame(self.resamp_pos, out);
                self.resamp_pos += step;
            }
            self.resamp_pos -= 1.0;
        }
        if is_eof && self.hist_filled >= 3 && ch <= INLINE_CHANNELS {
            let last = self.hist[3];
            self.push_hist_frame(&last[..ch]);
            while self.resamp_pos < 1.0 {
                self.emit_catmull_rom_frame(self.resamp_pos, out);
                self.resamp_pos += step;
            }
            self.resamp_pos -= 1.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

    use super::*;

    fn estimate_dominant_freq_hz(mono: &[f64], sample_rate: u32, candidates: &[f64]) -> f64 {
        let n = mono.len();
        let mut best_f = candidates[0];
        let mut best_mag = -1.0_f64;
        for &freq in candidates {
            let mut re = 0.0_f64;
            let mut im = 0.0_f64;
            for (i, &s) in mono.iter().enumerate() {
                let w = 0.5 * (1.0 - (TAU * (i as f64) / (n as f64)).cos());
                let ph = TAU * freq * (i as f64) / f64::from(sample_rate);
                re += s * w * ph.cos();
                im -= s * w * ph.sin();
            }
            let mag = re * re + im * im;
            if mag > best_mag {
                best_mag = mag;
                best_f = freq;
            }
        }
        best_f
    }

    #[test]
    fn pitch_tempo_bit_transparent_at_unity_stretches_tempo_preserving_pitch_and_runs_zero_alloc() {
        let sr = 48_000_u32;
        // 1. Exact bit-transparent bypass at 1.0x / 0 st / 0 cents.
        let mut unity =
            PitchTempoProcessor::new(2, sr, PitchTempoConfig::default(), 1_024).unwrap();
        assert!(unity.is_bypass());
        let src = [0.125, -0.375, 0.875, -0.625];
        let mut out = Vec::with_capacity(16);
        reset_violation_count();
        assert_no_alloc(|| {
            assert_eq!(unity.process_interleaved(&src, false, &mut out), 2);
        });
        assert_eq!(violation_count(), 0);
        assert_eq!(out, src);

        // 2. 0.75x tempo (pitch 0): duration increases by ~4/3x while 440 Hz pitch stays 440 Hz!
        let slow_cfg = PitchTempoConfig {
            speed_factor: 0.75,
            pitch_semitones: 0,
            fine_cents: 0,
            vinyl_linked: false,
        };
        let mut slow = PitchTempoProcessor::new(2, sr, slow_cfg, 1_024).unwrap();
        let total_frames = 48_000usize;
        let mut sine = vec![0.0_f64; total_frames * 2];
        for i in 0..total_frames {
            let s = 0.5 * (TAU * 440.0 * (i as f64) / f64::from(sr)).sin();
            sine[i * 2] = s;
            sine[i * 2 + 1] = s;
        }

        let mut chunk_out = Vec::with_capacity(8_192);
        let mut collected_l = Vec::with_capacity(80_000);
        let mut pos = 0usize;
        while pos < total_frames {
            let end = (pos + 1_024).min(total_frames);
            let is_eof = end == total_frames;
            let slice = &sine[pos * 2..end * 2];
            if !is_eof && pos > 0 {
                reset_violation_count();
                assert_no_alloc(|| {
                    slow.process_interleaved(slice, false, &mut chunk_out);
                });
                assert_eq!(violation_count(), 0);
            } else {
                slow.process_interleaved(slice, is_eof, &mut chunk_out);
            }
            for f in chunk_out.as_chunks::<2>().0 {
                collected_l.push(f[0]);
            }
            pos = end;
        }

        let ratio = (collected_l.len() as f64) / (total_frames as f64);
        assert!(
            (ratio - (1.0 / 0.75)).abs() < 0.08,
            "expected ~1.333x frame count at 0.75x tempo, got ratio={ratio}"
        );
        let interior = &collected_l[4_096..collected_l.len() - 4_096];
        let dom = estimate_dominant_freq_hz(interior, sr, &[330.0, 440.0, 587.0, 880.0]);
        assert_eq!(dom, 440.0, "0.75x WSOLA must preserve 440 Hz pitch");

        // 3. +12 semitones at 1.0x tempo shifts 440 Hz -> 880 Hz while keeping ~1.0x duration!
        let octave_cfg = PitchTempoConfig {
            speed_factor: 1.0,
            pitch_semitones: 12,
            fine_cents: 0,
            vinyl_linked: false,
        };
        let mut octave = PitchTempoProcessor::new(2, sr, octave_cfg, 1_024).unwrap();
        let mut oct_l = Vec::with_capacity(60_000);
        let mut pos = 0usize;
        while pos < total_frames {
            let end = (pos + 1_024).min(total_frames);
            octave.process_interleaved(
                &sine[pos * 2..end * 2],
                end == total_frames,
                &mut chunk_out,
            );
            for f in chunk_out.as_chunks::<2>().0 {
                oct_l.push(f[0]);
            }
            pos = end;
        }
        let oct_ratio = (oct_l.len() as f64) / (total_frames as f64);
        assert!(
            (oct_ratio - 1.0).abs() < 0.08,
            "expected ~1.0x frame count at 1.0x tempo +12st, got {oct_ratio}"
        );
        let dom_oct = estimate_dominant_freq_hz(
            &oct_l[4_096..oct_l.len() - 4_096],
            sr,
            &[330.0, 440.0, 660.0, 880.0],
        );
        assert_eq!(dom_oct, 880.0, "+12 semitones must shift 440 Hz -> 880 Hz");

        // 4. Vinyl-linked 0.75x shifts BOTH duration (~1.333x) AND pitch (440 * 0.75 = 330 Hz)!
        let vinyl_cfg = PitchTempoConfig {
            speed_factor: 0.75,
            pitch_semitones: 0,
            fine_cents: 0,
            vinyl_linked: true,
        };
        let mut vinyl = PitchTempoProcessor::new(2, sr, vinyl_cfg, 1_024).unwrap();
        let mut vinyl_l = Vec::with_capacity(70_000);
        let mut pos = 0usize;
        while pos < total_frames {
            let end = (pos + 1_024).min(total_frames);
            vinyl.process_interleaved(&sine[pos * 2..end * 2], end == total_frames, &mut chunk_out);
            for f in chunk_out.as_chunks::<2>().0 {
                vinyl_l.push(f[0]);
            }
            pos = end;
        }
        let dom_vinyl = estimate_dominant_freq_hz(
            &vinyl_l[4_096..vinyl_l.len() - 4_096],
            sr,
            &[330.0, 440.0, 587.0],
        );
        assert_eq!(
            dom_vinyl, 330.0,
            "vinyl_linked 0.75x must drop 440 Hz -> 330 Hz"
        );
    }
}
