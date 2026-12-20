use std::io;

use rv_audio::{AudioCacheError, AudioDecodeError, AudioDecodeErrorCode};
use rv_core::{BatchEditRequest, LibraryFilters, LibraryQuery, RpcErrorCode, RpcErrorPayload};
use rv_db::{DatabaseError, DatabaseErrorCode};
use rv_media::{EditError, EditErrorCode, MediaProbeError, ScanError, TranscodeError};
use rv_secrets::{DiagnosticsError, KeyringError};
use rv_taglib::{TaglibError, TaglibErrorKind};
use serde_json::json;

use crate::{AppError, map_domain_error_to_rpc, redact_rpc_payload};

use super::support::open_app;

fn code_of(error: impl Into<AppError>) -> RpcErrorCode {
    map_domain_error_to_rpc(error).code
}

#[test]
fn worker_failures_match_the_frozen_rpc_contract() {
    for (kind, expected) in [
        (TaglibErrorKind::Crashed, RpcErrorCode::WriteFailed),
        (TaglibErrorKind::Timeout, RpcErrorCode::Timeout),
    ] {
        assert_eq!(
            code_of(TaglibError {
                kind,
                message: "worker".into()
            }),
            expected
        );
    }
    for (code, expected) in [
        (EditErrorCode::Corrupt, RpcErrorCode::WriteFailed),
        (EditErrorCode::Timeout, RpcErrorCode::Timeout),
    ] {
        assert_eq!(code_of(EditError::new(code, "worker")), expected);
    }
    for (code, expected) in [
        (AudioDecodeErrorCode::Crashed, RpcErrorCode::Internal),
        (AudioDecodeErrorCode::Timeout, RpcErrorCode::Timeout),
    ] {
        assert_eq!(code_of(AudioDecodeError::new(code, "worker")), expected);
    }
}

