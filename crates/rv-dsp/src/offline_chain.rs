//! Unified 64-bit `f64` offline DSP processing chain for batch transcode baking.
//!
//! Executes decode-time [`HdcdDeemphasisStage`] (`DecoderPreferences::{auto_hdcd_expand, auto_cd_deemphasis}`)
//! followed by the ordered [`DspNodeChain`] (`&[DspChainNode]`).

use std::collections::BTreeMap;

use rv_core::{DecoderPreferences, DspChainNode};

use crate::chain::{ConvolverIrData, DspChainOptions, DspNodeChain};
use crate::eq::DspError;
use crate::hdcd_deemph::HdcdDeemphasisStage;
use crate::loudness::TrackLoudnessContext;

/// Unified offline 64-bit `f64` DSP processor used when baking a saved [`rv_core::DspPreset`]
/// during batch transcoding (`TranscodeDspSelection::Preset`).
#[derive(Debug)]
pub struct OfflineDspChain {
    channels: usize,
    hdcd_deemph: HdcdDeemphasisStage,
    node_chain: DspNodeChain,
    stage1_scratch: Vec<f64>,
    node_out_scratch: Vec<f64>,
}

impl OfflineDspChain {
    /// Builds an [`OfflineDspChain`] executing decode-time HDCD/de-emphasis and `nodes` in exact
    /// user slice order.
    pub fn new(
        nodes: &[DspChainNode],
        sample_rate: u32,
        channels: u16,
        decoder_preferences: DecoderPreferences,
        has_preemph_tag: bool,
        loudness_context: TrackLoudnessContext,
        convolver_irs: &BTreeMap<String, ConvolverIrData>,
    ) -> Result<Self, DspError> {
        let ch = usize::from(channels);
        if ch == 0 {
            return Err(DspError::InvalidChannels(0));
        }
        if sample_rate == 0 {
            return Err(DspError::InvalidSampleRate(0.0));
        }

        let hdcd_deemph = HdcdDeemphasisStage::new(
            sample_rate,
            channels,
            decoder_preferences.auto_hdcd_expand,
            decoder_preferences.auto_cd_deemphasis,
            has_preemph_tag,
        );

        let node_chain = DspNodeChain::new(
            nodes,
            sample_rate,
            channels,
            convolver_irs,
            DspChainOptions {
                loudness_context,
                max_hardware_sample_rate: None,
                max_chunk_frames: 8_192,
            },
        )?;

        Ok(Self {
            channels: ch,
            hdcd_deemph,
            node_chain,
            stage1_scratch: Vec::new(),
            node_out_scratch: Vec::new(),
        })
    }

    /// Output sample rate leaving the offline DSP chain (reflecting any `#04 Resampler` nodes).
    #[inline]
    pub const fn output_sample_rate(&self) -> u32 {
        self.node_chain.output_sample_rate()
    }

    /// Returns `true` if valid HDCD packets have been detected in the stream.
    #[inline]
    pub fn hdcd_detected(&self) -> bool {
        self.hdcd_deemph.hdcd_packets_seen() >= 2
    }

    /// Clears all internal filter states and buffered convolver/resampler frames.
    pub fn reset(&mut self) {
        self.hdcd_deemph.reset();
        self.node_chain.reset();
        self.stage1_scratch.clear();
        self.node_out_scratch.clear();
    }

    /// Processes interleaved `i16` samples through decode-time HDCD/de-emphasis and the ordered
    /// DSP node chain, appending output `f64` frames to `out_f64`.
    pub fn process_s16(
        &mut self,
        interleaved_s16: &[i16],
        out_f64: &mut Vec<f64>,
    ) -> Result<(), DspError> {
        let aligned = (interleaved_s16.len() / self.channels) * self.channels;
        if aligned == 0 {
            return Ok(());
        }
        self.stage1_scratch.resize(aligned, 0.0);
        self.hdcd_deemph
            .process_s16_to_f64(&interleaved_s16[..aligned], &mut self.stage1_scratch);
        self.node_chain.process_interleaved(
            &self.stage1_scratch,
            false,
            &mut self.node_out_scratch,
        )?;
        out_f64.extend_from_slice(&self.node_out_scratch);
        Ok(())
    }

    /// Processes interleaved `f64` samples through decode-time de-emphasis and the ordered DSP
    /// node chain, appending output `f64` frames to `out_f64`.
    pub fn process_f64(
        &mut self,
        interleaved_f64: &[f64],
        out_f64: &mut Vec<f64>,
    ) -> Result<(), DspError> {
        let aligned = (interleaved_f64.len() / self.channels) * self.channels;
        if aligned == 0 {
            return Ok(());
        }
        self.stage1_scratch.clear();
        self.stage1_scratch
            .extend_from_slice(&interleaved_f64[..aligned]);
        self.hdcd_deemph
            .process_f64_deemph_only(&mut self.stage1_scratch);
        self.node_chain.process_interleaved(
            &self.stage1_scratch,
            false,
            &mut self.node_out_scratch,
        )?;
        out_f64.extend_from_slice(&self.node_out_scratch);
        Ok(())
    }

