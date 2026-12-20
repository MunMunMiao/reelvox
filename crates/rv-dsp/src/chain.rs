//! Ordered dynamic 64-bit `f64` DSP node chain runner (`DspNodeChain`) executing all 10
//! [`DspProcessorConfig`] variants in exact user order with zero steady-state heap allocations.

use std::collections::BTreeMap;
use std::sync::Arc;

use rv_core::{
    ConvolverConfig, DspChainNode, DspProcessorConfig, DspProcessorKind, ResamplerDspConfig,
    ResamplerPhaseMode,
};

use crate::channel_mixer::StereoMatrixProcessor;
use crate::compressor::DynamicCompressor;
use crate::convolver::{CONVOLVER_PARTITION_FRAMES, FirConvolver};
use crate::crossfeed::CrossfeedStage;
use crate::eq::DspError;
use crate::graphic_eq::GraphicEqProcessor;
use crate::limiter::TruePeakLimiter;
use crate::loudness::{LoudnessNormalizer, TrackLoudnessContext};
use crate::peq::ParametricEqProcessor;
use crate::pitch_tempo::PitchTempoProcessor;
use crate::resampler::{MasteringResampler, resolve_resampler_target_rate};

/// Pre-decoded impulse response samples supplied to [`DspNodeChain`] (keyed by node ID or `ir_path`).
#[derive(Debug, Clone)]
pub struct ConvolverIrData {
    pub samples: Arc<[f64]>,
    pub channels: u16,
    pub sample_rate: u32,
}

impl ConvolverIrData {
    pub fn new(samples: impl Into<Arc<[f64]>>, channels: u16, sample_rate: u32) -> Self {
        Self {
            samples: samples.into(),
            channels,
            sample_rate: sample_rate.max(1),
        }
    }
}

/// Construction options for [`DspNodeChain`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DspChainOptions {
    pub loudness_context: TrackLoudnessContext,
    pub max_hardware_sample_rate: Option<u32>,
    pub max_chunk_frames: usize,
}

impl Default for DspChainOptions {
    fn default() -> Self {
        Self {
            loudness_context: TrackLoudnessContext::default(),
            max_hardware_sample_rate: None,
            max_chunk_frames: 4_096,
        }
    }
}

/// Per-node realtime gain-reduction metering readout for `#07 GainLimiter` and `#08 DynamicCompressor`.
#[derive(Debug, Clone, PartialEq)]
pub struct DspNodeMeterReadout {
    pub node_id: String,
    pub kind: DspProcessorKind,
    pub gain_reduction_db: f64,
}

#[derive(Debug)]
struct StreamingConvolverStage {
    channels: usize,
    config: ConvolverConfig,
    convolver: Option<FirConvolver>,
    pending: Vec<f64>,
}

impl StreamingConvolverStage {
    fn new(
        channels: u16,
        stage_rate: u32,
        config: &ConvolverConfig,
        ir: Option<&ConvolverIrData>,
        max_chunk_frames: usize,
    ) -> Result<Self, DspError> {
        let ch = usize::from(channels);
        let has_ir_path = config
            .ir_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());

        let convolver = if config.enabled
            && config.mix_percent > 0
            && has_ir_path
            && let Some(ir_data) = ir
        {
            let aligned_samples: Vec<f64>;
            let ir_slice: &[f64] = if ir_data.sample_rate == stage_rate {
                &ir_data.samples
            } else {
                let mut resamp = MasteringResampler::new(
                    ir_data.sample_rate,
                    stage_rate,
                    ir_data.channels,
                    ResamplerPhaseMode::LinearPhase,
                    1_024,
                )?;
                let mut tmp = Vec::new();
                resamp.process_interleaved(&ir_data.samples, true, &mut tmp)?;
                aligned_samples = tmp;
                &aligned_samples
            };

            // Gracefully pass through if IR channel topology doesn't match track channel count
            // (e.g. 4-channel True-Stereo IR on a 1-channel mono track).
            FirConvolver::new(
                ir_slice,
                ir_data.channels,
                channels,
                config.mix_percent,
                config.auto_normalize,
                config.gain_trim_db,
            )
            .ok()
        } else {
            None
        };

        let pending_cap = if convolver.is_some() {
            (CONVOLVER_PARTITION_FRAMES * 4 + max_chunk_frames * 2) * ch
        } else {
            0
        };

