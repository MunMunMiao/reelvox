//! Deterministic 64-bit `f64` audio DSP, Sinc resampling, and dither quantization (Tier 1).

#![forbid(unsafe_code)]

pub mod chain;
pub mod channel_mixer;
pub mod compressor;
pub mod convert;
pub mod convolver;
pub mod crossfeed;
pub mod dither;
pub mod dop;
pub mod dsd_pcm;
pub mod eq;
pub mod forensics;
pub mod graphic_eq;
pub mod hdcd_deemph;
pub mod limiter;
pub mod loudness;
pub mod offline_chain;
pub mod peq;
pub mod pitch_tempo;
pub mod resampler;

#[cfg(test)]
#[global_allocator]
static ALLOCATIONS: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

pub use chain::{ConvolverIrData, DspChainOptions, DspNodeChain, DspNodeMeterReadout};
pub use channel_mixer::{ChannelMixer, INLINE_CHANNELS, StereoMatrixProcessor};
pub use compressor::{DynamicCompressor, preset_compressor_params};
pub use convert::{SampleSlice, samples_to_f64};
pub use convolver::{CONVOLVER_PARTITION_FRAMES, FirConvolver};
pub use crossfeed::CrossfeedStage;
pub use dither::DitherQuantizer;
pub use dop::{DSD_SILENCE_BYTE, DopContainerFormat, DopPacker};
pub use dsd_pcm::DsdFirDecimator;
pub use eq::{
    BiquadEqBank, DEFAULT_SMOOTH_FRAMES, DENORMAL_FLUSH_THRESHOLD, DspError, EqBand, EqPlan,
    IDENTITY_GAIN_EPSILON_DB, MAX_EQ_BANDS, ReplayGainMode, ReplayGainSettings, SmoothedGain,
    SmoothedGainF64, compute_pcm_rms, compute_pcm_rms_f64, compute_pcm_sum_squares,
    compute_pcm_sum_squares_f64, db_to_linear_f32, db_to_linear_f64, finalize_block_and_rms,
    finalize_block_and_rms_f64,
};
pub use forensics::AudioForensicsAccumulator;
pub use graphic_eq::{GraphicEqProcessor, MAX_GRAPHIC_EQ_BANDS, preset_gains_31_stack};
pub use hdcd_deemph::{HdcdDeemphasisStage, encode_hdcd_packet_frames};
pub use limiter::TruePeakLimiter;
pub use loudness::{LoudnessAnalyzer, LoudnessMetrics, LoudnessNormalizer, TrackLoudnessContext};
pub use offline_chain::OfflineDspChain;
pub use peq::{
    ParametricEqProcessor, PeqBank, PeqPlan, evaluate_peq_response_db,
    recommended_anti_clip_preamp_db,
};
pub use pitch_tempo::PitchTempoProcessor;
pub use resampler::{MasteringResampler, resolve_resampler_target_rate};
pub use rv_core::{
    AudioSampleFormat, CompressorPreset, ConvolverConfig, CrossfeedDspConfig, CrossfeedPreset,
    DitherMode, DsdRate, DspChainNode, DspPreset, DspProcessorConfig, DspProcessorKind,
    DspWorkspaceSettings, DynamicCompressorConfig, EqCurvePreset, ForensicsReasonCode,
    ForensicsVerdict, GRAPHIC_EQ_10_FREQS_HZ, GRAPHIC_EQ_31_FREQS_HZ, GainLimiterConfig,
    GraphicEqBandCount, GraphicEqConfig, LoudnessDspConfig, LoudnessNormMode,
    MAX_CONVOLVER_IR_FRAMES, MAX_PEQ_BANDS, MultichannelOutputPolicy, ParametricEqConfig,
    PeqBandConfig, PeqChannelTarget, PeqFilterKind, PitchTempoConfig, ResamplerAlgorithm,
    ResamplerDspConfig, ResamplerPhaseMode, ResamplerRateTarget, StereoMatrixConfig,
    TrackForensicsReport,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsp_stub_links_tier_0_contracts() {
        assert_eq!(
            ResamplerPhaseMode::default(),
            ResamplerPhaseMode::LinearPhase
        );
        assert_eq!(DitherMode::default(), DitherMode::Tpdf);
        assert!(AudioSampleFormat::S16.is_integer());
    }
}
