//! Reference-grade 64-bit `f64` polyphase Sinc & FFT resampling backed by `rubato`.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, Fft, FixedAsync, FixedSync, Indexing, Resampler, SincInterpolationParameters,
    SincInterpolationType, WindowFunction,
};
use rv_core::{ResamplerAlgorithm, ResamplerPhaseMode, ResamplerRateTarget};

use crate::eq::DspError;

/// Resolves the output sample rate in Hz for a `#04` [`ResamplerRateTarget`].
///
/// When `max_hardware_rate` is `Some(cap)` (`cap > 0`), `Integer2x`, `Integer4x`, and
/// `MaxHardwareInteger` clamp to the highest integer multiple `k * in_rate` (`k >= 1`) not
/// exceeding `cap` (or `in_rate` when `in_rate >= cap`).
pub fn resolve_resampler_target_rate(
    in_rate: u32,
    target: ResamplerRateTarget,
    max_hardware_rate: Option<u32>,
) -> u32 {
    let base = in_rate.max(1);
    let clamp_int_mult = |desired_mult: u32| -> u32 {
        let Some(cap) = max_hardware_rate.filter(|&c| c > 0) else {
            return base.saturating_mul(desired_mult);
        };
        if base >= cap {
            return base;
        }
        let max_mult = (cap / base).max(1);
        base.saturating_mul(desired_mult.min(max_mult))
    };

    match target {
        ResamplerRateTarget::Integer2x => clamp_int_mult(2),
        ResamplerRateTarget::Integer4x => clamp_int_mult(4),
        ResamplerRateTarget::MaxHardwareInteger => {
            let cap = max_hardware_rate.filter(|&c| c > 0).unwrap_or_else(|| {
                // Standard 4x audiophile ceiling (176.4 / 192 kHz) when no hardware cap is specified.
                if base.is_multiple_of(44_100) {
                    176_400.max(base)
                } else {
                    192_000.max(base)
                }
            });
            if base >= cap {
                base
            } else {
                // Choose highest power-of-two integer multiple <= cap (1x, 2x, 4x, 8x, 16x).
                let max_mult = (cap / base).max(1);
                let pow2_mult = 1_u32 << (31 - max_mult.leading_zeros());
                base.saturating_mul(pow2_mult)
            }
        }
        ResamplerRateTarget::Fixed { sample_rate_hz } => {
            let desired = sample_rate_hz.clamp(8_000, 1_536_000);
            if let Some(cap) = max_hardware_rate.filter(|&c| c >= 8_000) {
                desired.min(cap)
            } else {
                desired
            }
        }
    }
}

#[derive(Debug)]
enum ResamplerCore {
    Fft(Box<Fft<f64>>),
    Sinc(Box<Async<f64>>),
    NosZoh,
}

impl ResamplerCore {
    fn input_frames_next(&self, default_chunk: usize) -> usize {
        match self {
            Self::Fft(r) => r.input_frames_next(),
            Self::Sinc(r) => r.input_frames_next(),
            Self::NosZoh => default_chunk,
        }
    }

    fn input_frames_max(&self, default_chunk: usize) -> usize {
        match self {
            Self::Fft(r) => r.input_frames_max(),
            Self::Sinc(r) => r.input_frames_max(),
            Self::NosZoh => default_chunk,
        }
    }

    fn output_frames_next(&self, default_out: usize) -> usize {
        match self {
            Self::Fft(r) => r.output_frames_next(),
            Self::Sinc(r) => r.output_frames_next(),
            Self::NosZoh => default_out,
        }
    }

    fn output_frames_max(&self, default_out: usize) -> usize {
        match self {
            Self::Fft(r) => r.output_frames_max(),
            Self::Sinc(r) => r.output_frames_max(),
            Self::NosZoh => default_out,
        }
    }

    fn output_delay(&self) -> usize {
        match self {
            Self::Fft(r) => r.output_delay(),
            Self::Sinc(r) => r.output_delay(),
            Self::NosZoh => 0,
        }
    }

