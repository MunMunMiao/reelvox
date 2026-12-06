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
mod chat_usage;
mod columns;
mod dock_tree;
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
mod rpc;
mod settings;
mod tag_value;
pub mod telemetry;
mod time;
mod tokens;
mod wire;
mod workspace;

pub use agent::*;
pub use chat_usage::*;
pub use columns::*;
pub use dock_tree::*;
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
pub use rpc::*;
pub use settings::*;
pub use tag_value::*;
pub use telemetry::*;
pub use time::now_iso;
pub use tokens::*;
pub use wire::is_ecmascript_whitespace;
pub use workspace::*;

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
        assert!(accepts::<DockZone>(
            json!({"open":false,"size":300,"root":null,"activeGroupId":null})
        ));
        assert!(!accepts::<DockZone>(
            json!({"open":false,"size":300,"activeGroupId":null})
        ));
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
        assert_eq!(BackendEventTopic::ALL.len(), 10);
        assert_eq!(MenuAction::ALL.len(), 72);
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
        assert_eq!(
            serde_json::from_value::<AppSettings>(json.clone()).unwrap(),
            snapshot.settings,
            "an older reader ignores the revision"
        );
        assert_eq!(
            serde_json::from_value::<SettingsSnapshot>(json).unwrap(),
            snapshot
        );
        let legacy: SettingsChangedPayload =
            serde_json::from_value(serde_json::json!({ "keys": ["theme"] })).unwrap();
        assert_eq!(legacy.revision, 0);
        assert_eq!(legacy.keys, [SettingsKey::Theme]);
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
    }

    #[test]
    fn defaults_match_typescript() {
        let settings = AppSettings::default();
        assert!(settings.library.auto_size_columns);
        assert_eq!(settings.locale, Locale::EnUs);
        assert!((settings.playback.volume - 1.0).abs() < f64::EPSILON);
        assert!(settings.playback.transcode_fallback);
        assert_eq!(settings.playback.cache_limit_bytes, Some(512 * 1024 * 1024));
        assert_eq!(settings.library.columns, CORE_COLUMN_IDS.to_vec());
        let workspace = settings.workspace;
        assert!(!workspace.docks.left.open);
        assert_eq!(workspace.docks.left.size, 300);
        assert!(workspace.docks.right.open);
        assert_eq!(workspace.docks.right.size, 360);
        assert!(!workspace.docks.bottom.open);
        assert_eq!(workspace.docks.bottom.size, 240);

        assert!(workspace.docks.tab_ids().is_empty());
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
}
