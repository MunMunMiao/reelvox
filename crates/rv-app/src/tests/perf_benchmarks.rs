//! 10k-track selection-summary and RPC dispatch benchmarks, event batch coalescing
//! tests, and end-to-end telemetry assertions for `rv-app`.
//!
//! The `tests::complexity` unit test guards the selection summary and the worklist
//! service in CI with deterministic work counts. These run as unit tests (not `tests/`) so
//! they reach the engine handles, which are `pub(crate)` outside `test-support`.

use crate::{AppService, AppServiceConfig};
use rv_core::{
    BackendEvent, Locale, MetricCategory, SelectionCoverKind, SelectionSharedField, SettingsPatch,
    SyncWorkspaceParams, WorkspaceState,
};
use rv_db::NewTrack;
use serde_json::json;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

fn make_tracks(count: usize) -> Vec<NewTrack> {
    let containers = ["flac", "mp3", "m4a", "ogg", "wav"];
    let codecs = ["flac", "mp3", "aac", "opus", "pcm_s16le"];
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let artist_idx = i % 200;
        let album_idx = i % 500;
        let fmt_idx = i % containers.len();
        let mut tags = BTreeMap::new();
        tags.insert("TITLE".to_owned(), vec![format!("Track {i:05}")]);
        tags.insert("ARTIST".to_owned(), vec![format!("Artist {artist_idx:03}")]);
        tags.insert("ALBUM".to_owned(), vec![format!("Album {album_idx:04}")]);
        out.push(NewTrack {
            path: format!(
                "/library/a_{artist_idx:03}/al_{album_idx:04}/t_{i:05}.{}",
                containers[fmt_idx]
            ),
            track_key: format!(
                "file:/library/a_{artist_idx:03}/al_{album_idx:04}/t_{i:05}.{}",
                containers[fmt_idx]
            ),
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size: 20_000_000 + (i as i64 * 100),
            mtime: 1_700_000_000 + (i as i64),
            container: containers[fmt_idx].to_owned(),
            codec: codecs[fmt_idx].to_owned(),
            duration_ms: 200_000,
            bitrate: Some(900),
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: Some(16),
            title: Some(format!("Track {i:05}")),
            artist: Some(format!("Artist {artist_idx:03}")),
            album: Some(format!("Album {album_idx:04}")),
            album_artist: Some(format!("Artist {artist_idx:03}")),
            genre: Some("Electronic".to_owned()),
            year: Some(2024),
            track_no: Some(((i % 15) + 1) as i64),
            track_total: Some(15),
            disc_no: Some(1),
            disc_total: Some(1),
            comment: Some("Original Master".to_owned()),
            has_cover: true,
            cover_hash: Some("abcdef0123456789abcdef0123456789".to_owned()),
            tags,
            writable: true,
            scan_error: None,
        });
    }
    out
}

fn percentile_us(samples: &mut [u128], pct: usize) -> u128 {
    samples.sort_unstable();
    let idx = ((samples.len() - 1) * pct) / 100;
    samples[idx]
}