    fn process_into_buffer(
        &mut self,
        input: &[f64],
        in_frames: usize,
        channels: usize,
        output: &mut [f64],
        indexing: Option<&Indexing>,
    ) -> Result<(usize, usize), DspError> {
        let out_frames = self.output_frames_next(0);
        let in_adapter = InterleavedSlice::new(input, channels, in_frames)
            .map_err(|_| DspError::InvalidChunkSize(in_frames))?;
        let mut out_adapter = InterleavedSlice::new_mut(output, channels, out_frames)
            .map_err(|_| DspError::InvalidChunkSize(out_frames))?;
        let counts = match self {
            Self::Fft(r) => r.process_into_buffer(&in_adapter, &mut out_adapter, indexing)?,
            Self::Sinc(r) => r.process_into_buffer(&in_adapter, &mut out_adapter, indexing)?,
            Self::NosZoh => (in_frames, 0),
        };
        Ok(counts)
    }

    fn reset(&mut self) {
        match self {
            Self::Fft(r) => r.reset(),
            Self::Sinc(r) => r.reset(),
            Self::NosZoh => {}
        }
    }
}

/// 64-bit `f64` mastering resampler supporting all 5 [`ResamplerAlgorithm`] engines with exact
/// bypass when `in_rate == out_rate` and zero steady-state heap allocations.
#[derive(Debug)]
pub struct MasteringResampler {
    in_rate: u32,
    out_rate: u32,
    channels: usize,
    algorithm: ResamplerAlgorithm,
    phase: ResamplerPhaseMode,
    chunk_frames: usize,
    core: Option<ResamplerCore>,
    input_staging: Vec<f64>,
    output_staging: Vec<f64>,
    output_delay_frames: usize,
    trim_remaining: usize,
    total_input_frames: u64,
    total_output_frames: u64,
    eof_flushed: bool,
}

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a.max(1)
}

impl MasteringResampler {
    /// Creates a new `f64` resampler from `in_rate` to `out_rate` for `channels` interleaved audio
    /// using the default algorithm for `phase` (`FftExact` for `LinearPhase`).
    ///
    /// When `in_rate == out_rate`, enters exact bypass (`is_bypass() == true`) with zero filter delay.
    pub fn new(
        in_rate: u32,
        out_rate: u32,
        channels: u16,
        phase: ResamplerPhaseMode,
        chunk_frames: usize,
    ) -> Result<Self, DspError> {
        let default_algo = match phase {
            ResamplerPhaseMode::LinearPhase => ResamplerAlgorithm::FftExact,
            ResamplerPhaseMode::MinimumPhase => ResamplerAlgorithm::Sinc96Fast,
            ResamplerPhaseMode::GentleRollOff => ResamplerAlgorithm::FftExact,
        };
        Self::new_with_algorithm(
            in_rate,
            out_rate,
            channels,
            default_algo,
            phase,
            chunk_frames,
        )
    }

