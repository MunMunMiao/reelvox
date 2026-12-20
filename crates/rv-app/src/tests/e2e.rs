use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rv_audio::AudioTrackSource;
use rv_core::{AgentStreamStartParams, AgentStreamWireEvent, BackendEvent};
use rv_media::probe_audio_file;
use rv_taglib::read_audio_metadata;
use serde_json::{Value, json};

use super::support::{
    TINY_PNG, base64, convert, http_json, http_sse, mcp_json, open_app, serve_loopback, write_wav,
};

fn tool_sse(name: &str, args: &Value) -> String {
    let first = json!({
        "id": "c1",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": format!("call_{name}"),
                    "type": "function",
                    "function": {"name": name, "arguments": args.to_string()}
                }]
            },
            "finish_reason": Value::Null
        }]
    });
    let second = json!({
        "id": "c2",
        "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    });
    http_sse(&format!(
        "data: {first}\n\ndata: {second}\n\ndata: [DONE]\n\n"
    ))
}

#[tokio::test]
async fn cancelling_queued_agent_streams_returns_one_cancelled_end() {
    let test = open_app();
    let seen = Arc::new(AtomicUsize::new(0));
    let received = seen.clone();
    let provider = serve_loopback(move |_, _, _| {
        received.fetch_add(1, Ordering::SeqCst);
        text_sse("This should never be requested")
    })
    .await;
    let provider = test
        .app
        .dispatch(
            "providers.create",
            json!({
                "kind":"openai",
                "name":"Cancel mock",
                "apiUrl":provider.base
            }),
        )
        .await
        .unwrap();
    let conversation = test
        .app
        .dispatch(
            "agent.conversationCreate",
            json!({"providerId":provider["id"], "model":"gpt-4o-mini"}),
        )
        .await
        .unwrap();
    let conversation_id = conversation["id"].as_i64().unwrap();
    let params = AgentStreamStartParams {
        conversation_id,
        provider_id: None,
        model: None,
        reasoning_effort: None,
        worklist_id: None,
        selected_track_ids: None,
        prompt: Some("Queued prompt".into()),
        messages: None,
        skill_names: None,
        max_tokens: None,
    };
    let (id, mut direct) = test
        .app
        .start_agent_stream_with_channel(params.clone())
        .unwrap();
    assert!(test.app.cancel_agent_stream(&id));
    let (disposed_id, mut disposed) = test.app.start_agent_stream_with_channel(params).unwrap();
    test.app.dispose().await;
    for (id, channel) in [(id, &mut direct), (disposed_id, &mut disposed)] {
        let event = channel.recv().await.unwrap();
        assert!(
            matches!(event, AgentStreamWireEvent::End { stream_id, error: Some(error) }
            if stream_id == id && error.code == rv_core::RpcErrorCode::Cancelled)
        );
        assert!(channel.recv().await.is_none());
    }
    assert_eq!(seen.load(Ordering::SeqCst), 0);
    assert_eq!(test.app.agent_status().active_streams, 0);
}

#[tokio::test]
async fn media_rpc_reports_progress_and_cancels_without_publishing_output() {
    use crate::{MediaOperation, MediaPhase};

    let test = open_app();
    let worklist = test.app.db().default_worklist_id();
    let input = test.dir.path().join("tracks");
    std::fs::create_dir(&input).unwrap();
    let path = input.join("song.wav");
    write_wav(&path, 1_000);
    let mut progress = test.app.subscribe_media_progress();
    let report = test
        .app
        .dispatch(
            "worklists.addPaths",
            json!({"worklistId": worklist,"paths":[path]}),
        )
        .await
        .unwrap();
    assert_eq!(report["added"], 1);
    let started = progress.try_recv().unwrap();
    assert_eq!(started.operation, MediaOperation::Import);
    assert_eq!(started.phase, MediaPhase::Started);
    let processing = progress.try_recv().unwrap();
    assert_eq!(processing.phase, MediaPhase::Processing);
    assert_eq!(processing.processed, 1);
    assert!(processing.current_dir.is_some());
    let ended = progress.try_recv().unwrap();
    assert_eq!(ended.operation_id, started.operation_id);
    assert_eq!(ended.phase, MediaPhase::Finished);
    assert_eq!((ended.total, ended.added, ended.failed), (1, 1, 0));
    assert!(!test.app.cancel_media_operation(&started.operation_id));

    let scan = test
        .app
        .scan_root(&input, Some(worklist), false)
        .await
        .unwrap();
    assert_eq!(scan.total_files, 1);
    let scan_started = progress.try_recv().unwrap();
    assert_eq!(scan_started.operation, MediaOperation::Scan);
    let scan_end = std::iter::from_fn(|| progress.try_recv().ok())
        .last()
        .unwrap();
    assert_eq!(scan_end.phase, MediaPhase::Finished);
    assert_eq!(scan_end.operation_id, scan_started.operation_id);

    let tracks = test
        .app
        .dispatch("library.query", json!({"worklistId":worklist}))
        .await
        .unwrap();
    let id = tracks["rows"][0]["id"].as_i64().unwrap();
    let output = test.dir.path().join("output");
    let app = test.app.clone();
    let dest = output.clone();
    let run = tokio::spawn(async move {
        app.dispatch(
            "transcode.start",
            json!({"worklistId":worklist,"trackIds":[id],"presetId":"flac","destDir":dest}),
        )
        .await
    });
    let transcode = progress.recv().await.unwrap();
    assert_eq!(transcode.operation, MediaOperation::Transcode);
    assert_eq!(transcode.phase, MediaPhase::Started);
    assert!(test.app.cancel_media_operation(&transcode.operation_id));
    assert_eq!(
        run.await.unwrap().unwrap_err().code,
        rv_core::RpcErrorCode::Cancelled
    );
    let cancelled = progress.recv().await.unwrap();
    assert_eq!(cancelled.operation_id, transcode.operation_id);
    assert_eq!(cancelled.phase, MediaPhase::Cancelled);
    assert!(!test.app.cancel_media_operation(&transcode.operation_id));
    assert!(!output.exists() || std::fs::read_dir(output).unwrap().next().is_none());
}

#[tokio::test]
async fn transcode_preflights_the_batch_and_preserves_completed_skipped_and_failed_counts() {
    use crate::{MediaOperation, MediaPhase};

    let test = open_app();
    let paths = [
        "first.wav",
        "missing.wav",
        "broken.wav",
        "fourth.wav",
        "fifth.wav",
        "sixth.wav",
        "seventh.wav",
    ]
    .map(|name| test.dir.path().join(name));
    for path in &paths {
        write_wav(path, 800);
    }
    let worklist = test.app.db().default_worklist_id();
    test.app
        .dispatch(
            "worklists.addPaths",
            json!({"worklistId":worklist,"paths":paths}),
        )
        .await
        .unwrap();
    let tracks = test
        .app
        .repo()
        .query_tracks(&rv_core::LibraryQuery::default())
        .unwrap()
        .rows;
    let ids = paths
        .iter()
        .map(|path| {
            tracks
                .iter()
                .find(|track| std::path::Path::new(&track.path).file_name() == path.file_name())
                .unwrap()
                .id
        })
        .collect::<Vec<_>>();
    let smaller = test
        .app
        .repo()
        .create_worklist("Not all tracks", None)
        .unwrap()
        .id;
    test.app
        .repo()
        .add_tracks_to_worklist(smaller, &[ids[0]])
        .unwrap();
    let output = test.dir.path().join("output");
    let mut progress = test.app.subscribe_media_progress();
    for (requested, id, detail) in [
        (smaller, ids[1], "is not in worklist"),
        (worklist, 987_654, "do not exist"),
    ] {
        let error = test.app.dispatch("transcode.start", json!({
            "worklistId":requested,"trackIds":[ids[0], id],"presetId":"flac","destDir":output,
        })).await.unwrap_err();
        assert_eq!(error.code, rv_core::RpcErrorCode::IoError);
        assert!(error.message.contains(detail), "{error:?}");
        assert!(!output.exists());
    }
    assert!(progress.try_recv().is_err());
    std::fs::remove_file(&paths[1]).unwrap();
    std::fs::write(&paths[2], b"corrupt").unwrap();
    let app = test.app.clone();
    let dest = output.clone();
    let requested = vec![
        ids[0], ids[0], ids[1], ids[2], ids[3], ids[4], ids[5], ids[6],
    ];
    let job = tokio::spawn(async move {
        app.dispatch(
            "transcode.start",
            json!({
                "worklistId":worklist,"trackIds":requested,"presetId":"flac","destDir":dest,
            }),
        )
        .await
    });
    let started = tokio::time::timeout(Duration::from_secs(5), progress.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(started.operation, MediaOperation::Transcode);
    assert_eq!(started.phase, MediaPhase::Started);
    assert_eq!(started.total, 7);
    let mut expected_processed = 0_i64;
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), progress.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.operation_id, started.operation_id);
        assert_eq!(event.phase, MediaPhase::Processing);
        expected_processed += 1;
        assert_eq!(event.processed, expected_processed);
        assert_eq!(
            event.completed + event.skipped + event.failed,
            event.processed
        );
        if event.completed >= 1 && event.skipped >= 1 && event.failed >= 1 {
            break;
        }
    }
    assert!(test.app.cancel_media_operation(&started.operation_id));
    assert_eq!(
        job.await.unwrap().unwrap_err().code,
        rv_core::RpcErrorCode::Cancelled
    );
    let cancelled = loop {
        let next = tokio::time::timeout(Duration::from_secs(5), progress.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next.operation_id, started.operation_id);
        if next.phase == MediaPhase::Cancelled {
            break next;
        }
        assert_eq!(next.phase, MediaPhase::Processing);
    };
    assert_eq!(
        (
            cancelled.total,
            cancelled.skipped,
            cancelled.failed,
            cancelled.completed + cancelled.skipped + cancelled.failed,
        ),
        (7, 1, 1, cancelled.processed)
    );
    assert!((1..5).contains(&cancelled.completed), "{cancelled:?}");
    assert_eq!(
        std::fs::read_dir(&output).unwrap().count(),
        cancelled.completed as usize
    );
}