#[tokio::test]
async fn app_dispatch_selection_and_telemetry_benchmarks() {
    let dir = tempfile::tempdir().unwrap();
    let app = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();
    app.set_slow_call_threshold(Duration::from_millis(500));

    let tracks = make_tracks(10_000);
    let report = app.repo().upsert_tracks(&tracks).unwrap();
    let wl_id = app.db().default_worklist_id();
    let all_ids: Vec<i64> = report.track_ids_by_key.values().copied().collect();
    app.repo().add_tracks_to_worklist(wl_id, &all_ids).unwrap();

    // Reset telemetry after fixture seeding so call counts reflect the benchmarked invocations.
    app.reset_telemetry();

    // 1. worklist_selection_summary for 10 tracks in a 10,000-track worklist
    //    Also verify reversed order preserves exact sample_track_id order!
    let small_sel = [
        all_ids[9], all_ids[8], all_ids[7], all_ids[6], all_ids[5], all_ids[4], all_ids[3],
        all_ids[2], all_ids[1], all_ids[0],
    ];
    let mut small_sel_samples = Vec::with_capacity(40);
    for _ in 0..40 {
        let s = Instant::now();
        let summary = app.worklist_selection_summary(wl_id, &small_sel).unwrap();
        assert_eq!(summary.count, 10);
        assert_eq!(summary.cover.kind, SelectionCoverKind::Same);
        assert_eq!(summary.cover.sample_track_id, Some(all_ids[9]));
        assert_eq!(
            summary.shared_fields.get("genre"),
            Some(&SelectionSharedField::Same {
                value: "Electronic".to_owned()
            })
        );
        assert_eq!(
            summary.shared_fields.get("year"),
            Some(&SelectionSharedField::Same {
                value: "2024".to_owned()
            })
        );
        assert_eq!(
            summary.shared_fields.get("title"),
            Some(&SelectionSharedField::Mixed)
        );
        small_sel_samples.push(s.elapsed().as_micros());
    }

    // 2. worklist_selection_summary for 5,000 tracks in a 10,000-track worklist
    let large_sel = &all_ids[..5_000];
    let mut large_sel_samples = Vec::with_capacity(10);
    for _ in 0..10 {
        let s = Instant::now();
        let summary = app.worklist_selection_summary(wl_id, large_sel).unwrap();
        assert_eq!(summary.count, 5_000);
        assert_eq!(summary.total_duration_ms, 5_000 * 200_000);
        large_sel_samples.push(s.elapsed().as_micros());
    }

    // 3. RPC dispatch("library.query", limit=500, sort=path)
    let mut dispatch_query_samples = Vec::with_capacity(40);
    for _ in 0..40 {
        let s = Instant::now();
        let res = app
            .dispatch(
                "library.query",
                json!({
                    "limit": 500,
                    "sort": {"field": "path", "dir": "asc"}
                }),
            )
            .await
            .unwrap();
        assert_eq!(res["rows"].as_array().unwrap().len(), 500);
        dispatch_query_samples.push(s.elapsed().as_micros());
    }

    // 4. RPC dispatch("worklists.selectionSummary", 2,000 tracks)
    let rpc_sel_params = json!({
        "worklistId": wl_id,
        "trackIds": &all_ids[..2_000],
    });
    let mut dispatch_sel_samples = Vec::with_capacity(15);
    for _ in 0..15 {
        let s = Instant::now();
        let res = app
            .dispatch("worklists.selectionSummary", rpc_sel_params.clone())
            .await
            .unwrap();
        assert_eq!(res["count"], 2_000);
        dispatch_sel_samples.push(s.elapsed().as_micros());
    }

    // 5. Record an intentional RPC error to verify error telemetry tracking
    let err = app.dispatch("unknown.rpc", json!({})).await.unwrap_err();
    assert_eq!(err.code, rv_core::RpcErrorCode::InvalidArgument);

    // 7. Verify telemetry snapshot on AppService
    let snap = app.telemetry_snapshot();
    let rpc_query = snap.operation("library.query").unwrap();
    assert_eq!(rpc_query.category, MetricCategory::Rpc);
    assert_eq!(rpc_query.call_count, 40);
    assert_eq!(rpc_query.error_count, 0);
    assert!(rpc_query.p50_us <= rpc_query.p95_us);

    let rpc_sel = snap.operation("worklists.selectionSummary").unwrap();
    assert_eq!(rpc_sel.call_count, 15);
    assert_eq!(rpc_sel.error_count, 0);

    let sel_op = snap.operation("selection.worklist_summary").unwrap();
    // 40 + 10 direct calls + 15 via RPC = 65 total
    assert_eq!(sel_op.call_count, 65);

    let bad_rpc = snap.operation("unknown.rpc").unwrap();
    assert_eq!(bad_rpc.call_count, 1);
    assert_eq!(bad_rpc.error_count, 1);

    let report_text = snap.format_report();
    assert!(report_text.contains("library.query"));
    assert!(report_text.contains("selection.worklist_summary"));

    println!("=== MM-APP BENCHMARK ===");
    println!(
        "worklist_sel_10_in_10k_p50_us={} p95_us={}",
        percentile_us(&mut small_sel_samples, 50),
        percentile_us(&mut small_sel_samples, 95)
    );
    println!(
        "worklist_sel_5000_in_10k_p50_us={} p95_us={}",
        percentile_us(&mut large_sel_samples, 50),
        percentile_us(&mut large_sel_samples, 95)
    );
    println!(
        "rpc_dispatch_query_500_p50_us={} p95_us={}",
        percentile_us(&mut dispatch_query_samples, 50),
        percentile_us(&mut dispatch_query_samples, 95)
    );
    println!(
        "rpc_dispatch_sel_2000_p50_us={} p95_us={}",
        percentile_us(&mut dispatch_sel_samples, 50),
        percentile_us(&mut dispatch_sel_samples, 95)
    );
}

