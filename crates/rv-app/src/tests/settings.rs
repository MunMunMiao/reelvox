use std::io::Read;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rv_core::{
    AppSettings, BackendEvent, ColorThemeId, PlaybackMode, PlaybackSettings, RpcErrorCode,
    SettingsKey, SettingsPatch, SettingsResetParams, UiFontSize,
};
use serde_json::json;

use super::support::open_app;
use crate::AppService;

#[test]
fn playback_cache_and_reset_wait_for_committed_settings_to_apply() {
    let test = open_app();
    let app = &test.app;
    let playback = PlaybackSettings {
        volume: 0.5,
        cache_limit_bytes: Some(65_536),
        mode: PlaybackMode::RepeatOne,
        decoder_preferences: rv_core::DecoderPreferences {
            auto_fallback: false,
            ..rv_core::DecoderPreferences::default()
        },
        ..PlaybackSettings::default()
    };
    let player_updates = app.audio_player().subscribe();
    let wait = Duration::from_secs(5);
    let reset = thread::scope(|scope| {
        // Holding the watch borrow stalls player publication after the settings commit.
        let stalled = player_updates.borrow();
        let update = scope.spawn(|| {
            app.set_settings(SettingsPatch {
                playback: Some(Some(playback.clone())),
                ..SettingsPatch::default()
            })
            .unwrap()
        });
        let deadline = Instant::now() + wait;
        while app.settings_service().get().unwrap().playback != playback {
            assert!(Instant::now() < deadline, "settings did not commit");
            thread::sleep(Duration::from_millis(1));
        }

        let (start_tx, start_rx) = mpsc::sync_channel(0);
        let (cache_tx, cache_rx) = mpsc::channel();
        for cache_op in [
            AppService::playback_cache_clear,
            AppService::playback_cache_status,
        ] {
            let start_tx = start_tx.clone();
            let cache_tx = cache_tx.clone();
            scope.spawn(move || {
                start_tx.send(()).unwrap();
                cache_tx.send(cache_op(app)).unwrap();
            });
        }
        let reset = scope.spawn(move || {
            start_tx.send(()).unwrap();
            app.reset_settings(&SettingsResetParams {
                keys: vec![SettingsKey::Playback],
            })
            .unwrap()
            .settings
            .playback
        });
        for _ in 0..3 {
            start_rx.recv_timeout(wait).unwrap();
        }
        let early = cache_rx.recv_timeout(Duration::from_millis(100));
        let committed = app.settings_service().get().unwrap().playback;
        drop(stalled);
        assert!(
            matches!(early, Err(mpsc::RecvTimeoutError::Timeout)),
            "cache operation completed while the player update was stalled: {early:?}"
        );
        assert_eq!(
            committed, playback,
            "reset committed before the player update"
        );
        assert_eq!(update.join().unwrap().settings.playback, playback);
        let reset = reset.join().unwrap();
        assert_eq!(reset, AppSettings::default().playback);
        for _ in 0..2 {
            let limit = cache_rx.recv_timeout(wait).unwrap().unwrap().limit_bytes;
            assert!([playback.cache_limit_bytes, reset.cache_limit_bytes].contains(&Some(limit)));
        }
        reset
    });
    let player = app.audio_player().state();
    assert_eq!(player.volume, reset.volume);
    assert_eq!(player.mode, reset.mode);
    assert_eq!(app.get_settings().unwrap().playback, reset);
}

