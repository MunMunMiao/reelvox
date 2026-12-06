use std::collections::BTreeSet;

use rv_core::{RPC_METHODS, RpcErrorCode};
use serde_json::{Value, json};

use super::support::{
    TINY_PNG, base64, convert, http_json, mcp_json, open_app, serve_loopback, write_wav,
};
use crate::AppService;

async fn call(
    app: &AppService,
    seen: &mut BTreeSet<&'static str>,
    method: &'static str,
    params: Value,
) -> Value {
    seen.insert(method);
    // Box dispatch so cover_library, cover_edits, and cover_shell_and_ai do not
    // inline its state machine at every await.
    match Box::pin(app.dispatch(method, params)).await {
        Ok(value) => value,
        Err(error) => panic!("{method} failed: {error}"),
    }
}

#[test]
fn removed_dedupe_organize_methods_are_unknown() {
    for m in [
        "worklists.findDuplicates",
        "organize.preview",
        "organize.apply",
    ] {
        assert!(!RPC_METHODS.contains(&m), "{m} must be gone");
    }
}

#[tokio::test]
async fn removed_dedupe_organize_methods_are_rejected_by_dispatch() {
    let test = open_app();
    let error = test
        .app
        .dispatch("organize.preview", json!({}))
        .await
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    assert_eq!(error.message, "Unknown RPC method: organize.preview");
}