#[test]
fn batched_event_scope_coalesces_bulk_mutations_without_ui_flood() {
    let dir = tempfile::tempdir().unwrap();
    let app = AppService::open(AppServiceConfig::in_memory_for_testing(dir.path())).unwrap();
    app.reset_telemetry();

    let mut rx = app.subscribe_events();
    let created = app.repo().create_worklist("Bulk Target", None).unwrap();
    let mut tracks = make_tracks(20);
    tracks.truncate(20);
    let upserted = app.repo().upsert_tracks(&tracks).unwrap();
    let ids: Vec<i64> = upserted.track_ids_by_key.values().copied().collect();

    app.with_batched_events(|| {
        // 20 individual add_tracks calls + 5 settings updates + 5 workspace syncs
        for &id in &ids {
            app.add_tracks(&rv_core::WorklistTracksParams {
                worklist_id: created.id,
                track_ids: vec![id],
            })
            .unwrap();
        }
        for locale in [
            Locale::EnUs,
            Locale::ZhHans,
            Locale::Ja,
            Locale::Fr,
            Locale::Ar,
        ] {
            app.set_settings(SettingsPatch {
                locale: Some(Some(locale)),
                ..SettingsPatch::default()
            })
            .unwrap();
        }
        for worklist_id in [1, 2, 3, 4, 5] {
            let ws = WorkspaceState {
                active_worklist_id: Some(worklist_id),
                ..WorkspaceState::default()
            };
            app.sync_workspace(&SyncWorkspaceParams {
                workspace: ws,
                sender_window_id: "main".to_owned(),
            })
            .unwrap();
        }
    });

    let mut received = Vec::new();
    while let Ok(event) = rx.try_recv() {
        received.push(event);
    }
    // 30 raw events coalesced down to exactly 3 (1 LibraryChanged, 1 SettingsChanged, 1 WorkspaceChanged)!
    assert_eq!(received.len(), 3, "received: {received:?}");
    match &received[0] {
        BackendEvent::LibraryChanged(payload) => {
            assert_eq!(payload.track_ids, ids);
        }
        other => panic!("unexpected event 0: {other:?}"),
    }
    match &received[1] {
        BackendEvent::SettingsChanged(payload) => {
            assert_eq!(payload.keys, vec![rv_core::SettingsKey::Locale]);
        }
        other => panic!("unexpected event 1: {other:?}"),
    }
    match &received[2] {
        BackendEvent::WorkspaceChanged(payload) => {
            assert_eq!(payload.workspace.active_worklist_id, Some(5));
            assert_eq!(payload.sender_window_id, "main");
        }
        other => panic!("unexpected event 2: {other:?}"),
    }

    let snap = app.telemetry_snapshot();
    assert_eq!(snap.events.emitted_count, 3);
    assert_eq!(snap.events.coalesced_count, 27);
    assert_eq!(snap.events.batch_flushes, 1);
}