#[test]
fn maps_every_domain_error_and_redacts_payloads() {
    assert_eq!(
        code_of(DatabaseError::new(DatabaseErrorCode::InvalidInput, "bad")),
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(
        code_of(DatabaseError::not_found("missing")),
        RpcErrorCode::NotFound
    );
    assert_eq!(
        code_of(DatabaseError::constraint("unique")),
        RpcErrorCode::Conflict
    );
    assert_eq!(
        code_of(DatabaseError::io("disk")),
        RpcErrorCode::DatabaseError
    );

    assert_eq!(
        code_of(EditError::invalid_input("cover bytes are corrupt")),
        RpcErrorCode::CoverInvalid
    );
    assert_eq!(
        code_of(EditError::invalid_input("title is empty")),
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(
        code_of(EditError::not_found("gone")),
        RpcErrorCode::NotFound
    );
    assert_eq!(
        code_of(EditError::permission("denied")),
        RpcErrorCode::PermissionDenied
    );
    assert_eq!(code_of(EditError::io("disk")), RpcErrorCode::IoError);
    assert_eq!(
        code_of(EditError::unsupported("nope")),
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(
        code_of(EditError::already_undone("done")),
        RpcErrorCode::Conflict
    );

    assert_eq!(
        code_of(TranscodeError::invalid_input("bad")),
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(code_of(TranscodeError::io("disk")), RpcErrorCode::IoError);
    assert_eq!(
        code_of(TranscodeError::failed("boom")),
        RpcErrorCode::IoError
    );
    assert_eq!(
        code_of(TranscodeError::cancelled("stop")),
        RpcErrorCode::Cancelled
    );

    assert_eq!(code_of(MediaProbeError::io("disk")), RpcErrorCode::IoError);
    assert_eq!(
        code_of(MediaProbeError::corrupt("bad")),
        RpcErrorCode::UnplayableFormat
    );
    assert_eq!(
        code_of(MediaProbeError::internal("oops")),
        RpcErrorCode::Internal
    );

    assert_eq!(
        code_of(ScanError::Database(DatabaseError::not_found("row"))),
        RpcErrorCode::NotFound
    );

    assert_eq!(
        code_of(AudioDecodeError::new(
            AudioDecodeErrorCode::InvalidInput,
            "bad"
        )),
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(
        code_of(AudioDecodeError::new(AudioDecodeErrorCode::Io, "disk")),
        RpcErrorCode::MediaUnavailable
    );
    assert_eq!(
        code_of(AudioDecodeError::new(AudioDecodeErrorCode::Decode, "bad")),
        RpcErrorCode::UnplayableFormat
    );
    assert_eq!(
        code_of(AudioDecodeError::new(
            AudioDecodeErrorCode::Cancelled,
            "stop"
        )),
        RpcErrorCode::Cancelled
    );

    assert_eq!(
        code_of(AudioCacheError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            "miss"
        ))),
        RpcErrorCode::NotFound
    );
    assert_eq!(
        code_of(AudioCacheError::Io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "no"
        ))),
        RpcErrorCode::PermissionDenied
    );
    assert_eq!(
        code_of(AudioCacheError::Io(io::Error::other("disk"))),
        RpcErrorCode::IoError
    );
    assert_eq!(
        code_of(AudioCacheError::Metadata("meta".into())),
        RpcErrorCode::Internal
    );
    assert_eq!(
        code_of(AudioCacheError::InvalidMetadata("meta".into())),
        RpcErrorCode::Internal
    );

    for (kind, expected) in [
        (TaglibErrorKind::InvalidInput, RpcErrorCode::InvalidArgument),
        (TaglibErrorKind::Unsupported, RpcErrorCode::InvalidArgument),
        (TaglibErrorKind::Io, RpcErrorCode::IoError),
        (TaglibErrorKind::Corrupt, RpcErrorCode::WriteFailed),
        (TaglibErrorKind::Save, RpcErrorCode::WriteFailed),
        (TaglibErrorKind::Internal, RpcErrorCode::Internal),
    ] {
        assert_eq!(
            code_of(TaglibError {
                kind,
                message: "tag".into(),
            }),
            expected
        );
    }

    assert_eq!(
        code_of(KeyringError::keyring("locked")),
        RpcErrorCode::KeyringError
    );
    assert_eq!(
        code_of(KeyringError::secret_missing("absent")),
        RpcErrorCode::SecretMissing
    );
    assert_eq!(
        code_of(KeyringError::invalid_argument("bad")),
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(
        code_of(DiagnosticsError::Io(io::Error::other("zip"))),
        RpcErrorCode::IoError
    );
    assert_eq!(
        code_of(rv_ai::ServiceError::new(
            RpcErrorCode::SkillInvalid,
            "bad skill"
        )),
        RpcErrorCode::SkillInvalid
    );
    assert_eq!(
        code_of(rv_ai::ServiceError::new(
            RpcErrorCode::McpConnectFailed,
            "connect"
        )),
        RpcErrorCode::McpConnectFailed
    );

    let json_error = serde_json::from_str::<i64>("nope").unwrap_err();
    assert_eq!(code_of(json_error), RpcErrorCode::InvalidArgument);
    assert_eq!(
        code_of(io::Error::new(
            io::ErrorKind::NotFound,
            "missing Bearer abc.def-token"
        )),
        RpcErrorCode::NotFound
    );
    assert_eq!(
        code_of(io::Error::new(io::ErrorKind::PermissionDenied, "no")),
        RpcErrorCode::PermissionDenied
    );
    assert_eq!(code_of(io::Error::other("disk")), RpcErrorCode::IoError);

    let redacted = map_domain_error_to_rpc(io::Error::new(
        io::ErrorKind::NotFound,
        "missing Bearer abc.def-token and sk-1234567890abcdef",
    ));
    assert!(!redacted.message.contains("abc.def-token"));
    assert!(redacted.message.contains("[REDACTED]"));
    let again = redact_rpc_payload(RpcErrorPayload::new(
        RpcErrorCode::Internal,
        "x-api-key=super-secret",
        Some("https://example.test/cb?token=abcdef".into()),
    ));
    assert!(again.message.contains("x-api-key=[REDACTED]"));
    assert!(again.detail.unwrap().contains("token=[REDACTED]"));
}

#[tokio::test]
async fn rpc_distinguishes_omitted_nullable_and_safe_integer_fields() {
    let test = open_app();
    for (method, params) in [
        ("library.query", json!({"filters": {"hasCover": null}})),
        (
            "library.query",
            json!({"worklistId": 9_007_199_254_740_992_i64}),
        ),
        (
            "library.query",
            json!({"offset": 9_007_199_254_740_992_i64}),
        ),
        (
            "library.query",
            json!({"filters":{"minYear":-9_007_199_254_740_992_i64}}),
        ),
        (
            "worklists.create",
            json!({"name":"Do not create", "insertAt":null}),
        ),
        (
            "worklists.addPaths",
            json!({"worklistId":1,"paths":["a"],"full":null}),
        ),
        ("settings.set", json!({"playback":{"volume":0.5}})),
        (
            "providers.create",
            json!({"name":"p","kind":"openai","apiUrl":"http://127.0.0.1:9","enabled":null}),
        ),
        (
            "mcp.create",
            json!({"name":"test","url":"http://localhost","secret":{"token":null}}),
        ),
        (
            "edit.updateTags",
            json!({"summary":"Edit","edits":[{"trackId":1,"fields":{},"cover":null}]}),
        ),
        (
            "app.logFrontend",
            json!({"level":"info","source":"UI","message":"Missing detail"}),
        ),
        (
            "app.logFrontend",
            json!({"level":"info","source":"😀".repeat(65),"message":"Long UTF-16 source","detail":null}),
        ),
    ] {
        let err = test.app.dispatch(method, params).await.unwrap_err();
        assert_eq!(err.code, RpcErrorCode::InvalidArgument, "{method}");
    }
    let found = test
        .app
        .dispatch(
            "library.query",
            json!({"limit":1.0,"offset":0.0,"unknown":null}),
        )
        .await
        .unwrap();
    assert_eq!(found["total"], 0);
    let settings = test
        .app
        .dispatch(
            "settings.set",
            json!({"playback":{"volume":0.5,"cacheLimitBytes":null}}),
        )
        .await
        .unwrap();
    assert!(settings["playback"]["cacheLimitBytes"].is_null());
}

#[tokio::test]
async fn rejects_invalid_rpc_parameters() {
    let test = open_app();
    let unknown = test
        .app
        .dispatch("nope.method", json!({}))
        .await
        .unwrap_err();
    assert_eq!(unknown.code, RpcErrorCode::InvalidArgument);
    assert!(unknown.message.contains("Unknown RPC method"));

    let zero = test
        .app
        .dispatch("library.trackReveal", json!({"id": 0}))
        .await
        .unwrap_err();
    assert_eq!(zero.code, RpcErrorCode::InvalidArgument);

    let ids = (1..=501).collect::<Vec<_>>();
    let too_many = test
        .app
        .dispatch("library.tracksGet", json!({"ids": ids}))
        .await
        .unwrap_err();
    assert_eq!(too_many.code, RpcErrorCode::InvalidArgument);

    let log = test
        .app
        .dispatch(
            "app.logFrontend",
            json!({"level": "info", "source": "", "message": "ok", "detail": null}),
        )
        .await
        .unwrap_err();
    assert_eq!(log.code, RpcErrorCode::InvalidArgument);

    let limit = test
        .app
        .dispatch(
            "agent.messagesList",
            json!({"conversationId": 1, "limit": 0}),
        )
        .await
        .unwrap_err();
    assert_eq!(limit.code, RpcErrorCode::InvalidArgument);

    let missing = test
        .app
        .dispatch(
            "worklists.selectionSummary",
            json!({"worklistId": 999_999, "trackIds": []}),
        )
        .await
        .unwrap_err();
    assert_eq!(missing.code, RpcErrorCode::NotFound);
}

#[tokio::test]
async fn rpc_rejects_nested_positional_structs_and_unsafe_integers() {
    let test = open_app();
    let worklist = test.app.db().default_worklist_id();
    let unsafe_integer = 9_007_199_254_740_992_i64;
    for (method, params) in [
        ("library.query", json!({"filters": []})),
        ("library.query", json!({"thenBy":[["title","asc"]]})),
        (
            "edit.updateTags",
            json!({"summary":"test","edits":[[1, {}, null]]}),
        ),
        (
            "settings.set",
            json!({"playback":[0.5, true, null, "sequential"]}),
        ),
        ("settings.set", json!({"diagnostics":["info"]})),
        (
            "settings.set",
            json!({"playback":{"volume":0.5,"cacheLimitBytes":unsafe_integer}}),
        ),
        (
            "windows.openToolWindow",
            json!({"windowId":"x","tabId":"t","title":"View","bounds":[0,0,320,260]}),
        ),
        (
            "windows.openToolWindow",
            json!({"windowId":"x","tabId":"t","title":"View","bounds":{"x":-unsafe_integer,"y":0,"width":320,"height":260}}),
        ),
        (
            "transcode.start",
            json!({"worklistId": worklist,"trackIds":[unsafe_integer],"presetId":"flac"}),
        ),
    ] {
        let error = test.app.dispatch(method, params).await.unwrap_err();
        assert_eq!(
            error.code,
            RpcErrorCode::InvalidArgument,
            "{method}: {error:?}"
        );
    }
    let bad_type = test
        .app
        .dispatch("library.query", json!({"limit":"bad"}))
        .await
        .unwrap_err();
    assert_eq!(bad_type.code, RpcErrorCode::InvalidArgument);
    assert!(bad_type.detail.unwrap().contains("invalid type"));
    assert!(
        test.app
            .dispatch("library.query", json!({"filters":{}}))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn rpc_response_validation_rejects_bad_media_bounds_with_field_details() {
    let test = open_app();
    let path = test.dir.path().join("source.wav");
    super::support::write_wav(&path, 250);
    test.app
        .dispatch(
            "worklists.addPaths",
            json!({
                "worklistId":test.app.db().default_worklist_id(), "paths":[path],
            }),
        )
        .await
        .unwrap();
    let rows = test.app.dispatch("library.query", json!({})).await.unwrap();
    let id = rows["rows"][0]["id"].as_i64().unwrap();
    test.app
        .db()
        .with_conn(|conn| {
            conn.execute("UPDATE tracks SET duration_ms=-50 WHERE id=?1", [id])?;
            Ok(())
        })
        .unwrap();
    for (method, params, field) in [
        ("library.query", json!({}), "rows[0].durationMs"),
        ("playback.playableInfo", json!({"trackId":id}), "durationMs"),
        ("media.resolveAudio", json!({"trackId":id}), "durationMs"),
    ] {
        let error = test.app.dispatch(method, params).await.unwrap_err();
        assert_eq!(error.code, RpcErrorCode::InvalidArgument);
        assert!(error.detail.unwrap().contains(&format!("{method}.{field}")));
    }
    test.app
        .db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE tracks SET duration_ms=250, size=-1 WHERE id=?1",
                [id],
            )?;
            Ok(())
        })
        .unwrap();
    let error = test
        .app
        .dispatch("library.tracksGet", json!({"ids":[id]}))
        .await
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    assert!(
        error
            .detail
            .unwrap()
            .contains("library.tracksGet[0].sizeBytes")
    );
}

#[tokio::test]
async fn provider_list_models_rpc_times_out_at_ten_seconds() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let test = open_app();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let reply = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 2048];
        let received = socket.read(&mut request).await.unwrap();
        assert!(
            request[..received].starts_with(b"GET /models ")
                || request[..received].starts_with(b"GET /v1/models ")
        );
        tokio::time::sleep(std::time::Duration::from_secs(35)).await;
        let _ = socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
            .await;
    });
    let provider = test
        .app
        .dispatch(
            "providers.create",
            json!({
                "kind":"openai",
                "name":"slow probe",
                "apiUrl":base,
            }),
        )
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let result = test
        .app
        .dispatch("providers.fetchModels", json!({"id":provider["id"]}))
        .await;
    reply.abort();
    assert_eq!(result.unwrap_err().code, RpcErrorCode::Timeout);
    assert!(started.elapsed() >= std::time::Duration::from_secs(9));
}