#[tokio::test]
async fn transcode_uses_the_preflight_snapshot_and_cancels_after_the_last_cue_file() {
    use crate::{MediaOperation, MediaPhase};

    let test = open_app();
    let app = &test.app;
    let worklist = app
        .repo()
        .create_worklist("CUE transcode", None)
        .unwrap()
        .id;
    let first = test.dir.path().join("first.wav");
    let second = test.dir.path().join("second.wav");
    for path in [&first, &second] {
        write_wav(path, 1000);
    }
    app.dispatch(
        "worklists.addPaths",
        json!({"worklistId":worklist,"paths":[first, second]}),
    )
    .await
    .unwrap();
    let ids = app
        .repo()
        .query_tracks(&rv_core::LibraryQuery {
            worklist_id: Some(worklist),
            ..Default::default()
        })
        .unwrap()
        .rows
        .into_iter()
        .map(|row| row.id)
        .collect::<Vec<_>>();
    let [first_id, second_id] = ids.as_slice() else {
        panic!("expected two tracks");
    };
    app.db().with_conn(|conn| {
        conn.execute(
            "UPDATE tracks SET cue_path='album.cue', cue_track_no=2, cue_start_ms=150,
             cue_end_ms=450, title='Cue / Finale', artist='Cue Artist', album='Cue Album' WHERE id=?1",
            [second_id],
        )?;
        Ok(())
    }).unwrap();

    let output = test.dir.path().join("output");
    let mut progress = app.subscribe_media_progress();
    let run = app.dispatch(
        "transcode.start",
        json!({
            "worklistId":worklist,"trackIds":[first_id,second_id],"presetId":"flac","destDir":output
        }),
    );
    let monitor = async {
        let started = progress.recv().await.unwrap();
        assert_eq!(started.operation, MediaOperation::Transcode);
        assert_eq!(started.phase, MediaPhase::Started);
        let first = progress.recv().await.unwrap();
        assert_eq!((first.phase, first.completed), (MediaPhase::Processing, 1));
        assert_eq!(
            app.repo()
                .remove_tracks_from_worklist(worklist, &[*second_id])
                .unwrap(),
            1
        );

        let last = progress.recv().await.unwrap();
        assert_eq!((last.phase, last.completed), (MediaPhase::Processing, 2));
        let tags = read_audio_metadata(&output.join("02 - Cue _ Finale.flac")).unwrap();
        assert_eq!(tags.length_ms, 300);
        assert_eq!(tags.properties["TITLE"], ["Cue / Finale"]);
        assert_eq!(tags.properties["ARTIST"], ["Cue Artist"]);
        assert_eq!(tags.properties["ALBUM"], ["Cue Album"]);
        assert!(app.cancel_media_operation(&last.operation_id));
        let ended = progress.recv().await.unwrap();
        assert_eq!(ended.operation_id, started.operation_id);
        assert_eq!(
            (ended.phase, ended.processed, ended.completed),
            (MediaPhase::Cancelled, 2, 2)
        );
    };
    let ((), result) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(biased; monitor, run)
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap_err().code, rv_core::RpcErrorCode::Cancelled);
}

#[tokio::test]
async fn media_edit_and_undo_emit_processing_progress() {
    use crate::{MediaOperation, MediaPhase};

    let test = open_app();
    let tracks = [
        test.dir.path().join("first.wav"),
        test.dir.path().join("second.wav"),
    ];
    write_wav(&tracks[0], 250);
    write_wav(&tracks[1], 500);
    let worklist = test.app.db().default_worklist_id();
    test.app
        .dispatch(
            "worklists.addPaths",
            json!({"worklistId":worklist,"paths":tracks}),
        )
        .await
        .unwrap();
    let rows = test
        .app
        .dispatch("library.query", json!({"worklistId":worklist}))
        .await
        .unwrap();
    let ids: Vec<i64> = rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids.len(), 2);

    let mut progress = test.app.subscribe_media_progress();
    let edited = test.app.dispatch(
        "edit.batchApply",
        json!({"worklistId":worklist,"trackIds":ids,"fields":{"TITLE":{"kind":"set","values":["Edited"]}},"rules":[]}),
    ).await.unwrap();
    test.app
        .dispatch("edit.undoBatch", json!({"batchId":edited["batchId"]}))
        .await
        .unwrap();

    let events = std::iter::from_fn(|| progress.try_recv().ok()).collect::<Vec<_>>();
    for operation in [MediaOperation::BatchEdit, MediaOperation::Undo] {
        let events = events
            .iter()
            .filter(|event| event.operation == operation)
            .collect::<Vec<_>>();
        assert_eq!(events.first().unwrap().phase, MediaPhase::Started);
        assert_eq!(events.last().unwrap().phase, MediaPhase::Finished);
        assert!(
            events
                .iter()
                .all(|event| event.operation_id == events[0].operation_id)
        );
        let processing = events
            .iter()
            .filter(|event| event.phase == MediaPhase::Processing)
            .map(|event| (event.processed, event.total))
            .collect::<Vec<_>>();
        assert_eq!(processing, [(1, 2), (2, 2)], "{operation:?}");
    }
}

#[tokio::test]
async fn media_mutations_publish_terminal_progress_with_matching_operation_ids() {
    use crate::{MediaOperation, MediaPhase};

    let test = open_app();
    let path = test.dir.path().join("track.wav");
    let flac = test.dir.path().join("track.flac");
    write_wav(&path, 250);
    convert(&path, &flac, &["-c:a", "flac"]);
    let worklist = test.app.db().default_worklist_id();
    test.app
        .dispatch(
            "worklists.addPaths",
            json!({"worklistId":worklist,"paths":[flac]}),
        )
        .await
        .unwrap();
    let tracks = test
        .app
        .dispatch("library.query", json!({"worklistId":worklist}))
        .await
        .unwrap();
    let id = tracks["rows"][0]["id"].as_i64().unwrap();
    let mut progress = test.app.subscribe_media_progress();
    let mut batch_id = None;
    let operations = [
        (
            "edit.updateTags",
            MediaOperation::Edit,
            json!({"summary":"Edit title","edits":[{"trackId":id,"fields":{"TITLE":{"kind":"set","values":["Title"]}}}]}),
        ),
        (
            "edit.setCover",
            MediaOperation::Cover,
            json!({"summary":"Set cover","trackIds":[id],"cover":{"kind":"set_base64","base64":base64(TINY_PNG)}}),
        ),
        (
            "edit.batchApply",
            MediaOperation::BatchEdit,
            json!({"worklistId":worklist,"trackIds":[id],"fields":{"TITLE":{"kind":"set","values":["Batch"]}},"rules":[]}),
        ),
        ("edit.undoBatch", MediaOperation::Undo, Value::Null),
        (
            "edit.undoBatch",
            MediaOperation::Undo,
            json!({"batchId":99999}),
        ),
    ];
    for (method, operation, mut params) in operations {
        if params.is_null() {
            params = json!({"batchId":batch_id.take().unwrap()});
        }
        let missing_batch = params["batchId"] == 99999;
        let result = test.app.dispatch(method, params).await;
        let start = progress.try_recv().unwrap();
        if !missing_batch {
            let processing = progress.try_recv().unwrap();
            assert_eq!(processing.operation_id, start.operation_id);
            assert_eq!(processing.phase, MediaPhase::Processing);
            assert_eq!((processing.processed, processing.total), (1, 1));
        }
        let end = progress.try_recv().unwrap();
        assert_eq!(start.operation, operation);
        assert_eq!(start.phase, MediaPhase::Started);
        assert_eq!(end.operation_id, start.operation_id);
        if missing_batch {
            assert_eq!(end.phase, MediaPhase::Failed);
            assert_eq!(result.unwrap_err().code, rv_core::RpcErrorCode::NotFound);
            assert_eq!(end.processed, 0);
        } else {
            let result = result.unwrap();
            assert_eq!(end.phase, MediaPhase::Finished);
            assert_eq!(
                (end.processed, end.total, end.completed, end.failed),
                (1, 1, 1, 0)
            );
            if operation == MediaOperation::BatchEdit {
                batch_id = result["batchId"].as_i64();
            }
        }
        assert!(!test.app.cancel_media_operation(&start.operation_id));
    }
    assert!(progress.try_recv().is_err());
}

#[tokio::test]
async fn playable_rpc_advertises_browser_opus_while_native_uses_ffmpeg() {
    let test = open_app();
    let wav = test.dir.path().join("input.wav");
    let opus = test.dir.path().join("input.opus");
    write_wav(&wav, 250);
    convert(&wav, &opus, &["-c:a", "libopus"]);
    test.app
        .dispatch(
            "worklists.addPaths",
            json!({"worklistId": test.app.db().default_worklist_id(),"paths":[opus]}),
        )
        .await
        .unwrap();
    let track = test
        .app
        .repo()
        .query_tracks(&rv_core::LibraryQuery::default())
        .unwrap()
        .rows
        .pop()
        .unwrap();
    let params = json!({"trackId": track.id});
    let info = test
        .app
        .dispatch("playback.playableInfo", params.clone())
        .await
        .unwrap();
    let audio = test
        .app
        .dispatch("media.resolveAudio", params)
        .await
        .unwrap();
    assert_eq!(info["directUrl"], format!("rv-media://audio/{}", track.id));
    assert_eq!(
        info["transcodeUrl"],
        format!("rv-media://stream/{}", track.id)
    );
    assert_eq!(info["mime"], "audio/ogg");
    assert_eq!(audio["mime"], "audio/ogg");
    let player = test.app.audio_player();
    let source = AudioTrackSource::from_track_row(&track);
    assert!(player.load_and_play(source));
    assert_eq!(
        player
            .state()
            .signal_path
            .as_ref()
            .map(|sp| sp.decoder_backend),
        Some(rv_core::DecoderBackendId::FfmpegSidecar)
    );

    test.app
        .db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE tracks SET cue_start_ms=50, cue_end_ms=200 WHERE id=?1",
                [track.id],
            )?;
            Ok(())
        })
        .unwrap();
    let markers_only = test
        .app
        .dispatch("playback.playableInfo", json!({"trackId":track.id}))
        .await
        .unwrap();
    assert_eq!(markers_only["directUrl"], info["directUrl"]);
    assert_eq!(markers_only["cueStartMs"], 50);
    test.app
        .db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE tracks SET cue_path='album.cue' WHERE id=?1",
                [track.id],
            )?;
            Ok(())
        })
        .unwrap();
    let cue = test
        .app
        .dispatch("playback.playableInfo", json!({"trackId":track.id}))
        .await
        .unwrap();
    assert!(cue["directUrl"].is_null());
    assert_eq!(cue["transcodeUrl"], info["transcodeUrl"]);
    assert_eq!(cue["mime"], "audio/wav");

    assert_eq!(crate::service::native_audio_mime("wav", "pcm"), None);
    assert_eq!(
        crate::service::native_audio_mime("wav", "pcm_s16le"),
        Some("audio/wav")
    );
}