#[tokio::test]
async fn dispatches_every_rpc_method() {
    assert_eq!(RPC_METHODS.len(), 89);
    // The full dispatch sequence is split so each async state machine stays small.
    let test = open_app();
    let music = test.dir.path().join("music");
    std::fs::create_dir_all(&music).unwrap();
    let wav = music.join("seed.wav");
    write_wav(&wav, 400);
    convert(&wav, &music.join("track.flac"), &["-c:a", "flac"]);
    let transcoded = test.dir.path().join("transcoded");
    std::fs::create_dir_all(&transcoded).unwrap();
    let skill_src = test.dir.path().join("demo-skill-src");
    std::fs::create_dir_all(&skill_src).unwrap();
    std::fs::write(
        skill_src.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: A demo skill for tests.\n---\n\n# Demo\n",
    )
    .unwrap();

    let server = serve_loopback(|method, path, body| {
        if path.ends_with("/models") {
            return http_json(200, r#"{"data":[{"id":"gpt-4o-mini"}]}"#);
        }
        if method == "DELETE" {
            return http_json(200, "");
        }
        let value: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let method_name = value.get("method").and_then(Value::as_str).unwrap_or("");
        let id = value.get("id").cloned().unwrap_or(Value::Null);
        if method_name == "notifications/initialized" || id.is_null() {
            return "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into();
        }
        let result = if method_name == "initialize" {
            json!({
                "protocolVersion": value.pointer("/params/protocolVersion").and_then(Value::as_str).unwrap_or("2025-03-26"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "loop", "version": "1"}
            })
        } else if method_name == "tools/list" {
            json!({"tools": [{
                "name": "ping",
                "description": "pong",
                "inputSchema": {"type": "object", "properties": {}}
            }]})
        } else {
            json!({"content": [{"type": "text", "text": "pong"}], "isError": false})
        };
        mcp_json(&json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string())
    })
    .await;

    let mut seen = BTreeSet::new();
    let app = &test.app;
    let (default_id, track_id) = cover_library(app, &mut seen, &music).await;
    cover_edits(app, &mut seen, default_id, track_id, &transcoded).await;
    cover_shell_and_ai(
        app,
        &mut seen,
        default_id,
        track_id,
        &server.base,
        &skill_src,
    )
    .await;

    let missing = RPC_METHODS
        .iter()
        .copied()
        .filter(|method| !seen.contains(method))
        .collect::<Vec<_>>();
    assert!(missing.is_empty(), "missing methods: {missing:?}");
}

async fn cover_library(
    app: &AppService,
    seen: &mut BTreeSet<&'static str>,
    music: &std::path::Path,
) -> (i64, i64) {
    let lists = call(app, seen, "worklists.list", json!({})).await;
    let default_id = lists[0]["id"].as_i64().unwrap();
    call(
        app,
        seen,
        "worklists.addPaths",
        json!({"worklistId": default_id, "paths": [music]}),
    )
    .await;
    let page = call(
        app,
        seen,
        "library.query",
        json!({
            "worklistId": default_id,
            "limit": 50,
            "sort": {"field": "title", "dir": "asc"},
            "thenBy": [{"field": "artist", "dir": "desc"}],
            "filters": {"hasCover": false}
        }),
    )
    .await;
    let track_id = page["rows"][0]["id"].as_i64().expect("imported track");
    call(
        app,
        seen,
        "library.counts",
        json!({"worklistId": default_id}),
    )
    .await;
    call(
        app,
        seen,
        "library.overview",
        json!({"worklistId": default_id}),
    )
    .await;
    call(
        app,
        seen,
        "library.listValues",
        json!({"field": "artist", "worklistId": default_id}),
    )
    .await;
    call(
        app,
        seen,
        "library.listAlbums",
        json!({"worklistId": default_id}),
    )
    .await;
    call(
        app,
        seen,
        "library.listArtists",
        json!({"worklistId": default_id}),
    )
    .await;
    call(app, seen, "library.tracksGet", json!({"ids": [track_id]})).await;
    call(app, seen, "library.trackReveal", json!({"id": track_id})).await;
    call(
        app,
        seen,
        "library.trackWorklists",
        json!({"trackId": track_id}),
    )
    .await;
    call(app, seen, "library.rootsList", json!({})).await;

    let created = call(app, seen, "worklists.create", json!({"name": "Mix"})).await;
    let mix_id = created["id"].as_i64().unwrap();
    call(
        app,
        seen,
        "worklists.rename",
        json!({"worklistId": mix_id, "name": "Mix 2"}),
    )
    .await;
    let listed = call(app, seen, "worklists.list", json!({})).await;
    let ordered = listed
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["id"].as_i64())
        .collect::<Vec<_>>();
    call(
        app,
        seen,
        "worklists.reorder",
        json!({"orderedIds": ordered}),
    )
    .await;
    let duplicated = call(
        app,
        seen,
        "worklists.duplicate",
        json!({"worklistId": default_id, "name": "Copy"}),
    )
    .await;
    let copy_id = duplicated["id"].as_i64().unwrap();
    call(
        app,
        seen,
        "worklists.addTracks",
        json!({"worklistId": mix_id, "trackIds": [track_id]}),
    )
    .await;
    call(
        app,
        seen,
        "worklists.moveTracks",
        json!({"fromWorklistId": mix_id, "toWorklistId": copy_id, "trackIds": [track_id]}),
    )
    .await;
    call(
        app,
        seen,
        "worklists.reorderTracks",
        json!({"worklistId": copy_id, "orderedTrackIds": [track_id]}),
    )
    .await;
    call(
        app,
        seen,
        "worklists.selectionSummary",
        json!({"worklistId": default_id, "trackIds": [track_id]}),
    )
    .await;
    call(
        app,
        seen,
        "worklists.removeTracks",
        json!({"worklistId": copy_id, "trackIds": [track_id]}),
    )
    .await;
    call(app, seen, "worklists.clear", json!({"worklistId": copy_id})).await;
    call(
        app,
        seen,
        "worklists.delete",
        json!({"worklistId": copy_id}),
    )
    .await;
    (default_id, track_id)
}

