//! Comprehensive integration and unit tests for Reelvox UI v2 Step 4 (`rv-app` Tier 3):
//! capabilities & Wayland CSD, dual-mode playlists & column presets, 10-DSP workspace &
//! signal chain, split playback/cover caches, preset-driven transcode & unified metadata edits,
//! lyrics settings, on-demand forensics with missing-FFmpeg feedback, proxy secrets/test,
//! 3-protocol AI provider model catalogs, SQLite skills, MCP policies/health, and shell reveal helpers.

use std::collections::BTreeMap;

use rv_audio::AudioTrackSource;
use rv_core::{
    AddPathsParams, AppCapabilities, AudioOutputCapabilities, BindWatchedFolderParams, ColumnId,
    ColumnWidthMode, CreateColumnPresetParams, CreateMcpServerInput, CreateProviderInput,
    CustomProxyConfig, DsdToPcmGainDb, DspChainNode, DspProcessorConfig, DspProcessorKind,
    ExclusiveReleasePolicy, FetchRemoteSkillInput, FieldAction, HardwareBufferDuration,
    LyricsReadSource, LyricsSaveTarget, LyricsSettings, MaxHardwareBitDepth, MaxHardwareSampleRate,
    McpAggregateHealth, McpAuthKind, McpToolPolicy, MediaCodecCapabilities, NetworkProxySettings,
    ParametricEqConfig, PasteMode, PasteTracksParams, PeqBandConfig, PeqChannelTarget,
    PeqFilterKind, ProviderKind, RpcErrorCode, SaveUserSkillInput, SeamlessMode,
    SeamlessPlaybackSettings, SecretBackendCapabilities, SetWorklistColumnsParams, SettingsPatch,
    SkillRefreshSchedule, SkillSourceKind, SupportedPlatform, TranscodeConflictPolicy,
    TranscodeDspSelection, TranscodeOutputDirPolicy, TranscodePresetConfig, TranscodeTargetFormat,
    UpdateColumnPresetParams, UpdateRemoteSkillSyncInput, VolumeControlMode,
    WasapiExclusiveTransport, WindowDecorationsMode, WorklistMode, WorklistTracksParams,
};
use rv_db::NewTrack;
use rv_media::{UnifiedMetadataEditRequest, lyrics::LyricsKind};
use serde_json::json;

use crate::{
    AppService, AppServiceConfig, ForensicsJobPhase, ProxyTestInput,
    detect_window_decorations_mode_from_env, is_ffmpeg_required_forensics_report,
};

use super::support::{TINY_PNG, base64, http_json, mcp_json, open_app, serve_loopback, write_wav};

#[test]
fn window_decorations_detector_and_capabilities_override_work_deterministically() {
    // 1. Pure Wayland CSD vs X11/macOS/Windows SSD detection.
    assert_eq!(
        detect_window_decorations_mode_from_env(
            SupportedPlatform::Linux,
            Some("wayland-0"),
            Some("wayland"),
        ),
        WindowDecorationsMode::Client
    );
    assert_eq!(
        detect_window_decorations_mode_from_env(SupportedPlatform::Linux, None, Some("wayland"),),
        WindowDecorationsMode::Client
    );
    assert_eq!(
        detect_window_decorations_mode_from_env(SupportedPlatform::Linux, Some(""), Some("x11")),
        WindowDecorationsMode::Server
    );
    assert_eq!(
        detect_window_decorations_mode_from_env(SupportedPlatform::Linux, None, None),
        WindowDecorationsMode::Server
    );
    assert_eq!(
        detect_window_decorations_mode_from_env(
            SupportedPlatform::Darwin,
            Some("wayland-0"),
            Some("wayland"),
        ),
        WindowDecorationsMode::Server
    );
    assert_eq!(
        detect_window_decorations_mode_from_env(
            SupportedPlatform::Win32,
            Some("wayland-0"),
            Some("wayland"),
        ),
        WindowDecorationsMode::Server
    );

    // 2. Host probing, window_decorations runtime update, and mock capability overrides.
    let test = open_app();
    let app = &test.app;

    let host_caps = app.app_capabilities();
    assert!(!host_caps.arch.is_empty());

    app.set_window_decorations_mode(Some(WindowDecorationsMode::Client));
    assert_eq!(
        app.app_capabilities().window_decorations,
        WindowDecorationsMode::Client
    );
    app.set_window_decorations_mode(None);

    let mock_linux_minimal = AppCapabilities {
        platform: SupportedPlatform::Linux,
        arch: "x86_64".to_owned(),
        window_decorations: WindowDecorationsMode::Client,
        audio_output: AudioOutputCapabilities {
            supports_wasapi_transport_choice: false,
            supports_native_dsd_platform: false,
            devices: Vec::new(),
        },
        media_codecs: MediaCodecCapabilities {
            ffmpeg_present: false,
            ffprobe_present: false,
            pure_rust_flac_encoder: true,
            pure_rust_pcm_encoder: true,
            pure_rust_dsf_encoder: true,
            platform_aac_encoder: None,
            ffmpeg_encoders: Default::default(),
            ffmpeg_muxers: Default::default(),
        },
        secrets: SecretBackendCapabilities::for_platform(SupportedPlatform::Linux, true),
    };
    app.set_app_capabilities_override(Some(mock_linux_minimal.clone()));
    assert_eq!(app.app_capabilities(), mock_linux_minimal);

    // Transcode preset availability prunes FFmpeg-only codecs when ffmpeg_present is false.
    let mut preset = app.transcode_presets().unwrap()[0].clone();
    preset.format = TranscodeTargetFormat::Flac;
    assert!(app.is_transcode_preset_available(&preset));
    preset.format = TranscodeTargetFormat::WavRf64;
    assert!(app.is_transcode_preset_available(&preset));
    preset.format = TranscodeTargetFormat::Aiff;
    assert!(app.is_transcode_preset_available(&preset));
    preset.format = TranscodeTargetFormat::Dsf;
    assert!(app.is_transcode_preset_available(&preset));
    preset.format = TranscodeTargetFormat::Alac;
    assert!(!app.is_transcode_preset_available(&preset));
    preset.format = TranscodeTargetFormat::Opus;
    assert!(!app.is_transcode_preset_available(&preset));
    preset.format = TranscodeTargetFormat::Mp3;
    assert!(!app.is_transcode_preset_available(&preset));

    app.set_app_capabilities_override(None);
}