#[tokio::test]
async fn playback_rpc_uses_configured_pcm_cache_and_rejects_nonfiles() {
    let test = open_app();
    let worklist = test.app.db().default_worklist_id();
    let seed_wav = test.dir.path().join("seed.wav");
    let path = test.dir.path().join("song.opus");
    write_wav(&seed_wav, 700);
    convert(&seed_wav, &path, &["-c:a", "libopus"]);
    std::fs::remove_file(&seed_wav).unwrap();
    test.app
        .dispatch(
            "worklists.addPaths",
            json!({"worklistId": worklist,"paths":[path]}),
        )
        .await
        .unwrap();
    let row = test
        .app
        .repo()
        .query_tracks(&rv_core::LibraryQuery::default())
        .unwrap()
        .rows
        .pop()
        .unwrap();
    let mut source = AudioTrackSource::from_track_row(&row);
    source.cue_start_ms = Some(100);
    source.cue_end_ms = Some(200);
    test.app
        .dispatch(
            "settings.set",
            json!({"playback":{"volume":1,"cacheLimitBytes":131072}}),
        )
        .await
        .unwrap();
    assert!(test.app.audio_player().load_track(source));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let cache = test
            .app
            .dispatch("playback.cacheStatus", json!({}))
            .await
            .unwrap();
        if cache["files"] == 1 {
            assert_eq!(cache["limitBytes"], 131_072);
            assert!(cache["bytes"].as_u64().unwrap() > 0);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{cache}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        test.app
            .dispatch("playback.cacheClear", json!({}))
            .await
            .unwrap()["files"],
        0
    );
    test.app.audio_player().stop();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let params = json!({"trackId":row.id});
    let playable = test
        .app
        .dispatch("playback.playableInfo", params.clone())
        .await
        .unwrap();
    assert_eq!(playable["unplayable"]["code"], "media-unavailable");
    assert_eq!(
        test.app
            .dispatch("media.resolveAudio", params.clone())
            .await
            .unwrap(),
        Value::Null
    );
    assert_eq!(
        test.app
            .dispatch("media.resolveCover", params)
            .await
            .unwrap(),
        Value::Null
    );
    let reveal = test
        .app
        .dispatch("library.trackReveal", json!({"id":row.id}))
        .await
        .unwrap_err();
    assert_eq!(reveal.code, rv_core::RpcErrorCode::NotFound);
}

fn text_sse(text: &str) -> String {
    let first = json!({
        "id": "c3",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {"role": "assistant", "content": text},
            "finish_reason": Value::Null
        }]
    });
    let second = json!({
        "id": "c4",
        "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 8, "completion_tokens": 4, "total_tokens": 12}
    });
    http_sse(&format!(
        "data: {first}\n\ndata: {second}\n\ndata: [DONE]\n\n"
    ))
}