    /// Creates a new `f64` resampler with an explicit [`ResamplerAlgorithm`] (`FftExact`,
    /// `Sinc512Vhq`, `Sinc256Hq`, `Sinc96Fast`, or `NosZoh`) and [`ResamplerPhaseMode`].
    pub fn new_with_algorithm(
        in_rate: u32,
        out_rate: u32,
        channels: u16,
        algorithm: ResamplerAlgorithm,
        phase: ResamplerPhaseMode,
        chunk_frames: usize,
    ) -> Result<Self, DspError> {
        if in_rate == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }
        if out_rate == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }
        if channels == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        if chunk_frames == 0 {
            return Err(DspError::InvalidChunkSize(0));
        }
        let channels = usize::from(channels);

        if in_rate == out_rate {
            return Ok(Self {
                in_rate,
                out_rate,
                channels,
                algorithm,
                phase,
                chunk_frames,
                core: None,
                input_staging: Vec::new(),
                output_staging: Vec::new(),
                output_delay_frames: 0,
                trim_remaining: 0,
                total_input_frames: 0,
                total_output_frames: 0,
                eof_flushed: false,
            });
        }

        let ratio = f64::from(out_rate) / f64::from(in_rate);
        let gentle_cutoff = (phase == ResamplerPhaseMode::GentleRollOff).then_some(0.89);

        let core = match algorithm {
            ResamplerAlgorithm::NosZoh => ResamplerCore::NosZoh,
            ResamplerAlgorithm::Sinc512Vhq => {
                let sinc_len = match phase {
                    ResamplerPhaseMode::MinimumPhase => 256,
                    _ => 512,
                };
                let params = SincInterpolationParameters {
                    sinc_len,
                    f_cutoff: gentle_cutoff,
                    oversampling_factor: 256,
                    interpolation: SincInterpolationType::Cubic,
                    window: WindowFunction::BlackmanHarris2,
                };
                let sinc = Async::<f64>::new_sinc(
                    ratio,
                    1.0,
                    &params,
                    chunk_frames,
                    channels,
                    FixedAsync::Input,
                )?;
                ResamplerCore::Sinc(Box::new(sinc))
            }
            ResamplerAlgorithm::Sinc256Hq => {
                let sinc_len = match phase {
                    ResamplerPhaseMode::MinimumPhase => 128,
                    _ => 256,
                };
                let params = SincInterpolationParameters {
                    sinc_len,
                    f_cutoff: gentle_cutoff,
                    oversampling_factor: 256,
                    interpolation: SincInterpolationType::Cubic,
                    window: WindowFunction::BlackmanHarris2,
                };
                let sinc = Async::<f64>::new_sinc(
                    ratio,
                    1.0,
                    &params,
                    chunk_frames,
                    channels,
                    FixedAsync::Input,
                )?;
                ResamplerCore::Sinc(Box::new(sinc))
            }
            ResamplerAlgorithm::Sinc96Fast => {
                let params = SincInterpolationParameters {
                    sinc_len: 96,
                    f_cutoff: gentle_cutoff,
                    oversampling_factor: 256,
                    interpolation: SincInterpolationType::Cubic,
                    window: WindowFunction::Blackman2,
                };
                let sinc = Async::<f64>::new_sinc(
                    ratio,
                    1.0,
                    &params,
                    chunk_frames,
                    channels,
                    FixedAsync::Input,
                )?;
                ResamplerCore::Sinc(Box::new(sinc))
            }
            ResamplerAlgorithm::FftExact => match phase {
                ResamplerPhaseMode::LinearPhase => {
                    let gcd = gcd_u32(in_rate, out_rate);
                    let min_in = in_rate / gcd;
                    let min_out = out_rate / gcd;
                    if min_in <= 2048 && min_out <= 2048 {
                        let sub_chunks = (chunk_frames / 256).max(1);
                        let fft = Fft::<f64>::new_custom(
                            in_rate as usize,
                            out_rate as usize,
                            chunk_frames,
                            sub_chunks,
                            channels,
                            WindowFunction::BlackmanHarris2,
                            FixedSync::Input,
                        )?;
                        ResamplerCore::Fft(Box::new(fft))
                    } else {
                        let params = SincInterpolationParameters {
                            sinc_len: 256,
                            f_cutoff: None,
                            oversampling_factor: 256,
                            interpolation: SincInterpolationType::Cubic,
                            window: WindowFunction::BlackmanHarris2,
                        };
                        let sinc = Async::<f64>::new_sinc(
                            ratio,
                            1.0,
                            &params,
                            chunk_frames,
                            channels,
                            FixedAsync::Input,
                        )?;
                        ResamplerCore::Sinc(Box::new(sinc))
                    }
                }
                ResamplerPhaseMode::MinimumPhase => {
                    let params = SincInterpolationParameters {
                        sinc_len: 96,
                        f_cutoff: None,
                        oversampling_factor: 256,
                        interpolation: SincInterpolationType::Cubic,
                        window: WindowFunction::Blackman2,
                    };
                    let sinc = Async::<f64>::new_sinc(
                        ratio,
                        1.0,
                        &params,
                        chunk_frames,
                        channels,
                        FixedAsync::Input,
                    )?;
                    ResamplerCore::Sinc(Box::new(sinc))
                }
                ResamplerPhaseMode::GentleRollOff => {
                    let params = SincInterpolationParameters {
                        sinc_len: 128,
                        f_cutoff: Some(0.89),
                        oversampling_factor: 256,
                        interpolation: SincInterpolationType::Cubic,
                        window: WindowFunction::BlackmanHarris2,
                    };
                    let sinc = Async::<f64>::new_sinc(
                        ratio,
                        1.0,
                        &params,
                        chunk_frames,
                        channels,
                        FixedAsync::Input,
                    )?;
                    ResamplerCore::Sinc(Box::new(sinc))
                }
            },
        };

        let is_zoh = matches!(core, ResamplerCore::NosZoh);
        let max_in = core.input_frames_max(chunk_frames).max(chunk_frames);
        let max_out = if is_zoh {
            0
        } else {
            core.output_frames_max(chunk_frames)
        };
        let output_delay_frames = core.output_delay();

        Ok(Self {
            in_rate,
            out_rate,
            channels,
            algorithm,
            phase,
            chunk_frames,
            core: Some(core),
            input_staging: if is_zoh {
                Vec::new()
            } else {
                Vec::with_capacity(max_in * channels)
            },
            output_staging: vec![0.0; max_out * channels],
            output_delay_frames,
            trim_remaining: output_delay_frames,
            total_input_frames: 0,
            total_output_frames: 0,
            eof_flushed: false,
        })
    }

    /// Configured interpolation algorithm.
    #[inline]
    pub const fn algorithm(&self) -> ResamplerAlgorithm {
        self.algorithm
    }

    /// Configured input sample rate in Hz.
    #[inline]
    pub const fn in_rate(&self) -> u32 {
        self.in_rate
    }

    /// Configured output sample rate in Hz.
    #[inline]
    pub const fn out_rate(&self) -> u32 {
        self.out_rate
    }

    /// Configured digital filter phase mode.
    #[inline]
    pub const fn phase(&self) -> ResamplerPhaseMode {
        self.phase
    }

    /// Returns `true` when `in_rate == out_rate` (bit-transparent bypass).
    #[inline]
    pub const fn is_bypass(&self) -> bool {
        self.core.is_none()
    }

    /// Expected input frames per chunk for steady-state processing.
    #[inline]
    pub fn input_frames_next(&self) -> usize {
        let fallback = self.chunk_frames;
        self.core
            .as_ref()
            .map_or(fallback, |c| c.input_frames_next(fallback))
    }

    /// Filter startup delay in output frames.
    #[inline]
    pub const fn output_delay(&self) -> usize {
        self.output_delay_frames
    }

    /// Resets internal filter state and delay-trimming counters without reallocating.
    pub fn reset(&mut self) {
        if let Some(core) = &mut self.core {
            core.reset();
        }
        self.input_staging.clear();
        self.output_staging.fill(0.0);
        self.trim_remaining = self.output_delay_frames;
        self.total_input_frames = 0;
        self.total_output_frames = 0;
        self.eof_flushed = false;
    }

    /// Processes interleaved `f64` frames from `input`, appending resampled frames to `out`.
    ///
    /// `out` is cleared before writing and retains its existing capacity; once `out` has
    /// sufficient capacity, steady-state calls allocate zero heap bytes.
    ///
    /// Returns the number of output frames written into `out`.
    pub fn process_interleaved(
        &mut self,
        input: &[f64],
        is_eof: bool,
        out: &mut Vec<f64>,
    ) -> Result<usize, DspError> {
        out.clear();
        let channels = self.channels;
        let in_frames = input.len() / channels;

        let Some(core) = &mut self.core else {
            let samples = in_frames * channels;
            if samples > 0 {
                out.extend_from_slice(&input[..samples]);
            }
            self.total_input_frames += in_frames as u64;
            self.total_output_frames += in_frames as u64;
            return Ok(in_frames);
        };

        if matches!(core, ResamplerCore::NosZoh) {
            let chunk_start = self.total_input_frames;
            let chunk_end = chunk_start + in_frames as u64;
            self.total_input_frames = chunk_end;
            let in_r = u128::from(self.in_rate);
            let out_r = u128::from(self.out_rate);
            if in_frames > 0 {
                loop {
                    let src_idx = ((u128::from(self.total_output_frames) * in_r) / out_r) as u64;
                    if src_idx >= chunk_end {
                        break;
                    }
                    let local = (src_idx - chunk_start) as usize;
                    let base = local * channels;
                    out.extend_from_slice(&input[base..base + channels]);
                    self.total_output_frames += 1;
                }
            }
            if is_eof {
                self.eof_flushed = true;
            }
            return Ok(out.len() / channels);
        }

        let default_chunk = self.chunk_frames;
        self.total_input_frames += in_frames as u64;
        let mut cursor_frames = 0usize;

        if !self.input_staging.is_empty() {
            let needed = core.input_frames_next(default_chunk);
            let staged_frames = self.input_staging.len() / channels;
            if staged_frames < needed {
                let take_frames = (needed - staged_frames).min(in_frames);
                if take_frames > 0 {
                    self.input_staging
                        .extend_from_slice(&input[..take_frames * channels]);
                    cursor_frames += take_frames;
                }
            }
            if self.input_staging.len() / channels >= needed {
                let (_consumed, produced) = core.process_into_buffer(
                    &self.input_staging[..needed * channels],
                    needed,
                    channels,
                    &mut self.output_staging,
                    None,
                )?;
                emit_trimmed(
                    &self.output_staging[..produced * channels],
                    produced,
                    channels,
                    &mut self.trim_remaining,
                    &mut self.total_output_frames,
                    None,
                    out,
                );
                let leftover = (self.input_staging.len() / channels) - needed;
                if leftover > 0 {
                    self.input_staging
                        .copy_within(needed * channels..(needed + leftover) * channels, 0);
                }
                self.input_staging.truncate(leftover * channels);
            }
        }

        while in_frames - cursor_frames >= core.input_frames_next(default_chunk) {
            let needed = core.input_frames_next(default_chunk);
            let start = cursor_frames * channels;
            let end = (cursor_frames + needed) * channels;
            let (_consumed, produced) = core.process_into_buffer(
                &input[start..end],
                needed,
                channels,
                &mut self.output_staging,
                None,
            )?;
            emit_trimmed(
                &self.output_staging[..produced * channels],
                produced,
                channels,
                &mut self.trim_remaining,
                &mut self.total_output_frames,
                None,
                out,
            );
            cursor_frames += needed;
        }

        let remaining_frames = in_frames - cursor_frames;
        if remaining_frames > 0 {
            self.input_staging
                .extend_from_slice(&input[cursor_frames * channels..in_frames * channels]);
        }

        if is_eof && !self.eof_flushed {
            self.eof_flushed = true;
            let expected_total_out = (u128::from(self.total_input_frames)
                * u128::from(self.out_rate))
            .div_ceil(u128::from(self.in_rate)) as u64;

            if !self.input_staging.is_empty() {
                let rem = self.input_staging.len() / channels;
                let indexing = Indexing::new().partial_len(rem);
                let (_consumed, produced) = core.process_into_buffer(
                    &self.input_staging[..rem * channels],
                    rem,
                    channels,
                    &mut self.output_staging,
                    Some(&indexing),
                )?;
                emit_trimmed(
                    &self.output_staging[..produced * channels],
                    produced,
                    channels,
                    &mut self.trim_remaining,
                    &mut self.total_output_frames,
                    Some(expected_total_out),
                    out,
                );
                self.input_staging.clear();
            }

            let zero_indexing = Indexing::new().partial_len(0);
            let sub_calls_per_chunk = core
                .input_frames_max(default_chunk)
                .div_ceil(self.chunk_frames)
                .max(1);
            let max_pump_calls = (expected_total_out as usize
                + self.output_delay_frames
                + core.output_frames_max(default_chunk)
                + 1)
                * sub_calls_per_chunk
                + 64;
            let mut pump_calls = 0usize;
            while self.total_output_frames < expected_total_out && pump_calls < max_pump_calls {
                let (_consumed, produced) = core.process_into_buffer(
                    &[],
                    0,
                    channels,
                    &mut self.output_staging,
                    Some(&zero_indexing),
                )?;
                emit_trimmed(
                    &self.output_staging[..produced * channels],
                    produced,
                    channels,
                    &mut self.trim_remaining,
                    &mut self.total_output_frames,
                    Some(expected_total_out),
                    out,
                );
                pump_calls += 1;
            }
        }

        Ok(out.len() / channels)
    }
}

