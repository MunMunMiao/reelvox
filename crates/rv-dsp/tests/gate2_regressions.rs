#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use rv_core::{
    AudioSampleFormat, DecoderPreferences, DspChainNode, DspProcessorConfig, EqCurvePreset,
    ParametricEqConfig, PeqBandConfig, PeqChannelTarget, PeqFilterKind,
};
use rv_dsp::{AudioForensicsAccumulator, OfflineDspChain, SampleSlice, TrackLoudnessContext};

#[test]
fn offline_dsp_chain_skips_above_nyquist_peq_bands_like_live_playback() {
    let nodes = vec![DspChainNode {
        id: "peq-1".into(),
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

    let chain = OfflineDspChain::new(
        &nodes,
        44_100,
        2,
        DecoderPreferences::default(),
        false,
        TrackLoudnessContext::default(),
        &BTreeMap::new(),
    );
    assert!(
        chain.is_ok(),
        "OfflineDspChain::new failed on valid 25 kHz PEQ band at 44.1 kHz: {chain:?}"
    );
}

#[test]
fn forensics_accumulator_clamps_extreme_finite_f64_without_inf_spectrum() {
    let mut acc = AudioForensicsAccumulator::new(96_000, 2, AudioSampleFormat::F64, Some(64));
    let mut bad = Vec::with_capacity(8_192 * 2);
    for i in 0..8_192 {
        bad.push(if i % 2 == 0 { 1.0e200 } else { -1.0e200 });
        bad.push(if i % 3 == 0 { 1.0e200 } else { 0.5e200 });
    }
    acc.feed_native_samples(SampleSlice::F64(&bad));
    let report = acc.finish(1, 0, 0, "2026-01-01T00:00:00Z".into(), None, None);
    assert!(
        report.spectrum_curve_db.iter().all(|v| v.is_finite()),
        "spectrum_curve_db contains non-finite value on extreme finite F64 input"
    );
    if let Some(coh) = report.ultrasonic_coherence {
        assert!(coh.is_finite(), "ultrasonic_coherence is non-finite: {coh}");
    }
}
