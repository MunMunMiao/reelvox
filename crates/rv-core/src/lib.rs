//! Domain contracts shared by the Rust workspace.

#![forbid(unsafe_code)]

#[cfg(test)]
#[expect(
    dead_code,
    reason = "the build script is compiled here only so its helpers are unit-tested; its `main` is unused"
)]
#[path = "../build.rs"]
mod build_script;

mod agent;
mod audio;
mod canvas;
mod capabilities;
mod chat_usage;
mod columns;
mod dsp;
mod edit;
mod events;
mod forensics;
pub mod hash;
pub mod health;
mod id_set;
mod ids;
mod js;
mod layout;
mod library;
mod locale;
mod media;
mod menu_action;
mod model_reasoning;
pub mod net;
mod playback_clock;
mod rpc;
mod selection;
mod settings;
mod table_math;
mod tag_value;
pub mod telemetry;
mod time;
mod tokens;
mod transcode;
mod wire;
mod workspace;

pub use agent::*;
pub use audio::*;
pub use canvas::*;
pub use capabilities::*;
pub use chat_usage::*;
pub use columns::*;
pub use dsp::*;
pub use edit::*;
pub use events::*;
pub use forensics::*;
pub use health::*;
pub use id_set::*;
pub use ids::*;
pub use js::{js_round, js_trim};
pub use layout::*;
pub use library::*;
pub use locale::*;
pub use media::*;
pub use menu_action::*;
pub use model_reasoning::*;
pub use net::{
    CowProxy, CustomProxyConfig, CustomProxyProtocol, McpProxySetting, NetworkProxySettings,
    ProxyTestResult, is_loopback_host,
};
pub use playback_clock::*;
pub use rpc::*;
pub use selection::*;
pub use settings::*;
pub use table_math::*;
pub use tag_value::*;
pub use telemetry::*;
pub use time::now_iso;
pub use tokens::*;
pub use transcode::*;
pub use wire::is_ecmascript_whitespace;
pub use workspace::*;

/// Implements [`std::fmt::Debug`] with `finish_non_exhaustive()`, optionally printing named fields.
#[macro_export]
macro_rules! impl_debug_non_exhaustive {
    (opaque $($ty:ident),+ $(,)?) => {$(
        $crate::impl_debug_non_exhaustive!($ty);
    )+};
    ($ty:ty => $name:expr $(, $field:ident)* $(,)?) => {
        impl ::std::fmt::Debug for $ty {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                let mut s = f.debug_struct($name);
                $(s.field(stringify!($field), &self.$field);)*
                s.finish_non_exhaustive()
            }
        }
    };
    ($ty:ident $(, $field:ident)* $(,)?) => {
        $crate::impl_debug_non_exhaustive!($ty => stringify!($ty) $(, $field)*);
    };
}