    /// Flushes any remaining buffered frames (such as FIR convolver, Sinc resampler, or WSOLA
    /// tails) at EOF, appending the final processed `f64` frames to `out_f64`.
    pub fn flush(&mut self, out_f64: &mut Vec<f64>) -> Result<(), DspError> {
        self.node_chain
            .process_interleaved(&[], true, &mut self.node_out_scratch)?;
        out_f64.extend_from_slice(&self.node_out_scratch);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use rv_core::{
        ConvolverConfig, CrossfeedDspConfig, CrossfeedPreset, DspProcessorConfig, EqCurvePreset,
        GainLimiterConfig, ParametricEqConfig, PeqBandConfig, PeqChannelTarget, PeqFilterKind,
        StereoMatrixConfig,
    };

    use super::*;

    #[test]
    fn offline_dsp_chain_executes_ordered_nodes_and_flushes_convolver_tail() {
        let nodes = vec![
            DspChainNode {
                id: "conv".into(),
                enabled: true,
                processor: DspProcessorConfig::FirConvolver(ConvolverConfig {
                    enabled: true,
                    ir_path: Some("ir.wav".into()),
                    mix_percent: 100,
                    auto_normalize: true,
                    gain_trim_db: 0.0,
                }),
            },
            DspChainNode {
                id: "mat".into(),
                enabled: true,
                processor: DspProcessorConfig::StereoMatrix(StereoMatrixConfig {
                    invert_left: true,
                    invert_right: true,
                    ..StereoMatrixConfig::default()
                }),
            },
            DspChainNode {
                id: "xf".into(),
                enabled: true,
                processor: DspProcessorConfig::Crossfeed(CrossfeedDspConfig {
                    preset: CrossfeedPreset::DefaultBs2b,
                    cutoff_hz: 700,
                    feed_tenths_db: 45,
                }),
            },
            DspChainNode {
                id: "peq".into(),
                enabled: true,
                processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
                    curve: EqCurvePreset::Custom,
                    auto_preamp: false,
                    preamp_db: -3.0,
                    bands: vec![PeqBandConfig {
                        enabled: true,
                        kind: PeqFilterKind::Peaking,
                        freq_hz: 1_000.0,
                        gain_db: 6.0,
                        q: 1.0,
                        channel: PeqChannelTarget::StereoLinked,
                    }],
                }),
            },
            DspChainNode {
                id: "lim".into(),
                enabled: true,
                processor: DspProcessorConfig::GainLimiter(GainLimiterConfig {
                    input_gain_db: 0.0,
                    ceiling_dbtp: -0.5,
                    oversample_4x: true,
                }),
            },
        ];

        let mut irs = BTreeMap::new();
        irs.insert(
            "ir.wav".into(),
            ConvolverIrData::new(vec![0.0, 1.0, 0.0, 0.0], 1, 44_100),
        );

        let mut chain = OfflineDspChain::new(
            &nodes,
            44_100,
            2,
            DecoderPreferences::default(),
            true,
            TrackLoudnessContext::default(),
            &irs,
        )
        .unwrap();

        let total_frames = 1_400_usize;
        let mut input = vec![0.0_f64; total_frames * 2];
        for i in 0..total_frames {
            input[i * 2] = 0.9 * (TAU * 1_000.0 * (i as f64) / 44_100.0).sin();
            input[i * 2 + 1] = 0.0;
        }

        let mut output = Vec::new();
        chain.process_f64(&input[..700 * 2], &mut output).unwrap();
        assert!(output.is_empty(), "expected buffering until 1024 frames");
        chain.process_f64(&input[700 * 2..], &mut output).unwrap();
        assert_eq!(output.len(), 1_024 * 2);
        chain.flush(&mut output).unwrap();
        assert_eq!(output.len(), total_frames * 2);
        assert!(output.iter().all(|&s| s.abs() <= 1.0));
    }

    #[test]
    fn offline_dsp_chain_skips_above_nyquist_bands_but_rejects_nonpositive_or_nonfinite_freq() {
        let valid_high_band = vec![DspChainNode {
            id: "peq".into(),
            enabled: true,
            processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
                curve: EqCurvePreset::Custom,
                auto_preamp: false,
                preamp_db: 0.0,
                bands: vec![PeqBandConfig {
                    enabled: true,
                    kind: PeqFilterKind::HighShelf,
                    freq_hz: 25_000.0,
                    gain_db: 2.0,
                    q: 0.707,
                    channel: PeqChannelTarget::StereoLinked,
                }],
            }),
        }];
        assert!(
            OfflineDspChain::new(
                &valid_high_band,
                44_100,
                2,
                DecoderPreferences::default(),
                false,
                TrackLoudnessContext::default(),
                &BTreeMap::new(),
            )
            .is_ok()
        );

        for bad_freq in [0.0_f64, -100.0, f64::NAN, f64::INFINITY] {
            let invalid = vec![DspChainNode {
                id: "peq".into(),
                enabled: true,
                processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
                    curve: EqCurvePreset::Custom,
                    auto_preamp: false,
                    preamp_db: 0.0,
                    bands: vec![PeqBandConfig {
                        enabled: true,
                        kind: PeqFilterKind::Peaking,
                        freq_hz: bad_freq,
                        gain_db: 2.0,
                        q: 1.0,
                        channel: PeqChannelTarget::StereoLinked,
                    }],
                }),
            }];
            assert!(matches!(
                OfflineDspChain::new(
                    &invalid,
                    44_100,
                    2,
                    DecoderPreferences::default(),
                    false,
                    TrackLoudnessContext::default(),
                    &BTreeMap::new(),
                ),
                Err(DspError::FreqOutOfRange { .. })
            ));
        }
    }
}