        Ok(Self {
            channels: ch,
            config: config.clone(),
            convolver,
            pending: Vec::with_capacity(pending_cap),
        })
    }

    fn reset(&mut self) {
        if let Some(conv) = &mut self.convolver {
            conv.reset();
        }
        self.pending.clear();
    }

    fn is_passthrough(&self) -> bool {
        self.convolver.is_none()
    }

    fn process_into(&mut self, input: &[f64], is_eof: bool, out: &mut Vec<f64>) {
        out.clear();
        let Some(conv) = &mut self.convolver else {
            out.extend_from_slice(input);
            return;
        };

        let block_samples = CONVOLVER_PARTITION_FRAMES * self.channels;
        if !input.is_empty() {
            self.pending.extend_from_slice(input);
        }

        let full_blocks = self.pending.len() / block_samples;
        if full_blocks > 0 {
            let emit_samples = full_blocks * block_samples;
            out.extend_from_slice(&self.pending[..emit_samples]);
            conv.process_inplace_f64(&mut out[..emit_samples]);
            let rem = self.pending.len() - emit_samples;
            if rem > 0 {
                self.pending
                    .copy_within(emit_samples..emit_samples + rem, 0);
            }
            self.pending.truncate(rem);
        }

        if is_eof && !self.pending.is_empty() {
            let start = out.len();
            out.extend_from_slice(&self.pending);
            self.pending.clear();
            conv.process_inplace_f64(&mut out[start..]);
        }
    }
}

#[derive(Debug)]
enum CompiledProcessor {
    ParametricEq(ParametricEqProcessor),
    GraphicEq(GraphicEqProcessor),
    FirConvolver(StreamingConvolverStage),
    Resampler {
        config: ResamplerDspConfig,
        resampler: MasteringResampler,
    },
    Crossfeed(CrossfeedStage),
    Loudness(LoudnessNormalizer),
    GainLimiter(TruePeakLimiter),
    DynamicCompressor(DynamicCompressor),
    StereoMatrix(StereoMatrixProcessor),
    PitchTempo(PitchTempoProcessor),
}

#[derive(Debug)]
struct CompiledNode {
    id: String,
    stage_sample_rate: u32,
    processor: CompiledProcessor,
}

/// Ordered 64-bit `f64` DSP chain executing `&[DspChainNode]` sequentially with zero steady-state
/// heap allocations.
#[derive(Debug)]
pub struct DspNodeChain {
    channels: u16,
    input_sample_rate: u32,
    output_sample_rate: u32,
    tempo_factor: f64,
    nodes: Vec<CompiledNode>,
    buf_a: Vec<f64>,
    buf_b: Vec<f64>,
}

impl DspNodeChain {
    /// Compiles an ordered [`DspNodeChain`] from `nodes` (skipping disabled nodes).
    pub fn new(
        nodes: &[DspChainNode],
        input_sample_rate: u32,
        channels: u16,
        irs: &BTreeMap<String, ConvolverIrData>,
        options: DspChainOptions,
    ) -> Result<Self, DspError> {
        if channels == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        if input_sample_rate == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }

        let max_chunk = options.max_chunk_frames.max(2_048);
        let mut current_rate = input_sample_rate;
        let mut max_seen_rate = input_sample_rate;
        let mut tempo_factor = 1.0_f64;
        let mut compiled = Vec::with_capacity(nodes.len());