/// Every committed write gets the next revision, returns it with its settings, and carries it
/// in its `SettingsChanged`, so a reader can tell its own echo and stale reads apart exactly.
#[test]
fn settings_revisions_order_writes_and_their_events() {
    let test = open_app();
    let app = &test.app;
    let mut events = app.subscribe_events();
    let start = app.settings_snapshot().unwrap().revision;

    let written = app
        .set_settings(SettingsPatch {
            theme: Some(Some(rv_core::ThemePreference::Dark)),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert_eq!(written.revision, start + 1);
    assert_eq!(written.settings.theme, rv_core::ThemePreference::Dark);
    match events.try_recv().unwrap() {
        BackendEvent::SettingsChanged(payload) => {
            assert_eq!(payload.revision, written.revision);
            assert_eq!(payload.keys, [SettingsKey::Theme]);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(
        app.settings_snapshot().unwrap(),
        written,
        "a read sees the write's revision"
    );

    // A write that changes nothing still commits (and orders) but emits nothing.
    let unchanged = app.set_settings(SettingsPatch::default()).unwrap();
    assert_eq!(unchanged.revision, start + 2);
    assert!(events.try_recv().is_err());

    let reset = app
        .reset_settings(&SettingsResetParams {
            keys: vec![SettingsKey::Theme],
        })
        .unwrap();
    assert_eq!(reset.revision, start + 3);
    match events.try_recv().unwrap() {
        BackendEvent::SettingsChanged(payload) => assert_eq!(payload.revision, reset.revision),
        other => panic!("unexpected {other:?}"),
    }

    // Concurrent writers get distinct, gap-free revisions, each echoed by its own event.
    let locales = [
        rv_core::Locale::ZhHans,
        rv_core::Locale::Ja,
        rv_core::Locale::Fr,
    ];
    let mut returned = thread::scope(|scope| {
        let writers = (0..8)
            .map(|index| {
                scope.spawn(move || {
                    app.set_settings(SettingsPatch {
                        locale: Some(Some(locales[index % locales.len()])),
                        library: (index % 2 == 0).then(|| {
                            let mut library = AppSettings::default().library;
                            library.auto_size_columns = index % 4 == 0;
                            Some(library)
                        }),
                        ..SettingsPatch::default()
                    })
                    .unwrap()
                    .revision
                })
            })
            .collect::<Vec<_>>();
        writers
            .into_iter()
            .map(|writer| writer.join().unwrap())
            .collect::<Vec<_>>()
    });
    returned.sort_unstable();
    assert_eq!(returned, (start + 4..start + 12).collect::<Vec<_>>());
    let mut echoed = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let BackendEvent::SettingsChanged(payload) = event {
            echoed.push(payload.revision);
        }
    }
    assert!(echoed.iter().all(|revision| returned.contains(revision)));
    assert_eq!(app.settings_snapshot().unwrap().revision, start + 11);
}

#[tokio::test]
async fn settings_recover_reset_and_diagnostics_zip_redacts_secrets() {
    let test = open_app();
    test.app
        .repo()
        .set_setting("locale", "{")
        .expect("corrupt locale");
    test.app
        .repo()
        .set_setting("theme", "\"not-a-theme\"")
        .expect("invalid theme");
    test.app
        .repo()
        .set_setting("colorTheme", "\"not-a-color-theme\"")
        .expect("invalid color theme");
    test.app
        .repo()
        .set_setting("uiFontSize", "\"not-a-size\"")
        .expect("invalid font size");
    let settings = test.app.dispatch("settings.get", json!({})).await.unwrap();
    assert_eq!(settings["locale"], "en-US");
    assert_eq!(settings["theme"], "system");
    assert_eq!(settings["colorTheme"], "archival-stone");
    assert_eq!(settings["uiFontSize"], "default");

    let mut events = test.app.subscribe_events();
    let ignored = test
        .app
        .dispatch(
            "settings.set",
            json!({"locale": null, "theme": null, "colorTheme": null, "uiFontSize": null}),
        )
        .await
        .unwrap();
    assert_eq!(ignored["locale"], "en-US");
    assert_eq!(ignored["colorTheme"], "archival-stone");
    assert_eq!(ignored["uiFontSize"], "default");
    assert!(events.try_recv().is_err());

    let updated = test
        .app
        .dispatch(
            "settings.set",
            json!({"locale": "zh-Hans", "colorTheme": "silver-gelatin"}),
        )
        .await
        .unwrap();
    assert_eq!(updated["locale"], "zh-Hans");
    assert_eq!(updated["colorTheme"], "silver-gelatin");
    assert!(
        updated["revision"]
            .as_u64()
            .is_some_and(|revision| revision > ignored["revision"].as_u64().unwrap()),
        "the RPC result carries the write's revision"
    );
    match events.recv().await.expect("settings event") {
        BackendEvent::SettingsChanged(payload) => {
            assert!(payload.keys.contains(&rv_core::SettingsKey::Locale));
            assert!(payload.keys.contains(&rv_core::SettingsKey::ColorTheme));
            assert_eq!(Some(payload.revision), updated["revision"].as_u64());
        }
        other => panic!("unexpected {other:?}"),
    }

    let reset = test
        .app
        .dispatch("settings.reset", json!({"keys": ["locale", "colorTheme"]}))
        .await
        .unwrap();
    assert_eq!(reset["locale"], "en-US");
    assert_eq!(reset["colorTheme"], "archival-stone");
    match events.recv().await.expect("reset event") {
        BackendEvent::SettingsChanged(payload) => {
            assert!(payload.keys.contains(&rv_core::SettingsKey::Locale));
            assert!(payload.keys.contains(&rv_core::SettingsKey::ColorTheme));
        }
        other => panic!("unexpected {other:?}"),
    }

    let invalid = test
        .app
        .dispatch(
            "settings.set",
            json!({"playback": {"volume": 2.0, "cacheLimitBytes": 1}}),
        )
        .await
        .unwrap_err();
    assert_eq!(invalid.code, RpcErrorCode::InvalidArgument);

    let secret = "Bearer abc.def-token sk-1234567890abcdef AIza1234567890abcdef x-api-key=super-secret http://x.test/cb?token=abcdef";
    test.app
        .dispatch(
            "app.logFrontend",
            json!({
                "level": "error",
                "source": "ui",
                "message": secret,
                "detail": secret
            }),
        )
        .await
        .unwrap();
    let status = test
        .app
        .dispatch("app.logsStatus", json!({}))
        .await
        .unwrap();
    assert!(status["fileCount"].as_i64().unwrap() >= 1);
    assert!(status["dir"].as_str().unwrap().contains("logs"));

    let exported = test
        .app
        .dispatch("app.exportDiagnostics", json!({}))
        .await
        .unwrap();
    let path = exported["path"].as_str().unwrap();
    let file = std::fs::File::open(path).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let mut names = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().expect("zip name").into_owned();
        let mut text = String::new();
        entry.read_to_string(&mut text).unwrap();
        assert!(!text.contains("abc.def-token"), "{name}");
        assert!(!text.contains("sk-1234567890abcdef"), "{name}");
        assert!(!text.contains("AIza1234567890abcdef"), "{name}");
        assert!(!text.contains("super-secret"), "{name}");
        assert!(!text.contains("token=abcdef"), "{name}");
        names.push(name);
    }
    assert!(names.iter().any(|name| name == "system-info.json"));
    assert!(
        names
            .iter()
            .any(|name| name.starts_with("logs/app-") && name.ends_with(".jsonl"))
    );
}

#[test]
fn settings_get_and_set_avoid_redundant_sqlite_queries() {
    let test = open_app();
    let app = &test.app;
    let workspace = rv_core::WorkspaceState {
        active_worklist_id: Some(42),
        ..rv_core::WorkspaceState::default()
    };
    app.set_settings(SettingsPatch {
        workspace: Some(Some(workspace.clone())),
        theme: Some(Some(rv_core::ThemePreference::Dark)),
        ..SettingsPatch::default()
    })
    .unwrap();

    app.reset_telemetry();
    let loaded = app.get_settings().unwrap();
    assert_eq!(loaded.workspace.active_worklist_id, Some(42));
    assert_eq!(loaded.theme, rv_core::ThemePreference::Dark);
    let snap_get = app.telemetry_snapshot();
    assert_eq!(
        snap_get.sqlite.query_count, 1,
        "get_settings must execute a single SQLite query, got {snap_get:?}"
    );

    app.reset_telemetry();
    let updated = app
        .set_settings(SettingsPatch {
            locale: Some(Some(rv_core::Locale::ZhHans)),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert_eq!(updated.settings.locale, rv_core::Locale::ZhHans);
    assert_eq!(updated.settings.workspace.active_worklist_id, Some(42));
    let snap_set = app.telemetry_snapshot();
    assert_eq!(
        snap_set.sqlite.query_count, 1,
        "set_settings without workspace patch must execute a single SQLite query, got {snap_set:?}"
    );
}

#[test]
fn resolve_cover_reuses_cover_hash_hits_disk_meta_and_skips_coverless_tracks() {
    use std::collections::BTreeMap;
    use std::time::UNIX_EPOCH;

    use super::support::{convert, write_wav};
    use crate::AppServiceConfig;
    use rv_db::NewTrack;
    use rv_taglib::{TaglibPictureInput, TaglibWriteOptions, write_audio_metadata};

    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).unwrap();
    let seed_wav = music.join("seed.wav");
    write_wav(&seed_wav, 200);
    let flac_a = music.join("a.flac");
    let flac_b = music.join("b.flac");
    let flac_plain = music.join("plain.flac");
    convert(&seed_wav, &flac_a, &["-c:a", "flac"]);
    std::fs::copy(&flac_a, &flac_plain).unwrap();

    // Synthesize a distinct 256 KiB payload embedded in both a.flac and b.flac.
    let mut payload = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    payload.resize(256 * 1024, 0x5A);
    let full_hash = rv_db::cover_hash(&payload);
    write_audio_metadata(
        &flac_a,
        &TaglibWriteOptions {
            pictures: Some(vec![TaglibPictureInput {
                data: payload,
                mime_type: Some("image/png".into()),
                description: Some("Front".into()),
                picture_type: Some("Front Cover".into()),
            }]),
            ..TaglibWriteOptions::default()
        },
    )
    .unwrap();
    std::fs::copy(&flac_a, &flac_b).unwrap();

    let make_row = |path: &std::path::Path, has_cover: bool, cover_hash: Option<String>| {
        let meta = std::fs::metadata(path).unwrap();
        let mtime = meta
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        NewTrack {
            path: path.to_string_lossy().into_owned(),
            track_key: format!("file:{}", path.display()),
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size: meta.len() as i64,
            mtime,
            container: "flac".into(),
            codec: "flac".into(),
            duration_ms: 200,
            bitrate: Some(900),
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: Some(16),
            title: Some(path.file_stem().unwrap().to_string_lossy().into_owned()),
            artist: Some("Artist".into()),
            album: Some("Album".into()),
            album_artist: Some("Artist".into()),
            genre: None,
            year: Some(2025),
            track_no: None,
            track_total: None,
            disc_no: None,
            disc_total: None,
            comment: None,
            has_cover,
            cover_hash,
            tags: BTreeMap::new(),
            writable: true,
            scan_error: None,
        }
    };

    let app = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();
    let report = app
        .repo()
        .upsert_tracks(&[
            make_row(&flac_a, true, Some(full_hash.clone())),
            make_row(&flac_b, true, Some(full_hash.clone())),
            make_row(&flac_plain, false, None),
        ])
        .unwrap();
    let id_a = report.track_ids_by_key[&format!("file:{}", flac_a.display())];
    let id_b = report.track_ids_by_key[&format!("file:{}", flac_b.display())];
    let id_plain = report.track_ids_by_key[&format!("file:{}", flac_plain.display())];

    app.reset_telemetry();
    // 1. Coverless track at matching size/mtime must short-circuit without cache misses.
    assert!(app.resolve_cover(id_plain).unwrap().is_none());
    assert_eq!(app.cover_cache().telemetry().misses, 0);

    // 2. Shared cover hash across a.flac -> b.flac must extract only once (1 miss + deduped).
    let cov_a = app.resolve_cover(id_a).unwrap().expect("cover a");
    let cov_b = app.resolve_cover(id_b).unwrap().expect("cover b");
    assert_eq!(cov_a.version, cov_b.version);
    assert_eq!(cov_a.mime, "image/png");
    let cold_telem = app.cover_cache().telemetry();
    assert_eq!(
        cold_telem.misses, 1,
        "shared hash must not re-run TagLib: {cold_telem:?}"
    );
    assert!(
        cold_telem.deduped_reads >= 1,
        "expected cover_hash dedup for second track: {cold_telem:?}"
    );
    assert!(
        app.telemetry_snapshot()
            .operation("db.get_tracks")
            .is_none(),
        "resolve_cover should avoid fetching full 39-col TrackDetail"
    );

    drop(app);

    // 3. Reopen cold AppService against warm disk cache: must serve meta.json hit without loading
    //    the 256 KiB image buffer into memory LRU!
    let reopened = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();
    let warm_cov = reopened
        .resolve_cover(id_a)
        .unwrap()
        .expect("warm disk cover");
    assert_eq!(warm_cov.version, cov_a.version);
    assert_eq!(warm_cov.mime, "image/png");
    let warm_telem = reopened.cover_cache().telemetry();
    assert_eq!(warm_telem.hits, 1);
    assert_eq!(warm_telem.misses, 0);
    assert_eq!(
        warm_telem.memory_entries, 0,
        "warm disk get_cover_file should not hydrate original bytes into memory LRU: {warm_telem:?}"
    );
}

#[test]
fn query_tracks_table_loads_past_500_in_single_pass_while_get_tracks_retains_full_tags() {
    use std::collections::BTreeMap;

    let test = open_app();
    let app = &test.app;
    let total_tracks = 620i64;
    let batch: Vec<rv_db::NewTrack> = (1..=total_tracks)
        .map(|idx| {
            let mut tags = BTreeMap::new();
            tags.insert("COMPOSER".to_owned(), vec!["J. S. Bach".to_owned()]);
            tags.insert("CUSTOM_TAG".to_owned(), vec![format!("payload-{idx}")]);
            rv_db::NewTrack {
                path: format!("/music/table-wire-{idx:04}.flac"),
                track_key: format!("file:/music/table-wire-{idx:04}.flac"),
                cue_path: None,
                cue_track_no: None,
                cue_start_ms: None,
                cue_end_ms: None,
                size: 1024 + idx,
                mtime: 1_700_000_000 + idx,
                container: "flac".to_owned(),
                codec: "flac".to_owned(),
                duration_ms: 180_000,
                bitrate: Some(900),
                sample_rate: Some(44_100),
                channels: Some(2),
                bit_depth: Some(16),
                title: Some(format!("Wire Track {idx:03}")),
                artist: Some("Wire Artist".to_owned()),
                album: Some("Wire Album".to_owned()),
                album_artist: None,
                genre: Some("Classical".to_owned()),
                year: Some(2026),
                track_no: Some(idx),
                track_total: Some(total_tracks),
                disc_no: Some(1),
                disc_total: Some(1),
                comment: Some(format!("comment-{idx}")),
                tags,
                has_cover: false,
                cover_hash: None,
                writable: true,
                scan_error: None,
            }
        })
        .collect();
    let report = app.repo().upsert_tracks(&batch).unwrap();
    let first_id = report.track_ids_by_key["file:/music/table-wire-0001.flac"];

    app.reset_telemetry();
    let table_page = app
        .query_tracks_table(&rv_core::LibraryQuery::default())
        .unwrap();
    assert_eq!(table_page.total, total_tracks);
    assert_eq!(table_page.rows.len(), total_tracks as usize);
    let snap = app.telemetry_snapshot();
    assert_eq!(
        snap.operation("db.query_tracks")
            .map(|op| op.call_count)
            .unwrap_or(0),
        1,
        "query_tracks_table must load >500 rows in a single pass"
    );
    assert!(
        snap.operation("db.get_tracks").is_none(),
        "table query must never invoke get_tracks"
    );

    let light = app
        .get_tracks_with_options(
            &rv_core::TrackIdsParams {
                ids: vec![first_id],
            },
            rv_db::TrackQueryOptions::table(),
        )
        .unwrap();
    assert_eq!(light.len(), 1);
    assert!(light[0].tags.is_empty());
    assert!(light[0].comment.is_none());

    let full = app
        .get_tracks(&rv_core::TrackIdsParams {
            ids: vec![first_id],
        })
        .unwrap();
    assert_eq!(full.len(), 1);
    assert_eq!(full[0].tags["COMPOSER"], ["J. S. Bach"]);
    assert_eq!(full[0].tags["CUSTOM_TAG"], ["payload-1"]);
    assert_eq!(full[0].comment.as_deref(), Some("comment-1"));
}

#[test]
fn diagnostics_export_writes_into_the_chosen_folder() {
    let test = open_app();
    let chosen = test.dir.path().join("chosen");
    std::fs::create_dir_all(&chosen).expect("chosen folder");
    let exported = test
        .app
        .export_diagnostics_to(&chosen)
        .expect("export to the chosen folder");
    let path = std::path::Path::new(&exported.path);
    assert_eq!(path.parent(), Some(chosen.as_path()));
    assert!(path.is_file());
    assert_eq!(
        std::fs::metadata(path).expect("bundle").len() as i64,
        exported.size_bytes
    );
    let default = test.app.export_diagnostics().expect("default export");
    assert!(std::path::Path::new(&default.path).starts_with(test.app.diagnostics_dir()));
}

#[test]
fn encrypted_secrets_ddl_matches_between_rv_db_and_rv_secrets_and_wires_telemetry() {
    let normalize = |sql: &str| sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let db_ddl = rv_db::CORE_TABLES_DDL
        .iter()
        .find(|ddl| ddl.contains(r#""encrypted_secrets""#))
        .expect("rv_db CORE_TABLES_DDL must contain encrypted_secrets");
    assert_eq!(
        normalize(db_ddl),
        normalize(rv_secrets::ENCRYPTED_SECRETS_DDL),
        "rv-secrets standalone ENCRYPTED_SECRETS_DDL drifted from rv-db CORE_TABLES_DDL"
    );

    let test = open_app();
    test.app.reset_telemetry();
    test.app
        .secrets()
        .set_secret("provider", "1", "sk-telemetry-check")
        .unwrap();
    assert_eq!(
        test.app
            .secrets()
            .get_secret("provider", "1")
            .unwrap()
            .as_deref(),
        Some("sk-telemetry-check")
    );
    let snap = test.app.telemetry_snapshot();
    assert!(snap.sqlite.lock_acquisitions >= 2);
    assert!(snap.sqlite.write_count >= 1);
    assert!(snap.sqlite.query_count >= 1);
}

#[tokio::test]
async fn partial_apply_and_undo_invalidate_cover_cache_and_emit_library_changed() {
    use std::collections::BTreeMap;

    use rv_core::{
        CoverEdit, EditSource, FieldAction, LibraryChangeReason, TrackEditPlan, UndoBatchParams,
        UpdateTagsInput,
    };
    use rv_db::NewTrack;
    use rv_media::PartialEditCommit;
    use rv_taglib::{TaglibPictureInput, TaglibWriteOptions, write_audio_metadata};

    let test = open_app();
    let app = &test.app;

    let wav_path = test.dir.path().join("first.wav");
    super::support::write_wav(&wav_path, 300);
    write_audio_metadata(
        &wav_path,
        &TaglibWriteOptions {
            pictures: Some(vec![TaglibPictureInput {
                data: super::support::TINY_PNG.to_vec(),
                mime_type: Some("image/png".into()),
                description: Some("Front".into()),
                picture_type: Some("Front Cover".into()),
            }]),
            ..Default::default()
        },
    )
    .unwrap();
    let cue_path = test.dir.path().join("album.cue");
    std::fs::write(
        &cue_path,
        "TITLE \"Album\"\nFILE \"disc.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Prelude\"\n    INDEX 01 00:00:00\n",
    )
    .unwrap();

    let wav_str = wav_path.to_string_lossy().into_owned();
    let wav_meta = std::fs::metadata(&wav_path).unwrap();
    let wav_size = wav_meta.len() as i64;
    let first_track = NewTrack {
        path: wav_str.clone(),
        track_key: format!("file:{wav_str}"),
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: wav_size,
        mtime: 100,
        container: "wav".into(),
        codec: "pcm_s16le".into(),
        duration_ms: 300,
        bitrate: None,
        sample_rate: Some(44_100),
        channels: Some(2),
        bit_depth: Some(16),
        title: Some("Original".into()),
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
        has_cover: true,
        cover_hash: Some(rv_db::cover_hash(super::support::TINY_PNG)),
        tags: BTreeMap::new(),
        writable: true,
        scan_error: None,
    };
    let cue_backing = test
        .dir
        .path()
        .join("disc.flac")
        .to_string_lossy()
        .into_owned();
    let cue_track = NewTrack {
        track_key: format!("cue:{}:1", cue_path.display()),
        path: cue_backing,
        cue_path: Some(cue_path.display().to_string()),
        cue_track_no: Some(1),
        has_cover: false,
        cover_hash: None,
        title: Some("Prelude".into()),
        ..first_track.clone()
    };
    let up = app
        .repo()
        .upsert_tracks(&[first_track.clone(), cue_track.clone()])
        .unwrap();
    let first_id = up.track_ids_by_key[&first_track.track_key];
    let cue_id = up.track_ids_by_key[&cue_track.track_key];

    // Prime cover cache for `first_id` so we can verify invalidation on partial commit.
    assert!(
        app.cover_cache()
            .get_cover(first_id, &wav_path, wav_size, 100)
            .unwrap()
            .is_some()
    );
    assert_eq!(app.cover_cache().status().unwrap().entries, 1);

    let mut events = app.subscribe_events();
    let err = app
        .update_tags(UpdateTagsInput {
            source: Some(EditSource::UiBatch),
            summary: "partial apply test".into(),
            edits: vec![
                TrackEditPlan {
                    track_id: first_id,
                    fields: BTreeMap::from([(
                        "TITLE".into(),
                        FieldAction::Set {
                            values: vec!["Committed First".into()],
                        },
                    )]),
                    cover: Some(CoverEdit::Clear),
                },
                TrackEditPlan {
                    track_id: cue_id,
                    fields: BTreeMap::from([(
                        "TITLE".into(),
                        FieldAction::Set {
                            values: vec!["bad \" quote".into()],
                        },
                    )]),
                    cover: None,
                },
            ],
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, RpcErrorCode::InvalidArgument);
    let partial: PartialEditCommit =
        serde_json::from_str(err.detail.as_deref().expect("partial commit detail")).unwrap();
    let PartialEditCommit::Apply {
        batch_id,
        updated_track_ids,
        ..
    } = partial
    else {
        panic!("expected PartialEditCommit::Apply, got {partial:?}");
    };
    assert_eq!(updated_track_ids, vec![first_id]);
    assert_eq!(
        app.cover_cache().status().unwrap().entries,
        0,
        "partial commit must invalidate cached cover of committed track"
    );
    match events.try_recv().unwrap() {
        BackendEvent::LibraryChanged(payload) => {
            assert_eq!(payload.reason, LibraryChangeReason::Edit);
            assert_eq!(payload.track_ids, vec![first_id]);
        }
        other => panic!("expected LibraryChanged(Edit), got {other:?}"),
    }

    // Undo the partial batch cleanly to verify the surfaced batch_id is immediately undoable.
    let undone = app.undo_batch(&UndoBatchParams { batch_id }).await.unwrap();
    assert_eq!(undone.restored_track_ids, vec![first_id]);
    match events.try_recv().unwrap() {
        BackendEvent::LibraryChanged(payload) => {
            assert_eq!(payload.reason, LibraryChangeReason::Undo);
            assert_eq!(payload.track_ids, vec![first_id]);
        }
        other => panic!("expected LibraryChanged(Undo), got {other:?}"),
    }
}

#[test]
fn color_theme_persists_across_reload_and_resets_with_all_keys() {
    use crate::AppServiceConfig;

    let dir = tempfile::tempdir().unwrap();
    {
        let app = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();
        let mut events = app.subscribe_events();
        let written = app
            .set_settings(SettingsPatch {
                color_theme: Some(Some(ColorThemeId::SilverGelatin)),
                ..SettingsPatch::default()
            })
            .unwrap();
        assert_eq!(written.settings.color_theme, ColorThemeId::SilverGelatin);
        match events.try_recv().unwrap() {
            BackendEvent::SettingsChanged(payload) => {
                assert_eq!(payload.keys, [SettingsKey::ColorTheme]);
                assert_eq!(payload.revision, written.revision);
            }
            other => panic!("expected SettingsChanged, got {other:?}"),
        }
        assert_eq!(
            app.repo().get_setting("colorTheme").unwrap().as_deref(),
            Some("\"silver-gelatin\"")
        );
    }

    let reloaded = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();
    assert_eq!(
        reloaded.get_settings().unwrap().color_theme,
        ColorThemeId::SilverGelatin
    );
    let mut events = reloaded.subscribe_events();
    let reset = reloaded
        .reset_settings(&SettingsResetParams {
            keys: SettingsKey::ALL.to_vec(),
        })
        .unwrap();
    assert_eq!(reset.settings.color_theme, ColorThemeId::ArchivalStone);
    match events.try_recv().unwrap() {
        BackendEvent::SettingsChanged(payload) => {
            assert!(payload.keys.contains(&SettingsKey::ColorTheme));
            assert_eq!(payload.keys.len(), SettingsKey::ALL.len());
        }
        other => panic!("expected SettingsChanged, got {other:?}"),
    }
    assert_eq!(
        reloaded.get_settings().unwrap().color_theme,
        ColorThemeId::ArchivalStone
    );
}

#[test]
fn ui_font_size_persists_across_reload_and_resets_with_all_keys() {
    use crate::AppServiceConfig;

    let dir = tempfile::tempdir().unwrap();
    {
        let app = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();
        assert_eq!(
            app.get_settings().unwrap().ui_font_size,
            UiFontSize::Default,
            "a database with no uiFontSize row uses the 16px baseline"
        );
        app.repo()
            .set_setting("uiFontSize", "{corrupt")
            .expect("corrupt font size");
        assert_eq!(
            app.get_settings().unwrap().ui_font_size,
            UiFontSize::Default
        );

        let mut events = app.subscribe_events();
        let written = app
            .set_settings(SettingsPatch {
                ui_font_size: Some(Some(UiFontSize::ExtraLarge)),
                ..SettingsPatch::default()
            })
            .unwrap();
        assert_eq!(written.settings.ui_font_size, UiFontSize::ExtraLarge);
        match events.try_recv().unwrap() {
            BackendEvent::SettingsChanged(payload) => {
                assert_eq!(payload.keys, [SettingsKey::UiFontSize]);
                assert_eq!(payload.revision, written.revision);
            }
            other => panic!("expected SettingsChanged, got {other:?}"),
        }
        assert_eq!(
            app.repo().get_setting("uiFontSize").unwrap().as_deref(),
            Some("\"extra-large\"")
        );

        let ignored = app
            .set_settings(SettingsPatch {
                ui_font_size: Some(None),
                ..SettingsPatch::default()
            })
            .unwrap();
        assert_eq!(ignored.settings.ui_font_size, UiFontSize::ExtraLarge);
        assert!(
            events.try_recv().is_err(),
            "JSON null is a no-op and must not emit SettingsChanged"
        );
        assert_eq!(
            app.repo().get_setting("uiFontSize").unwrap().as_deref(),
            Some("\"extra-large\"")
        );
    }

    let reloaded = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();
    assert_eq!(
        reloaded.get_settings().unwrap().ui_font_size,
        UiFontSize::ExtraLarge
    );
    let mut events = reloaded.subscribe_events();
    let reset = reloaded
        .reset_settings(&SettingsResetParams {
            keys: SettingsKey::ALL.to_vec(),
        })
        .unwrap();
    assert_eq!(reset.settings.ui_font_size, UiFontSize::Default);
    match events.try_recv().unwrap() {
        BackendEvent::SettingsChanged(payload) => {
            assert!(payload.keys.contains(&SettingsKey::UiFontSize));
            assert_eq!(payload.keys.len(), SettingsKey::ALL.len());
        }
        other => panic!("expected SettingsChanged, got {other:?}"),
    }
    assert_eq!(
        reloaded.get_settings().unwrap().ui_font_size,
        UiFontSize::Default
    );
    assert!(reloaded.repo().get_setting("uiFontSize").unwrap().is_none());
}

#[test]
fn initial_settings_reports_has_ws_only_for_valid_grid_workspace() {
    use crate::AppServiceConfig;
    use rv_core::{
        CanvasItem, CanvasResizeMode, GridRect, LayoutPresetId, SettingsKey, SettingsResetParams,
        TabRecord, WorkspaceState,
    };

    let dir = tempfile::tempdir().unwrap();
    let app = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();

    // 1) Missing workspace row -> has_ws == false, fallback WorkspaceState::default().
    app.reset_telemetry();
    let (snap, has_ws) = app.initial_settings().unwrap();
    assert!(!has_ws);
    assert_eq!(snap.settings.workspace, WorkspaceState::default());
    assert_eq!(app.telemetry_snapshot().sqlite.query_count, 1);

    // 2) Corrupt JSON -> has_ws == false, fallback WorkspaceState::default().
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('workspace', '{corrupt')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let (snap, has_ws) = app.initial_settings().unwrap();
    assert!(!has_ws);
    assert_eq!(snap.settings.workspace, WorkspaceState::default());

    // 3) Legacy dock JSON -> has_ws == false, fallback WorkspaceState::default().
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('workspace', ?1)",
                [r#"{"docks":{"left":{"open":true,"size":240,"root":null,"activeGroupId":null},"right":{"open":true,"size":320,"root":null,"activeGroupId":null},"bottom":{"open":false,"size":220,"root":null,"activeGroupId":null}},"popouts":{},"tabs":{}}"#],
            )?;
            Ok(())
        })
        .unwrap();
    let (snap, has_ws) = app.initial_settings().unwrap();
    assert!(!has_ws);
    assert_eq!(snap.settings.workspace, WorkspaceState::default());

    // 4) Structurally malformed canvas JSON (unplaced tab) -> has_ws == false.
    let mut tabs = std::collections::BTreeMap::new();
    tabs.insert(
        "unplaced".into(),
        TabRecord {
            id: "unplaced".into(),
            plugin: "chat".into(),
            run_id: "default".into(),
            title: None,
            state: serde_json::json!({}),
        },
    );
    let malformed = WorkspaceState {
        resize_mode: CanvasResizeMode::FollowNoOverflow,
        fixed_canvas_size: None,
        items: Vec::new(),
        tabs,
        active_worklist_id: None,
        main_window_bounds: None,
        grid_version: rv_core::CURRENT_GRID_VERSION,
    };
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('workspace', ?1)",
                [serde_json::to_string(&malformed).unwrap()],
            )?;
            Ok(())
        })
        .unwrap();
    let (snap, has_ws) = app.initial_settings().unwrap();
    assert!(!has_ws);
    assert_eq!(snap.settings.workspace, WorkspaceState::default());

    // 5) Valid grid WorkspaceState -> has_ws == true, exact persisted layout restored.
    let mut valid = WorkspaceState::from_preset(LayoutPresetId::Blank);
    valid.items.push(CanvasItem::Block {
        id: "block-chat".into(),
        tab_id: "tab-chat".into(),
        rect: GridRect {
            col: 0,
            row: 0,
            col_span: 24,
            row_span: 24,
        },
    });
    valid.tabs.insert(
        "tab-chat".into(),
        TabRecord {
            id: "tab-chat".into(),
            plugin: "chat".into(),
            run_id: "session:init".into(),
            title: Some("Chat".into()),
            state: serde_json::json!({"draft": "hello"}),
        },
    );
    app.set_settings(SettingsPatch {
        workspace: Some(Some(valid.clone())),
        ..SettingsPatch::default()
    })
    .unwrap();
    let (snap, has_ws) = app.initial_settings().unwrap();
    assert!(has_ws);
    assert_eq!(snap.settings.workspace, valid);

    // 6) Resetting only Workspace deletes row -> has_ws flips back to false.
    app.reset_settings(&SettingsResetParams {
        keys: vec![SettingsKey::Workspace],
    })
    .unwrap();
    let (snap, has_ws) = app.initial_settings().unwrap();
    assert!(!has_ws);
    assert_eq!(snap.settings.workspace, WorkspaceState::default());
}

#[tokio::test]
async fn settings_accepts_fixed_canvas_minimum_bounds_360x220_in_set_and_get() {
    use rv_core::{CanvasResizeMode, CanvasSizePx, LayoutPresetId, WorkspaceState};

    let test = open_app();
    let fixed_min = WorkspaceState {
        resize_mode: CanvasResizeMode::FixedScroll,
        fixed_canvas_size: Some(CanvasSizePx {
            width: 360,
            height: 220,
        }),
        ..WorkspaceState::from_preset(LayoutPresetId::Blank)
    };
    let set_resp = test
        .app
        .dispatch("settings.set", serde_json::json!({"workspace": fixed_min}))
        .await
        .unwrap();
    assert_eq!(
        set_resp["workspace"]["fixedCanvasSize"],
        serde_json::json!({"width": 360, "height": 220})
    );

    let get_resp = test
        .app
        .dispatch("settings.get", serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(
        get_resp["workspace"]["fixedCanvasSize"],
        serde_json::json!({"width": 360, "height": 220})
    );

    // Values below 360x220 remain rejected symmetrically.
    let too_short = WorkspaceState {
        resize_mode: CanvasResizeMode::FixedScroll,
        fixed_canvas_size: Some(CanvasSizePx {
            width: 360,
            height: 219,
        }),
        ..WorkspaceState::from_preset(LayoutPresetId::Blank)
    };
    assert!(
        test.app
            .dispatch("settings.set", serde_json::json!({"workspace": too_short}))
            .await
            .is_err()
    );
    let too_narrow = WorkspaceState {
        resize_mode: CanvasResizeMode::FixedScroll,
        fixed_canvas_size: Some(CanvasSizePx {
            width: 359,
            height: 220,
        }),
        ..WorkspaceState::from_preset(LayoutPresetId::Blank)
    };
    assert!(
        test.app
            .dispatch("settings.set", serde_json::json!({"workspace": too_narrow}))
            .await
            .is_err()
    );
}

#[test]
fn initial_settings_cache_invalidates_on_direct_dml_and_ddl() {
    let test = open_app();
    let app = &test.app;

    // Warm the revision-keyed cache.
    let (first, _) = app.initial_settings().unwrap();
    assert_eq!(first.settings.ui_font_size, UiFontSize::Default);

    // Direct DML bypasses `set_settings` and must invalidate the cache.
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('uiFontSize', '\"large\"')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(app.get_settings().unwrap().ui_font_size, UiFontSize::Large);

    // Direct DDL (rename table away, then back) must invalidate the cache on both transitions.
    app.db()
        .with_conn(|conn| {
            conn.execute_batch("ALTER TABLE settings RENAME TO settings_hidden")?;
            Ok(())
        })
        .unwrap();
    assert!(app.get_settings().is_err());

    app.db()
        .with_conn(|conn| {
            conn.execute_batch("ALTER TABLE settings_hidden RENAME TO settings")?;
            Ok(())
        })
        .unwrap();
    assert_eq!(app.get_settings().unwrap().ui_font_size, UiFontSize::Large);
}

#[test]
fn playback_settings_propagate_to_player_and_reset_restores_defaults() {
    use rv_audio::AudioTrackSource;
    use rv_core::{
        DecoderBackendId, DecoderEnginePreference, DecoderPreferences, DitherMode, PlaybackMode,
        PlaybackSettings, ResamplerPhaseMode, SettingsKey, SettingsPatch, SettingsResetParams,
    };

    let test = open_app();
    let app = &test.app;

    // Physical output device enumeration is reachable through AppService without an engine handle.
    let _devices = app.list_audio_output_devices();

    // Seed a 32-bit float WAV file so both Symphonia (Auto) and FfmpegSidecar (-f f32le) decode
    // cleanly across bundled and system FFmpeg binaries.
    let seed_wav = test.dir.path().join("seed.wav");
    let f32_wav = test.dir.path().join("tone_f32.wav");
    super::support::write_wav(&seed_wav, 4_000);
    super::support::convert(&seed_wav, &f32_wav, &["-c:a", "pcm_f32le"]);

    let start_rev = app.settings_snapshot().unwrap().revision;
    let custom = PlaybackSettings {
        resampler_phase: ResamplerPhaseMode::MinimumPhase,
        dither_mode: DitherMode::Shibata,
        seamless: rv_core::SeamlessPlaybackSettings {
            mode: rv_core::SeamlessMode::Off,
            trim_edge_silence: false,
        },
        decoder_preferences: DecoderPreferences {
            lossless_pcm: DecoderEnginePreference::FfmpegSidecar,
            uncompressed_pcm: DecoderEnginePreference::FfmpegSidecar,
            ..DecoderPreferences::default()
        },
        ..PlaybackSettings::default()
    };
    let updated = app
        .set_settings(SettingsPatch {
            playback: Some(Some(custom.clone())),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert_eq!(updated.revision, start_rev + 1);
    assert_eq!(updated.settings.playback, custom);

    let player = app.audio_player();
    assert_eq!(player.resampler_phase(), ResamplerPhaseMode::MinimumPhase);
    assert_eq!(player.dither_mode(), DitherMode::Shibata);
    assert_eq!(player.seamless_playback().mode, rv_core::SeamlessMode::Off);

    let source = AudioTrackSource {
        track_id: Some(1),
        file_path: f32_wav,
        title: "Tone".into(),
        artist: None,
        album: None,
        has_cover: false,
        cover_hash: None,
        container: "wav".into(),
        codec: "pcm_f32le".into(),
        bit_depth: Some(32),
        sample_rate: Some(44_100),
        bitrate: None,
        duration_ms: 4_000,
        cue_start_ms: None,
        cue_end_ms: None,
        replay_gain_db: None,
        integrated_lufs: None,
        subtrack: None,
    };
    assert!(app.transport().load_and_play(source.clone()));
    let signal_path = app
        .transport()
        .state()
        .signal_path
        .expect("signal path after loading f32 wav");
    assert_eq!(signal_path.decoder_backend, DecoderBackendId::FfmpegSidecar);

    // Changing only volume/mode must keep DSP/decoder settings and active generation intact.
    let generation_before = app.transport().playback_generation();
    let volume_only = PlaybackSettings {
        volume: 0.6,
        mode: PlaybackMode::RepeatOne,
        ..custom
    };
    let after_volume = app
        .set_settings(SettingsPatch {
            playback: Some(Some(volume_only)),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert_eq!(after_volume.revision, start_rev + 2);
    assert_eq!(app.transport().playback_generation(), generation_before);
    assert!((app.transport().state().volume - 0.6).abs() < 1e-6);
    assert_eq!(app.transport().state().mode, PlaybackMode::RepeatOne);
    assert_eq!(player.resampler_phase(), ResamplerPhaseMode::MinimumPhase);
    assert_eq!(player.dither_mode(), DitherMode::Shibata);

    // Resetting Playback restores defaults cleanly and reverts Auto decoder selection.
    let reset = app
        .reset_settings(&SettingsResetParams {
            keys: vec![SettingsKey::Playback],
        })
        .unwrap();
    assert_eq!(reset.revision, start_rev + 3);
    assert_eq!(reset.settings.playback, PlaybackSettings::default());
    assert_eq!(player.resampler_phase(), ResamplerPhaseMode::LinearPhase);
    assert_eq!(player.dither_mode(), DitherMode::Tpdf);
    assert_eq!(
        player.seamless_playback().mode,
        rv_core::SeamlessMode::Gapless
    );
    assert!((app.transport().state().volume - 1.0).abs() < 1e-6);
    assert_eq!(app.transport().state().mode, PlaybackMode::Sequential);

    assert!(app.transport().load_and_play(source));
    let reset_signal_path = app
        .transport()
        .state()
        .signal_path
        .expect("signal path after reset");
    assert_eq!(
        reset_signal_path.decoder_backend,
        DecoderBackendId::Symphonia
    );
    app.transport().stop();
}

#[tokio::test]
async fn settings_set_rpc_validates_and_persists_new_playback_fields() {
    use rv_core::{DecoderEnginePreference, DitherMode, ResamplerPhaseMode, RpcErrorCode};

    let test = open_app();
    let app = &test.app;

    // 1. Valid patch setting all new PlaybackSettings fields including pinned outputDeviceId.
    let patched = app
        .dispatch(
            "settings.set",
            json!({
                "playback": {
                    "volume": 0.75,
                    "cacheLimitBytes": 131_072,
                    "mode": "repeat-all",
                    "outputDeviceId": "dev-1",
                    "pauseOnDeviceDisconnect": false,
                    "seamless": {
                        "mode": {"kind": "off"},
                        "trimEdgeSilence": false
                    },
                    "resamplerPhase": "gentle-roll-off",
                    "ditherMode": "shibata",
                    "decoderPreferences": {
                        "losslessPcm": "ffmpeg-sidecar",
                        "uncompressedPcm": "symphonia",
                        "lossyAudio": "ffmpeg-sidecar",
                        "autoFallback": false
                    }
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(patched["playback"]["outputDeviceId"], "dev-1");
    assert_eq!(patched["playback"]["pauseOnDeviceDisconnect"], false);
    assert_eq!(patched["playback"]["seamless"]["trimEdgeSilence"], false);
    assert_eq!(patched["playback"]["resamplerPhase"], "gentle-roll-off");
    assert_eq!(patched["playback"]["ditherMode"], "shibata");
    assert_eq!(
        patched["playback"]["decoderPreferences"]["losslessPcm"],
        "ffmpeg-sidecar"
    );
    assert_eq!(
        patched["playback"]["decoderPreferences"]["uncompressedPcm"],
        "symphonia"
    );
    assert_eq!(
        patched["playback"]["decoderPreferences"]["lossyAudio"],
        "ffmpeg-sidecar"
    );
    assert_eq!(
        patched["playback"]["decoderPreferences"]["autoFallback"],
        false
    );

    let stored = app.get_settings().unwrap().playback;
    assert_eq!(stored.output_device_id.as_deref(), Some("dev-1"));
    assert!(!stored.pause_on_device_disconnect);
    assert_eq!(stored.seamless.mode, rv_core::SeamlessMode::Off);
    assert!(!stored.seamless.trim_edge_silence);
    assert_eq!(stored.resampler_phase, ResamplerPhaseMode::GentleRollOff);
    assert_eq!(stored.dither_mode, DitherMode::Shibata);
    assert_eq!(
        stored.decoder_preferences.lossless_pcm,
        DecoderEnginePreference::FfmpegSidecar
    );
    assert_eq!(
        stored.decoder_preferences.uncompressed_pcm,
        DecoderEnginePreference::Symphonia
    );
    assert_eq!(
        stored.decoder_preferences.lossy_audio,
        DecoderEnginePreference::FfmpegSidecar
    );
    assert!(!stored.decoder_preferences.auto_fallback);

    // 2. Patching `outputDeviceId: null` clears the pinned device back to System Default (`None`).
    let cleared = app
        .dispatch(
            "settings.set",
            json!({
                "playback": {
                    "volume": 0.75,
                    "cacheLimitBytes": 131_072,
                    "outputDeviceId": null
                }
            }),
        )
        .await
        .unwrap();
    assert!(cleared["playback"].get("outputDeviceId").is_none());
    assert_eq!(app.get_settings().unwrap().playback.output_device_id, None);

    // 3. Invalid playback payloads must be rejected with InvalidArgument without overwriting.
    for (case, payload) in [
        (
            "empty outputDeviceId",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "outputDeviceId": ""}}),
        ),
        (
            "whitespace outputDeviceId",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "outputDeviceId": "   "}}),
        ),
        (
            "invalid resamplerPhase",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "resamplerPhase": "bogus"}}),
        ),
        (
            "invalid ditherMode",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "ditherMode": "bogus"}}),
        ),
        (
            "invalid decoder engine",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "decoderPreferences": {"losslessPcm": "bogus"}}}),
        ),
        (
            "null pauseOnDeviceDisconnect",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "pauseOnDeviceDisconnect": null}}),
        ),
        (
            "null seamless",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "seamless": null}}),
        ),
        (
            "null resamplerPhase",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "resamplerPhase": null}}),
        ),
        (
            "null ditherMode",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "ditherMode": null}}),
        ),
        (
            "null decoderPreferences",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "decoderPreferences": null}}),
        ),
        (
            "null decoderPreferences.autoFallback",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "decoderPreferences": {"autoFallback": null}}}),
        ),
        (
            "array-encoded decoderPreferences (empty)",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "decoderPreferences": []}}),
        ),
        (
            "array-encoded decoderPreferences (positional)",
            json!({"playback": {"volume": 1.0, "cacheLimitBytes": null, "decoderPreferences": ["auto", "auto", "auto", true]}}),
        ),
    ] {
        let err = app
            .dispatch("settings.set", payload)
            .await
            .expect_err(&format!("expected InvalidArgument for {case}"));
        assert_eq!(err.code, RpcErrorCode::InvalidArgument, "{case}: {err:?}");
    }
    assert_eq!(app.get_settings().unwrap().playback.output_device_id, None);
}

