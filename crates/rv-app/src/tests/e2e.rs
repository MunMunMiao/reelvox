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
                "kind":"openai-compatible","name":"Cancel mock","baseUrl":provider.base,
                "defaultModel":"gpt-4o-mini"
            }),
        )
        .await
        .unwrap();
    let conversation = test
        .app
        .dispatch(
            "agent.conversationCreate",
            json!({"providerId":provider["id"]}),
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
    assert!(!rv_audio::is_native_rodio_format(
        &track.container,
        &track.codec,
        track.cue_start_ms,
        track.cue_end_ms,
    ));
    let player = test.app.audio_player();
    let source = AudioTrackSource::from_track_row(&track);
    assert!(!player.load_and_play(source.clone(), false));
    assert_eq!(player.state().status, rv_audio::PlayerStatus::Error);
    assert!(
        player
            .state()
            .error_message
            .unwrap()
            .contains("fallback is disabled")
    );
    assert!(player.load_and_play(source, true));
    assert!(player.state().is_transcoded);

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
    let path = test.dir.path().join("song.wav");
    write_wav(&path, 700);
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
            json!({"playback":{"volume":1,"transcodeFallback":true,"cacheLimitBytes":65536}}),
        )
        .await
        .unwrap();
    assert!(test.app.audio_player().load_track(source, true));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let cache = test
            .app
            .dispatch("playback.cacheStatus", json!({}))
            .await
            .unwrap();
        if cache["files"] == 1 {
            assert_eq!(cache["limitBytes"], 65_536);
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
                "baseUrl": format!("{}/v1", server.base),
                "defaultModel": "gpt-4o-mini",
                "apiKey": "sk-test-key-1234",
                "options": {"api": "chat-completions"}
            }),
        )
        .await
        .unwrap();
    app.dispatch("providers.testConnection", json!({"id": provider["id"]}))
        .await
        .unwrap();
    let models = app
        .dispatch("providers.listModels", json!({"id": provider["id"]}))
        .await
        .unwrap();
    assert!(
        models
            .as_array()
            .unwrap()
            .iter()
            .any(|model| model == "gpt-4o-mini")
    );
    let conversation = app
        .dispatch(
            "agent.conversationCreate",
            json!({"providerId": provider["id"], "title": "Edit"}),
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
    assert!(app.audio_player().load_and_play(source, true));
    app.audio_player().stop();

    let skill_src = test.dir.path().join("demo-skill-src");
    std::fs::create_dir_all(&skill_src).unwrap();
    std::fs::write(
        skill_src.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: A demo skill for tests.\n---\n\n# Demo\n",
    )
    .unwrap();
    app.dispatch("skills.list", json!({})).await.unwrap();
    app.dispatch("skills.get", json!({"name": "album-cleanup"}))
        .await
        .unwrap();
    app.dispatch(
        "skills.install",
        json!({"sourcePath": skill_src, "overwrite": true}),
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
            worklist_id: None,
            track_ids: vec![ids[0], ids[1]],
        })
        .unwrap();
    let job2 = app
        .transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Flac,
            dest_dir: Some(out_dir.clone()),
            worklist_id: None,
            track_ids: vec![ids[2]],
        })
        .unwrap();
    let job3 = app
        .transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Flac,
            dest_dir: Some(out_dir.clone()),
            worklist_id: None,
            track_ids: vec![ids[0]],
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
            worklist_id: None,
            track_ids: vec![long_id, ids[0], ids[1]],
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