#[tokio::test]
async fn library_agent_playback_and_shell_flow() {
    let test = open_app();
    let music = test.dir.path().join("music");
    std::fs::create_dir_all(&music).unwrap();
    let seed = music.join("seed.wav");
    write_wav(&seed, 1_200);
    convert(&seed, &music.join("track.flac"), &["-c:a", "flac"]);
    convert(
        &seed,
        &music.join("track.mp3"),
        &["-c:a", "libmp3lame", "-b:a", "128k"],
    );
    convert(&seed, &music.join("track-alac.m4a"), &["-c:a", "alac"]);
    write_wav(&music.join("backing.wav"), 2_000);
    write_wav(&music.join("gone.wav"), 400);
    std::fs::write(
        music.join("album.cue"),
        "TITLE \"Cue Album\"\nFILE \"backing.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Cue One\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Cue Two\"\n    INDEX 01 00:01:00\n",
    )
    .unwrap();

    let step = Arc::new(AtomicUsize::new(0));
    let flac_id = Arc::new(Mutex::new(0_i64));
    let step_task = Arc::clone(&step);
    let flac_task = Arc::clone(&flac_id);
    let server = serve_loopback(move |method, path, body| {
        if path.ends_with("/models") {
            return http_json(200, r#"{"data":[{"id":"gpt-4o-mini"}]}"#);
        }
        if path.contains("/mcp") {
            let value: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let method_name = value.get("method").and_then(Value::as_str).unwrap_or("");
            let id = value.get("id").cloned().unwrap_or(Value::Null);
            if method == "DELETE" || method_name == "notifications/initialized" || id.is_null() {
                return "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into();
            }
            let result = if method_name == "initialize" {
                json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"loop","version":"1"}})
            } else if method_name == "tools/list" {
                json!({"tools":[{"name":"ping","description":"pong","inputSchema":{"type":"object","properties":{}}}]})
            } else {
                json!({"content":[{"type":"text","text":"pong"}],"isError":false})
            };
            return mcp_json(&json!({"jsonrpc":"2.0","id":id,"result":result}).to_string());
        }
        if !path.contains("/chat/completions") {
            return http_json(404, "{}");
        }
        let current = step_task.fetch_add(1, Ordering::SeqCst);
        let track_id = *flac_task.lock().expect("id");
        if current == 0 {
            tool_sse(
                "update_tags",
                &json!({
                    "summary": "agent title",
                    "edits": [{
                        "trackId": track_id,
                        "fields": {"TITLE": {"kind": "set", "values": ["Agent Title"]}}
                    }]
                }),
            )
        } else if current == 1 {
            tool_sse(
                "set_cover",
                &json!({
                    "summary": "agent cover",
                    "trackIds": [track_id],
                    "cover": {"kind": "set_base64", "base64": base64(TINY_PNG)}
                }),
            )
        } else {
            text_sse("Done")
        }
    })
    .await;

    let app = &test.app;
    let worklist_id = app.db().default_worklist_id();
    app.dispatch(
        "worklists.addPaths",
        json!({"worklistId": worklist_id, "paths": [music]}),
    )
    .await
    .expect("import");
    let page = app
        .dispatch(
            "library.query",
            json!({
                "worklistId": worklist_id,
                "text": "track",
                "searchFields": ["path", "title"],
                "limit": 50,
                "sort": {"field": "path", "dir": "asc"}
            }),
        )
        .await
        .unwrap();
    assert!(page["total"].as_i64().unwrap() > 0);
    app.dispatch("library.overview", json!({"worklistId": worklist_id}))
        .await
        .unwrap();
    app.dispatch(
        "library.listValues",
        json!({"field": "format", "worklistId": worklist_id}),
    )
    .await
    .unwrap();

    let rows = app
        .dispatch(
            "library.query",
            json!({"worklistId": worklist_id, "limit": 50}),
        )
        .await
        .unwrap();
    let rows = rows["rows"].as_array().unwrap();
    let find = |pred: &dyn Fn(&Value) -> bool| {
        rows.iter()
            .find(|row| pred(row))
            .and_then(|row| row["id"].as_i64())
            .unwrap_or_else(|| panic!("missing row in {rows:?}"))
    };
    let flac = find(&|row| {
        row["container"] == "flac" || row["path"].as_str().unwrap_or("").ends_with(".flac")
    });
    let alac = find(&|row| {
        row["path"]
            .as_str()
            .unwrap_or("")
            .ends_with("track-alac.m4a")
    });
    let cue = find(&|row| row["cuePath"].is_string());
    let gone = find(&|row| row["path"].as_str().unwrap_or("").ends_with("gone.wav"));
    *flac_id.lock().expect("id") = flac;

    let empty = app
        .dispatch(
            "worklists.selectionSummary",
            json!({"worklistId": worklist_id, "trackIds": []}),
        )
        .await
        .unwrap();
    assert_eq!(empty["count"], 0);
    let missing = app
        .dispatch(
            "worklists.selectionSummary",
            json!({"worklistId": 999_999, "trackIds": []}),
        )
        .await
        .unwrap_err();
    assert_eq!(missing.code, rv_core::RpcErrorCode::NotFound);

    let provider = app
        .dispatch(
            "providers.create",
            json!({
                "kind": "openai",
                "name": "Loop",
                "apiUrl": format!("{}/v1", server.base),
                "apiKey": "sk-test-key-1234",
                "openaiApiMode": "chat-completions"
            }),
        )
        .await
        .unwrap();
    app.dispatch("providers.testConnection", json!({"id": provider["id"]}))
        .await
        .unwrap();
    let models = app
        .dispatch("providers.fetchModels", json!({"id": provider["id"]}))
        .await
        .unwrap();
    assert!(
        models
            .as_array()
            .unwrap()
            .iter()
            .any(|model| model["id"] == "gpt-4o-mini" || model == "gpt-4o-mini")
    );
    let conversation = app
        .dispatch(
            "agent.conversationCreate",
            json!({"providerId": provider["id"], "model": "gpt-4o-mini", "title": "Edit"}),
        )
        .await
        .unwrap();
    let mut events = app.subscribe_events();
    let (_stream_id, mut rx) = app
        .start_agent_stream_with_channel(AgentStreamStartParams {
            conversation_id: conversation["id"].as_i64().unwrap(),
            provider_id: None,
            model: Some("gpt-4o-mini".into()),
            reasoning_effort: None,
            worklist_id: Some(worklist_id),
            selected_track_ids: Some(vec![flac]),
            prompt: Some("Set the title and cover".into()),
            messages: None,
            skill_names: None,
            max_tokens: Some(200),
        })
        .unwrap();
    let mut chunks = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
    let end_error = loop {
        let event = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("stream timed out")
            .expect("stream closed");
        match event {
            AgentStreamWireEvent::Chunk { chunk, .. } => chunks.push(chunk),
            AgentStreamWireEvent::End { error, .. } => break error,
        }
    };
    assert!(end_error.is_none(), "{end_error:?} chunks={chunks:?}");
    let types = chunks
        .iter()
        .filter_map(|chunk| chunk.get("type").and_then(Value::as_str))
        .collect::<Vec<_>>();
    for kind in [
        "RUN_STARTED",
        "TOOL_CALL_START",
        "TOOL_CALL_RESULT",
        "TEXT_MESSAGE_START",
        "RUN_FINISHED",
    ] {
        assert!(types.contains(&kind), "missing {kind} in {types:?}");
    }
    assert!(chunks.iter().any(|chunk| chunk["name"] == "edit_receipt"));
    let mut saw_library = false;
    while let Ok(event) = events.try_recv() {
        if matches!(event, BackendEvent::LibraryChanged(_)) {
            saw_library = true;
        }
    }
    assert!(saw_library);

    let details = app
        .dispatch("library.tracksGet", json!({"ids": [flac]}))
        .await
        .unwrap();
    let flac_path = details[0]["path"].as_str().unwrap();
    let metadata = read_audio_metadata(std::path::Path::new(flac_path)).unwrap();
    assert!(
        metadata
            .properties
            .values()
            .flatten()
            .any(|value| value == "Agent Title"),
        "{:?}",
        metadata.properties
    );
    assert!(!metadata.pictures.is_empty());
    let cover = app
        .dispatch("media.resolveCover", json!({"trackId": flac}))
        .await
        .unwrap();
    assert!(cover["filePath"].as_str().unwrap().len() > 1);
    assert!(
        cover["mime"].as_str().unwrap().contains("png")
            || cover["mime"].as_str().unwrap().contains("image")
    );

    let same = app
        .dispatch(
            "worklists.selectionSummary",
            json!({"worklistId": worklist_id, "trackIds": [flac]}),
        )
        .await
        .unwrap();
    assert_eq!(same["cover"]["kind"], "same");
    let mixed = app
        .dispatch(
            "worklists.selectionSummary",
            json!({"worklistId": worklist_id, "trackIds": [flac, alac]}),
        )
        .await
        .unwrap();
    assert_eq!(mixed["cover"]["kind"], "mixed");

    let batches = chunks
        .iter()
        .filter(|chunk| chunk["name"] == "edit_receipt")
        .filter_map(|chunk| chunk["value"]["batchId"].as_i64())
        .collect::<Vec<_>>();
    assert!(batches.len() >= 2, "{chunks:?}");
    app.dispatch("edit.batchDiff", json!({"batchId": batches[0]}))
        .await
        .unwrap();
    for batch_id in batches.iter().rev() {
        app.dispatch("edit.undoBatch", json!({"batchId": batch_id}))
            .await
            .unwrap();
    }
    let restored = read_audio_metadata(std::path::Path::new(flac_path)).unwrap();
    assert!(
        !restored
            .properties
            .values()
            .flatten()
            .any(|value| value == "Agent Title")
    );
    let cleared = app
        .dispatch("media.resolveCover", json!({"trackId": flac}))
        .await
        .unwrap();
    assert!(cleared.is_null());

    let batch = json!({
        "worklistId": worklist_id,
        "trackIds": [flac],
        "fields": {"TITLE": {"kind": "set", "values": ["Batch Title"]}},
        "rules": []
    });
    app.dispatch("edit.batchPreview", batch.clone())
        .await
        .unwrap();
    app.dispatch("edit.batchApply", batch).await.unwrap();
    let transcoded = test.dir.path().join("transcoded");
    std::fs::create_dir_all(&transcoded).unwrap();
    let started = app
        .dispatch(
            "transcode.start",
            json!({
                "worklistId": worklist_id,
                "trackIds": [flac],
                "presetId": "mp3-cbr-320",
                "destDir": transcoded
            }),
        )
        .await
        .unwrap();
    let output = started["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|row| row["outputPath"].as_str())
        .expect("transcode output");
    let output_path = std::path::Path::new(output);
    let probed = probe_audio_file(output_path, None).await.unwrap();
    assert_eq!(probed.codec, "mp3");
    let output_tags = read_audio_metadata(output_path).unwrap();
    assert!(
        output_tags
            .properties
            .values()
            .flatten()
            .any(|value| value.contains("Batch"))
    );
    app.dispatch("transcode.presetsList", json!({}))
        .await
        .unwrap();

    let flac_info = app
        .dispatch("playback.playableInfo", json!({"trackId": flac}))
        .await
        .unwrap();
    assert!(
        flac_info["directUrl"]
            .as_str()
            .unwrap()
            .starts_with("rv-media://audio/")
    );
    assert_eq!(flac_info["mime"], "audio/flac");
    let alac_info = app
        .dispatch("playback.playableInfo", json!({"trackId": alac}))
        .await
        .unwrap();
    assert!(alac_info["directUrl"].is_null());
    assert_eq!(alac_info["mime"], "audio/wav");
    assert!(
        alac_info["transcodeUrl"]
            .as_str()
            .unwrap()
            .contains("/stream/")
    );
    let cue_info = app
        .dispatch("playback.playableInfo", json!({"trackId": cue}))
        .await
        .unwrap();
    assert!(cue_info["directUrl"].is_null());
    assert_eq!(cue_info["mime"], "audio/wav");
    let alac_audio = app
        .dispatch("media.resolveAudio", json!({"trackId": alac}))
        .await
        .unwrap();
    assert_eq!(alac_audio["mime"], "application/octet-stream");
    let cue_audio = app
        .dispatch("media.resolveAudio", json!({"trackId": cue}))
        .await
        .unwrap();
    assert_eq!(cue_audio["codec"], "pcm");
    assert_eq!(cue_audio["mime"], "application/octet-stream");

    let gone_detail = app
        .dispatch("library.tracksGet", json!({"ids": [gone]}))
        .await
        .unwrap();
    std::fs::remove_file(gone_detail[0]["path"].as_str().unwrap()).unwrap();
    let unplayable = app
        .dispatch("playback.playableInfo", json!({"trackId": gone}))
        .await
        .unwrap();
    assert_eq!(unplayable["unplayable"]["code"], "media-unavailable");
    assert!(
        app.dispatch("media.resolveCover", json!({"trackId": gone}))
            .await
            .unwrap()
            .is_null()
    );
    assert!(
        app.dispatch("media.resolveAudio", json!({"trackId": gone}))
            .await
            .unwrap()
            .is_null()
    );

    app.dispatch("playback.cacheStatus", json!({}))
        .await
        .unwrap();
    app.dispatch("playback.cacheClear", json!({}))
        .await
        .unwrap();
    let playable_detail = app
        .dispatch("library.tracksGet", json!({"ids": [flac]}))
        .await
        .unwrap();
    let source = AudioTrackSource::from_track_row(
        &serde_json::from_value(playable_detail[0].clone()).unwrap(),
    );
    assert!(app.audio_player().load_and_play(source));
    app.audio_player().stop();

    app.dispatch("skills.list", json!({})).await.unwrap();
    app.dispatch("skills.get", json!({"name": "album-cleanup"}))
        .await
        .unwrap();
    app.dispatch(
        "skills.saveUser",
        json!({
            "name": "demo-skill",
            "description": "A demo skill for tests.",
            "markdownBody": "# Demo\n"
        }),
    )
    .await
    .unwrap();
    app.dispatch(
        "skills.setEnabled",
        json!({"name": "demo-skill", "enabled": true}),
    )
    .await
    .unwrap();
    app.dispatch("skills.remove", json!({"name": "demo-skill"}))
        .await
        .unwrap();

    let mcp = app
        .dispatch(
            "mcp.create",
            json!({"name": "Docs", "url": format!("{}/mcp", server.base)}),
        )
        .await
        .unwrap();
    let mcp_id = mcp["id"].as_i64().unwrap();
    app.dispatch("mcp.connect", json!({"id": mcp_id}))
        .await
        .unwrap();
    app.dispatch("mcp.statuses", json!({})).await.unwrap();
    let tools = app
        .dispatch("mcp.tools", json!({"id": mcp_id}))
        .await
        .unwrap();
    assert!(
        tools
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["rawName"] == "ping")
    );
    app.dispatch("mcp.disconnect", json!({"id": mcp_id}))
        .await
        .unwrap();
    app.dispatch("mcp.delete", json!({"id": mcp_id}))
        .await
        .unwrap();

    let info = app.dispatch("app.info", json!({})).await.unwrap();
    assert!(!info["appVersion"].as_str().unwrap().is_empty());
    assert!(!info["rustVersion"].as_str().unwrap().is_empty());
    assert_eq!(info["taglibVersion"], "2.3.2");
    assert!(!info["sqliteVersion"].as_str().unwrap().is_empty());
    assert!(info["ffmpegVersion"].as_str().is_some());
    assert!(info["ffprobeVersion"].as_str().is_some());
    app.dispatch(
        "app.logFrontend",
        json!({"level": "info", "source": "e2e", "message": "done", "detail": null}),
    )
    .await
    .unwrap();
    let exported = app
        .dispatch("app.exportDiagnostics", json!({}))
        .await
        .unwrap();
    assert!(std::path::Path::new(exported["path"].as_str().unwrap()).is_file());
    app.dispose().await;
}

#[tokio::test]
async fn cue_track_analyzes_only_subtrack_slice() {
    let test = open_app();
    let app = &test.app;
    let source = test.dir.path().join("cue_source.wav");
    write_wav(&source, 3_000);
    app.dispatch(
        "worklists.addPaths",
        json!({"worklistId": app.db().default_worklist_id(), "paths":[source]}),
    )
    .await
    .unwrap();
    let track = app
        .repo()
        .query_tracks(&rv_core::LibraryQuery::default())
        .unwrap()
        .rows
        .pop()
        .unwrap();
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE tracks SET cue_start_ms=1000, cue_end_ms=2500 WHERE id=?1",
                [track.id],
            )?;
            Ok(())
        })
        .unwrap();

    let cancel = rv_audio::DecodeCancelToken::new();
    let data = app
        .analyze_spectrogram(track.id, 2_048, rv_audio::WindowKind::Hann, cancel, |_| {})
        .await
        .unwrap();
    let duration = data.stats().duration_secs;
    assert!(
        (duration - 1.5).abs() < 0.05,
        "CUE slice decoded {duration} s instead of 1.5 s"
    );
    assert_eq!(data.stats().sample_rate, 44_100);
    assert_eq!(data.stats().channels, 2);
}