        for node in nodes {
            if !node.enabled {
                continue;
            }
            let stage_rate = current_rate;
            let processor = match &node.processor {
                DspProcessorConfig::ParametricEq(cfg) => CompiledProcessor::ParametricEq(
                    ParametricEqProcessor::new(channels, stage_rate, cfg)?,
                ),
                DspProcessorConfig::GraphicEq(cfg) => CompiledProcessor::GraphicEq(
                    GraphicEqProcessor::new(channels, stage_rate, cfg)?,
                ),
                DspProcessorConfig::FirConvolver(cfg) => {
                    let ir = irs.get(&node.id).or_else(|| {
                        cfg.ir_path
                            .as_deref()
                            .map(str::trim)
                            .filter(|p| !p.is_empty())
                            .and_then(|p| irs.get(p))
                    });
                    // Scale chunk capacity for any upstream upsampling already applied.
                    let rate_mult = (stage_rate as usize)
                        .div_ceil(input_sample_rate as usize)
                        .max(1);
                    CompiledProcessor::FirConvolver(StreamingConvolverStage::new(
                        channels,
                        stage_rate,
                        cfg,
                        ir,
                        max_chunk * rate_mult,
                    )?)
                }
                DspProcessorConfig::Resampler(cfg) => {
                    let target_rate = resolve_resampler_target_rate(
                        stage_rate,
                        cfg.target,
                        options.max_hardware_sample_rate,
                    );
                    let rate_mult = (stage_rate as usize)
                        .div_ceil(input_sample_rate as usize)
                        .max(1);
                    let resampler = MasteringResampler::new_with_algorithm(
                        stage_rate,
                        target_rate,
                        channels,
                        cfg.algorithm,
                        cfg.phase,
                        (max_chunk * rate_mult).max(1_024),
                    )?;
                    current_rate = target_rate;
                    max_seen_rate = max_seen_rate.max(current_rate);
                    CompiledProcessor::Resampler {
                        config: *cfg,
                        resampler,
                    }
                }
                DspProcessorConfig::Crossfeed(cfg) => {
                    CompiledProcessor::Crossfeed(CrossfeedStage::from_config(stage_rate, cfg))
                }
                DspProcessorConfig::Loudness(cfg) => CompiledProcessor::Loudness(
                    LoudnessNormalizer::new(channels, cfg, options.loudness_context)?,
                ),
                DspProcessorConfig::GainLimiter(cfg) => CompiledProcessor::GainLimiter(
                    TruePeakLimiter::new(channels, stage_rate, *cfg)?,
                ),
                DspProcessorConfig::DynamicCompressor(cfg) => CompiledProcessor::DynamicCompressor(
                    DynamicCompressor::new(channels, stage_rate, *cfg)?,
                ),
                DspProcessorConfig::StereoMatrix(cfg) => {
                    CompiledProcessor::StereoMatrix(StereoMatrixProcessor::new(channels, *cfg)?)
                }
                DspProcessorConfig::PitchTempo(cfg) => {
                    let rate_mult = (stage_rate as usize)
                        .div_ceil(input_sample_rate as usize)
                        .max(1);
                    let pt = PitchTempoProcessor::new(
                        channels,
                        stage_rate,
                        *cfg,
                        max_chunk * rate_mult,
                    )?;
                    tempo_factor *= pt.effective_tempo_factor();
                    CompiledProcessor::PitchTempo(pt)
                }
            };

            compiled.push(CompiledNode {
                id: node.id.clone(),
                stage_sample_rate: stage_rate,
                processor,
            });
        }

        // Pre-allocate ping-pong buffers generously for maximum upsampling * maximum 2x stretch.
        let max_rate_mult = (max_seen_rate as usize)
            .div_ceil(input_sample_rate as usize)
            .max(1);
        let ping_pong_samples = (max_chunk * max_rate_mult * 4 + CONVOLVER_PARTITION_FRAMES * 4)
            * usize::from(channels);

