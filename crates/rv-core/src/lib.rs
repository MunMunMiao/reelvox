//! Domain contracts shared by the Rust workspace.
//! Wire names follow `shared/contracts/*.ts`.

#![forbid(unsafe_code)]

#[cfg(test)]
#[expect(
    dead_code,
    reason = "the build script is compiled here only so its helpers are unit-tested; its `main` is unused"
)]
#[path = "../build.rs"]
mod build_script;

mod agent;
mod canvas;
mod chat_usage;
mod columns;
mod edit;
mod events;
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
mod wire;
mod workspace;

pub use agent::*;
pub use canvas::*;
pub use chat_usage::*;
pub use columns::*;
pub use edit::*;
pub use events::*;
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
pub use net::is_loopback_host;
pub use playback_clock::*;
pub use rpc::*;
pub use selection::*;
pub use settings::*;
pub use table_math::*;
pub use tag_value::*;
pub use telemetry::*;
pub use time::now_iso;
pub use tokens::*;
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
            json!({"kind":"openai", "name":"test", "defaultModel":"x", "options":null})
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
        let color_patch: SettingsPatch =
            serde_json::from_value(json!({"colorTheme": null})).unwrap();
        assert_eq!(color_patch.color_theme, Some(None));
        assert_eq!(
            serde_json::to_value(color_patch).unwrap(),
            json!({"colorTheme": null})
        );
        let color_set: SettingsPatch =
            serde_json::from_value(json!({"colorTheme": "phosphor-jade"})).unwrap();
        assert_eq!(
            color_set.color_theme,
            Some(Some(ColorThemeId::PhosphorJade))
        );
        let font_patch: SettingsPatch =
            serde_json::from_value(json!({"uiFontSize": null})).unwrap();
        assert_eq!(font_patch.ui_font_size, Some(None));
        assert_eq!(
            serde_json::to_value(font_patch).unwrap(),
            json!({"uiFontSize": null})
        );
        let font_set: SettingsPatch =
            serde_json::from_value(json!({"uiFontSize": "extra-large"})).unwrap();
        assert_eq!(font_set.ui_font_size, Some(Some(UiFontSize::ExtraLarge)));
        assert!(font_set.color_theme.is_none());
        assert!(accepts::<UpdateMcpServerInput>(
            json!({"id":1,"clientId":null})
        ));
    }

    #[test]
    fn wire_required_nullable_fields_and_literal_success() {
        let parse_cases = [
            (
                json!({"volume": 1, "transcodeFallback": true, "cacheLimitBytes": null}),
                true,
            ),
            (json!({"volume": 1, "transcodeFallback": true}), false),
        ];
        for (input, valid) in parse_cases {
            assert_eq!(accepts::<PlaybackSettings>(input), valid);
        }
        assert!(accepts::<CanvasItem>(json!({
            "type": "block",
            "id": "b1",
            "tabId": "t1",
            "rect": {"col": 0, "row": 0, "colSpan": 8, "rowSpan": 6}
        })));
        assert!(!accepts::<CanvasItem>(json!({
            "type": "block",
            "id": "b1",
            "rect": {"col": 0, "row": 0, "colSpan": 8, "rowSpan": 6}
        })));
        assert!(accepts::<OpenToolWindowInput>(json!({
            "windowId": "win-1",
            "tabId": "t-1",
            "title": "Inspector"
        })));
        assert!(!accepts::<OpenToolWindowInput>(json!({
            "windowId": "win-1",
            "tabId": "t-1",
            "title": "Inspector",
            "bounds": null
        })));
        assert!(accepts::<BackendEvent>(json!({
            "topic": "transcode:queueChanged",
            "payload": {}
        })));
        assert!(accepts::<AgentStreamWireEvent>(
            json!({"kind":"end","streamId":"x","error":null})
        ));
        assert!(!accepts::<AgentStreamWireEvent>(
            json!({"kind":"end","streamId":"x"})
        ));
        assert!(!accepts::<RpcErrorPayload>(
            json!({"code":"internal","message":"error"})
        ));
        assert!(!accepts::<RpcErrorPayload>(
            json!({"code":"internal","message":"","detail":null})
        ));
        assert!(!accepts::<RpcInvokeWire>(
            json!({"method": "", "params": {}})
        ));
        assert!(!accepts::<OkResult>(json!({"ok": false})));
        assert!(accepts::<OkResult>(json!({"ok": true})));
        assert!(!accepts::<ProviderTestResult>(
            json!({"ok": false, "latencyMs": 0, "modelCount": 0})
        ));
    }

    #[test]
    fn frontend_log_bounds_count_utf16_code_units_and_require_detail() {
        assert!(accepts::<FrontendLogEntry>(
            json!({"level":"info","source":"🦀".repeat(64),"message":"🦀".repeat(2048),"detail":null})
        ));
        assert!(!accepts::<FrontendLogEntry>(
            json!({"level":"info","source":"🦀".repeat(65),"message":"yes","detail":null})
        ));
        assert!(!accepts::<FrontendLogEntry>(
            json!({"level":"info","source":"ui","message":"🦀".repeat(2049),"detail":null})
        ));
        assert!(!accepts::<FrontendLogEntry>(
            json!({"level":"info","source":"ui","message":"yes","detail":"🦀".repeat(8193)})
        ));
        assert!(!accepts::<FrontendLogEntry>(
            json!({"level":"info","source":"ui","message":"yes"})
        ));
    }

    #[test]
    fn error_codes_and_topics_round_trip() {
        assert_eq!(RpcErrorCode::ALL.len(), 25);
        for code in RpcErrorCode::ALL {
            let json = serde_json::to_string(&code).unwrap();
            assert_eq!(json, format!("\"{}\"", code.as_str()));
            let back: RpcErrorCode = serde_json::from_str(&json).unwrap();
            assert_eq!(back, code);
        }
        assert_eq!(BackendEventTopic::ALL.len(), 11);
        for topic in BackendEventTopic::ALL {
            let json = serde_json::to_string(&topic).unwrap();
            assert_eq!(json, format!("\"{}\"", topic.as_str()));
            let back: BackendEventTopic = serde_json::from_str(&json).unwrap();
            assert_eq!(back, topic);
        }
        assert_eq!(MenuAction::ALL.len(), 70);
        assert_eq!(
            current_platform().as_str(),
            std::env::consts::OS
                .replace("macos", "darwin")
                .replace("windows", "win32")
        );
        let err = RpcErrorPayload::new(RpcErrorCode::NotFound, "missing", Some("track".into()));
        assert_eq!(err.to_string(), "not-found: missing (track)");
        assert!(rustc_version().contains('.'));
    }

    #[test]
    fn settings_revision_is_an_additive_wire_field() {
        let snapshot = SettingsSnapshot {
            settings: AppSettings::default(),
            revision: 7,
        };
        let json = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(json["revision"], 7);
        assert_eq!(
            json["locale"], "en-US",
            "settings fields stay at the top level"
        );
        assert_eq!(json["colorTheme"], "studio-stone");
        assert_eq!(json["uiFontSize"], "default");
        assert_eq!(
            serde_json::from_value::<AppSettings>(json.clone()).unwrap(),
            snapshot.settings,
            "an older reader ignores the revision"
        );
        let mut missing_color_theme = json.clone();
        missing_color_theme
            .as_object_mut()
            .unwrap()
            .remove("colorTheme");
        assert!(
            !accepts::<AppSettings>(missing_color_theme),
            "AppSettings.colorTheme is required without serde default shim"
        );
        let mut missing_ui_font_size = json.clone();
        missing_ui_font_size
            .as_object_mut()
            .unwrap()
            .remove("uiFontSize");
        let without_font: AppSettings = serde_json::from_value(missing_ui_font_size).unwrap();
        assert_eq!(
            without_font.ui_font_size,
            UiFontSize::Default,
            "snapshots written before uiFontSize deserialize to the 16px baseline"
        );
        assert_eq!(
            serde_json::from_value::<SettingsSnapshot>(json).unwrap(),
            snapshot
        );
        let legacy: SettingsChangedPayload =
            serde_json::from_value(serde_json::json!({ "keys": ["theme", "colorTheme"] })).unwrap();
        assert_eq!(legacy.revision, 0);
        assert_eq!(legacy.keys, [SettingsKey::Theme, SettingsKey::ColorTheme]);
    }

    #[test]
    fn library_auto_size_default_preserves_legacy_wire_settings() {
        let settings = AppSettings::default();
        let mut json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["library"]["autoSizeColumns"], true);
        json["library"]
            .as_object_mut()
            .unwrap()
            .remove("autoSizeColumns");
        let legacy: AppSettings = serde_json::from_value(json).unwrap();
        assert!(!legacy.library.auto_size_columns);
        assert_eq!(legacy.library.columns, settings.library.columns);

        let mixed: LibrarySettings = serde_json::from_value(serde_json::json!({
            "columns": ["cover", "title", "health", "duration"],
            "columnWidths": {},
        }))
        .unwrap();
        assert_eq!(
            mixed.columns,
            vec![ColumnId::Cover, ColumnId::Title, ColumnId::Duration]
        );

        let health_only: LibrarySettings = serde_json::from_value(serde_json::json!({
            "columns": ["health"],
            "columnWidths": {},
        }))
        .unwrap();
        assert_eq!(health_only.columns, CORE_COLUMN_IDS.to_vec());

        let explicit_empty: LibrarySettings = serde_json::from_value(serde_json::json!({
            "columns": [],
            "columnWidths": {},
        }))
        .unwrap();
        assert!(explicit_empty.columns.is_empty());

        assert!(
            serde_json::from_value::<LibrarySettings>(serde_json::json!({
                "columns": ["bogus"],
                "columnWidths": {},
            }))
            .is_err()
        );
    }

    #[test]
    fn defaults_match_typescript() {
        let settings = AppSettings::default();
        assert!(settings.library.auto_size_columns);
        assert_eq!(settings.locale, Locale::EnUs);
        assert_eq!(settings.color_theme, ColorThemeId::StudioStone);
        assert_eq!(settings.ui_font_size, UiFontSize::Default);
        assert!((settings.playback.volume - 1.0).abs() < f64::EPSILON);
        assert!(settings.playback.transcode_fallback);
        assert_eq!(settings.playback.cache_limit_bytes, Some(512 * 1024 * 1024));
        assert_eq!(settings.library.columns, CORE_COLUMN_IDS.to_vec());
        let workspace = settings.workspace;
        assert_eq!(
            workspace,
            WorkspaceState::from_preset(LayoutPresetId::ClassicWorkbench)
        );
        assert_eq!(workspace.resize_mode, CanvasResizeMode::FollowNoOverflow);
        assert!(workspace.fixed_canvas_size.is_none());
        assert_eq!(workspace.items.len(), 3);
        assert_eq!(workspace.tabs.len(), 4);
        assert!(workspace.validate().is_ok());
        assert!(is_rpc_method("windows.openToolWindow"));
        assert!(is_rpc_method("windows.closeToolWindow"));
        assert!(!is_rpc_method("windows.openPopout"));
        assert!(!is_rpc_method("windows.dockBack"));
        assert!(!is_rpc_method("windows.closePopout"));
        assert!(is_rtl_locale(Locale::Ar));
        assert!(!is_rtl_locale(Locale::EnUs));
        assert_eq!(Locale::from_code("zh-Hant-HK"), Some(Locale::ZhHantHk));
        assert_eq!(Locale::ZhHantHk.display_name(), "繁體中文（香港）");
        assert!(is_rpc_method("library.query"));
        assert!(!is_rpc_method("nope"));
        let patch: SettingsPatch =
            serde_json::from_value(serde_json::json!({"locale": null})).unwrap();
        assert_eq!(patch.locale, Some(None));
        assert!(patch.theme.is_none());
    }

    #[test]
    fn transcode_preset_ids_round_trip() {
        let cases = [
            (TranscodePresetId::Mp3Cbr320, "mp3-cbr-320"),
            (TranscodePresetId::Mp3Vbr0, "mp3-vbr-0"),
            (TranscodePresetId::Aac256, "aac-256"),
            (TranscodePresetId::Alac, "alac"),
            (TranscodePresetId::Flac, "flac"),
            (TranscodePresetId::Opus160, "opus-160"),
            (TranscodePresetId::Wav, "wav"),
        ];
        assert_eq!(TranscodePresetId::ALL.len(), cases.len());
        for (preset, wire) in cases {
            assert_eq!(preset.as_str(), wire);
            let json = serde_json::to_string(&preset).unwrap();
            assert_eq!(json, format!("\"{wire}\""));
            let back: TranscodePresetId = serde_json::from_str(&json).unwrap();
            assert_eq!(back, preset);
        }
    }

    #[test]
    fn track_worklists_result_uses_worklist_ids() {
        let value = TrackWorklistsResult {
            worklist_ids: vec![3, 9],
        };
        let json = serde_json::to_value(&value).unwrap();
        assert_eq!(json, serde_json::json!({"worklistIds": [3, 9]}));
        let back: TrackWorklistsResult = serde_json::from_value(json).unwrap();
        assert_eq!(back, value);
    }

    #[test]
    fn create_conversation_worklist_id_tristate() {
        let absent: CreateConversationInput =
            serde_json::from_value(serde_json::json!({"providerId": 1})).unwrap();
        assert_eq!(absent.worklist_id, None);

        let cleared: CreateConversationInput =
            serde_json::from_value(serde_json::json!({"providerId": 1, "worklistId": null}))
                .unwrap();
        assert_eq!(cleared.worklist_id, Some(None));

        let set: CreateConversationInput =
            serde_json::from_value(serde_json::json!({"providerId": 1, "worklistId": 7})).unwrap();
        assert_eq!(set.worklist_id, Some(Some(7)));
    }

    #[test]
    fn update_mcp_server_client_id_tristate() {
        let absent: UpdateMcpServerInput =
            serde_json::from_value(serde_json::json!({"id": 4})).unwrap();
        assert_eq!(absent.client_id, None);

        let cleared: UpdateMcpServerInput =
            serde_json::from_value(serde_json::json!({"id": 4, "clientId": null})).unwrap();
        assert_eq!(cleared.client_id, Some(None));

        let set: UpdateMcpServerInput =
            serde_json::from_value(serde_json::json!({"id": 4, "clientId": "desktop"})).unwrap();
        assert_eq!(set.client_id, Some(Some("desktop".to_owned())));
    }

    #[test]
    fn color_theme_ids_and_settings_keys_round_trip() {
        let cases = [
            (ColorThemeId::StudioStone, "studio-stone"),
            (ColorThemeId::MineralSlate, "mineral-slate"),
            (ColorThemeId::GraphiteCobalt, "graphite-cobalt"),
            (ColorThemeId::VinylGold, "vinyl-gold"),
            (ColorThemeId::PhosphorJade, "phosphor-jade"),
            (ColorThemeId::NordicFjord, "nordic-fjord"),
            (ColorThemeId::TokyoViolet, "tokyo-violet"),
            (ColorThemeId::SakuraRose, "sakura-rose"),
            (ColorThemeId::KyotoMatcha, "kyoto-matcha"),
            (ColorThemeId::ObsidianMono, "obsidian-mono"),
        ];
        assert_eq!(ColorThemeId::default(), ColorThemeId::StudioStone);
        assert_eq!(ColorThemeId::ALL.len(), cases.len());
        for (theme, wire) in cases {
            assert_eq!(theme.as_str(), wire);
            assert_eq!(theme.to_string(), wire);
            let json = serde_json::to_string(&theme).unwrap();
            assert_eq!(json, format!("\"{wire}\""));
            let back: ColorThemeId = serde_json::from_str(&json).unwrap();
            assert_eq!(back, theme);
        }

        let font_cases = [
            (UiFontSize::Compact, "compact", 14.0, 0.875),
            (UiFontSize::Default, "default", 16.0, 1.0),
            (UiFontSize::Large, "large", 18.0, 1.125),
            (UiFontSize::ExtraLarge, "extra-large", 20.0, 1.25),
        ];
        assert_eq!(UiFontSize::default(), UiFontSize::Default);
        assert_eq!(UiFontSize::Default.rem_size_px(), REM_BASE_PX);
        let fonts: Vec<UiFontSize> = font_cases.iter().map(|(size, ..)| *size).collect();
        assert_eq!(UiFontSize::ALL.as_slice(), fonts.as_slice());
        for (size, wire, px, scale) in font_cases {
            assert_eq!(size.as_str(), wire);
            assert_eq!(size.to_string(), wire);
            assert_eq!(size.rem_size_px(), px);
            assert_eq!(size.scale(), scale);
            let json = serde_json::to_string(&size).unwrap();
            assert_eq!(json, format!("\"{wire}\""));
            let back: UiFontSize = serde_json::from_str(&json).unwrap();
            assert_eq!(back, size);
        }
        assert!(serde_json::from_str::<UiFontSize>("\"huge\"").is_err());

        let key_cases = [
            (SettingsKey::Locale, "locale"),
            (SettingsKey::Theme, "theme"),
            (SettingsKey::ColorTheme, "colorTheme"),
            (SettingsKey::UiFontSize, "uiFontSize"),
            (SettingsKey::Library, "library"),
            (SettingsKey::Playback, "playback"),
            (SettingsKey::Startup, "startup"),
            (SettingsKey::Diagnostics, "diagnostics"),
            (SettingsKey::Workspace, "workspace"),
        ];
        let keys: Vec<SettingsKey> = key_cases.iter().map(|(key, _)| *key).collect();
        assert_eq!(SettingsKey::ALL.as_slice(), keys.as_slice());
        for (key, wire) in key_cases {
            let json = serde_json::to_string(&key).unwrap();
            assert_eq!(json, format!("\"{wire}\""));
            let back: SettingsKey = serde_json::from_str(&json).unwrap();
            assert_eq!(back, key);
        }
    }
}