#[test]
fn cross_platform_shell_reveal_helpers_handle_windows_exit_1_and_dbus_special_paths() {
    assert!(crate::shell::is_windows_explorer_reveal_success(Some(0)));
    assert!(crate::shell::is_windows_explorer_reveal_success(Some(1)));
    assert!(!crate::shell::is_windows_explorer_reveal_success(Some(2)));
    assert!(!crate::shell::is_windows_explorer_reveal_success(None));

    let dir = tempfile::tempdir().unwrap();
    let tricky_file = dir.path().join("01 - Artist, 'Live' \"Edit\".flac");
    std::fs::write(&tricky_file, b"stub").unwrap();
    let uri = crate::shell::file_uri_for_dbus_reveal(&tricky_file).expect("valid file URI");
    assert!(uri.starts_with("file:///"));
    assert!(
        !uri.contains(',') && !uri.contains('\'') && !uri.contains('"'),
        "commas and quotes must be percent-encoded for dbus-send and gdbus: {uri}"
    );
    let parsed = url::Url::parse(&uri).expect("valid URL");
    let round_tripped = parsed.to_file_path().expect("decode back to file path");
    assert_eq!(round_tripped, tricky_file);
}

#[tokio::test]
async fn watched_folder_playlists_sync_from_disk_and_reject_manual_edits_while_column_presets_fallback()
 {
    let dir = tempfile::tempdir().unwrap();
    let watched_root = dir.path().join("watched");
    std::fs::create_dir_all(&watched_root).unwrap();
    write_wav(&watched_root.join("one.wav"), 300);

    let other_dir = dir.path().join("other");
    std::fs::create_dir_all(&other_dir).unwrap();
    let extra_wav = other_dir.join("extra.wav");
    write_wav(&extra_wav, 300);

    let app_dir = dir.path().join("app-data");
    let app = AppService::open(AppServiceConfig::for_testing(&app_dir)).unwrap();
    let default_wl = app.db().default_worklist_id();

    // 1. ColumnPresetsService CRUD & override fallback.
    let initial_presets = app.list_column_presets().await.unwrap();
    assert!(!initial_presets.is_empty());
    let custom_preset = app
        .create_column_preset(CreateColumnPresetParams {
            name: "Mastering Audit".to_owned(),
            columns: vec![
                ColumnId::Title,
                ColumnId::Artist,
                ColumnId::Album,
                ColumnId::Duration,
            ],
            width_mode: ColumnWidthMode::Fixed,
            set_as_default: false,
        })
        .await
        .unwrap();
    let updated_preset = app
        .update_column_preset(UpdateColumnPresetParams {
            id: custom_preset.id,
            name: Some("Mastering Audit v2".to_owned()),
            columns: None,
            width_mode: None,
            is_default: None,
        })
        .await
        .unwrap();
    assert_eq!(updated_preset.name, "Mastering Audit v2");

    // 2. Create WatchedFolder playlist bound to `watched_root` and `custom_preset.id`.
    let watched = app
        .create_watched_worklist("Watched Lossless", &watched_root, Some(custom_preset.id))
        .await
        .unwrap();
    assert_eq!(watched.kind, WorklistMode::WatchedFolder);
    assert!(watched.is_watched_folder());
    assert_eq!(
        app.worklist_track_ids(watched.id).await.unwrap().len(),
        1,
        "initial watched folder reconcile must ingest one.wav"
    );

    let resolved_cols = app.get_worklist_columns(watched.id).await.unwrap();
    assert_eq!(resolved_cols.preset_id, Some(custom_preset.id));
    assert_eq!(
        resolved_cols.columns,
        vec![
            ColumnId::Title,
            ColumnId::Artist,
            ColumnId::Album,
            ColumnId::Duration,
        ]
    );

    // Deleting the bound preset makes get_worklist_columns fall back cleanly to the default preset.
    app.delete_column_preset(custom_preset.id).await.unwrap();
    let fallback_cols = app.get_worklist_columns(watched.id).await.unwrap();
    assert_ne!(fallback_cols.preset_id, Some(custom_preset.id));
    assert!(!fallback_cols.columns.is_empty());

    // Custom override & clear override.
    let overridden = app
        .set_worklist_columns(SetWorklistColumnsParams {
            worklist_id: default_wl,
            preset_id: None,
            columns: vec![ColumnId::Title, ColumnId::Artist],
            width_mode: ColumnWidthMode::default(),
        })
        .await
        .unwrap();
    assert_eq!(overridden.columns, vec![ColumnId::Title, ColumnId::Artist]);
    app.clear_worklist_columns_override(default_wl)
        .await
        .unwrap();

    // 3. Import extra_wav into the custom default worklist, then verify WatchedFolder rejects ALL manual mutations!
    app.add_paths(&AddPathsParams {
        worklist_id: default_wl,
        paths: vec![extra_wav.to_string_lossy().into_owned()],
        full: Some(false),
    })
    .await
    .unwrap();
    let default_ids = app.worklist_track_ids(default_wl).await.unwrap();
    assert_eq!(default_ids.len(), 1);

    assert_eq!(
        app.add_paths(&AddPathsParams {
            worklist_id: watched.id,
            paths: vec![extra_wav.to_string_lossy().into_owned()],
            full: Some(false),
        })
        .await
        .unwrap_err()
        .code,
        RpcErrorCode::Conflict
    );
    assert_eq!(
        app.dispatch(
            "worklists.addPaths",
            json!({"worklistId": watched.id, "paths": [extra_wav]}),
        )
        .await
        .unwrap_err()
        .code,
        RpcErrorCode::Conflict
    );
    assert_eq!(
        app.add_tracks(&WorklistTracksParams {
            worklist_id: watched.id,
            track_ids: default_ids.clone(),
        })
        .unwrap_err()
        .code,
        RpcErrorCode::Conflict
    );
    let watched_ids = app.worklist_track_ids(watched.id).await.unwrap();
    assert_eq!(
        app.remove_tracks(&WorklistTracksParams {
            worklist_id: watched.id,
            track_ids: watched_ids,
        })
        .unwrap_err()
        .code,
        RpcErrorCode::Conflict
    );
    assert_eq!(
        app.paste_worklist_tracks(PasteTracksParams {
            target_worklist_id: watched.id,
            source_worklist_id: default_wl,
            mode: PasteMode::Copy,
            track_ids: default_ids,
            insert_after_track_id: None,
            view_order: None,
        })
        .await
        .unwrap_err()
        .code,
        RpcErrorCode::Conflict
    );

    // 4. Adding a second file on disk & refreshing (and reopening AppService) reconciles cleanly.
    write_wav(&watched_root.join("two.wav"), 300);
    app.refresh_watched_folder(watched.id).await.unwrap();
    assert_eq!(app.worklist_track_ids(watched.id).await.unwrap().len(), 2);

    // Also test binding an existing custom worklist to a watched folder.
    let custom_to_bind = app
        .create_worklist(&rv_core::CreateWorklistParams {
            name: "Bind Me".to_owned(),
            insert_at: None,
            watched_root_path: None,
            column_preset_id: None,
        })
        .unwrap();
    let bound = app
        .bind_watched_folder(BindWatchedFolderParams {
            worklist_id: custom_to_bind.id,
            watched_root_path: other_dir.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    assert!(bound.is_watched_folder());
    assert_eq!(app.worklist_track_ids(bound.id).await.unwrap().len(), 1);

    app.dispose().await;

    // Startup reconciliation on a newly added file while the app was closed.
    write_wav(&watched_root.join("three.wav"), 300);
    let reopened = AppService::open(AppServiceConfig::for_testing(&app_dir)).unwrap();
    assert_eq!(
        reopened.worklist_track_ids(watched.id).await.unwrap().len(),
        3,
        "startup open() must reconcile watched folders"
    );
    reopened.dispose().await;
}

#[tokio::test]
async fn dsp_10_node_workspace_signal_chain_playback_speed_hardware_and_split_caches_work() {
    let test = open_app();
    let app = &test.app;
    let default_wl = app.db().default_worklist_id();

    // 1. 10-DSP workspace: master toggle, preset CRUD, dirty detection, revert, save.
    let peq = ParametricEqConfig {
        bands: vec![PeqBandConfig {
            enabled: true,
            kind: PeqFilterKind::Peaking,
            freq_hz: 1_000.0,
            gain_db: -2.5,
            q: 1.414,
            channel: PeqChannelTarget::StereoLinked,
        }],
        ..ParametricEqConfig::default()
    };
    let mut ws = app.dsp_workspace_settings();
    ws.enabled = true;
    ws.nodes = vec![
        DspChainNode {
            id: "node-peq".to_owned(),
            enabled: true,
            processor: DspProcessorConfig::ParametricEq(peq),
        },
        DspChainNode::new("node-crossfeed", DspProcessorKind::Crossfeed),
    ];
    app.update_dsp_workspace(ws).unwrap();

    let (_, created_preset) = app.create_dsp_preset("Studio Reference").unwrap();
    assert!(!app.is_dsp_preset_dirty());

    // Mutate active nodes -> preset becomes dirty.
    let mut edited = app.dsp_workspace_settings();
    edited.nodes.pop();
    app.update_dsp_workspace(edited).unwrap();
    assert!(app.is_dsp_preset_dirty());

    // Revert restores 2 nodes and clears dirty state.
    let reverted = app.revert_selected_dsp_preset().unwrap();
    assert_eq!(reverted.nodes.len(), 2);
    assert!(!app.is_dsp_preset_dirty());

    // Edit again and save into selected preset.
    let mut edited2 = app.dsp_workspace_settings();
    edited2.nodes[1].enabled = false;
    app.update_dsp_workspace(edited2).unwrap();
    assert!(app.is_dsp_preset_dirty());
    app.save_selected_dsp_preset().unwrap();
    assert!(!app.is_dsp_preset_dirty());

    let renamed = app
        .rename_dsp_preset(&created_preset.id, "Studio Reference v2")
        .unwrap();
    assert_eq!(renamed.presets[0].name, "Studio Reference v2");

    let toggled = app.toggle_dsp_master_enabled().unwrap();
    assert!(!toggled.enabled);
    let reenabled = app.set_dsp_master_enabled(true).unwrap();
    assert!(reenabled.enabled);

    let _readouts = app.dsp_gain_reduction_readouts();
    let _transport_readouts = app.transport().dsp_gain_reduction_readouts();

    // 2. Transport playback speed, seamless playback, Scheme A hardware settings, and signal_chain.
    let transport = app.transport();
    app.playback().set_playback_speed(1.25);
    assert!((app.playback().playback_speed() - 1.25).abs() < 1e-6);
    assert!((transport.playback_speed() - 1.25).abs() < 1e-6);

    let seamless = SeamlessPlaybackSettings {
        mode: SeamlessMode::Off,
        trim_edge_silence: true,
    };
    transport.set_seamless_playback(seamless);
    assert_eq!(transport.seamless_playback(), seamless);

    transport.set_hardware_buffer_duration(HardwareBufferDuration::Ms100);
    assert_eq!(
        transport.hardware_buffer_duration(),
        HardwareBufferDuration::Ms100
    );
    transport.set_exclusive_release_policy(ExclusiveReleasePolicy::Immediate);
    assert_eq!(
        transport.exclusive_release_policy(),
        ExclusiveReleasePolicy::Immediate
    );
    transport.set_wasapi_exclusive_transport(WasapiExclusiveTransport::PushPolling);
    assert_eq!(
        transport.wasapi_exclusive_transport(),
        WasapiExclusiveTransport::PushPolling
    );
    transport.set_max_hardware_sample_rate(MaxHardwareSampleRate::Hz192000);
    assert_eq!(
        transport.max_hardware_sample_rate(),
        MaxHardwareSampleRate::Hz192000
    );
    transport.set_max_hardware_bit_depth(MaxHardwareBitDepth::Bit24);
    assert_eq!(
        transport.max_hardware_bit_depth(),
        MaxHardwareBitDepth::Bit24
    );
    transport.set_dsd_to_pcm_gain(DsdToPcmGainDb::Plus6Db);
    assert_eq!(transport.dsd_to_pcm_gain(), DsdToPcmGainDb::Plus6Db);
    transport.set_volume_control_mode(VolumeControlMode::HardwareDevice);
    assert_eq!(
        transport.volume_control_mode(),
        VolumeControlMode::HardwareDevice
    );

    // Load a real track to verify signal_chain() and split playback vs cover-art caches!
    let wav = test.dir.path().join("chain.wav");
    write_wav(&wav, 600);
    let flac = test.dir.path().join("chain.flac");
    super::support::convert(&wav, &flac, &["-c:a", "flac"]);
    app.dispatch(
        "worklists.addPaths",
        json!({"worklistId": default_wl, "paths": [flac]}),
    )
    .await
    .unwrap();
    let track_id = app.worklist_track_ids(default_wl).await.unwrap()[0];
    app.dispatch(
        "edit.setCover",
        json!({
            "summary": "attach cover",
            "trackIds": [track_id],
            "cover": {"kind": "set_base64", "base64": base64(TINY_PNG)}
        }),
    )
    .await
    .unwrap();

    // Populate cover cache.
    let resolved_cover = app.resolve_cover(track_id).unwrap();
    assert!(resolved_cover.is_some());
    assert!(app.cover_art_cache_status().unwrap().files >= 1);

    // Enable playback PCM cache + FfmpegSidecar lossless decoder so CUE slice decode populates PlaybackCache.
    let mut pb = app.get_settings().unwrap().playback;
    pb.cache_limit_bytes = Some(262_144);
    pb.cover_cache_limit_bytes = Some(1_048_576);
    pb.decoder_preferences.lossless_pcm = rv_core::DecoderEnginePreference::FfmpegSidecar;
    app.set_settings(SettingsPatch {
        playback: Some(Some(pb)),
        ..SettingsPatch::default()
    })
    .unwrap();

    let detail = app
        .get_tracks(&rv_core::TrackIdsParams {
            ids: vec![track_id],
        })
        .unwrap()
        .pop()
        .unwrap();
    let mut src = AudioTrackSource::from_track_detail(&detail);
    src.cue_start_ms = Some(50);
    src.cue_end_ms = Some(250);
    assert!(transport.load_and_play(src));

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if app.playback_cache_status().unwrap().files >= 1 && transport.signal_chain().is_some() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    assert!(app.signal_chain_snapshot().is_some());
    transport.stop();

    // Clearing cover cache MUST NOT touch playback cache!
    let cleared_cover = app.clear_cover_cache().unwrap();
    assert_eq!(cleared_cover.files, 0);
    assert_eq!(cleared_cover.limit_bytes, 1_048_576);
    assert!(
        app.playback_cache_status().unwrap().files >= 1,
        "clearing cover cache must preserve playback PCM cache"
    );

    // Re-extract cover, then clear playback cache: cover cache MUST remain intact!
    assert!(app.resolve_cover(track_id).unwrap().is_some());
    assert!(app.cover_art_cache_status().unwrap().files >= 1);
    let cleared_pb = app.clear_playback_cache().unwrap();
    assert_eq!(cleared_pb.files, 0);
    assert!(
        app.cover_art_cache_status().unwrap().files >= 1,
        "clearing playback cache must preserve extracted cover cache"
    );

    let after_del = app.delete_dsp_preset(&created_preset.id).unwrap();
    assert!(after_del.presets.is_empty());
    assert!(after_del.selected_preset_id.is_none());

    app.dispose().await;
}

#[tokio::test]
async fn transcode_presets_unified_metadata_edits_and_missing_ffmpeg_forensics_work() {
    let test = open_app();
    let app = &test.app;
    let default_wl = app.db().default_worklist_id();

    let wav1 = test.dir.path().join("t1.wav");
    let wav2 = test.dir.path().join("t2.wav");
    write_wav(&wav1, 350);
    write_wav(&wav2, 350);
    let flac1 = test.dir.path().join("01 - First.flac");
    let flac2 = test.dir.path().join("02 - Second.flac");
    super::support::convert(&wav1, &flac1, &["-c:a", "flac"]);
    super::support::convert(&wav2, &flac2, &["-c:a", "flac"]);

    app.dispatch(
        "worklists.addPaths",
        json!({"worklistId": default_wl, "paths": [flac1, flac2]}),
    )
    .await
    .unwrap();
    let ids = app.worklist_track_ids(default_wl).await.unwrap();
    assert_eq!(ids.len(), 2);

    // 1. Unified metadata edit capabilities & `<Mixed>`-preserving multi-track apply.
    let caps = app
        .inspect_track_edit_capabilities(ids.clone())
        .await
        .unwrap();
    assert_eq!(caps.len(), 2);

    // Give track 0 and track 1 distinct titles first, then batch-apply shared ALBUM without touching TITLE.
    let mut per_track = BTreeMap::new();
    per_track.insert(
        ids[0],
        BTreeMap::from([(
            "TITLE".to_owned(),
            FieldAction::Set {
                values: vec!["Alpha".to_owned()],
            },
        )]),
    );
    per_track.insert(
        ids[1],
        BTreeMap::from([(
            "TITLE".to_owned(),
            FieldAction::Set {
                values: vec!["Beta".to_owned()],
            },
        )]),
    );
    app.apply_unified_metadata_edits(UnifiedMetadataEditRequest {
        taglib: None,
        source: Some(rv_core::EditSource::UiSingle),
        summary: "Seed titles".to_owned(),
        data_dir: std::path::PathBuf::new(),
        track_ids: ids.clone(),
        shared_fields: BTreeMap::new(),
        per_track_fields: per_track,
        cover: None,
    })
    .await
    .unwrap();

    app.apply_unified_metadata_edits(UnifiedMetadataEditRequest {
        taglib: None,
        source: Some(rv_core::EditSource::UiBatch),
        summary: "Shared album".to_owned(),
        data_dir: std::path::PathBuf::new(),
        track_ids: ids.clone(),
        shared_fields: BTreeMap::from([(
            "ALBUM".to_owned(),
            FieldAction::Set {
                values: vec!["Unified Album".to_owned()],
            },
        )]),
        per_track_fields: BTreeMap::new(),
        cover: None,
    })
    .await
    .unwrap();

    let updated_details = app
        .get_tracks(&rv_core::TrackIdsParams { ids: ids.clone() })
        .unwrap();
    let by_id: BTreeMap<i64, _> = updated_details
        .into_iter()
        .map(|d| (d.row.id, d.row))
        .collect();
    assert_eq!(by_id[&ids[0]].title.as_deref(), Some("Alpha"));
    assert_eq!(by_id[&ids[1]].title.as_deref(), Some("Beta"));
    assert_eq!(by_id[&ids[0]].album.as_deref(), Some("Unified Album"));
    assert_eq!(by_id[&ids[1]].album.as_deref(), Some("Unified Album"));

    // 2. TranscodePresetConfig context-menu filtering, path preview, self-overwrite check, and DSP preset validation.
    let out_dir = test.dir.path().join("preset-out");
    std::fs::create_dir_all(&out_dir).unwrap();
    let (_, dsp_preset) = app.create_dsp_preset("Export Limiter").unwrap();

    let base_preset = app.transcode_presets().unwrap()[0].clone();
    let menu_preset = TranscodePresetConfig {
        id: "menu-flac".to_owned(),
        name: "Archive FLAC".to_owned(),
        show_in_context_menu: true,
        format: TranscodeTargetFormat::Flac,
        dsp_selection: TranscodeDspSelection::Preset {
            preset_id: dsp_preset.id.clone(),
        },
        output_dir: TranscodeOutputDirPolicy::CustomDir {
            path: out_dir.to_string_lossy().into_owned(),
        },
        naming_template: "{album}/{title}".to_owned(),
        conflict_policy: TranscodeConflictPolicy::AppendNumber,
        ..base_preset.clone()
    };
    let hidden_preset = TranscodePresetConfig {
        id: "hidden-wav".to_owned(),
        name: "Hidden WAV".to_owned(),
        show_in_context_menu: false,
        format: TranscodeTargetFormat::WavRf64,
        ..base_preset
    };
    app.set_settings(SettingsPatch {
        transcode_presets: Some(Some(vec![menu_preset.clone(), hidden_preset])),
        ..SettingsPatch::default()
    })
    .unwrap();

    let ctx_presets = app.context_menu_transcode_presets().unwrap();
    assert_eq!(ctx_presets.len(), 1);
    assert_eq!(ctx_presets[0].id, "menu-flac");

    let preview_rel = app
        .render_track_transcode_relative_path(ids[0], "{album}/{title}", &menu_preset)
        .unwrap();
    assert!(
        preview_rel
            .to_string_lossy()
            .contains("Unified Album/Alpha"),
        "unexpected preview path: {}",
        preview_rel.display()
    );

    // SameAsSource + exact source filename stem + .flac must detect self-overwrite!
    let first_id = by_id
        .values()
        .find(|row| row.path.ends_with("01 - First.flac"))
        .expect("01 - First.flac row")
        .id;
    let same_file_preset = TranscodePresetConfig {
        output_dir: TranscodeOutputDirPolicy::SameAsSource,
        format: TranscodeTargetFormat::Flac,
        naming_template: "01 - First".to_owned(),
        ..menu_preset.clone()
    };
    let same_rel = app
        .render_track_transcode_relative_path(first_id, "01 - First", &same_file_preset)
        .unwrap();
    assert!(
        app.would_transcode_self_overwrite(first_id, None, &same_file_preset)
            .unwrap(),
        "expected self-overwrite for source={} same_rel={}",
        by_id[&first_id].path,
        same_rel.display()
    );
    assert!(
        !app.would_transcode_self_overwrite(first_id, None, &menu_preset)
            .unwrap()
    );

    // Unknown DSP preset id in TranscodeDspSelection::Preset is rejected cleanly.
    let bad_dsp_preset = TranscodePresetConfig {
        dsp_selection: TranscodeDspSelection::Preset {
            preset_id: "non-existent-dsp".to_owned(),
        },
        ..menu_preset.clone()
    };
    assert_eq!(
        app.transcode_enqueue(crate::EnqueueTranscodeInput::from_preset(
            bad_dsp_preset,
            vec![ids[0]],
            None,
            None,
            None,
        ))
        .unwrap_err()
        .code,
        RpcErrorCode::InvalidArgument
    );

    // Enqueue valid `menu-flac` preset job and verify output file is produced.
    let job_id = app
        .transcode_enqueue_preset(
            "menu-flac",
            vec![ids[0]],
            None,
            None,
            TranscodeConflictPolicy::Overwrite,
        )
        .unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(job) = app
            .transcode_jobs_snapshot()
            .into_iter()
            .find(|j| j.job_id == job_id)
        {
            match job.phase {
                crate::TranscodeJobPhase::Completed(res) => {
                    assert_eq!(res.completed, 1);
                    break;
                }
                crate::TranscodeJobPhase::Failed(err) => panic!("preset transcode failed: {err}"),
                _ => {}
            }
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // 3. Missing-FFmpeg forensics feedback on a sidecar-only format when ffmpeg_present is false.
    let wma_path = test.dir.path().join("legacy.wma");
    std::fs::write(&wma_path, b"ASF_FAKE_WMA_PAYLOAD").unwrap();
    let new_wma = NewTrack {
        path: wma_path.to_string_lossy().into_owned(),
        track_key: format!("file:{}", wma_path.display()),
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: 20,
        mtime: 1,
        container: "asf".to_owned(),
        codec: "wmav2".to_owned(),
        duration_ms: 1_000,
        bitrate: Some(128_000),
        sample_rate: Some(44_100),
        channels: Some(2),
        bit_depth: Some(16),
        title: Some("Legacy WMA".to_owned()),
        artist: None,
        album: None,
        album_artist: None,
        genre: None,
        year: None,
        track_no: None,
        track_total: None,
        disc_no: None,
        disc_total: None,
        comment: None,
        has_cover: false,
        cover_hash: None,
        tags: BTreeMap::new(),
        writable: false,
        scan_error: None,
    };
    let upserted = app
        .repo()
        .upsert_tracks(std::slice::from_ref(&new_wma))
        .unwrap();
    let wma_id = upserted.track_ids_by_key[&new_wma.track_key];

    let mut no_ffmpeg_caps = app.app_capabilities();
    no_ffmpeg_caps.media_codecs.ffmpeg_present = false;
    no_ffmpeg_caps.media_codecs.ffprobe_present = false;
    app.set_app_capabilities_override(Some(no_ffmpeg_caps));

    let f_job_id = app.enqueue_forensics_audit(vec![wma_id], true).unwrap();
    let f_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let completed_job = loop {
        if let Some(job) = app
            .forensics_jobs_snapshot()
            .into_iter()
            .find(|j| j.job_id == f_job_id)
            && matches!(job.phase, ForensicsJobPhase::Completed(_))
        {
            break job;
        }
        assert!(tokio::time::Instant::now() < f_deadline);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert_eq!(completed_job.ffmpeg_required_track_ids(), vec![wma_id]);
    if let ForensicsJobPhase::Completed(reports) = &completed_job.phase {
        assert!(is_ffmpeg_required_forensics_report(&reports[0]));
    }

    app.set_app_capabilities_override(None);
    app.dispose().await;
}

#[tokio::test]
async fn proxy_secrets_3_protocol_models_sqlite_skills_and_mcp_health_work() {
    let test = open_app();
    let app = &test.app;

    let server = serve_loopback(|method, path, body| {
        if path == "/health" {
            return http_json(200, r#"{"ok":true}"#);
        }
        if path.ends_with("/models") {
            return http_json(
                200,
                r#"{"data":[{"id":"gpt-4.1"},{"id":"o4-mini"}]}"#,
            );
        }
        if path == "/curated.md" {
            let md = "---\nname: curated-tags\ndescription: Curated tagging rules.\n---\n\n# Curated\n";
            return format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/markdown; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{md}",
                md.len()
            );
        }
        if method == "DELETE" {
            return http_json(200, "");
        }
        let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
        let method_name = value
            .get("method")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let id = value.get("id").cloned().unwrap_or_default();
        if method_name == "notifications/initialized" || id.is_null() {
            return "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into();
        }
        let result = if method_name == "initialize" {
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "v2-mcp", "version": "1"}
            })
        } else if method_name == "tools/list" {
            json!({"tools": [
                {
                    "name": "lookup_release",
                    "description": "Read release metadata",
                    "annotations": {"readOnlyHint": true},
                    "inputSchema": {"type": "object", "properties": {}}
                },
                {
                    "name": "write_release",
                    "description": "Mutate release metadata",
                    "annotations": {"readOnlyHint": false},
                    "inputSchema": {"type": "object", "properties": {}}
                }
            ]})
        } else {
            json!({"content": [{"type": "text", "text": "ok"}], "isError": false})
        };
        mcp_json(&json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string())
    })
    .await;

    // 1. Global NetworkProxySettings + SecretStore password hydration & connectivity test.
    assert!(!app.has_global_proxy_password().unwrap());
    app.set_global_proxy_password("s3cr3t-proxy-pass").unwrap();
    assert!(app.has_global_proxy_password().unwrap());

    let custom_proxy = CustomProxyConfig {
        host: "127.0.0.1".to_owned(),
        port: 8080,
        username: "reelvox".to_owned(),
        ..CustomProxyConfig::default()
    };
    let saved_settings = app
        .set_settings(SettingsPatch {
            proxy: Some(Some(NetworkProxySettings::Custom(custom_proxy))),
            ..SettingsPatch::default()
        })
        .unwrap();
    match &saved_settings.settings.proxy {
        NetworkProxySettings::Custom(cfg) => assert!(
            cfg.has_password,
            "SettingsSnapshot must hydrate CustomProxyConfig.has_password from SecretStore"
        ),
        other => panic!("expected Custom proxy, got {other:?}"),
    }

    app.clear_global_proxy_password().unwrap();
    assert!(!app.has_global_proxy_password().unwrap());

    let probe = app
        .test_proxy_connectivity(&ProxyTestInput {
            proxy: Some(NetworkProxySettings::Direct),
            target_url: Some(format!("{}/health", server.base)),
            password_override: None,
        })
        .await
        .unwrap();
    assert!(probe.ok);

    // 2. 3-protocol ProvidersRepository model catalog fetch + manual model CRUD.
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "OpenAI V2".to_owned(),
            api_url: Some(format!("{}/v1", server.base)),
            models_url: None,
            openai_api_mode: None,
            models: Some(Vec::new()),
            options: None,
            enabled: Some(true),
            api_key: Some("sk-v2-123456".to_owned()),
        })
        .unwrap();
    let fetched = app.fetch_provider_models(provider.id).await.unwrap();
    assert!(fetched.iter().any(|m| m.id == "gpt-4.1"));
    assert!(fetched.iter().any(|m| m.id == "o4-mini"));

    let manual = app
        .add_manual_model(provider.id, "custom-finetune", Some("Custom FT".to_owned()))
        .await
        .unwrap();
    assert_eq!(manual.id, "custom-finetune");
    let listed_models = app.list_provider_models(provider.id).await.unwrap();
    assert_eq!(listed_models.len(), 3);

    app.delete_manual_model(provider.id, "custom-finetune")
        .await
        .unwrap();
    assert_eq!(
        app.list_provider_models(provider.id).await.unwrap().len(),
        2
    );

    // 3. 100% SQLite Skills: Builtin untouchable, User CRUD, Remote sync & slash commands.
    assert!(
        app.save_user_skill(SaveUserSkillInput {
            original_name: None,
            name: "album-cleanup".to_owned(),
            display_name: None,
            description: "Attempt to overwrite built-in".to_owned(),
            allowed_tools: Vec::new(),
            markdown_body: "# Nope".to_owned(),
            enabled: true,
        })
        .await
        .is_err(),
        "Built-in skills must not be overwritten by save_user_skill"
    );
    assert!(
        app.skills_remove(&rv_core::NameParams {
            name: "album-cleanup".to_owned(),
        })
        .is_err(),
        "Built-in skills must not be deletable"
    );

    let user_skill = app
        .save_user_skill(SaveUserSkillInput {
            original_name: None,
            name: "classical-hierarchy".to_owned(),
            display_name: Some("Classical Hierarchy".to_owned()),
            description: "Work/Movement composer tags.".to_owned(),
            allowed_tools: Vec::new(),
            markdown_body: "# Classical\nAlways populate WORK and MOVEMENT.".to_owned(),
            enabled: true,
        })
        .await
        .unwrap();
    assert_eq!(user_skill.summary.source, SkillSourceKind::User);

    let remote_skill = app
        .add_remote_skill(FetchRemoteSkillInput {
            url: format!("{}/curated.md", server.base),
            refresh_schedule: SkillRefreshSchedule::OnStartup,
        })
        .await
        .unwrap();
    assert_eq!(remote_skill.summary.source, SkillSourceKind::Remote);
    assert_eq!(remote_skill.summary.name, "curated-tags");

    let synced = app.sync_remote_skill("curated-tags").await.unwrap();
    assert_eq!(synced.summary.name, "curated-tags");

    let updated_sched = app
        .update_remote_skill_schedule(UpdateRemoteSkillSyncInput {
            name: "curated-tags".to_owned(),
            refresh_schedule: SkillRefreshSchedule::Weekly,
        })
        .await
        .unwrap();
    assert_eq!(
        updated_sched.refresh_schedule,
        Some(SkillRefreshSchedule::Weekly)
    );

    let slash = app.list_slash_commands().unwrap();
    assert!(slash.iter().any(|s| s.name == "classical-hierarchy"));
    assert!(slash.iter().any(|s| s.name == "curated-tags"));

    // 4. Visual MCP policies & 4-state 24px bottom bar McpAggregateHealth.
    assert_eq!(
        app.mcp_aggregate_health().unwrap(),
        McpAggregateHealth::Hidden,
        "0 enabled MCP servers must hide the 24px status bar MCP pill"
    );

    let mcp_srv = app
        .mcp_create(CreateMcpServerInput {
            name: "Discogs".to_owned(),
            url: format!("{}/mcp", server.base),
            enabled: Some(true),
            tool_policy: None,
            auth_kind: Some(McpAuthKind::Auto),
            client_id: None,
            proxy_override: None,
            allow_insecure_http: Some(true),
            secret: None,
        })
        .unwrap();
    app.mcp_connect(&rv_core::IdParams { id: mcp_srv.id })
        .await
        .unwrap();
    assert_eq!(
        app.mcp_aggregate_health().unwrap(),
        McpAggregateHealth::Healthy { enabled_count: 1 }
    );

    let after_tool_pol = app
        .set_mcp_tool_policy(mcp_srv.id, "write_release", McpToolPolicy::Disabled)
        .await
        .unwrap();
    assert_eq!(
        after_tool_pol.tool_policy.get("write_release"),
        Some(&McpToolPolicy::Disabled)
    );
    let after_group_pol = app
        .set_mcp_group_policy(mcp_srv.id, true, McpToolPolicy::AlwaysAllow)
        .await
        .unwrap();
    assert_eq!(
        after_group_pol.tool_policy.get("lookup_release"),
        Some(&McpToolPolicy::AlwaysAllow)
    );

    // Lyrics settings read priority verification (`EmbeddedFirstThenLrc` vs `LrcFirstThenEmbedded`).
    let lyrics_pref = LyricsSettings {
        read_source: LyricsReadSource::EmbeddedOnly,
        save_target: LyricsSaveTarget::ExternalLrcOnly,
        ..LyricsSettings::default()
    };
    app.set_lyrics_settings(lyrics_pref).unwrap();
    let wav = test.dir.path().join("lyr.wav");
    write_wav(&wav, 300);
    let default_wl = app.db().default_worklist_id();
    app.dispatch(
        "worklists.addPaths",
        json!({"worklistId": default_wl, "paths": [wav]}),
    )
    .await
    .unwrap();
    let lyr_track_id = app.worklist_track_ids(default_wl).await.unwrap()[0];
    // `save_target_override: None` honors `AppSettings.lyrics.save_target` (`ExternalLrcOnly`).
    app.save_track_lyrics(
        lyr_track_id,
        LyricsKind::Synced,
        "[00:01.00]Hi".into(),
        None,
    )
    .await
    .unwrap();
    // Since `read_source` is `EmbeddedOnly`, `read_track_lyrics` ignores the sidecar `.lrc`!
    let emb_only = app.read_track_lyrics(lyr_track_id).await.unwrap();
    assert!(emb_only.active.is_none());

    app.set_lyrics_settings(LyricsSettings {
        read_source: LyricsReadSource::ExternalLrcOnly,
        save_target: LyricsSaveTarget::ExternalLrcOnly,
        ..LyricsSettings::default()
    })
    .unwrap();
    let ext_only = app.read_track_lyrics(lyr_track_id).await.unwrap();
    assert!(ext_only.selected_from_sidecar);
    assert_eq!(ext_only.active_synced_lrc.as_deref(), Some("[00:01.00]Hi"));

    app.dispose().await;
}