#[tokio::test]
async fn transcode_queue_runs_sequentially_without_worklist_holds_quit_guard_and_cancels() {
    use crate::{EnqueueTranscodeInput, TranscodeJobPhase};
    use rv_core::{BackendEvent, TranscodePresetId};

    let test = open_app();
    let app = &test.app;
    let out_dir = test.dir.path().join("queued_out");
    std::fs::create_dir_all(&out_dir).unwrap();

    let tracks = [
        test.dir.path().join("queue_one.wav"),
        test.dir.path().join("queue_two.wav"),
        test.dir.path().join("queue_three.wav"),
    ];
    for path in &tracks {
        write_wav(path, 500);
    }
    let worklist = app.db().default_worklist_id();
    app.dispatch(
        "worklists.addPaths",
        json!({"worklistId": worklist, "paths": tracks}),
    )
    .await
    .unwrap();
    let ids: Vec<i64> = app
        .repo()
        .query_tracks(&rv_core::LibraryQuery::default())
        .unwrap()
        .rows
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(ids.len(), 3);

    let mut events = app.subscribe_events();
    let job1 = app
        .transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Flac,
            dest_dir: Some(out_dir.clone()),
            track_ids: vec![ids[0], ids[1]],
            ..EnqueueTranscodeInput::default()
        })
        .unwrap();
    let job2 = app
        .transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Flac,
            dest_dir: Some(out_dir.clone()),
            track_ids: vec![ids[2]],
            ..EnqueueTranscodeInput::default()
        })
        .unwrap();
    let job3 = app
        .transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Flac,
            dest_dir: Some(out_dir.clone()),
            track_ids: vec![ids[0]],
            ..EnqueueTranscodeInput::default()
        })
        .unwrap();

    // Active jobs hold QuitGuard even if external callers call set_quit_guard(false).
    assert!(app.quit_guard().is_active());
    assert!(app.quit_guard().has_active_media_jobs());
    app.set_quit_guard(false);
    assert!(app.quit_guard().is_active());

    // Cancel queued job3 before it runs.
    assert!(app.transcode_cancel(job3));

    // Wait for job1 & job2 to complete sequentially.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let jobs = app.transcode_jobs_snapshot();
        let j1 = jobs.iter().find(|j| j.job_id == job1).unwrap();
        let j2 = jobs.iter().find(|j| j.job_id == job2).unwrap();
        let j3 = jobs.iter().find(|j| j.job_id == job3).unwrap();
        assert!(matches!(j3.phase, TranscodeJobPhase::Cancelled));
        if matches!(j1.phase, TranscodeJobPhase::Completed(_))
            && matches!(j2.phase, TranscodeJobPhase::Completed(_))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "sequential transcode queue timed out: {jobs:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert!(!app.quit_guard().is_active());
    assert!(!app.quit_guard().has_active_media_jobs());

    let jobs = app.transcode_jobs_snapshot();
    match &jobs.iter().find(|j| j.job_id == job1).unwrap().phase {
        TranscodeJobPhase::Completed(res) => assert_eq!(res.completed, 2),
        other => panic!("unexpected job1 phase: {other:?}"),
    }
    match &jobs.iter().find(|j| j.job_id == job2).unwrap().phase {
        TranscodeJobPhase::Completed(res) => assert_eq!(res.completed, 1),
        other => panic!("unexpected job2 phase: {other:?}"),
    }
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|ev| matches!(ev, BackendEvent::TranscodeQueueChanged(_)))
    );

    // Clear removes all completed/cancelled jobs and emits TranscodeQueueChanged.
    app.transcode_clear_finished();
    assert!(app.transcode_jobs_snapshot().is_empty());
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|ev| matches!(ev, BackendEvent::TranscodeQueueChanged(_)))
    );

    // Verify cooperative cancellation of a running job.
    let long_wav = test.dir.path().join("long_queue.wav");
    write_wav(&long_wav, 8_000);
    app.dispatch(
        "worklists.addPaths",
        json!({"worklistId": worklist, "paths": [long_wav]}),
    )
    .await
    .unwrap();
    let long_id = app
        .repo()
        .query_tracks(&rv_core::LibraryQuery::default())
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.path.ends_with("long_queue.wav"))
        .unwrap()
        .id;
    let cancel_out = test.dir.path().join("cancel_out");
    std::fs::create_dir_all(&cancel_out).unwrap();
    let job_cancel = app
        .transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Flac,
            dest_dir: Some(cancel_out),
            track_ids: vec![long_id, ids[0], ids[1]],
            ..EnqueueTranscodeInput::default()
        })
        .unwrap();
    assert!(app.transcode_cancel(job_cancel));
    let cancel_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let snap = app.transcode_jobs_snapshot();
        let rec = snap.iter().find(|j| j.job_id == job_cancel).unwrap();
        if matches!(rec.phase, TranscodeJobPhase::Cancelled) {
            break;
        }
        assert!(tokio::time::Instant::now() < cancel_deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(!app.quit_guard().is_active());
    app.transcode_clear_finished();
    assert!(app.transcode_jobs_snapshot().is_empty());
    app.dispose().await;
}

fn build_rf64_24bit_pcm(sample_rate: u32, frames: usize) -> Vec<u8> {
    let channels = 2_u16;
    let bits = 24_u16;
    let block_align = channels * 3;
    let mut data = Vec::with_capacity(frames * usize::from(block_align));
    for f in 0..frames {
        let phase = (f as f64 / f64::from(sample_rate)) * 440.0 * std::f64::consts::TAU;
        let sample = (phase.sin() * 4_000_000.0).round() as i32;
        let le = sample.to_le_bytes();
        data.extend_from_slice(&le[0..3]);
        data.extend_from_slice(&le[0..3]);
    }
    let data_size = data.len() as u64;
    let riff_size = 4 + (8 + 28) + (8 + 16) + (8 + data_size);

    let mut out = Vec::with_capacity(riff_size as usize + 8);
    out.extend_from_slice(b"RF64");
    out.extend_from_slice(&u32::MAX.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"ds64");
    out.extend_from_slice(&28_u32.to_le_bytes());
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&(frames as u64).to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&u32::MAX.to_le_bytes());
    out.extend_from_slice(&data);
    out
}