        Ok(Self {
            channels,
            input_sample_rate,
            output_sample_rate: current_rate,
            tempo_factor,
            nodes: compiled,
            buf_a: Vec::with_capacity(ping_pong_samples),
            buf_b: Vec::with_capacity(ping_pong_samples),
        })
    }

    /// Creates an empty bit-transparent bypass chain.
    pub fn bypass(input_sample_rate: u32, channels: u16) -> Result<Self, DspError> {
        Self::new(
            &[],
            input_sample_rate,
            channels,
            &BTreeMap::new(),
            DspChainOptions::default(),
        )
    }

    /// Attempts to update all active node parameters smoothly in place without rebuilding FFT/Sinc
    /// plans or dropping filter delay lines.
    ///
    /// Returns `true` if the active node sequence, convolver IR configs, and resampler configs are
    /// structurally compatible and were updated in place; returns `false` if the caller should
    /// construct a new [`DspNodeChain`] via [`DspNodeChain::new`].
    pub fn try_update_in_place(
        &mut self,
        nodes: &[DspChainNode],
        loudness_context: TrackLoudnessContext,
        max_hardware_sample_rate: Option<u32>,
    ) -> bool {
        let enabled_count = nodes.iter().filter(|n| n.enabled).count();
        if enabled_count != self.nodes.len() {
            return false;
        }

        // First pass: verify IDs, kinds, convolver configs, and resampler target rates match.
        let mut check_rate = self.input_sample_rate;
        for (compiled, raw) in self.nodes.iter().zip(nodes.iter().filter(|n| n.enabled)) {
            if compiled.id != raw.id || compiled.stage_sample_rate != check_rate {
                return false;
            }
            match (&compiled.processor, &raw.processor) {
                (CompiledProcessor::ParametricEq(_), DspProcessorConfig::ParametricEq(cfg)) => {
                    if cfg.bands.len() > rv_core::MAX_PEQ_BANDS {
                        return false;
                    }
                }
                (CompiledProcessor::GraphicEq(_), DspProcessorConfig::GraphicEq(_)) => {}
                (CompiledProcessor::FirConvolver(st), DspProcessorConfig::FirConvolver(cfg)) => {
                    if &st.config != cfg {
                        return false;
                    }
                }
                (
                    CompiledProcessor::Resampler { config, .. },
                    DspProcessorConfig::Resampler(cfg),
                ) => {
                    let next_rate = resolve_resampler_target_rate(
                        check_rate,
                        cfg.target,
                        max_hardware_sample_rate,
                    );
                    if config != cfg {
                        return false;
                    }
                    check_rate = next_rate;
                }
                (CompiledProcessor::Crossfeed(_), DspProcessorConfig::Crossfeed(_)) => {}
                (CompiledProcessor::Loudness(_), DspProcessorConfig::Loudness(_)) => {}
                (CompiledProcessor::GainLimiter(_), DspProcessorConfig::GainLimiter(_)) => {}
                (
                    CompiledProcessor::DynamicCompressor(_),
                    DspProcessorConfig::DynamicCompressor(_),
                ) => {}
                (CompiledProcessor::StereoMatrix(_), DspProcessorConfig::StereoMatrix(_)) => {}
                (CompiledProcessor::PitchTempo(_), DspProcessorConfig::PitchTempo(_)) => {}
                _ => return false,
            }
        }
        if check_rate != self.output_sample_rate {
            return false;
        }

        // Second pass: apply all parameter updates in place with zero heap allocations.
        let mut new_tempo = 1.0_f64;
        for (compiled, raw) in self
            .nodes
            .iter_mut()
            .zip(nodes.iter().filter(|n| n.enabled))
        {
            let sr = compiled.stage_sample_rate;
            match (&mut compiled.processor, &raw.processor) {
                (CompiledProcessor::ParametricEq(p), DspProcessorConfig::ParametricEq(cfg)) => {
                    if p.update_config(cfg, sr).is_err() {
                        return false;
                    }
                }
                (CompiledProcessor::GraphicEq(p), DspProcessorConfig::GraphicEq(cfg)) => {
                    if p.update_config(cfg, sr).is_err() {
                        return false;
                    }
                }
                (CompiledProcessor::FirConvolver(_), DspProcessorConfig::FirConvolver(_)) => {}
                (CompiledProcessor::Resampler { .. }, DspProcessorConfig::Resampler(_)) => {}
                (CompiledProcessor::Crossfeed(p), DspProcessorConfig::Crossfeed(cfg)) => {
                    p.set_config(sr, cfg);
                }
                (CompiledProcessor::Loudness(p), DspProcessorConfig::Loudness(cfg)) => {
                    p.update_config(cfg, loudness_context);
                }
                (CompiledProcessor::GainLimiter(p), DspProcessorConfig::GainLimiter(cfg)) => {
                    p.update_config(*cfg, sr);
                }
                (
                    CompiledProcessor::DynamicCompressor(p),
                    DspProcessorConfig::DynamicCompressor(cfg),
                ) => {
                    p.update_config(*cfg, sr);
                }
                (CompiledProcessor::StereoMatrix(p), DspProcessorConfig::StereoMatrix(cfg)) => {
                    p.update_config(*cfg);
                }
                (CompiledProcessor::PitchTempo(p), DspProcessorConfig::PitchTempo(cfg)) => {
                    p.update_config(*cfg, sr);
                    new_tempo *= p.effective_tempo_factor();
                }
                _ => return false,
            }
        }
        self.tempo_factor = new_tempo;
        true
    }

    #[inline]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    #[inline]
    pub const fn input_sample_rate(&self) -> u32 {
        self.input_sample_rate
    }

    #[inline]
    pub const fn output_sample_rate(&self) -> u32 {
        self.output_sample_rate
    }

    /// Combined tempo speed factor across any active `#10 PitchTempo` nodes (`1.0` normally).
    #[inline]
    pub const fn effective_tempo_factor(&self) -> f64 {
        self.tempo_factor
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    #[inline]
    pub fn active_node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Queries the realtime gain-reduction readout (`>= 0.0` dB) for a `#07 GainLimiter` or
    /// `#08 DynamicCompressor` node by `node_id`.
    pub fn node_gain_reduction_db(&self, node_id: &str) -> Option<f64> {
        let node = self.nodes.iter().find(|n| n.id == node_id)?;
        match &node.processor {
            CompiledProcessor::GainLimiter(lim) => Some(lim.gain_reduction_db()),
            CompiledProcessor::DynamicCompressor(comp) => Some(comp.gain_reduction_db()),
            _ => None,
        }
    }

    /// Snapshots realtime gain-reduction readouts for all active `#07 GainLimiter` and
    /// `#08 DynamicCompressor` nodes in the chain.
    pub fn gain_reduction_readouts(&self) -> Vec<DspNodeMeterReadout> {
        let mut out = Vec::new();
        for node in &self.nodes {
            match &node.processor {
                CompiledProcessor::GainLimiter(lim) => out.push(DspNodeMeterReadout {
                    node_id: node.id.clone(),
                    kind: DspProcessorKind::GainLimiter,
                    gain_reduction_db: lim.gain_reduction_db(),
                }),
                CompiledProcessor::DynamicCompressor(comp) => out.push(DspNodeMeterReadout {
                    node_id: node.id.clone(),
                    kind: DspProcessorKind::DynamicCompressor,
                    gain_reduction_db: comp.gain_reduction_db(),
                }),
                _ => {}
            }
        }
        out
    }

    /// Resets all filter, convolver, limiter, resampler, and WSOLA histories with zero heap
    /// allocations.
    pub fn reset(&mut self) {
        for node in &mut self.nodes {
            match &mut node.processor {
                CompiledProcessor::ParametricEq(p) => p.reset(),
                CompiledProcessor::GraphicEq(p) => p.reset(),
                CompiledProcessor::FirConvolver(p) => p.reset(),
                CompiledProcessor::Resampler { resampler, .. } => resampler.reset(),
                CompiledProcessor::Crossfeed(p) => p.reset(),
                CompiledProcessor::Loudness(p) => p.reset(),
                CompiledProcessor::GainLimiter(p) => p.reset(),
                CompiledProcessor::DynamicCompressor(p) => p.reset(),
                CompiledProcessor::StereoMatrix(p) => p.reset(),
                CompiledProcessor::PitchTempo(p) => p.reset(),
            }
        }
        self.buf_a.clear();
        self.buf_b.clear();
    }

    /// Executes all enabled nodes in exact user order on `input`, writing the resulting
    /// interleaved `f64` frames into `out` and returning the number of output frames written.
    ///
    /// Once `out` has sufficient pre-allocated capacity, steady-state calls allocate **zero**
    /// heap bytes.
    pub fn process_interleaved(
        &mut self,
        input: &[f64],
        is_eof: bool,
        out: &mut Vec<f64>,
    ) -> Result<usize, DspError> {
        out.clear();
        let ch = usize::from(self.channels);
        let aligned = (input.len() / ch) * ch;

        if self.nodes.is_empty() {
            if aligned > 0 {
                out.extend_from_slice(&input[..aligned]);
            }
            return Ok(aligned / ch);
        }

        self.buf_a.clear();
        if aligned > 0 {
            self.buf_a.extend_from_slice(&input[..aligned]);
        }

        for node in &mut self.nodes {
            match &mut node.processor {
                CompiledProcessor::ParametricEq(p) => {
                    p.process_inplace_f64(&mut self.buf_a);
                }
                CompiledProcessor::GraphicEq(p) => {
                    p.process_inplace_f64(&mut self.buf_a);
                }
                CompiledProcessor::FirConvolver(p) => {
                    if !p.is_passthrough() {
                        p.process_into(&self.buf_a, is_eof, &mut self.buf_b);
                        std::mem::swap(&mut self.buf_a, &mut self.buf_b);
                    }
                }
                CompiledProcessor::Resampler { resampler, .. } => {
                    if !resampler.is_bypass() {
                        resampler.process_interleaved(&self.buf_a, is_eof, &mut self.buf_b)?;
                        std::mem::swap(&mut self.buf_a, &mut self.buf_b);
                    }
                }
                CompiledProcessor::Crossfeed(p) => {
                    if ch == 2 {
                        p.process_stereo_inplace_f64(&mut self.buf_a);
                    }
                }
                CompiledProcessor::Loudness(p) => {
                    p.process_inplace_f64(&mut self.buf_a);
                }
                CompiledProcessor::GainLimiter(p) => {
                    p.process_inplace_f64(&mut self.buf_a);
                }
                CompiledProcessor::DynamicCompressor(p) => {
                    p.process_inplace_f64(&mut self.buf_a);
                }
                CompiledProcessor::StereoMatrix(p) => {
                    p.process_inplace_f64(&mut self.buf_a);
                }
                CompiledProcessor::PitchTempo(p) => {
                    if !p.is_bypass() {
                        p.process_interleaved(&self.buf_a, is_eof, &mut self.buf_b);
                        std::mem::swap(&mut self.buf_a, &mut self.buf_b);
                    }
                }
            }
        }

        out.extend_from_slice(&self.buf_a);
        Ok(out.len() / ch)
    }

    /// Returns `true` when every enabled node in this chain preserves exact per-block frame counts
    /// and can execute directly in-place on an audio callback slice without internal FIFO buffering
    /// (`#01 ParametricEq`, `#02 GraphicEq`, `#05 Crossfeed`, `#06 Loudness`, `#07 GainLimiter`,
    /// `#08 DynamicCompressor`, `#09 StereoMatrix`, plus passthrough `#03`/`#04`/`#10`).
    pub fn is_fixed_frame_inplace(&self) -> bool {
        self.input_sample_rate == self.output_sample_rate
            && self.nodes.iter().all(|node| match &node.processor {
                CompiledProcessor::FirConvolver(p) => p.is_passthrough(),
                CompiledProcessor::Resampler { resampler, .. } => resampler.is_bypass(),
                CompiledProcessor::PitchTempo(p) => p.is_bypass(),
                CompiledProcessor::ParametricEq(_)
                | CompiledProcessor::GraphicEq(_)
                | CompiledProcessor::Crossfeed(_)
                | CompiledProcessor::Loudness(_)
                | CompiledProcessor::GainLimiter(_)
                | CompiledProcessor::DynamicCompressor(_)
                | CompiledProcessor::StereoMatrix(_) => true,
            })
    }

    /// Zero-allocation direct in-place processor for fixed-frame-count chains
    /// (`self.is_fixed_frame_inplace() == true`). Executes all enabled nodes in exact user order
    /// directly on `block` without touching internal scratch `Vec`s.
    pub fn process_fixed_inplace_f64(&mut self, block: &mut [f64]) {
        let ch = usize::from(self.channels);
        let aligned = (block.len() / ch) * ch;
        if aligned == 0 || self.nodes.is_empty() {
            return;
        }
        let slice = &mut block[..aligned];
        for node in &mut self.nodes {
            match &mut node.processor {
                CompiledProcessor::ParametricEq(p) => p.process_inplace_f64(slice),
                CompiledProcessor::GraphicEq(p) => p.process_inplace_f64(slice),
                CompiledProcessor::Crossfeed(p) => {
                    if ch == 2 {
                        p.process_stereo_inplace_f64(slice);
                    }
                }
                CompiledProcessor::Loudness(p) => p.process_inplace_f64(slice),
                CompiledProcessor::GainLimiter(p) => p.process_inplace_f64(slice),
                CompiledProcessor::DynamicCompressor(p) => p.process_inplace_f64(slice),
                CompiledProcessor::StereoMatrix(p) => p.process_inplace_f64(slice),
                CompiledProcessor::FirConvolver(_)
                | CompiledProcessor::Resampler { .. }
                | CompiledProcessor::PitchTempo(_) => {}
            }
        }
    }

    /// Zero-allocation visitor yielding `(slot_index, node_id, kind, gain_reduction_db)` for all
    /// active `#07 GainLimiter` and `#08 DynamicCompressor` nodes in the chain.
    pub fn for_each_meter_readout(
        &self,
        mut visit: impl FnMut(usize, &str, DspProcessorKind, f64),
    ) {
        let mut slot = 0usize;
        for node in &self.nodes {
            match &node.processor {
                CompiledProcessor::GainLimiter(lim) => {
                    visit(
                        slot,
                        &node.id,
                        DspProcessorKind::GainLimiter,
                        lim.gain_reduction_db(),
                    );
                    slot += 1;
                }
                CompiledProcessor::DynamicCompressor(comp) => {
                    visit(
                        slot,
                        &node.id,
                        DspProcessorKind::DynamicCompressor,
                        comp.gain_reduction_db(),
                    );
                    slot += 1;
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};
    use rv_core::{
        CompressorPreset, ConvolverConfig, CrossfeedDspConfig, CrossfeedPreset,
        DynamicCompressorConfig, EqCurvePreset, GainLimiterConfig, GraphicEqBandCount,
        GraphicEqConfig, LoudnessDspConfig, LoudnessNormMode, ParametricEqConfig, PitchTempoConfig,
        ResamplerAlgorithm, ResamplerDspConfig, ResamplerRateTarget, StereoMatrixConfig,
    };

    use super::*;

    #[test]
    fn dsp_node_chain_runs_all_10_processors_zero_alloc_and_respects_exact_user_ordering() {
        let sr = 48_000_u32;
        let mut irs = BTreeMap::new();
        irs.insert(
            "ir.wav".to_owned(),
            ConvolverIrData::new(vec![1.0, 0.0, 0.0, 0.0], 1, sr),
        );

        let all_ten = vec![
            DspChainNode {
                id: "n1".into(),
                enabled: true,
                processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
                    curve: EqCurvePreset::StudioMonitor,
                    auto_preamp: true,
                    preamp_db: 0.0,
                    bands: EqCurvePreset::StudioMonitor.to_peq_bands(),
                }),
            },
            DspChainNode {
                id: "n2".into(),
                enabled: true,
                processor: DspProcessorConfig::GraphicEq(GraphicEqConfig {
                    band_count: GraphicEqBandCount::Bands10,
                    curve: EqCurvePreset::Classical,
                    preamp_db: -1.0,
                    ..GraphicEqConfig::default()
                }),
            },
            DspChainNode {
                id: "n3".into(),
                enabled: true,
                processor: DspProcessorConfig::FirConvolver(ConvolverConfig {
                    enabled: true,
                    ir_path: Some("ir.wav".into()),
                    mix_percent: 50,
                    auto_normalize: true,
                    gain_trim_db: 0.0,
                }),
            },
            DspChainNode {
                id: "n4-missing-ir".into(),
                enabled: true,
                processor: DspProcessorConfig::FirConvolver(ConvolverConfig {
                    enabled: true,
                    ir_path: Some("nonexistent.wav".into()),
                    mix_percent: 100,
                    auto_normalize: true,
                    gain_trim_db: 0.0,
                }),
            },
            DspChainNode {
                id: "n5".into(),
                enabled: true,
                processor: DspProcessorConfig::Crossfeed(CrossfeedDspConfig {
                    preset: CrossfeedPreset::DefaultBs2b,
                    cutoff_hz: 700,
                    feed_tenths_db: 45,
                }),
            },
            DspChainNode {
                id: "n6".into(),
                enabled: true,
                processor: DspProcessorConfig::Loudness(LoudnessDspConfig {
                    mode: LoudnessNormMode::EbuR128Target {
                        target_lufs_tenths: -180,
                    },
                    target_lufs_tenths: -180,
                    fallback_gain_db: -1.0,
                    prevent_clipping: true,
                }),
            },
            DspChainNode {
                id: "n7".into(),
                enabled: true,
                processor: DspProcessorConfig::DynamicCompressor(DynamicCompressorConfig {
                    preset: CompressorPreset::SymphonicSmooth,
                    ..DynamicCompressorConfig::default()
                }),
            },
            DspChainNode {
                id: "n8".into(),
                enabled: true,
                processor: DspProcessorConfig::StereoMatrix(StereoMatrixConfig {
                    balance_percent: -10,
                    width_percent: 120,
                    swap_lr: false,
                    mono_fold: false,
                    invert_left: false,
                    invert_right: false,
                }),
            },
            DspChainNode {
                id: "n9".into(),
                enabled: true,
                processor: DspProcessorConfig::Resampler(ResamplerDspConfig {
                    algorithm: ResamplerAlgorithm::NosZoh,
                    target: ResamplerRateTarget::Integer2x,
                    phase: ResamplerPhaseMode::LinearPhase,
                }),
            },
            DspChainNode {
                id: "n10".into(),
                enabled: true,
                processor: DspProcessorConfig::PitchTempo(PitchTempoConfig {
                    speed_factor: 1.0,
                    pitch_semitones: 0,
                    fine_cents: 0,
                    vinyl_linked: false,
                }),
            },
            DspChainNode {
                id: "n11".into(),
                enabled: true,
                processor: DspProcessorConfig::GainLimiter(GainLimiterConfig {
                    input_gain_db: 4.0,
                    ceiling_dbtp: -1.0,
                    oversample_4x: true,
                }),
            },
        ];

        let mut chain = DspNodeChain::new(
            &all_ten,
            sr,
            2,
            &irs,
            DspChainOptions {
                max_chunk_frames: 1_024,
                ..DspChainOptions::default()
            },
        )
        .unwrap();
        assert_eq!(chain.output_sample_rate(), 96_000);

        let mut in_chunk = vec![0.0_f64; 1_024 * 2];
        for i in 0..1_024 {
            let s = 0.85 * (TAU * 1_000.0 * (i as f64) / f64::from(sr)).sin();
            in_chunk[i * 2] = s;
            in_chunk[i * 2 + 1] = 0.5 * s;
        }
        let mut out = Vec::with_capacity(8_192);

        // Warmup call 1, then verify strict zero-allocation steady-state execution + in-place update!
        chain
            .process_interleaved(&in_chunk, false, &mut out)
            .unwrap();

        reset_violation_count();
        assert_no_alloc(|| {
            let frames = chain
                .process_interleaved(&in_chunk, false, &mut out)
                .unwrap();
            assert_eq!(frames, 2_048);
            assert!(chain.try_update_in_place(&all_ten, TrackLoudnessContext::default(), None));
        });
        assert_eq!(violation_count(), 0);
        assert!(chain.node_gain_reduction_db("n11").is_some());
        assert!(chain.node_gain_reduction_db("n7").is_some());

        // Verify non-commutative ordering: GainLimiter(-6 dBTP) -> Loudness(+6 dB fallback)
        // yields louder output than Loudness(+6 dB fallback) -> GainLimiter(-6 dBTP)!
        let limiter_node = DspChainNode {
            id: "lim".into(),
            enabled: true,
            processor: DspProcessorConfig::GainLimiter(GainLimiterConfig {
                input_gain_db: 0.0,
                ceiling_dbtp: -6.0,
                oversample_4x: false,
            }),
        };
        let boost_node = DspChainNode {
            id: "boost".into(),
            enabled: true,
            processor: DspProcessorConfig::Loudness(LoudnessDspConfig {
                mode: LoudnessNormMode::Track,
                target_lufs_tenths: -180,
                fallback_gain_db: 6.0,
                prevent_clipping: false,
            }),
        };

        let mut lim_then_boost = DspNodeChain::new(
            &[limiter_node.clone(), boost_node.clone()],
            sr,
            2,
            &BTreeMap::new(),
            DspChainOptions::default(),
        )
        .unwrap();
        let mut boost_then_lim = DspNodeChain::new(
            &[boost_node, limiter_node],
            sr,
            2,
            &BTreeMap::new(),
            DspChainOptions::default(),
        )
        .unwrap();

        let signal = vec![0.8_f64; 1_024 * 2];
        let mut out_a = Vec::new();
        let mut out_b = Vec::new();
        lim_then_boost
            .process_interleaved(&signal, true, &mut out_a)
            .unwrap();
        boost_then_lim
            .process_interleaved(&signal, true, &mut out_b)
            .unwrap();

        let peak_a = out_a[256..].iter().fold(0.0_f64, |m, &v| m.max(v.abs()));
        let peak_b = out_b[256..].iter().fold(0.0_f64, |m, &v| m.max(v.abs()));
        assert!(
            peak_a > 0.9 && peak_b < 0.55,
            "user node order must be honored strictly: lim->boost peak={peak_a}, boost->lim peak={peak_b}"
        );
    }
}