fn write_multichannel_wav(
    path: &std::path::Path,
    channels: u16,
    sample_rate: u32,
    duration_ms: u32,
) {
    let frames = u64::from(sample_rate) * u64::from(duration_ms) / 1000;
    let block_align = channels * 2;
    let data_len = (frames * u64::from(block_align)) as u32;
    let mut body = Vec::with_capacity(44 + data_len as usize);
    body.extend_from_slice(b"RIFF");
    body.extend_from_slice(&(36 + data_len).to_le_bytes());
    body.extend_from_slice(b"WAVEfmt ");
    body.extend_from_slice(&16_u32.to_le_bytes());
    body.extend_from_slice(&1_u16.to_le_bytes());
    body.extend_from_slice(&channels.to_le_bytes());
    body.extend_from_slice(&sample_rate.to_le_bytes());
    body.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
    body.extend_from_slice(&block_align.to_le_bytes());
    body.extend_from_slice(&16_u16.to_le_bytes());
    body.extend_from_slice(b"data");
    body.extend_from_slice(&data_len.to_le_bytes());
    for frame in 0..frames as usize {
        let sample = (((frame as f64 / f64::from(sample_rate)) * 440.0 * std::f64::consts::TAU)
            .sin()
            * 8_000.0) as i16;
        for _ in 0..channels {
            body.extend_from_slice(&sample.to_le_bytes());
        }
    }
    std::fs::write(path, body).expect("write multichannel wav");
}