#[tokio::test]
async fn playback_controller_plays_embedded_cue_flac_and_rf64_with_signal_path() {
    use std::collections::BTreeMap;

    use rv_core::{DecoderBackendId, LibraryQuery};
    use rv_db::NewTrack;
    use rv_taglib::{TaglibWriteOptions, write_audio_metadata};

    let test = open_app();
    let app = &test.app;

    // 1. Embedded-CUE FLAC scanned via worklists.addPaths (`cue_path == Some(path)`).
    let seed_wav = test.dir.path().join("cue_seed.wav");
    let flac = test.dir.path().join("embedded_album.flac");
    write_wav(&seed_wav, 4_000);
    convert(&seed_wav, &flac, &["-c:a", "flac"]);
    std::fs::remove_file(&seed_wav).unwrap();

    let cue_text = [
        "TITLE \"Embedded Album\"",
        "PERFORMER \"Embedded Artist\"",
        "FILE \"embedded_album.flac\" WAVE",
        "  TRACK 01 AUDIO",
        "    TITLE \"Opening\"",
        "    INDEX 01 00:00:00",
        "  TRACK 02 AUDIO",
        "    TITLE \"Finale\"",
        "    INDEX 01 00:02:00",
        "",
    ]
    .join("\n");
    write_audio_metadata(
        &flac,
        &TaglibWriteOptions {
            properties: Some(BTreeMap::from([("CUESHEET".into(), vec![cue_text])])),
            ..TaglibWriteOptions::default()
        },
    )
    .unwrap();

    let worklist = app.db().default_worklist_id();
    app.dispatch(
        "worklists.addPaths",
        json!({"worklistId": worklist, "paths": [flac]}),
    )
    .await
    .unwrap();

    let mut rows = app
        .repo()
        .query_tracks(&LibraryQuery {
            worklist_id: Some(worklist),
            ..LibraryQuery::default()
        })
        .unwrap()
        .rows;
    rows.sort_by_key(|row| row.cue_track_no);
    assert_eq!(rows.len(), 2);
    let subtrack = &rows[1];
    assert_eq!(subtrack.cue_path.as_deref(), Some(subtrack.path.as_str()));
    assert_eq!(subtrack.cue_track_no, Some(2));

    let playback = app.playback();
    let mut rx = playback.subscribe();
    playback.play_or_toggle_track(subtrack.id, Some(LibraryQuery::default()));

    let cue_snap = tokio::time::timeout(Duration::from_secs(5), async {
        rx.wait_for(|snap| {
            snap.committed
                && snap.player_state.status == rv_audio::PlayerStatus::Playing
                && snap.player_state.track_id == Some(subtrack.id)
                && snap
                    .playing_track
                    .as_ref()
                    .is_some_and(|r| r.id == subtrack.id)
        })
        .await
        .unwrap()
        .clone()
    })
    .await
    .expect("embedded-CUE FLAC snapshot");
    let cue_sp = cue_snap
        .player_state
        .signal_path
        .expect("embedded-CUE FLAC must populate signal_path");
    assert_eq!(cue_sp.decoder_backend, DecoderBackendId::Symphonia);
    assert!(cue_sp.source_summary.contains("FLAC"));

    // 2. Synthesized 24-bit RF64 WAV track played through PlaybackController.
    let rf64_path = test.dir.path().join("master.rf64");
    std::fs::write(&rf64_path, build_rf64_24bit_pcm(44_100, 44_100 * 2)).unwrap();
    let rf64_meta = std::fs::metadata(&rf64_path).unwrap();
    let rf64_str = rf64_path.to_string_lossy().into_owned();
    let rf64_row = NewTrack {
        path: rf64_str.clone(),
        track_key: format!("file:{rf64_str}"),
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: rf64_meta.len() as i64,
        mtime: 1_700_000_000,
        container: "rf64".into(),
        codec: "pcm_s24le".into(),
        duration_ms: 2_000,
        bitrate: Some(2_117),
        sample_rate: Some(44_100),
        channels: Some(2),
        bit_depth: Some(24),
        title: Some("RF64 Master".into()),
        artist: Some("Studio".into()),
        album: Some("Masters".into()),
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
    let rf64_id = app
        .repo()
        .upsert_tracks(&[rf64_row])
        .unwrap()
        .track_ids_by_key[&format!("file:{rf64_str}")];

    playback.play_or_toggle_track(rf64_id, Some(LibraryQuery::default()));
    let rf64_snap = tokio::time::timeout(Duration::from_secs(5), async {
        rx.wait_for(|snap| {
            snap.committed
                && snap.player_state.status == rv_audio::PlayerStatus::Playing
                && snap.player_state.track_id == Some(rf64_id)
                && snap.playing_track.as_ref().is_some_and(|r| r.id == rf64_id)
        })
        .await
        .unwrap()
        .clone()
    })
    .await
    .expect("RF64 snapshot");
    let rf64_sp = rf64_snap
        .player_state
        .signal_path
        .expect("RF64 must populate signal_path");
    assert_eq!(rf64_sp.decoder_backend, DecoderBackendId::Symphonia);
    assert!(rf64_sp.source_summary.contains("24-bit"));

    playback.stop();
    app.dispose().await;
}

mod sacd_iso_fixture {
    const SECTOR: usize = 2048;
    const FRAME_BYTES_PER_CHANNEL: usize = 4704;
    const AREA_2CH_TOC_LSN: usize = 540;
    const AREA_MC_TOC_LSN: usize = 550;
    const AREA_TOC_SECTORS: usize = 6;
    const AUDIO_2CH_LSN: usize = 560;
    const AUDIO_MC_LSN: usize = 650;

    fn put(img: &mut [u8], at: usize, bytes: &[u8]) {
        img[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn put16(img: &mut [u8], at: usize, v: u16) {
        put(img, at, &v.to_be_bytes());
    }

    fn put32(img: &mut [u8], at: usize, v: u32) {
        put(img, at, &v.to_be_bytes());
    }

    fn tc(n: u32) -> [u8; 3] {
        [(n / 4500) as u8, (n / 75 % 60) as u8, (n % 75) as u8]
    }

    fn pack_plain_sacd_frames(frames: &[(u32, Vec<u8>)]) -> Vec<[u8; SECTOR]> {
        #[derive(Default)]
        struct PSector {
            starts: Vec<usize>,
            packets: Vec<(bool, usize, usize, usize)>,
            used: usize,
        }
        let mut plan: Vec<PSector> = vec![PSector::default()];
        for (i, (_, data)) in frames.iter().enumerate() {
            let mut off = 0;
            while off < data.len() {
                let starting = off == 0;
                let cur = plan.last_mut().unwrap();
                let need_new = cur.packets.len() == 7 || (starting && cur.starts.len() == 7);
                let h = 1
                    + 2 * (cur.packets.len() + 1)
                    + (cur.starts.len() + usize::from(starting)) * 3;
                if need_new || h + cur.used >= SECTOR {
                    plan.push(PSector::default());
                    continue;
                }
                let n = (data.len() - off).min(SECTOR - h - cur.used).min(2047);
                if starting {
                    cur.starts.push(i);
                }
                cur.packets.push((starting, i, off, n));
                cur.used += n;
                off += n;
            }
        }
        plan.into_iter()
            .filter(|s| !s.packets.is_empty())
            .map(|s| {
                let mut out = [0_u8; SECTOR];
                out[0] = ((s.starts.len() as u8) << 2) | ((s.packets.len() as u8) << 5);
                let mut at = 1;
                for &(start, _, _, len) in &s.packets {
                    let w = (u16::from(start) << 15) | (2 << 11) | len as u16;
                    put16(&mut out, at, w);
                    at += 2;
                }
                for &i in &s.starts {
                    put(&mut out, at, &tc(frames[i].0));
                    at += 3;
                }
                for &(_, i, off, len) in &s.packets {
                    put(&mut out, at, &frames[i].1[off..off + len]);
                    at += len;
                }
                out
            })
            .collect()
    }

    fn write_area_toc(
        img: &mut [u8],
        toc_lsn: usize,
        sig: &[u8; 8],
        channels: u8,
        area_cfg: u8,
        tracks: &[(u32, u32, &str, &str)],
        audio_start_lsn: usize,
        audio_sectors: &[[u8; SECTOR]],
    ) {
        let a = toc_lsn * SECTOR;
        put(img, a, sig);
        img[a + 8] = 1;
        img[a + 9] = 20;
        img[a + 20] = 4; // DSD64
        img[a + 21] = 2; // plain DSD
        img[a + 32] = channels;
        img[a + 33] = area_cfg;
        let playtime: u32 = tracks.iter().map(|t| t.1).sum();
        put(img, a + 64, &tc(playtime));
        img[a + 69] = tracks.len() as u8;
        put32(img, a + 72, audio_start_lsn as u32);
        put32(
            img,
            a + 76,
            (audio_start_lsn + audio_sectors.len() - 1) as u32,
        );
        img[a + 80] = 1;
        put(img, a + 88, b"en\x02");

        let ttxt = a + SECTOR;
        put(img, ttxt, b"SACDTTxt");
        let igl = a + 2 * SECTOR;
        put(img, igl, b"SACD_IGL");
        let trl1 = a + 4 * SECTOR;
        put(img, trl1, b"SACDTRL1");
        let trl2 = a + 5 * SECTOR;
        put(img, trl2, b"SACDTRL2");

        let mut text_at = 256;
        for (i, (start, dur, title, performer)) in tracks.iter().enumerate() {
            put32(img, trl1 + 8 + 4 * i, audio_start_lsn as u32);
            put32(img, trl1 + 1028 + 4 * i, 1);
            put(img, trl2 + 8 + 4 * i, &tc(*start));
            put(img, trl2 + 1028 + 4 * i, &tc(*dur));
            put(img, igl + 8 + 12 * i, b"XXAAA2600001");
            put(img, igl + 3072 + 4 * i, &[1, 0, 0, 11]); // Jazz

            put16(img, ttxt + 8 + 2 * i, text_at as u16);
            let mut pos = ttxt + text_at;
            put(img, pos, &[2, 0, 0, 0]);
            pos += 4;
            img[pos] = 0x01; // Title
            img[pos + 1] = 0x20;
            pos += 2;
            put(img, pos, title.as_bytes());
            pos += title.len();
            img[pos] = 0;
            pos += 1;
            img[pos] = 0x02; // Performer
            img[pos + 1] = 0x20;
            pos += 2;
            put(img, pos, performer.as_bytes());
            pos += performer.len();
            img[pos] = 0;
            pos += 1;
            text_at = pos - ttxt;
        }

        for (i, sec) in audio_sectors.iter().enumerate() {
            put(img, (audio_start_lsn + i) * SECTOR, sec);
        }
    }

    pub(super) fn build_dual_area_sacd_iso() -> Vec<u8> {
        let stereo_frames: Vec<(u32, Vec<u8>)> = (0..12)
            .map(|n| {
                let data: Vec<u8> = (0..2 * FRAME_BYTES_PER_CHANNEL)
                    .map(|idx| {
                        if (idx / 2) % 2 == 0 {
                            0x69
                        } else {
                            ((idx * 17 + n as usize * 31 + 0x5A) & 0xFF) as u8
                        }
                    })
                    .collect();
                (n, data)
            })
            .collect();
        let mc_frames: Vec<(u32, Vec<u8>)> = (0..4)
            .map(|n| {
                let data: Vec<u8> = (0..6 * FRAME_BYTES_PER_CHANNEL)
                    .map(|idx| ((idx * 13 + n as usize * 29 + 0xA5) & 0xFF) as u8)
                    .collect();
                (n, data)
            })
            .collect();

        let stereo_sectors = pack_plain_sacd_frames(&stereo_frames);
        let mc_sectors = pack_plain_sacd_frames(&mc_frames);
        assert!(AUDIO_2CH_LSN + stereo_sectors.len() <= AUDIO_MC_LSN);
        let total_sectors = AUDIO_MC_LSN + mc_sectors.len() + 2;
        let mut img = vec![0_u8; total_sectors * SECTOR];

        let m = 510 * SECTOR;
        put(&mut img, m, b"SACDMTOC");
        img[m + 8] = 1;
        img[m + 9] = 20;
        put16(&mut img, m + 16, 1);
        put16(&mut img, m + 18, 1);
        put(&mut img, m + 24, b"CAT-RV-7");
        put32(&mut img, m + 64, AREA_2CH_TOC_LSN as u32);
        put32(&mut img, m + 68, AREA_2CH_TOC_LSN as u32);
        put32(&mut img, m + 72, AREA_MC_TOC_LSN as u32);
        put32(&mut img, m + 76, AREA_MC_TOC_LSN as u32);
        put16(&mut img, m + 84, AREA_TOC_SECTORS as u16);
        put16(&mut img, m + 86, AREA_TOC_SECTORS as u16);
        put16(&mut img, m + 120, 2024);
        img[m + 122] = 6;
        img[m + 123] = 15;
        img[m + 128] = 1;
        put(&mut img, m + 136, b"en\x02");

        let t = m + SECTOR;
        put(&mut img, t, b"SACDText");
        put16(&mut img, t + 16, 64);
        put(&mut img, t + 64, b"Kind of SACD\0");
        put16(&mut img, t + 18, 80);
        put(&mut img, t + 80, b"Reelvox Ensemble\0");
        put(&mut img, m + 9 * SECTOR, b"SACD_Man");
        let master = img[m..m + 10 * SECTOR].to_vec();
        for copy in [520, 530] {
            put(&mut img, copy * SECTOR, &master);
        }

        write_area_toc(
            &mut img,
            AREA_2CH_TOC_LSN,
            b"TWOCHTOC",
            2,
            0,
            &[
                (0, 6, "Opening Echo", "Reelvox Ensemble"),
                (6, 6, "Second Movement", "Reelvox Ensemble"),
            ],
            AUDIO_2CH_LSN,
            &stereo_sectors,
        );
        write_area_toc(
            &mut img,
            AREA_MC_TOC_LSN,
            b"MULCHTOC",
            6,
            4,
            &[(0, 4, "Surround Suite", "Reelvox Ensemble")],
            AUDIO_MC_LSN,
            &mc_sectors,
        );

        img
    }
}

#[tokio::test]
async fn sacd_iso_import_resolves_subtracks_for_playback_spectrogram_cover_and_queued_mastering_transcode()
 {
    use crate::{EnqueueTranscodeInput, TranscodeJobPhase};
    use rv_audio::{DecodeCancelToken, PlayerStatus, WindowKind};
    use rv_core::{
        DecoderBackendId, DitherMode, FlacEncoderPreference, LibraryQuery, RpcErrorCode,
        SacdAreaPreference, SettingsPatch, TranscodeMasteringOptions, TranscodePresetId,
        TranscodeTargetBitDepth,
    };

    let test = open_app();
    let app = &test.app;

    let disc_dir = test.dir.path().join("sacd_album");
    std::fs::create_dir_all(&disc_dir).unwrap();
    let iso_path = disc_dir.join("kind_of_sacd.iso");
    std::fs::write(&iso_path, sacd_iso_fixture::build_dual_area_sacd_iso()).unwrap();
    let cover_path = disc_dir.join("cover.jpg");
    std::fs::write(&cover_path, TINY_PNG).unwrap();

    // Forward LibrarySettings.sacd_area_preference through add_paths / scan.
    let worklist = app.db().default_worklist_id();
    let report = app
        .dispatch(
            "worklists.addPaths",
            json!({"worklistId": worklist, "paths": [iso_path]}),
        )
        .await
        .unwrap();
    assert_eq!(report["added"].as_i64(), Some(2));

    let mut rows = app
        .query_tracks(&LibraryQuery {
            worklist_id: Some(worklist),
            ..LibraryQuery::default()
        })
        .unwrap()
        .rows;
    rows.sort_by_key(|r| r.track_no);
    assert_eq!(rows.len(), 2);
    let track = &rows[0];
    assert_eq!(track.container, "sacd-iso");
    assert_eq!(track.sample_rate, Some(2_822_400));
    assert_eq!(track.bit_depth, Some(1));
    assert!(!track.writable);
    assert!(track.has_cover);
    assert!(track.cue_path.is_none());

    // Switching sacd_area_preference to ImportBoth and re-importing picks up the 5.1 area too.
    let mut lib_settings = app.get_settings().unwrap().library;
    lib_settings.sacd_area_preference = SacdAreaPreference::ImportBoth;
    app.set_settings(SettingsPatch {
        library: Some(Some(lib_settings)),
        ..SettingsPatch::default()
    })
    .unwrap();
    app.dispatch(
        "worklists.addPaths",
        json!({"worklistId": worklist, "paths": [iso_path]}),
    )
    .await
    .unwrap();
    let all_rows = app
        .query_tracks(&LibraryQuery {
            worklist_id: Some(worklist),
            ..LibraryQuery::default()
        })
        .unwrap()
        .rows;
    assert_eq!(all_rows.len(), 3);

    // 1. Cover resolution returns sibling disc-folder artwork.
    let cover = app
        .resolve_cover(track.id)
        .unwrap()
        .expect("SACD ISO resolves sibling cover.jpg");
    assert!(std::path::Path::new(&cover.file_path).is_file());

    // 2. PlaybackController plays the SACD virtual subtrack via ScarletBook.
    let playback = app.playback();
    let mut rx = playback.subscribe();
    playback.play_or_toggle_track(track.id, Some(LibraryQuery::default()));
    let playing = tokio::time::timeout(Duration::from_secs(5), async {
        rx.wait_for(|snap| {
            snap.committed
                && snap.player_state.status == PlayerStatus::Playing
                && snap.player_state.track_id == Some(track.id)
        })
        .await
        .unwrap()
        .clone()
    })
    .await
    .expect("SACD subtrack playing");
    let sp = playing
        .player_state
        .signal_path
        .expect("SACD playback must report signal_path");
    assert_eq!(sp.decoder_backend, DecoderBackendId::ScarletBook);
    playback.stop();

    // 3. Spectrogram analysis forwards VirtualSubtrackLocator for the SACD subtrack.
    let spec_data = app
        .analyze_spectrogram(
            track.id,
            1024,
            WindowKind::Hann,
            DecodeCancelToken::new(),
            |_| {},
        )
        .await
        .expect("SACD subtrack spectrogram");
    assert!(spec_data.columns() > 0);
    assert!(spec_data.stats().sample_rate > 0);

    // 4. Queued mastering transcode rejects invalid sample rates and succeeds on 88.2 kHz / 24-bit FLAC.
    assert_eq!(
        app.transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Flac,
            track_ids: vec![track.id],
            mastering: TranscodeMasteringOptions {
                target_sample_rate_hz: Some(12_345),
                ..TranscodeMasteringOptions::default()
            },
            ..EnqueueTranscodeInput::default()
        })
        .unwrap_err()
        .code,
        RpcErrorCode::InvalidArgument
    );

    let mut pb_settings = app.get_settings().unwrap().playback;
    pb_settings.encoder_preferences.flac_encoder = FlacEncoderPreference::PureRustFlacenc;
    app.set_settings(SettingsPatch {
        playback: Some(Some(pb_settings)),
        ..SettingsPatch::default()
    })
    .unwrap();

    let out_dir = test.dir.path().join("sacd_out");
    std::fs::create_dir_all(&out_dir).unwrap();
    let job_id = app
        .transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Flac,
            dest_dir: Some(out_dir.clone()),
            track_ids: vec![track.id],
            mastering: TranscodeMasteringOptions {
                target_sample_rate_hz: Some(88_200),
                target_bit_depth: Some(TranscodeTargetBitDepth::Int24),
                dither_mode: Some(DitherMode::Tpdf),
                dsd_pcm_gain_db: 6,
                bake_active_dsp: false,
            },
            ..EnqueueTranscodeInput::default()
        })
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let completed = loop {
        if let Some(job) = app
            .transcode_jobs_snapshot()
            .into_iter()
            .find(|job| job.job_id == job_id)
        {
            match job.phase {
                TranscodeJobPhase::Completed(res) => break res,
                TranscodeJobPhase::Failed(err) => panic!("SACD transcode failed: {err}"),
                TranscodeJobPhase::Cancelled => panic!("SACD transcode cancelled"),
                _ => {}
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "SACD transcode timed out"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(completed.completed, 1);
    let out_path = std::path::PathBuf::from(
        completed.outcomes[0]
            .output_path
            .as_deref()
            .expect("output path"),
    );
    assert!(out_path.is_file());
    let meta = read_audio_metadata(&out_path).unwrap();
    assert_eq!(meta.sample_rate, 88_200);
    assert_eq!(meta.bits_per_sample, 24);
    assert_eq!(
        meta.properties
            .get("TITLE")
            .and_then(|v| v.first())
            .map(String::as_str),
        Some("Opening Echo")
    );
    assert!(
        !meta.pictures.is_empty(),
        "transcoded FLAC should embed sibling cover.jpg"
    );

    app.dispose().await;
}

fn write_pcm24_wav(path: &std::path::Path, sample_rate: u32, samples_lr: &[[i32; 2]]) {
    let channels = 2_u16;
    let bits_per_sample = 24_u16;
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = sample_rate * u32::from(block_align);
    let data_len = (samples_lr.len() * usize::from(block_align)) as u32;

    let mut body = Vec::with_capacity(44 + data_len as usize);
    body.extend_from_slice(b"RIFF");
    body.extend_from_slice(&(36 + data_len).to_le_bytes());
    body.extend_from_slice(b"WAVE");
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16_u32.to_le_bytes());
    body.extend_from_slice(&1_u16.to_le_bytes());
    body.extend_from_slice(&channels.to_le_bytes());
    body.extend_from_slice(&sample_rate.to_le_bytes());
    body.extend_from_slice(&byte_rate.to_le_bytes());
    body.extend_from_slice(&block_align.to_le_bytes());
    body.extend_from_slice(&bits_per_sample.to_le_bytes());
    body.extend_from_slice(b"data");
    body.extend_from_slice(&data_len.to_le_bytes());
    for &[l, r] in samples_lr {
        let lb = l.to_le_bytes();
        let rb = r.to_le_bytes();
        body.extend_from_slice(&lb[..3]);
        body.extend_from_slice(&rb[..3]);
    }
    std::fs::write(path, body).expect("write 24-bit wav");
}

fn write_pcm16_wav(path: &std::path::Path, sample_rate: u32, samples_lr: &[[i16; 2]]) {
    let channels = 2_u16;
    let bits_per_sample = 16_u16;
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = sample_rate * u32::from(block_align);
    let data_len = (samples_lr.len() * usize::from(block_align)) as u32;

    let mut body = Vec::with_capacity(44 + data_len as usize);
    body.extend_from_slice(b"RIFF");
    body.extend_from_slice(&(36 + data_len).to_le_bytes());
    body.extend_from_slice(b"WAVE");
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16_u32.to_le_bytes());
    body.extend_from_slice(&1_u16.to_le_bytes());
    body.extend_from_slice(&channels.to_le_bytes());
    body.extend_from_slice(&sample_rate.to_le_bytes());
    body.extend_from_slice(&byte_rate.to_le_bytes());
    body.extend_from_slice(&block_align.to_le_bytes());
    body.extend_from_slice(&bits_per_sample.to_le_bytes());
    body.extend_from_slice(b"data");
    body.extend_from_slice(&data_len.to_le_bytes());
    for &[l, r] in samples_lr {
        body.extend_from_slice(&l.to_le_bytes());
        body.extend_from_slice(&r.to_le_bytes());
    }
    std::fs::write(path, body).expect("write 16-bit wav");
}