fn bitrate_query(min_bitrate: Option<f64>, max_bitrate: Option<f64>) -> LibraryQuery {
    LibraryQuery {
        filters: Some(LibraryFilters {
            min_bitrate,
            max_bitrate,
            ..LibraryFilters::default()
        }),
        ..LibraryQuery::default()
    }
}

fn batch_body(worklist_id: i64, track_ids: &[i64], rule: serde_json::Value) -> serde_json::Value {
    json!({
        "worklistId": worklist_id,
        "trackIds": track_ids,
        "fields": {},
        "rules": [rule]
    })
}

fn invalid_batch_rules() -> Vec<serde_json::Value> {
    vec![
        json!({
            "kind": "auto_number",
            "start": 0,
            "padWidth": 2,
            "writeTotal": false,
            "resetPerDisc": false
        }),
        json!({
            "kind": "auto_number",
            "start": 1,
            "padWidth": -1,
            "writeTotal": false,
            "resetPerDisc": false
        }),
        json!({
            "kind": "auto_number",
            "start": 1,
            "padWidth": 13,
            "writeTotal": false,
            "resetPerDisc": false
        }),
        json!({
            "kind": "find_replace",
            "fields": [],
            "pattern": "a",
            "replacement": "b",
            "regex": false,
            "caseSensitive": false
        }),
        json!({
            "kind": "find_replace",
            "fields": [""],
            "pattern": "a",
            "replacement": "b",
            "regex": false,
            "caseSensitive": false
        }),
        json!({
            "kind": "text_cleanup",
            "fields": [],
            "trim": true,
            "collapseSpaces": false,
            "caseMode": "none"
        }),
        json!({
            "kind": "text_cleanup",
            "fields": [""],
            "trim": true,
            "collapseSpaces": false,
            "caseMode": "none"
        }),
    ]
}