#[cfg(test)]
mod contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn accepts<T: serde::de::DeserializeOwned>(value: Value) -> bool {
        serde_json::from_value::<T>(value).is_ok()
    }

    #[test]
    fn optional_fields_are_omitted_and_distinct_from_nullable_fields() {
        assert!(accepts::<LibraryQuery>(json!({"filters": {}})));
        assert!(!accepts::<LibraryQuery>(json!({"filters": null})));
        assert!(!accepts::<LibraryQuery>(
            json!({"filters": {"hasCover": null}})
        ));
        assert!(!accepts::<TrackEditPlan>(
            json!({"trackId": 1, "fields": {}, "cover": null})
        ));
        assert!(!accepts::<CreateProviderInput>(
            json!({"kind":"openai", "name":"test", "options":null})
        ));
        assert!(accepts::<CreateProviderInput>(
            json!({"kind":"google", "name":"My Gemini"})
        ));
        assert!(!accepts::<McpSecretInput>(json!({"token": null})));
        assert!(!accepts::<ChatTurnUsage>(
            json!({"inputTokens": 1, "outputTokens": 1, "reasoningTokens": null})
        ));
        assert!(!accepts::<BackendEvent>(
            json!({"topic":"windows:locateTrack","payload":{"trackId":1,"worklistId":null}})
        ));
        assert_eq!(
            serde_json::to_value(LibraryQuery::default()).unwrap(),
            json!({})
        );

        let patch: SettingsPatch = serde_json::from_value(json!({"theme": null})).unwrap();
        assert_eq!(patch.theme, Some(None));
        assert_eq!(serde_json::to_value(patch).unwrap(), json!({"theme": null}));

        // Legacy theme strings smoothly fall back to ArchivalStone, while unknown strings fail.
        let legacy_color: SettingsPatch =
            serde_json::from_value(json!({"colorTheme": "phosphor-jade"})).unwrap();
        assert_eq!(
            legacy_color.color_theme,
            Some(Some(ColorThemeId::ArchivalStone))
        );
        let new_color: SettingsPatch =
            serde_json::from_value(json!({"colorTheme": "walnut-brass"})).unwrap();
        assert_eq!(new_color.color_theme, Some(Some(ColorThemeId::WalnutBrass)));
        assert!(!accepts::<ColorThemeId>(json!("bogus-theme")));

        let font_set: SettingsPatch =
            serde_json::from_value(json!({"uiFontSize": "extra-large"})).unwrap();
        assert_eq!(font_set.ui_font_size, Some(Some(UiFontSize::ExtraLarge)));
        assert!(accepts::<UpdateMcpServerInput>(
            json!({"id":1,"clientId":null})
        ));
    }

    #[test]
    fn error_codes_topics_and_four_archival_themes_round_trip() {
        assert_eq!(RpcErrorCode::ALL.len(), 25);
        for code in RpcErrorCode::ALL {
            let json = serde_json::to_string(&code).unwrap();
            assert_eq!(json, format!("\"{}\"", code.as_str()));
            let back: RpcErrorCode = serde_json::from_str(&json).unwrap();
            assert_eq!(back, code);
        }
        assert_eq!(BackendEventTopic::ALL.len(), 12);
        for topic in BackendEventTopic::ALL {
            let json = serde_json::to_string(&topic).unwrap();
            assert_eq!(json, format!("\"{}\"", topic.as_str()));
            let back: BackendEventTopic = serde_json::from_str(&json).unwrap();
            assert_eq!(back, topic);
        }

        let theme_cases = [
            (ColorThemeId::ArchivalStone, "archival-stone"),
            (ColorThemeId::SilverGelatin, "silver-gelatin"),
            (ColorThemeId::WalnutBrass, "walnut-brass"),
            (ColorThemeId::PrussianTitanium, "prussian-titanium"),
        ];
        assert_eq!(ColorThemeId::default(), ColorThemeId::ArchivalStone);
        assert_eq!(ColorThemeId::ALL.len(), 4);
        for (theme, wire) in theme_cases {
            assert_eq!(theme.as_str(), wire);
            let json = serde_json::to_string(&theme).unwrap();
            assert_eq!(json, format!("\"{wire}\""));
            let back: ColorThemeId = serde_json::from_str(&json).unwrap();
            assert_eq!(back, theme);
        }

        assert_eq!(PlaybackMode::ALL.len(), 4);
        let legacy_random: PlaybackMode = serde_json::from_str("\"random\"").unwrap();
        assert_eq!(legacy_random, PlaybackMode::Shuffle);

        assert_eq!(Locale::EnUs.display_name(), "English");
        assert_eq!(Locale::ZhHans.display_name(), "简体中文");
        assert_eq!(Locale::ZhHantHk.display_name(), "繁體中文 · 香港");
    }

    #[test]
    fn ui_v2_defaults_and_unified_signal_chain_hold() {
        let settings = AppSettings::default();
        assert_eq!(settings.locale, Locale::EnUs);
        assert_eq!(settings.color_theme, ColorThemeId::ArchivalStone);
        assert_eq!(settings.proxy, NetworkProxySettings::System);
        assert_eq!(
            settings.playback.seamless,
            SeamlessPlaybackSettings {
                mode: SeamlessMode::Gapless,
                trim_edge_silence: false,
            }
        );
        assert_eq!(
            settings.playback.decoder_preferences.lossless_pcm,
            DecoderEnginePreference::Auto
        );
        assert!(settings.playback.decoder_preferences.auto_hdcd_expand);
        assert!(settings.playback.decoder_preferences.auto_cd_deemphasis);
        assert_eq!(
            settings.playback.hardware_buffer_duration,
            HardwareBufferDuration::Auto
        );
        assert_eq!(
            settings.playback.exclusive_release_policy,
            ExclusiveReleasePolicy::After2s
        );
        assert_eq!(
            settings.playback.volume_control_mode,
            VolumeControlMode::Software64Bit
        );
        assert_eq!(
            settings.playback.dsd_to_pcm_gain_db,
            DsdToPcmGainDb::Plus6Db
        );

        let snap = SignalPathSnapshot {
            bit_perfect_integer: false,
            source_summary: "FLAC 96.0 kHz / 24-bit".to_owned(),
            decoder_backend: DecoderBackendId::Symphonia,
            fallback_engaged: false,
            dts_in_wav_detected: false,
            internal_precision: "64-bit Float".to_owned(),
            channel_mix: None,
            resampler_active: None,
            replay_gain_centi_db: None,
            eq_active_bands: 0,
            volume_percent: 100,
            dither_applied: Some(DitherMode::Tpdf),
            output_device_name: "USB DAC".to_owned(),
            output_format_summary: "CoreAudio 独占".to_owned(),
            output_access_mode: OutputAccessMode::Exclusive,
            active_transport: ActiveTransportKind::Pcm,
            bit_perfect_lock_reason: None,
            mqa_info: None,
            dsd_to_pcm_active: None,
            exclusive_fallback_reason: None,
            dsp_suppressed_by_bit_perfect: false,
            hdcd_expanded: false,
            deemphasis_applied: false,
            convolver_ir_name: None,
            crossfeed_active: None,
            loudness_gain_centi_db: None,
            upsample_factor: None,
            clipping_detected: false,
        };

        // 1. Without DSP: 3 pure flat stages (Source -> Decoder -> Output).
        let mut dsp = DspWorkspaceSettings::default();
        let chain_off = snap.build_signal_chain(&dsp);
        assert_eq!(chain_off.stages.len(), 3);
        assert_eq!(
            chain_off.footer_line,
            "FLAC 96.0 kHz / 24-bit → Symphonia → CoreAudio 独占"
        );

        // 2. With DSP: flat sibling DSP stages + Quantizer + Output.
        dsp.nodes
            .push(DspChainNode::new("n1", DspProcessorKind::ParametricEq));
        dsp.nodes
            .push(DspChainNode::new("n2", DspProcessorKind::GainLimiter));
        let chain_on = snap.build_signal_chain(&dsp);
        assert_eq!(chain_on.stages.len(), 6);
        assert!(
            chain_on
                .footer_line
                .contains("10 段参量均衡 · 限制器 -1.0 dBTP")
        );
        assert!(chain_on.footer_line.contains("TPDF · CoreAudio 独占"));
    }
}