#[tokio::test]
async fn forensics_is_strictly_on_demand_and_never_auto_runs_on_scan_or_import() {
    use crate::ForensicsJobPhase;
    use rv_core::BackendEvent;

    let test = open_app();
    let app = &test.app;
    let worklist = app.db().default_worklist_id();

    // 1. scan_root must NEVER trigger auto-forensics.
    let root_dir = test.dir.path().join("library_root");
    std::fs::create_dir_all(&root_dir).unwrap();
    let root_wav = root_dir.join("root_track.wav");
    write_wav(&root_wav, 1_500);

    let scan_report = app
        .scan_root(&root_dir, Some(worklist), false)
        .await
        .unwrap();
    assert_eq!(scan_report.added, 1);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        app.forensics_jobs_snapshot().is_empty(),
        "scan_root must never queue background forensics"
    );

    // 2. Explicit import (worklists.addPaths) must ALSO never auto-queue forensics in v2.
    let import_dir = test.dir.path().join("explicit_imports");
    std::fs::create_dir_all(&import_dir).unwrap();
    let explicit_wav = import_dir.join("explicit_track.wav");
    write_wav(&explicit_wav, 1_500);

    let add_report = app
        .dispatch(
            "worklists.addPaths",
            json!({"worklistId": worklist, "paths": [explicit_wav]}),
        )
        .await
        .unwrap();
    assert_eq!(add_report["added"], 1);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        app.forensics_jobs_snapshot().is_empty(),
        "worklists.addPaths must never auto-queue forensics"
    );

    let rows_after = app
        .query_tracks(&rv_core::LibraryQuery {
            worklist_id: Some(worklist),
            ..rv_core::LibraryQuery::default()
        })
        .unwrap()
        .rows;
    let root_id = rows_after
        .iter()
        .find(|r| r.path.ends_with("root_track.wav"))
        .unwrap()
        .id;
    let explicit_id = rows_after
        .iter()
        .find(|r| r.path.ends_with("explicit_track.wav"))
        .unwrap()
        .id;
    assert!(
        app.get_track_forensics_batch(&[root_id, explicit_id])
            .unwrap()
            .is_empty()
    );

    // 3. On-demand `enqueue_forensics_audit` runs and emits ForensicsQueueChanged.
    let mut events = app.subscribe_events();
    let job_id = app
        .enqueue_forensics_audit(vec![explicit_id], false)
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let jobs = app.forensics_jobs_snapshot();
        if let Some(job) = jobs.iter().find(|j| j.job_id == job_id)
            && matches!(job.phase, ForensicsJobPhase::Completed(_))
        {
            assert!(!job.is_auto_import);
            assert_eq!(job.track_ids, vec![explicit_id]);
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "on-demand forensics job timed out: {:?}",
            app.forensics_jobs_snapshot()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut saw_forensics_event = false;
    while let Ok(ev) = events.try_recv() {
        if matches!(ev, BackendEvent::ForensicsQueueChanged(_)) {
            saw_forensics_event = true;
        }
    }
    assert!(saw_forensics_event);

    let batch = app
        .get_track_forensics_batch(&[root_id, explicit_id])
        .unwrap();
    assert!(!batch.contains_key(&root_id));
    assert!(batch.contains_key(&explicit_id));
    assert!(!app.quit_guard().has_active_media_jobs());

    app.dispose().await;
}