async fn cover_edits(
    app: &AppService,
    seen: &mut BTreeSet<&'static str>,
    default_id: i64,
    track_id: i64,
    transcoded: &std::path::Path,
) {
    let edited = call(
        app,
        seen,
        "edit.updateTags",
        json!({
            "summary": "retitle",
            "edits": [{
                "trackId": track_id,
                "fields": {"TITLE": {"kind": "set", "values": ["Hello"]}}
            }]
        }),
    )
    .await;
    let batch_id = edited["batchId"].as_i64().unwrap();
    call(
        app,
        seen,
        "edit.setCover",
        json!({
            "summary": "cover",
            "trackIds": [track_id],
            "cover": {"kind": "set_base64", "base64": base64(TINY_PNG)}
        }),
    )
    .await;
    call(app, seen, "edit.batchDiff", json!({"batchId": batch_id})).await;
    call(app, seen, "edit.undoBatch", json!({"batchId": batch_id})).await;
    let batch_body = json!({
        "worklistId": default_id,
        "trackIds": [track_id],
        "fields": {"TITLE": {"kind": "set", "values": ["Batch"]}},
        "rules": []
    });
    call(app, seen, "edit.batchPreview", batch_body.clone()).await;
    call(app, seen, "edit.batchApply", batch_body).await;

    call(
        app,
        seen,
        "playback.playableInfo",
        json!({"trackId": track_id}),
    )
    .await;
    call(app, seen, "playback.cacheStatus", json!({})).await;
    call(app, seen, "playback.cacheClear", json!({})).await;
    call(
        app,
        seen,
        "media.resolveCover",
        json!({"trackId": track_id}),
    )
    .await;
    call(
        app,
        seen,
        "media.resolveAudio",
        json!({"trackId": track_id}),
    )
    .await;
    call(app, seen, "transcode.presetsList", json!({})).await;
    call(
        app,
        seen,
        "transcode.start",
        json!({
            "worklistId": default_id,
            "trackIds": [track_id],
            "presetId": "mp3-cbr-320",
            "destDir": transcoded
        }),
    )
    .await;
    call(
        app,
        seen,
        "library.rootRemove",
        json!({"path": std::env::temp_dir().join("rv-app-not-a-root")}),
    )
    .await;
}

