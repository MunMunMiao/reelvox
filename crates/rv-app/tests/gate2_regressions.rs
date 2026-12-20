#![forbid(unsafe_code)]

use rv_app::{AppService, AppServiceConfig};
use rv_core::{
    ConvolverConfig, DspChainNode, DspProcessorConfig, MAX_PEQ_BANDS, ParametricEqConfig,
    PeqBandConfig, PlaybackSettings, SettingsPatch,
};

#[tokio::test]
async fn set_settings_rejects_invalid_dsp_workspace_bounds() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = AppServiceConfig::in_memory_for_testing(dir.path().join("app"));
    let app = AppService::open(config).expect("open AppService");

    let bad_peq = ParametricEqConfig {
        bands: vec![
            PeqBandConfig {
                freq_hz: -10.0,
                q: 0.0,
                gain_db: 500.0,
                ..Default::default()
            };
            MAX_PEQ_BANDS + 3
        ],
        ..ParametricEqConfig::default()
    };
    let bad_conv = ConvolverConfig {
        mix_percent: 250,
        ..ConvolverConfig::default()
    };

    let mut bad_playback = PlaybackSettings::default();
    bad_playback.dsp.nodes = vec![
        DspChainNode {
            id: "peq-bad".to_owned(),
            enabled: true,
            processor: DspProcessorConfig::ParametricEq(bad_peq),
        },
        DspChainNode {
            id: "conv-bad".to_owned(),
            enabled: true,
            processor: DspProcessorConfig::FirConvolver(bad_conv),
        },
    ];

    let res = app.set_settings(SettingsPatch {
        playback: Some(Some(bad_playback)),
        ..SettingsPatch::default()
    });
    assert!(
        res.is_err(),
        "AppService::set_settings bypassed validate_dsp_workspace and persisted invalid DSP settings"
    );

    app.dispose().await;
}