#[tokio::test]
async fn compare_track_masterings_ranks_verified_dr13_edition_above_padded_24bit_and_clipped_brickwall_transcode()
 {
    use rv_core::{
        DspChainNode, DspPreset, DspProcessorConfig, ForensicsVerdict, ParametricEqConfig,
        TranscodeMasteringOptions, TranscodePresetId,
    };

    let test = open_app();
    let app = &test.app;
    let worklist = app.db().default_worklist_id();
    let dir = test.dir.path().join("masterings");
    std::fs::create_dir_all(&dir).unwrap();

    // 1) Verified DR13 24-bit 48 kHz edition: wideband multi-sine + low-level 24-bit dither + high crest dynamics.
    let verified_path = dir.join("01_verified_dr13.wav");
    {
        let sr = 48_000_usize;
        let frames = sr * 7; // > 2 x 3s DR blocks
        let mut samples = Vec::with_capacity(frames);
        let mut rng = 0x1234_5678_9abc_def0_u64;
        for i in 0..frames {
            let t = i as f64 / sr as f64;
            // Create strong dynamic contrast inside each 3s block: sparse loud peaks (crest ~13-14 dB).
            let phase_in_sec = i % (sr / 4);
            let env = if phase_in_sec < sr / 25 { 0.88 } else { 0.09 };
            let sig = env
                * (0.45 * (t * 440.0 * std::f64::consts::TAU).sin()
                    + 0.25 * (t * 3_500.0 * std::f64::consts::TAU).sin()
                    + 0.15 * (t * 11_000.0 * std::f64::consts::TAU).sin()
                    + 0.10 * (t * 17_500.0 * std::f64::consts::TAU).sin()
                    + 0.08 * (t * 21_000.0 * std::f64::consts::TAU).sin());
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let dither = (((rng >> 40) as f64 / 16_777_216.0) - 0.5) * 0.002;
            let q = ((sig + dither).clamp(-0.99, 0.99) * 8_388_607.0).round() as i32;
            samples.push([q, q]);
        }
        write_pcm24_wav(&verified_path, 48_000, &samples);
    }

    // 2) Padded 24-bit edition: wideband 16-bit signal zero-padded in bottom 8 LSBs.
    let padded_path = dir.join("02_padded_24bit.wav");
    {
        let sr = 48_000_usize;
        let frames = sr * 4;
        let mut samples = Vec::with_capacity(frames);
        let mut rng = 0xfeed_face_cafe_beef_u64;
        for i in 0..frames {
            let t = i as f64 / sr as f64;
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let noise = (((rng >> 40) as f64 / 16_777_216.0) - 0.5) * 0.04;
            let sig = 0.25 * (t * 440.0 * std::f64::consts::TAU).sin()
                + 0.15 * (t * 6_000.0 * std::f64::consts::TAU).sin()
                + 0.10 * (t * 17_000.0 * std::f64::consts::TAU).sin()
                + 0.08 * (t * 21_500.0 * std::f64::consts::TAU).sin()
                + noise;
            let s16 = (sig.clamp(-0.99, 0.99) * 32_767.0).round() as i32;
            let padded = s16 << 8;
            samples.push([padded, padded]);
        }
        write_pcm24_wav(&padded_path, 48_000, &samples);
    }

    // 3) Clipped brickwall transcode: 16-bit 44.1 kHz, brickwall-compressed + zero energy >= 16 kHz.
    let clipped_path = dir.join("03_clipped_brickwall.wav");
    {
        let sr = 44_100_usize;
        let frames = sr * 4;
        let mut samples = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = i as f64 / sr as f64;
            let sig = if i < 4_000 {
                // Hard-clipped low-frequency burst (hits +/-32767 without intermodulating HF tones).
                (1.4 * (t * 440.0 * std::f64::consts::TAU).sin()).clamp(-1.0, 1.0)
            } else {
                // Brickwall-limited constant level (low DR) + energy up to 15.7 kHz, sharp cutoff >= 16 kHz.
                0.70 * (1.8 * (t * 440.0 * std::f64::consts::TAU).sin()).clamp(-1.0, 1.0)
                    + 0.14 * (t * 15_300.0 * std::f64::consts::TAU).sin()
                    + 0.14 * (t * 15_700.0 * std::f64::consts::TAU).sin()
            };
            let s16 = (sig.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
            samples.push([s16, s16]);
        }
        write_pcm16_wav(&clipped_path, 44_100, &samples);
    }

    app.dispatch(
        "worklists.addPaths",
        json!({
            "worklistId": worklist,
            "paths": [clipped_path, padded_path, verified_path]
        }),
    )
    .await
    .unwrap();

    let rows = app
        .query_tracks(&rv_core::LibraryQuery {
            worklist_id: Some(worklist),
            ..rv_core::LibraryQuery::default()
        })
        .unwrap()
        .rows;
    let id_for = |suffix: &str| rows.iter().find(|r| r.path.ends_with(suffix)).unwrap().id;
    let id_verified = id_for("01_verified_dr13.wav");
    let id_padded = id_for("02_padded_24bit.wav");
    let id_clipped = id_for("03_clipped_brickwall.wav");

    // Invoke real AI tools backed by AppMediaOps!
    let media_ops = Arc::new(crate::AppMediaOps {
        db: app.db().clone(),
        data_dir: app.data_dir().to_path_buf(),
        cover_cache: app.cover_cache().clone(),
        playback_cache: app.playback_cache().clone(),
        emit: Arc::new(|_| {}),
        operations: Arc::new(crate::media_ops::MediaOperations::new(
            app.telemetry().clone(),
            app.taglib_executor(),
        )),
        player: app.audio_player().clone(),
        app_weak: Arc::new(std::sync::OnceLock::new()),
    });
    let tools = rv_ai::create_library_tools(rv_ai::LibraryToolsDeps {
        db: app.db().clone(),
        default_worklist_id: Some(worklist),
        media: media_ops,
        emit: Arc::new(|_| {}),
        on_edit: Arc::new(|_| {}),
    });

    let cmp_tool = tools
        .iter()
        .find(|t| t.name().as_str() == rv_ai::tool_name::COMPARE_TRACK_MASTERINGS)
        .unwrap();
    let cmp_out = cmp_tool
        .run(json!({"trackIds": [id_clipped, id_padded, id_verified]}))
        .await
        .unwrap();
    let cmp_json = cmp_out.as_json().unwrap();
    assert_eq!(cmp_json["recommendedTrackId"], id_verified);
    let ranked = cmp_json["ranked"].as_array().unwrap();
    assert_eq!(ranked[0]["trackId"], id_verified);
    assert_eq!(ranked[1]["trackId"], id_padded);
    assert_eq!(ranked[2]["trackId"], id_clipped);

    // Also verify cached SQLite verdicts & DR14 + AudioTrackSource.integrated_lufs wiring.
    let cached = app
        .get_track_forensics_batch(&[id_verified, id_padded, id_clipped])
        .unwrap();
    assert_eq!(
        cached[&id_verified].verdict,
        ForensicsVerdict::VerifiedLossless
    );
    assert!(
        cached[&id_verified].official_dr.unwrap_or(0) >= 10,
        "expected dynamic DR >= 10, got {:?}",
        cached[&id_verified].official_dr
    );
    assert_eq!(cached[&id_padded].verdict, ForensicsVerdict::PaddedBitDepth);
    assert_eq!(cached[&id_padded].zero_lsb_count, 8);
    assert_eq!(
        cached[&id_clipped].verdict,
        ForensicsVerdict::SuspectLossyTranscode
    );

    // Check overview & AutoEQ import + DSP bake transcode forwarding!
    let overview = app.worklist_forensics_overview(Some(worklist)).unwrap();
    assert_eq!(overview.analyzed_count, 3);
    assert_eq!(overview.verified_count, 1);
    assert_eq!(overview.padded_bits_count, 1);
    assert_eq!(overview.suspect_transcode_count, 1);

    // Test AI apply_dsp_preset through AppService::apply_ai_dsp_preset + baked DSP transcode!
    let ai_peq = ParametricEqConfig {
        preamp_db: 0.0,
        auto_preamp: true,
        bands: vec![rv_core::PeqBandConfig {
            enabled: true,
            kind: rv_core::PeqFilterKind::LowShelf,
            freq_hz: 105.0,
            gain_db: 9.0,
            q: 0.707,
            channel: rv_core::PeqChannelTarget::StereoLinked,
        }],
        ..ParametricEqConfig::default()
    };
    let next_ai = DspPreset {
        id: "ai-vocal".to_owned(),
        name: "AI Vocal".to_owned(),
        nodes: vec![DspChainNode {
            id: "ai-peq".to_owned(),
            enabled: true,
            processor: DspProcessorConfig::ParametricEq(ai_peq),
        }],
    };
    let after_ai = app.apply_ai_dsp_preset(next_ai, true).unwrap();
    assert!(after_ai.enabled);
    assert_eq!(after_ai.selected_preset_id.as_deref(), Some("ai-vocal"));
    match &after_ai.nodes[0].processor {
        DspProcessorConfig::ParametricEq(cfg) => assert!(cfg.preamp_db <= -9.0),
        other => panic!("expected ParametricEq, got {other:?}"),
    }

    // Bake active DSP in queued transcode works without error.
    let bake_dir = dir.join("baked_out");
    std::fs::create_dir_all(&bake_dir).unwrap();
    let job_id = app
        .transcode_enqueue(crate::EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Wav,
            dest_dir: Some(bake_dir),
            track_ids: vec![id_verified],
            mastering: TranscodeMasteringOptions {
                bake_active_dsp: true,
                ..TranscodeMasteringOptions::default()
            },
            ..crate::EnqueueTranscodeInput::default()
        })
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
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
                crate::TranscodeJobPhase::Failed(err) => panic!("baked transcode failed: {err}"),
                _ => {}
            }
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    app.dispose().await;
}