#[tokio::test]
async fn patching_exclusive_and_dsd_settings_updates_live_player_signal_path() {
    use rv_audio::AudioTrackSource;
    use rv_core::{
        AacEncoderPreference, BitPerfectLockReason, DsdDecoderPreference, DsdTransportMode,
        EncoderPreferences, FlacEncoderPreference, MultichannelOutputPolicy, OutputAccessMode,
        PcmEncoderPreference, RpcErrorCode, SacdAreaPreference, SignalPathChannelMix,
    };

    let test = open_app();
    let app = &test.app;

    // Out-of-range DAC rate-switch delay (> 500 ms) is rejected at RPC validation.
    let bad_delay = app
        .dispatch(
            "settings.set",
            json!({
                "playback": {
                    "volume": 1.0,
                    "cacheLimitBytes": 1024,
                    "dacRateSwitchDelayMs": 750
                }
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(bad_delay.code, RpcErrorCode::InvalidArgument);

    let mc_wav = test.dir.path().join("surround6ch.wav");
    write_multichannel_wav(&mc_wav, 6, 48_000, 1_500);

    let mut custom_playback = app.get_settings().unwrap().playback;
    custom_playback.output_access_mode = OutputAccessMode::ExclusiveBitPerfect;
    custom_playback.dsd_transport_mode = DsdTransportMode::DopOnly;
    custom_playback.dac_rate_switch_delay_ms = 250;
    custom_playback.multichannel_policy = MultichannelOutputPolicy::AlwaysStereoDownmix;
    custom_playback.mqa_passthrough = false;
    custom_playback.decoder_preferences.dsd_audio = DsdDecoderPreference::PureRustDsd;
    custom_playback.encoder_preferences = EncoderPreferences {
        flac_encoder: FlacEncoderPreference::PureRustFlacenc,
        aac_encoder: AacEncoderPreference::PlatformNative,
        uncompressed_pcm_encoder: PcmEncoderPreference::PureRustPcm,
    };

    let mut custom_library = app.get_settings().unwrap().library;
    custom_library.sacd_area_preference = SacdAreaPreference::ImportBoth;

    let patched = app
        .set_settings(SettingsPatch {
            library: Some(Some(custom_library.clone())),
            playback: Some(Some(custom_playback.clone())),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert_eq!(patched.settings.library, custom_library);
    assert_eq!(patched.settings.playback, custom_playback);

    let player = app.audio_player();
    assert_eq!(
        player.output_access_mode(),
        OutputAccessMode::ExclusiveBitPerfect
    );
    assert_eq!(player.dsd_transport_mode(), DsdTransportMode::DopOnly);
    assert_eq!(player.dac_rate_switch_delay_ms(), 250);
    assert_eq!(
        player.multichannel_policy(),
        MultichannelOutputPolicy::AlwaysStereoDownmix
    );
    assert!(!player.mqa_passthrough());

    // Playing a 6-channel WAV with AlwaysStereoDownmix shows 6 -> 2 channel_mix in signal_path.
    let source = AudioTrackSource {
        track_id: Some(1),
        file_path: mc_wav,
        title: "Surround".into(),
        artist: None,
        album: None,
        has_cover: false,
        cover_hash: None,
        container: "wav".into(),
        codec: "pcm_s16le".into(),
        bit_depth: Some(16),
        sample_rate: Some(48_000),
        bitrate: None,
        duration_ms: 1_500,
        cue_start_ms: None,
        cue_end_ms: None,
        replay_gain_db: None,
        integrated_lufs: None,
        subtrack: None,
    };
    assert!(app.transport().load_and_play(source));
    let sp = app
        .transport()
        .state()
        .signal_path
        .expect("signal path after multichannel playback");
    assert_eq!(
        sp.channel_mix,
        Some(SignalPathChannelMix {
            from_channels: 6,
            to_channels: 2,
        })
    );

    // Patching multichannel_policy live rebuilds the active voice (unlike volume/delay-only patches),
    // and keeps signal_path consistent with the headless stereo sink.
    let gen_before_policy = app.transport().playback_generation();
    let mut passthrough_playback = custom_playback.clone();
    passthrough_playback.multichannel_policy = MultichannelOutputPolicy::MultichannelPassthrough;
    app.set_settings(SettingsPatch {
        playback: Some(Some(passthrough_playback.clone())),
        ..SettingsPatch::default()
    })
    .unwrap();
    assert_eq!(
        player.multichannel_policy(),
        MultichannelOutputPolicy::MultichannelPassthrough
    );
    assert!(app.transport().playback_generation() > gen_before_policy);
    let sp_after = app
        .transport()
        .state()
        .signal_path
        .expect("signal path after live policy patch");
    assert_eq!(
        sp_after.channel_mix,
        Some(SignalPathChannelMix {
            from_channels: 6,
            to_channels: 2,
        })
    );

    // Changing only dac_rate_switch_delay_ms or volume must NOT reset the active stream.
    let gen_before_delay_and_vol = app.transport().playback_generation();
    let mut delay_and_vol = passthrough_playback;
    delay_and_vol.dac_rate_switch_delay_ms = 500;
    delay_and_vol.volume = 0.7;
    app.set_settings(SettingsPatch {
        playback: Some(Some(delay_and_vol)),
        ..SettingsPatch::default()
    })
    .unwrap();
    assert_eq!(player.dac_rate_switch_delay_ms(), 500);
    assert_eq!(
        app.transport().playback_generation(),
        gen_before_delay_and_vol
    );
    assert!((app.transport().state().volume - 0.7).abs() < 1e-6);

    // Volume-lock guard on PlaybackController & PlaybackUiSnapshot remembers desired PCM volume
    // without overriding 0 dBFS (1.0) when volume_locked is true.
    let mut locked_state = app.transport().state();
    locked_state.volume = 1.0;
    locked_state.volume_locked = true;
    locked_state.volume_lock_reason = Some(BitPerfectLockReason::UserExclusiveBitPerfect);
    app.playback().set_preview_for_test(locked_state, None);
    let snap = app.playback().snapshot();
    assert!(snap.volume_locked());
    assert_eq!(
        snap.volume_lock_reason(),
        Some(BitPerfectLockReason::UserExclusiveBitPerfect)
    );
    app.playback().preview_volume(0.25);
    app.playback().commit_volume(0.25);
    let persisted = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if (app.get_settings().unwrap().playback.volume - 0.25).abs() < 1e-6 {
                break app.get_settings().unwrap().playback.volume;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("commit_volume persisted user volume while locked");
    assert!((persisted - 0.25).abs() < 1e-6);

    // Narrow FFmpeg capability query does not panic and agrees with has_ffmpeg_encoder/muxer.
    let caps = app.ffmpeg_capabilities();
    assert_eq!(
        app.has_ffmpeg_encoder("flac"),
        caps.as_ref().is_some_and(|c| c.encoders.contains("flac"))
    );
    assert_eq!(
        app.has_ffmpeg_muxer("wav"),
        caps.as_ref().is_some_and(|c| c.muxers.contains("wav"))
    );

    app.dispose().await;
}

#[tokio::test]
async fn apply_ai_dsp_preset_keeps_auto_anti_clip_preamp_within_workspace_bounds() {
    use rv_core::{
        DspChainNode, DspPreset, DspProcessorConfig, ParametricEqConfig, PeqBandConfig,
        PeqChannelTarget, PeqFilterKind,
    };

    let test = open_app();
    let app = &test.app;

    let peq = ParametricEqConfig {
        preamp_db: 0.0,
        auto_preamp: true,
        bands: vec![
            PeqBandConfig {
                enabled: true,
                kind: PeqFilterKind::Peaking,
                freq_hz: 1_000.0,
                gain_db: 20.0,
                q: 1.0,
                channel: PeqChannelTarget::StereoLinked,
            },
            PeqBandConfig {
                enabled: true,
                kind: PeqFilterKind::Peaking,
                freq_hz: 1_000.0,
                gain_db: 20.0,
                q: 1.0,
                channel: PeqChannelTarget::StereoLinked,
            },
        ],
        ..ParametricEqConfig::default()
    };
    let preset = DspPreset {
        id: "stacked-boost".to_owned(),
        name: "Stacked Boost".to_owned(),
        nodes: vec![DspChainNode {
            id: "peq-1".to_owned(),
            enabled: true,
            processor: DspProcessorConfig::ParametricEq(peq),
        }],
    };

    let ws = app
        .apply_ai_dsp_preset(preset, true)
        .expect("apply_ai_dsp_preset");
    let applied_preamp = match &ws.nodes[0].processor {
        DspProcessorConfig::ParametricEq(cfg) => cfg.preamp_db,
        other => panic!("expected ParametricEq, got {other:?}"),
    };
    assert!(
        applied_preamp < -30.0,
        "expected safe negative anti-clip preamp, got {applied_preamp}"
    );
    let revalidated = app.update_dsp_workspace(ws);
    assert!(
        revalidated.is_ok(),
        "apply_ai_dsp_preset persisted a workspace that fails update_dsp_workspace: {revalidated:?}"
    );
    app.dispose().await;
}