fn emit_trimmed(
    staged: &[f64],
    produced_frames: usize,
    channels: usize,
    trim_remaining: &mut usize,
    total_output_frames: &mut u64,
    cap_total_frames: Option<u64>,
    out: &mut Vec<f64>,
) {
    if produced_frames == 0 {
        return;
    }
    if *trim_remaining >= produced_frames {
        *trim_remaining -= produced_frames;
        return;
    }
    let start_frame = *trim_remaining;
    *trim_remaining = 0;
    let mut kept_frames = produced_frames - start_frame;
    if let Some(cap) = cap_total_frames {
        let headroom = cap.saturating_sub(*total_output_frames) as usize;
        kept_frames = kept_frames.min(headroom);
    }
    if kept_frames == 0 {
        return;
    }
    let start = start_frame * channels;
    let end = (start_frame + kept_frames) * channels;
    out.extend_from_slice(&staged[start..end]);
    *total_output_frames += kept_frames as u64;
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

    use super::*;

    fn measure_tone_db(signal: &[f64], sample_rate: f64, freq_hz: f64) -> f64 {
        let n = signal.len();
        let mut re = 0.0f64;
        let mut im = 0.0f64;
        for (i, &s) in signal.iter().enumerate() {
            // Hann window for sharp sidelobe suppression on non-bin frequencies
            let w = 0.5 * (1.0 - (std::f64::consts::TAU * i as f64 / n as f64).cos());
            let phase = std::f64::consts::TAU * freq_hz * (i as f64 / sample_rate);
            re += s * w * phase.cos();
            im -= s * w * phase.sin();
        }
        // Coherent gain of Hann window is 0.5, and sine amplitude A has N/2 energy -> N/4.
        let mag = (re * re + im * im).sqrt() * (4.0 / n as f64);
        20.0 * mag.max(1.0e-15).log10()
    }

    #[test]
    fn validates_args_and_bypass_when_rates_match() {
        assert!(matches!(
            MasteringResampler::new(0, 48_000, 2, ResamplerPhaseMode::LinearPhase, 1024),
            Err(DspError::InvalidSampleRate(_))
        ));
        assert!(matches!(
            MasteringResampler::new(48_000, 0, 2, ResamplerPhaseMode::LinearPhase, 1024),
            Err(DspError::InvalidSampleRate(_))
        ));
        assert!(matches!(
            MasteringResampler::new(48_000, 48_000, 0, ResamplerPhaseMode::LinearPhase, 1024),
            Err(DspError::InvalidChannels(0))
        ));
        assert!(matches!(
            MasteringResampler::new(48_000, 48_000, 2, ResamplerPhaseMode::LinearPhase, 0),
            Err(DspError::InvalidChunkSize(0))
        ));

        let mut bypass =
            MasteringResampler::new(48_000, 48_000, 2, ResamplerPhaseMode::LinearPhase, 512)
                .unwrap();
        assert!(bypass.is_bypass());
        assert_eq!(bypass.output_delay(), 0);
        let input = [0.25, -0.5, 0.75, -0.125];
        let mut out = Vec::with_capacity(16);
        let produced = bypass.process_interleaved(&input, true, &mut out).unwrap();
        assert_eq!(produced, 2);
        assert_eq!(out, input);
    }

    #[test]
    fn resamples_44100_to_48000_and_96000_to_48000_across_all_phase_modes_zero_alloc() {
        let phases = [
            ResamplerPhaseMode::LinearPhase,
            ResamplerPhaseMode::MinimumPhase,
            ResamplerPhaseMode::GentleRollOff,
        ];

        for phase in phases {
            // 1. Passband accuracy (1 kHz + 18 kHz) on 44.1 -> 48 kHz and 96 -> 48 kHz.
            for (in_rate, out_rate) in [(44_100u32, 48_000u32), (96_000u32, 48_000u32)] {
                let mut resampler =
                    MasteringResampler::new(in_rate, out_rate, 2, phase, 1024).unwrap();
                assert!(!resampler.is_bypass());
                let total_in_frames = in_rate as usize; // 1 second
                let mut input = vec![0.0f64; total_in_frames * 2];
                for f in 0..total_in_frames {
                    let t = f as f64 / f64::from(in_rate);
                    let s = 0.45 * (std::f64::consts::TAU * 1_000.0 * t).sin()
                        + 0.45 * (std::f64::consts::TAU * 18_000.0 * t).sin();
                    input[f * 2] = s;
                    input[f * 2 + 1] = s;
                }

                let chunk = resampler.input_frames_next();
                let mut chunk_out = Vec::with_capacity(chunk * 4 * 2);
                let mut collected_l = Vec::with_capacity(out_rate as usize + 1024);

                let mut pos = 0usize;
                while pos < total_in_frames {
                    let end = (pos + chunk).min(total_in_frames);
                    let is_eof = end == total_in_frames;
                    let slice = &input[pos * 2..end * 2];
                    if !is_eof && pos > 0 {
                        reset_violation_count();
                        assert_no_alloc(|| {
                            resampler
                                .process_interleaved(slice, false, &mut chunk_out)
                                .unwrap();
                        });
                        assert_eq!(
                            violation_count(),
                            0,
                            "{phase:?} {in_rate}->{out_rate} allocated in steady state"
                        );
                    } else {
                        resampler
                            .process_interleaved(slice, is_eof, &mut chunk_out)
                            .unwrap();
                    }
                    let (out_frames, _) = chunk_out.as_chunks::<2>();
                    for frame in out_frames {
                        collected_l.push(frame[0]);
                    }
                    pos = end;
                }

                assert_eq!(collected_l.len(), out_rate as usize);
                // Measure interior steady-state window (skip boundary transient).
                let interior = &collected_l[4096..collected_l.len() - 4096];
                let expected_db = 20.0 * 0.45_f64.log10();
                let db_1k = measure_tone_db(interior, f64::from(out_rate), 1_000.0);
                let db_18k = measure_tone_db(interior, f64::from(out_rate), 18_000.0);
                assert!(
                    (db_1k - expected_db).abs() < 0.05,
                    "{phase:?} {in_rate}->{out_rate} 1kHz error: {db_1k} vs {expected_db}"
                );
                assert!(
                    (db_18k - expected_db).abs() < 0.05,
                    "{phase:?} {in_rate}->{out_rate} 18kHz error: {db_18k} vs {expected_db}"
                );

                // Reset and verify reuse.
                resampler.reset();
            }

            // 2. Stopband / aliasing rejection > 120 dB on 96 kHz -> 48 kHz with 30 kHz stopband tone
            // (which would alias to 18 kHz if unfiltered!).
            let mut down = MasteringResampler::new(96_000, 48_000, 1, phase, 1024).unwrap();
            let frames = 96_000;
            let stopband: Vec<f64> = (0..frames)
                .map(|f| (std::f64::consts::TAU * 30_000.0 * (f as f64 / 96_000.0)).sin())
                .collect();
            let mut chunk_out = Vec::with_capacity(4096);
            let mut out_mono = Vec::with_capacity(50_000);
            let chunk = down.input_frames_next();
            let mut pos = 0usize;
            while pos < frames {
                let end = (pos + chunk).min(frames);
                down.process_interleaved(&stopband[pos..end], end == frames, &mut chunk_out)
                    .unwrap();
                out_mono.extend_from_slice(&chunk_out);
                pos = end;
            }
            let interior = &out_mono[4096..out_mono.len() - 4096];
            let alias_db = measure_tone_db(interior, 48_000.0, 18_000.0);
            assert!(
                alias_db < -120.0,
                "{phase:?} 96->48 aliasing rejection too weak: {alias_db} dB"
            );
        }
    }

    #[test]
    fn phase_modes_have_distinct_delay_and_impulse_characteristics() {
        let lin = MasteringResampler::new(44_100, 48_000, 1, ResamplerPhaseMode::LinearPhase, 1024)
            .unwrap();
        let min =
            MasteringResampler::new(44_100, 48_000, 1, ResamplerPhaseMode::MinimumPhase, 1024)
                .unwrap();
        let gentle =
            MasteringResampler::new(44_100, 48_000, 1, ResamplerPhaseMode::GentleRollOff, 1024)
                .unwrap();
        assert!(min.output_delay() < gentle.output_delay());
        assert!(min.output_delay() < lin.output_delay());
    }

    #[test]
    fn extreme_ratios_short_eof_and_midstream_reset_determinism() {
        // 1. Extreme upsampling (8_000 -> 192_000) and downsampling (192_000 -> 44_100).
        for (in_rate, out_rate) in [(8_000u32, 192_000u32), (192_000u32, 44_100u32)] {
            for phase in [
                ResamplerPhaseMode::LinearPhase,
                ResamplerPhaseMode::MinimumPhase,
                ResamplerPhaseMode::GentleRollOff,
            ] {
                let mut resampler =
                    MasteringResampler::new(in_rate, out_rate, 2, phase, 512).unwrap();
                let frames_in = (in_rate / 4) as usize; // 250 ms
                let input: Vec<f64> = (0..frames_in * 2)
                    .map(|i| {
                        let f = i / 2;
                        let t = f as f64 / f64::from(in_rate);
                        0.5 * (std::f64::consts::TAU * 500.0 * t).sin()
                    })
                    .collect();
                let mut chunk_out = Vec::with_capacity(65_536);
                let mut collected = Vec::new();
                let chunk = resampler.input_frames_next();
                let mut pos = 0usize;
                while pos < frames_in {
                    let end = (pos + chunk).min(frames_in);
                    resampler
                        .process_interleaved(
                            &input[pos * 2..end * 2],
                            end == frames_in,
                            &mut chunk_out,
                        )
                        .unwrap();
                    collected.extend_from_slice(&chunk_out);
                    pos = end;
                }
                let expected_out = ((u128::from(frames_in as u64) * u128::from(out_rate))
                    .div_ceil(u128::from(in_rate))) as usize;
                assert_eq!(
                    collected.len() / 2,
                    expected_out,
                    "{phase:?} {in_rate}->{out_rate} output frame mismatch"
                );
                assert!(collected.iter().all(|s| s.is_finite()));
            }
        }

        // 2. 0-frame and 1-frame is_eof = true across all phase modes.
        for phase in [
            ResamplerPhaseMode::LinearPhase,
            ResamplerPhaseMode::MinimumPhase,
            ResamplerPhaseMode::GentleRollOff,
        ] {
            let mut r0 = MasteringResampler::new(44_100, 48_000, 2, phase, 512).unwrap();
            let mut out = Vec::with_capacity(2048);
            let n0 = r0.process_interleaved(&[], true, &mut out).unwrap();
            assert_eq!(n0, 0);
            assert!(out.is_empty());

            let mut r1 = MasteringResampler::new(192_000, 44_100, 2, phase, 64).unwrap();
            let n1 = r1
                .process_interleaved(&[0.5, -0.5], true, &mut out)
                .unwrap();
            assert_eq!(n1, 1);
            assert_eq!(out.len(), 2);
            assert!(out.iter().all(|s| s.is_finite()));
        }

        // 3. Mid-stream reset() produces bit-identical output on replay.
        for phase in [
            ResamplerPhaseMode::LinearPhase,
            ResamplerPhaseMode::MinimumPhase,
            ResamplerPhaseMode::GentleRollOff,
        ] {
            let mut resampler = MasteringResampler::new(44_100, 48_000, 2, phase, 512).unwrap();
            let clip: Vec<f64> = (0..4_410 * 2)
                .map(|i| ((i / 2) as f64 / 44_100.0 * 440.0 * std::f64::consts::TAU).sin() * 0.4)
                .collect();
            let run_once = |r: &mut MasteringResampler| -> Vec<f64> {
                let mut tmp = Vec::with_capacity(8192);
                let mut acc = Vec::new();
                r.process_interleaved(&clip[..2048], false, &mut tmp)
                    .unwrap();
                acc.extend_from_slice(&tmp);
                r.process_interleaved(&clip[2048..], true, &mut tmp)
                    .unwrap();
                acc.extend_from_slice(&tmp);
                acc
            };
            let first = run_once(&mut resampler);
            // Process partial noise mid-stream, then reset and verify exact determinism.
            let mut scratch = Vec::with_capacity(4096);
            resampler
                .process_interleaved(&vec![0.75; 1024], false, &mut scratch)
                .unwrap();
            resampler.reset();
            let second = run_once(&mut resampler);
            assert_eq!(first, second, "{phase:?} reset() was not bit-identical");
        }
    }
}
