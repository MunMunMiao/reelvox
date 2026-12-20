#![forbid(unsafe_code)]

use std::f64::consts::TAU;

use rv_codec::{SampleBuffer, open_wav_rf64_encoder};
use rv_core::{
    AudioSampleFormat, AudioStreamSpec, DspChainNode, DspProcessorConfig, EncoderPreferences,
    FlacEncoderPreference, ParametricEqConfig, PeqBandConfig, PeqChannelTarget, PeqFilterKind,
    TranscodeMasteringOptions, TranscodePresetId,
};
use rv_media::{TranscodeFileRequest, transcode_file};

#[tokio::test]
async fn bake_active_dsp_skips_above_nyquist_peq_bands_on_44k1_source() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src_wav = dir.path().join("src_44k1.wav");
    let sr = 44_100_u32;
    let frames = 4_410_usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for f in 0..frames {
        let s = ((TAU * 1_000.0 * f as f64 / f64::from(sr)).sin() * 0.25 * 32_767.0) as i16;
        samples.push(s);
        samples.push(s);
    }
    let mut enc = open_wav_rf64_encoder(
        &src_wav,
        AudioStreamSpec {
            sample_rate: sr,
            channels: 2,
            bits_per_sample: Some(16),
            sample_format: AudioSampleFormat::S16,
        },
    )
    .unwrap();
    enc.write_block(&SampleBuffer::S16(samples)).unwrap();
    enc.finalize().unwrap();

    let dsp_nodes = vec![DspChainNode {
        id: "peq-nyquist".to_owned(),
        enabled: true,
        processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
            preamp_db: 0.0,
            auto_preamp: false,
            bands: vec![PeqBandConfig {
                enabled: true,
                kind: PeqFilterKind::HighShelf,
                freq_hz: 25_000.0,
                gain_db: 2.0,
                q: 0.707,
                channel: PeqChannelTarget::StereoLinked,
            }],
            ..ParametricEqConfig::default()
        }),
    }];

    let result = transcode_file(&TranscodeFileRequest {
        source_path: src_wav,
        dest_dir: Some(dir.path().join("out")),
        preset_id: TranscodePresetId::Flac,
        mastering: TranscodeMasteringOptions {
            bake_active_dsp: true,
            ..Default::default()
        },
        encoder_preferences: EncoderPreferences {
            flac_encoder: FlacEncoderPreference::PureRustFlacenc,
            ..Default::default()
        },
        dsp_nodes,
        ..Default::default()
    })
    .await;

    assert!(
        result.is_ok(),
        "transcode_file(bake_active_dsp=true) failed on valid 25 kHz PEQ band for 44.1 kHz track: {result:?}"
    );
}