#[test]
fn app_open_settings_cache_and_cover_benchmarks() {
    use rv_core::SettingsKey;
    use rv_taglib::{TaglibPictureInput, TaglibWriteOptions, write_audio_metadata};
    use std::process::Command;
    use std::time::UNIX_EPOCH;

    let mut fresh_open_us = Vec::with_capacity(5);
    for _ in 0..5 {
        let dir = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let app = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();
        fresh_open_us.push(t.elapsed().as_micros());
        drop(app);
    }

    let dir = tempfile::tempdir().unwrap();
    let app = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();
    app.set_settings(SettingsPatch {
        workspace: Some(Some(WorkspaceState::default())),
        ..SettingsPatch::default()
    })
    .unwrap();

    // Seed 200 files in playback cache dir so `direct_cache_files` is meaningfully stressed.
    let playback_dir = dir.path().join("cache/playback");
    for idx in 0..200 {
        std::fs::write(
            playback_dir.join(format!("item_{idx:03}.pcm")),
            b"pcm-payload",
        )
        .unwrap();
    }
    let t = Instant::now();
    let status = app.playback_cache_status().unwrap();
    let playback_status_200_us = t.elapsed().as_micros();
    assert_eq!(status.files, 200);
    let t = Instant::now();
    let cleared = app.playback_cache_clear().unwrap();
    let playback_clear_200_us = t.elapsed().as_micros();
    assert_eq!(cleared.files, 0);

    let mut get_settings_samples = Vec::with_capacity(30);
    for _ in 0..30 {
        let t = Instant::now();
        let loaded = app.get_settings().unwrap();
        assert_eq!(
            loaded.workspace.active_worklist_id,
            WorkspaceState::default().active_worklist_id
        );
        get_settings_samples.push(t.elapsed().as_micros());
    }
    let _ = SettingsKey::Workspace;

    // Seed real FLAC tracks with 512 KiB embedded artwork + 1 coverless track for resolve_cover bench.
    let ffmpeg = rv_media::resolve_ffmpeg_binary().expect("ffmpeg binary required");
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).unwrap();
    let wav = music.join("seed.wav");
    {
        let mut body = Vec::new();
        let data = vec![0_u8; 44_100 / 10 * 4];
        let data_len = data.len() as u32;
        body.extend_from_slice(b"RIFF");
        body.extend_from_slice(&(36 + data_len).to_le_bytes());
        body.extend_from_slice(b"WAVEfmt ");
        body.extend_from_slice(&16_u32.to_le_bytes());
        body.extend_from_slice(&1_u16.to_le_bytes());
        body.extend_from_slice(&2_u16.to_le_bytes());
        body.extend_from_slice(&44_100_u32.to_le_bytes());
        body.extend_from_slice(&(44_100_u32 * 4).to_le_bytes());
        body.extend_from_slice(&4_u16.to_le_bytes());
        body.extend_from_slice(&16_u16.to_le_bytes());
        body.extend_from_slice(b"data");
        body.extend_from_slice(&data_len.to_le_bytes());
        body.extend_from_slice(&data);
        std::fs::write(&wav, body).unwrap();
    }
    let flac_a = music.join("cover_a.flac");
    let flac_b = music.join("cover_b.flac");
    let flac_plain = music.join("plain.flac");
    let st = Command::new(&ffmpeg)
        .args(["-y", "-hide_banner", "-v", "error", "-i"])
        .arg(&wav)
        .args(["-c:a", "flac"])
        .arg(&flac_a)
        .status()
        .unwrap();
    assert!(st.success());
    std::fs::copy(&flac_a, &flac_plain).unwrap();

    let mut payload = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    payload.resize(512 * 1024, 0x3C);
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

    let row_for = |path: &std::path::Path, has_cover: bool, cover_hash: Option<String>| {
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
            duration_ms: 100,
            bitrate: Some(900),
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: Some(16),
            title: Some("Bench".into()),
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
    let report = app
        .repo()
        .upsert_tracks(&[
            row_for(&flac_a, true, Some(full_hash.clone())),
            row_for(&flac_b, true, Some(full_hash)),
            row_for(&flac_plain, false, None),
        ])
        .unwrap();
    let id_a = report.track_ids_by_key[&format!("file:{}", flac_a.display())];
    let id_b = report.track_ids_by_key[&format!("file:{}", flac_b.display())];
    let id_plain = report.track_ids_by_key[&format!("file:{}", flac_plain.display())];

    let t = Instant::now();
    assert!(app.resolve_cover(id_plain).unwrap().is_none());
    let resolve_coverless_us = t.elapsed().as_micros();

    let t = Instant::now();
    assert!(app.resolve_cover(id_a).unwrap().is_some());
    let resolve_cold_miss_us = t.elapsed().as_micros();

    let t = Instant::now();
    assert!(app.resolve_cover(id_b).unwrap().is_some());
    let resolve_shared_hash_us = t.elapsed().as_micros();

    drop(app);
    let mut warm_open_us = Vec::with_capacity(5);
    for _ in 0..5 {
        let t = Instant::now();
        let reopened = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();
        warm_open_us.push(t.elapsed().as_micros());
        drop(reopened);
    }

    let reopened = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();
    let t = Instant::now();
    assert!(reopened.resolve_cover(id_a).unwrap().is_some());
    let resolve_warm_disk_us = t.elapsed().as_micros();

    println!("=== MM-APP STARTUP / COVER / SETTINGS BENCHMARK ===");
    println!(
        "app_open_fresh_p50_us={} app_open_warm_p50_us={}",
        percentile_us(&mut fresh_open_us, 50),
        percentile_us(&mut warm_open_us, 50)
    );
    println!(
        "get_settings_p50_us={} p95_us={}",
        percentile_us(&mut get_settings_samples, 50),
        percentile_us(&mut get_settings_samples, 95)
    );
    println!(
        "playback_cache_status_200_us={playback_status_200_us} playback_cache_clear_200_us={playback_clear_200_us}"
    );
    println!(
        "resolve_cover_cold_miss_us={resolve_cold_miss_us} resolve_cover_shared_hash_us={resolve_shared_hash_us} resolve_cover_warm_disk_us={resolve_warm_disk_us} resolve_cover_coverless_us={resolve_coverless_us}"
    );
}