async fn cover_shell_and_ai(
    app: &AppService,
    seen: &mut BTreeSet<&'static str>,
    default_id: i64,
    track_id: i64,
    server_base: &str,
    skill_src: &std::path::Path,
) {
    call(app, seen, "settings.get", json!({})).await;
    call(app, seen, "settings.set", json!({"locale": "zh-Hans"})).await;
    call(app, seen, "settings.reset", json!({"keys": ["locale"]})).await;
    call(app, seen, "app.info", json!({})).await;
    call(app, seen, "app.revealDataDir", json!({})).await;
    call(
        app,
        seen,
        "app.logFrontend",
        json!({"level": "info", "source": "ui", "message": "hello", "detail": null}),
    )
    .await;
    call(app, seen, "app.logsStatus", json!({})).await;
    call(app, seen, "app.revealLogsDir", json!({})).await;
    call(app, seen, "app.exportDiagnostics", json!({})).await;
    call(app, seen, "app.setQuitGuard", json!({"active": true})).await;
    call(app, seen, "app.quitAck", json!({"requestId": "missing"})).await;
    call(
        app,
        seen,
        "app.confirmQuit",
        json!({"requestId": "missing", "allow": false}),
    )
    .await;

    call(
        app,
        seen,
        "windows.openPopout",
        json!({"windowId": "pop", "kind": "tab", "originDock": "right", "title": "Chat"}),
    )
    .await;
    call(app, seen, "windows.dockBack", json!({"windowId": "pop"})).await;
    call(app, seen, "windows.closePopout", json!({"windowId": "pop"})).await;
    call(
        app,
        seen,
        "windows.syncWorkspace",
        json!({"workspace": rv_core::WorkspaceState::default(), "senderWindowId": "main"}),
    )
    .await;
    call(
        app,
        seen,
        "windows.openImageViewer",
        json!({"src": "rv-media://cover/1", "title": "Cover"}),
    )
    .await;
    call(app, seen, "windows.closeImageViewer", json!({})).await;
    call(
        app,
        seen,
        "windows.locateTrack",
        json!({"trackId": track_id, "worklistId": default_id}),
    )
    .await;

    let provider = call(
        app,
        seen,
        "providers.create",
        json!({
            "kind": "openai",
            "name": "Local",
            "baseUrl": format!("{server_base}/v1"),
            "defaultModel": "gpt-4o-mini",
            "apiKey": "sk-test-key-1234",
            "options": {"api": "chat-completions"}
        }),
    )
    .await;
    let provider_id = provider["id"].as_i64().unwrap();
    call(app, seen, "providers.list", json!({})).await;
    call(
        app,
        seen,
        "providers.update",
        json!({"id": provider_id, "name": "Local 2"}),
    )
    .await;
    call(
        app,
        seen,
        "providers.setApiKey",
        json!({"id": provider_id, "apiKey": "sk-test-key-5678"}),
    )
    .await;
    call(
        app,
        seen,
        "providers.testConnection",
        json!({"id": provider_id}),
    )
    .await;
    call(
        app,
        seen,
        "providers.listModels",
        json!({"id": provider_id}),
    )
    .await;
    call(
        app,
        seen,
        "providers.setDefault",
        json!({"id": provider_id}),
    )
    .await;

    let conversation = call(
        app,
        seen,
        "agent.conversationCreate",
        json!({"providerId": provider_id, "model": "gpt-4o-mini", "title": "Chat"}),
    )
    .await;
    let conversation_id = conversation["id"].as_i64().unwrap();
    call(app, seen, "agent.conversationsList", json!({})).await;
    call(
        app,
        seen,
        "agent.conversationRename",
        json!({"conversationId": conversation_id, "title": "Renamed"}),
    )
    .await;
    call(
        app,
        seen,
        "agent.messagesList",
        json!({"conversationId": conversation_id, "limit": 20}),
    )
    .await;
    call(
        app,
        seen,
        "agent.compact",
        json!({"conversationId": conversation_id}),
    )
    .await;
    call(app, seen, "agent.status", json!({})).await;
    call(
        app,
        seen,
        "agent.cancel",
        json!({"conversationId": conversation_id}),
    )
    .await;
    call(
        app,
        seen,
        "agent.conversationDelete",
        json!({"conversationId": conversation_id}),
    )
    .await;
    call(
        app,
        seen,
        "providers.clearApiKey",
        json!({"id": provider_id}),
    )
    .await;
    call(app, seen, "providers.delete", json!({"id": provider_id})).await;

    call(app, seen, "skills.list", json!({})).await;
    call(app, seen, "skills.get", json!({"name": "album-cleanup"})).await;
    call(
        app,
        seen,
        "skills.install",
        json!({"sourcePath": skill_src, "overwrite": true}),
    )
    .await;
    call(
        app,
        seen,
        "skills.setEnabled",
        json!({"name": "demo-skill", "enabled": false}),
    )
    .await;
    call(app, seen, "skills.remove", json!({"name": "demo-skill"})).await;

    let mcp = call(
        app,
        seen,
        "mcp.create",
        json!({"name": "Docs", "url": format!("{server_base}/mcp"), "authKind": "none"}),
    )
    .await;
    let mcp_id = mcp["id"].as_i64().unwrap();
    call(
        app,
        seen,
        "mcp.update",
        json!({"id": mcp_id, "name": "Docs 2"}),
    )
    .await;
    call(
        app,
        seen,
        "mcp.setSecret",
        json!({"id": mcp_id, "token": "token-1"}),
    )
    .await;
    call(app, seen, "mcp.connect", json!({"id": mcp_id})).await;
    call(app, seen, "mcp.statuses", json!({})).await;
    call(app, seen, "mcp.tools", json!({"id": mcp_id})).await;
    call(app, seen, "mcp.disconnect", json!({"id": mcp_id})).await;
    call(app, seen, "mcp.list", json!({})).await;
    let oauth = call(
        app,
        seen,
        "mcp.create",
        json!({"name": "Oauth", "url": format!("{server_base}/mcp"), "authKind": "oauth"}),
    )
    .await;
    let oauth_id = oauth["id"].as_i64().unwrap();
    call(app, seen, "mcp.oauthStart", json!({"id": oauth_id})).await;
    call(app, seen, "mcp.oauthCancel", json!({"id": oauth_id})).await;
    call(app, seen, "mcp.delete", json!({"id": oauth_id})).await;
    call(app, seen, "mcp.delete", json!({"id": mcp_id})).await;
}