fn valid_batch_rules() -> Vec<serde_json::Value> {
    vec![
        json!({
            "kind": "auto_number",
            "start": 1,
            "padWidth": 0,
            "writeTotal": false,
            "resetPerDisc": false
        }),
        json!({
            "kind": "auto_number",
            "start": 1,
            "padWidth": 12,
            "writeTotal": true,
            "resetPerDisc": true
        }),
        json!({
            "kind": "find_replace",
            "fields": ["TITLE"],
            "pattern": "NoSuch",
            "replacement": "X",
            "regex": false,
            "caseSensitive": true
        }),
        json!({
            "kind": "text_cleanup",
            "fields": ["TITLE"],
            "trim": true,
            "collapseSpaces": true,
            "caseMode": "none"
        }),
    ]
}

#[tokio::test]
async fn rejects_nonfinite_bitrates_and_invalid_batch_rules() {
    let test = open_app();
    let app = &test.app;

    for (field, value) in [("minBitrate", -1.0), ("maxBitrate", -0.25)] {
        let error = app
            .dispatch("library.query", json!({"filters": {field: value}}))
            .await
            .unwrap_err();
        assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{field}");
    }
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
        let min_error = app
            .query_tracks(&bitrate_query(Some(value), None))
            .unwrap_err();
        assert_eq!(min_error.code, RpcErrorCode::InvalidArgument);
        let max_error = app
            .query_tracks(&bitrate_query(None, Some(value)))
            .unwrap_err();
        assert_eq!(max_error.code, RpcErrorCode::InvalidArgument);
    }

    app.dispatch(
        "library.query",
        json!({"filters": {"minBitrate": 0.0, "maxBitrate": 320.0}}),
    )
    .await
    .unwrap();
    app.query_tracks(&bitrate_query(Some(0.0), Some(320.0)))
        .unwrap();

    let worklist_id = app.db().default_worklist_id();
    for rule in invalid_batch_rules() {
        let params = batch_body(worklist_id, &[9_999_999], rule);
        let parsed: BatchEditRequest = serde_json::from_value(params.clone()).expect("rule json");
        assert_eq!(
            app.batch_preview(&parsed).await.unwrap_err().code,
            RpcErrorCode::InvalidArgument
        );
        assert_eq!(
            app.batch_apply(&parsed).await.unwrap_err().code,
            RpcErrorCode::InvalidArgument
        );
        assert_eq!(
            app.dispatch("edit.batchPreview", params.clone())
                .await
                .unwrap_err()
                .code,
            RpcErrorCode::InvalidArgument
        );
        assert_eq!(
            app.dispatch("edit.batchApply", params)
                .await
                .unwrap_err()
                .code,
            RpcErrorCode::InvalidArgument
        );
    }

    let music = test.dir.path().join("music");
    std::fs::create_dir_all(&music).unwrap();
    super::support::write_wav(&music.join("tone.wav"), 200);
    app.dispatch(
        "worklists.addPaths",
        json!({"worklistId": worklist_id, "paths": [music]}),
    )
    .await
    .unwrap();
    let page = app
        .dispatch(
            "library.query",
            json!({"worklistId": worklist_id, "limit": 10}),
        )
        .await
        .unwrap();
    let track_id = page["rows"]
        .as_array()
        .and_then(|rows| rows.first())
        .and_then(|row| row["id"].as_i64())
        .expect("imported wav");
    for rule in valid_batch_rules() {
        let params = batch_body(worklist_id, &[track_id], rule);
        crate::validate::batch_request(&params).expect("valid rule");
        app.dispatch("edit.batchPreview", params.clone())
            .await
            .expect("preview");
        app.dispatch("edit.batchApply", params)
            .await
            .expect("apply");
    }
}