#[tokio::test]
async fn transcode_batch_8_tracks_benchmark() {
    use std::time::UNIX_EPOCH;

    let dir = tempfile::tempdir().unwrap();
    let app = AppService::open(AppServiceConfig::for_testing(dir.path())).unwrap();
    let music = dir.path().join("src");
    let dest = dir.path().join("dest");
    std::fs::create_dir_all(&music).unwrap();

    // Build a 5.0s stereo 44.1 kHz non-silent PCM WAV once and hardlink/copy for 8 tracks.
    let sample_rate = 44_100_u32;
    let frames = sample_rate as usize * 5;
    let data_len = (frames * 4) as u32;
    let mut wav_bytes = Vec::with_capacity(44 + data_len as usize);
    wav_bytes.extend_from_slice(b"RIFF");
    wav_bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav_bytes.extend_from_slice(b"WAVEfmt ");
    wav_bytes.extend_from_slice(&16_u32.to_le_bytes());
    wav_bytes.extend_from_slice(&1_u16.to_le_bytes());
    wav_bytes.extend_from_slice(&2_u16.to_le_bytes());
    wav_bytes.extend_from_slice(&sample_rate.to_le_bytes());
    wav_bytes.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    wav_bytes.extend_from_slice(&4_u16.to_le_bytes());
    wav_bytes.extend_from_slice(&16_u16.to_le_bytes());
    wav_bytes.extend_from_slice(b"data");
    wav_bytes.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let s = (((i % 251) as i16) - 125).saturating_mul(160);
        wav_bytes.extend_from_slice(&s.to_le_bytes());
        wav_bytes.extend_from_slice(&(-s).to_le_bytes());
    }

    let mut new_tracks = Vec::with_capacity(8);
    let mut keys = Vec::with_capacity(8);
    for idx in 0..8 {
        let path = music.join(format!("track_{idx:02}.wav"));
        std::fs::write(&path, &wav_bytes).unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        let mtime = meta
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let key = format!("file:{}", path.display());
        keys.push(key.clone());
        new_tracks.push(NewTrack {
            path: path.to_string_lossy().into_owned(),
            track_key: key,
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size: meta.len() as i64,
            mtime,
            container: "wav".into(),
            codec: "pcm_s16le".into(),
            duration_ms: 5000,
            bitrate: Some(1411),
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: Some(16),
            title: Some(format!("Track {idx}")),
            artist: Some("Bench Artist".into()),
            album: Some("Bench Album".into()),
            album_artist: Some("Bench Artist".into()),
            genre: None,
            year: Some(2025),
            track_no: Some(idx + 1),
            track_total: Some(8),
            disc_no: None,
            disc_total: None,
            comment: None,
            has_cover: false,
            cover_hash: None,
            tags: BTreeMap::new(),
            writable: true,
            scan_error: None,
        });
    }

    let report = app.repo().upsert_tracks(&new_tracks).unwrap();
    let track_ids: Vec<i64> = keys.iter().map(|k| report.track_ids_by_key[k]).collect();
    let worklist_id = app.db().default_worklist_id();
    app.repo()
        .add_tracks_to_worklist(worklist_id, &track_ids)
        .unwrap();

    let t0 = Instant::now();
    let result = app
        .dispatch(
            "transcode.start",
            json!({
                "worklistId": worklist_id,
                "trackIds": track_ids,
                "presetId": "mp3-cbr-320",
                "destDir": dest
            }),
        )
        .await
        .unwrap();
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(result["completed"].as_i64(), Some(8));
    println!("=== MM-APP TRANSCODE 8x5s MP3 BENCHMARK ===");
    println!("transcode_8x_5s_mp3_ms={elapsed_ms:.2}");
}
