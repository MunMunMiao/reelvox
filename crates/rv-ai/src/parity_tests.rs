//! Parity coverage for providers, adapters, tools, skills, persistence, the
//! agent loop, and MCP/OAuth. Loopback servers stand in for the legacy
//! `tests/backend` fixtures. Secrets stay on `AesGcmCipher`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rv_core::{
    AgentStreamStartParams, ApplyEditsResult, BackendEvent, CoverEdit, CreateConversationInput,
    CreateMcpServerInput, CreateProviderInput, DspChainNode, DspPreset, DspProcessorConfig,
    DspWorkspaceSettings, FieldAction, ForensicsReasonCode, ForensicsVerdict, LibraryChangeReason,
    McpAuthKind, McpConnectionState, McpSecretInput, ModelSource, OpenaiApiMode,
    ParametricEqConfig, PeqBandConfig, PeqChannelTarget, PeqFilterKind, ProviderKind,
    ProviderModelEntry, ReasoningEffort, RpcErrorCode, SaveUserSkillInput, ScanReport,
    TrackEditPlan, TrackForensicsReport, TranscodeStartParams, TranscodeTracksResult,
    UndoBatchResult, UpdateMcpServerInput, extract_usage_from_run_finished_chunk,
};
use rv_db::{LibraryDatabase, LibraryRepository, NewTrack};
use rv_secrets::{AesGcmCipher, SecretStore};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::library_tools::{
    BoxFuture, EditReceipt, LibraryToolMediaOps, LibraryToolsDeps, create_library_tools,
};
use crate::mcp::McpManager;
use crate::oauth::{pkce_s256, resource_metadata_url};
use crate::persistence::{ChatPersistence, StoredMessage};
use crate::providers::ProvidersRepository;
use crate::skills::SkillsService;
use crate::{AgentService, effective_reasoning_effort, to_json_schema};

fn cipher_store(db: &LibraryDatabase) -> SecretStore {
    SecretStore::new(db.connection().clone(), Arc::new(AesGcmCipher::generate()))
}

fn open_db() -> (LibraryDatabase, SecretStore) {
    let db = LibraryDatabase::open_in_memory().unwrap();
    let secrets = cipher_store(&db);
    (db, secrets)
}

struct StatusServer {
    base: String,
}

async fn status_server(status: u16, body: &str, hang: bool) -> StatusServer {
    status_server_with_length(status, body, hang, body.len(), "").await
}

async fn status_server_with_length(
    status: u16,
    body: &str,
    hang: bool,
    length: usize,
    headers: &str,
) -> StatusServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let body = body.to_owned();
    let headers = headers.to_owned();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let body = body.clone();
            let headers = headers.clone();
            tokio::spawn(async move {
                let mut buf = [0_u8; 1024];
                let _ = socket.read(&mut buf).await;
                if hang {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
                let raw = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n{headers}\r\n{body}"
                );
                let _ = socket.write_all(raw.as_bytes()).await;
                // Half-close and drain. Closing with an unread request body makes Windows
                // send an RST that can discard the response the client has not read yet.
                if socket.shutdown().await.is_ok() {
                    let mut sink = [0_u8; 1024];
                    let _ = tokio::time::timeout(Duration::from_secs(1), async {
                        while matches!(socket.read(&mut sink).await, Ok(read) if read > 0) {}
                    })
                    .await;
                }
            });
        }
    });
    StatusServer {
        base: format!("http://127.0.0.1:{port}"),
    }
}

fn sample_track(path: &str, artist: &str) -> NewTrack {
    NewTrack {
        path: path.into(),
        track_key: path.into(),
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: 128,
        mtime: 1,
        container: "flac".into(),
        codec: "flac".into(),
        duration_ms: 1_000,
        bitrate: Some(900),
        sample_rate: Some(44_100),
        channels: Some(2),
        bit_depth: Some(16),
        title: Some("Song".into()),
        artist: Some(artist.into()),
        album: Some("Album".into()),
        album_artist: Some(artist.into()),
        genre: Some("Jazz".into()),
        year: Some(2020),
        track_no: Some(1),
        track_total: Some(1),
        disc_no: None,
        disc_total: None,
        comment: None,
        has_cover: false,
        cover_hash: None,
        tags: BTreeMap::new(),
        writable: true,
        scan_error: None,
    }
}

struct RecordingMedia {
    transcodes: Mutex<Vec<TranscodeStartParams>>,
    dsp: Mutex<DspWorkspaceSettings>,
}

fn synthetic_forensics_report(track_id: i64, variant: usize) -> TrackForensicsReport {
    let (verdict, reasons, eff_bits, zero_lsb, bw, dr, clipped, true_peak) = match variant % 3 {
        0 => (
            ForensicsVerdict::VerifiedLossless,
            vec![],
            Some(24),
            0,
            22_000,
            Some(13),
            0,
            -0.3,
        ),
        1 => (
            ForensicsVerdict::PaddedBitDepth,
            vec![ForensicsReasonCode::LowerBitsZeroPadded],
            Some(16),
            8,
            21_500,
            Some(11),
            0,
            -0.5,
        ),
        _ => (
            ForensicsVerdict::SuspectLossyTranscode,
            vec![
                ForensicsReasonCode::BrickwallCutoff,
                ForensicsReasonCode::SevereClipping,
            ],
            Some(16),
            0,
            16_000,
            Some(6),
            250,
            1.8,
        ),
    };
    TrackForensicsReport {
        track_id,
        file_size: 1_024,
        file_mtime: 100,
        verdict,
        confidence_percent: 95,
        reasons,
        sample_rate: 48_000,
        channels: 2,
        container_bit_depth: Some(24),
        effective_bit_depth: eff_bits,
        zero_lsb_count: zero_lsb,
        bit_activity_permille: [400; 32],
        hdcd_packets_detected: 0,
        effective_bandwidth_hz: bw,
        rolloff_slope_db_per_khz: -6.0,
        mdct_hole_ratio_permille: 0,
        ultrasonic_coherence: None,
        spectrum_curve_db: vec![-24.0; 64],
        official_dr: dr,
        integrated_lufs: Some(-14.0),
        loudness_range_lu: Some(7.0),
        sample_peak_dbfs: if clipped > 0 { 0.0 } else { -0.5 },
        true_peak_dbtp: true_peak,
        clipped_samples: clipped,
        intersample_overs: if clipped > 0 { 12 } else { 0 },
        expected_md5: None,
        actual_md5: None,
        md5_valid: Some(true),
        decode_error: None,
        analyzed_at: "2026-12-13T00:00:00.000Z".to_owned(),
    }
}

impl LibraryToolMediaOps for RecordingMedia {
    fn apply_track_edits<'a>(
        &'a self,
        _summary: &'a str,
        edits: &'a [TrackEditPlan],
    ) -> BoxFuture<'a, Result<ApplyEditsResult, String>> {
        Box::pin(async move {
            Ok(ApplyEditsResult {
                batch_id: 4,
                updated_track_ids: edits.iter().map(|edit| edit.track_id).collect(),
                unsaved_warnings: Vec::new(),
            })
        })
    }
    fn undo_edit_batch<'a>(
        &'a self,
        batch_id: i64,
    ) -> BoxFuture<'a, Result<UndoBatchResult, String>> {
        Box::pin(async move {
            Ok(UndoBatchResult {
                batch_id,
                restored_track_ids: vec![1],
            })
        })
    }
    fn import_library_paths<'a>(
        &'a self,
        paths: &'a [String],
        _worklist_id: i64,
    ) -> BoxFuture<'a, Result<ScanReport, String>> {
        Box::pin(async move {
            Ok(ScanReport {
                total_files: paths.len() as i64,
                added: paths.len() as i64,
                updated: 0,
                skipped: 0,
                failed: 0,
                marked_missing: 0,
                cancelled: false,
                failures: Vec::new(),
            })
        })
    }
    fn transcode_tracks<'a>(
        &'a self,
        params: &'a TranscodeStartParams,
    ) -> BoxFuture<'a, Result<TranscodeTracksResult, String>> {
        Box::pin(async move {
            self.transcodes.lock().unwrap().push(params.clone());
            Ok(TranscodeTracksResult {
                completed: params.track_ids.len() as i64,
                failed: 0,
                skipped: 0,
                outcomes: Vec::new(),
            })
        })
    }
    fn analyze_audio_forensics<'a>(
        &'a self,
        track_ids: &'a [i64],
        _force_reanalyze: bool,
    ) -> BoxFuture<'a, Result<Vec<TrackForensicsReport>, String>> {
        Box::pin(async move {
            Ok(track_ids
                .iter()
                .enumerate()
                .map(|(idx, &id)| synthetic_forensics_report(id, idx))
                .collect())
        })
    }
    fn compare_track_masterings<'a>(
        &'a self,
        track_ids: &'a [i64],
    ) -> BoxFuture<'a, Result<Vec<TrackForensicsReport>, String>> {
        Box::pin(async move {
            Ok(track_ids
                .iter()
                .enumerate()
                .map(|(idx, &id)| synthetic_forensics_report(id, idx))
                .collect())
        })
    }
    fn get_dsp_chain<'a>(&'a self) -> BoxFuture<'a, Result<DspWorkspaceSettings, String>> {
        Box::pin(async move { Ok(self.dsp.lock().unwrap().clone()) })
    }
    fn apply_dsp_preset<'a>(
        &'a self,
        preset: DspPreset,
        enable_dsp: bool,
    ) -> BoxFuture<'a, Result<DspWorkspaceSettings, String>> {
        Box::pin(async move {
            let mut dsp = self.dsp.lock().unwrap();
            dsp.enabled = enable_dsp;
            dsp.nodes = preset.nodes.clone();
            dsp.selected_preset_id = Some(preset.id.clone());
            if let Some(existing) = dsp.presets.iter_mut().find(|p| p.id == preset.id) {
                *existing = preset;
            } else {
                dsp.presets.push(preset);
            }
            Ok(dsp.clone())
        })
    }
}

fn seed_model(kind: ProviderKind, id: &str) -> Option<Vec<ProviderModelEntry>> {
    Some(vec![ProviderModelEntry {
        id: id.to_owned(),
        display_name: None,
        source: ModelSource::Manual,
        supported_reasoning_efforts: rv_core::resolve_supported_reasoning_efforts(kind, id)
            .to_vec(),
        enabled: true,
    }])
}

fn run_tool<'a>(
    tools: &'a [rig::tool::DynamicTool],
    name: &str,
    args: Value,
) -> impl std::future::Future<Output = Result<rig::tool::ToolOutput, rig::tool::ToolExecutionError>> + 'a
{
    let tool = tools
        .iter()
        .find(|tool| tool.name().as_str() == name)
        .unwrap();
    tool.run(args)
}

#[tokio::test]
async fn provider_edges_headers_and_failures() {
    let (db, secrets) = open_db();
    let repo = ProvidersRepository::new(db.clone(), secrets);
    let dup = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Same".into(),
            api_url: Some("https://example.test/v1".into()),
            models_url: None,
            openai_api_mode: None,
            models: None,
            options: None,
            enabled: None,
            api_key: Some("sk-one".into()),
        })
        .unwrap();
    assert_eq!(
        repo.create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Same".into(),
            api_url: Some("https://example.test/v1".into()),
            models_url: None,
            openai_api_mode: None,
            models: None,
            options: None,
            enabled: Some(false),
            api_key: None,
        })
        .unwrap_err()
        .code,
        RpcErrorCode::AlreadyExists
    );
    assert!(validate_loopback_http() && repo.get_provider(dup.id).unwrap().has_api_key);

    db.with_conn(|conn| {
        conn.execute(
            r#"CREATE TRIGGER fail_secret BEFORE INSERT ON "encrypted_secrets" BEGIN SELECT RAISE(ABORT, 'boom'); END"#,
            [],
        )
        .unwrap();
        Ok(())
    })
    .unwrap();
    let failed = repo.create_provider(CreateProviderInput {
        kind: ProviderKind::Openai,
        name: "Rollback".into(),
        api_url: Some("https://example.test/v1".into()),
        models_url: None,
        openai_api_mode: None,
        models: None,
        options: None,
        enabled: Some(false),
        api_key: Some("sk-roll".into()),
    });
    assert!(failed.is_err());
    assert!(
        repo.list_providers()
            .unwrap()
            .iter()
            .all(|provider| provider.name != "Rollback")
    );
    db.with_conn(|conn| {
        conn.execute(r#"DROP TRIGGER fail_secret"#, []).unwrap();
        conn.execute(
            r#"UPDATE "encrypted_secrets" SET "ciphertext" = 'not-a-ciphertext' WHERE "secret_key" = ?1"#,
            [dup.id.to_string()],
        )
        .unwrap();
        Ok(())
    })
    .unwrap();
    assert_eq!(
        repo.get_provider_with_secret(dup.id).unwrap_err().code,
        RpcErrorCode::KeyringError
    );

    let wrong = SecretStore::new(db.connection().clone(), Arc::new(AesGcmCipher::generate()));
    let wrong_repo = ProvidersRepository::new(db.clone(), wrong);
    db.with_conn(|conn| {
        conn.execute(
            r#"UPDATE "encrypted_secrets" SET "ciphertext" = 'still-bad' WHERE "secret_key" = ?1"#,
            [dup.id.to_string()],
        )
        .unwrap();
        Ok(())
    })
    .unwrap();
    assert_eq!(
        wrong_repo
            .get_provider_with_secret(dup.id)
            .unwrap_err()
            .code,
        RpcErrorCode::KeyringError
    );

    let denied = status_server(401, "nope", false).await;
    let limited = status_server(429, "slow", false).await;
    let broken = status_server(500, "boom", false).await;
    let hung = status_server(200, "{}", true).await;
    for (base, expected) in [
        (denied.base, RpcErrorCode::AuthFailed),
        (limited.base, RpcErrorCode::RateLimited),
        (broken.base, RpcErrorCode::ProviderError),
    ] {
        let provider = repo
            .create_provider(CreateProviderInput {
                kind: ProviderKind::Openai,
                name: format!("Probe-{expected:?}"),
                api_url: Some(format!("{base}/v1")),
                models_url: None,
                openai_api_mode: None,
                models: None,
                options: None,
                enabled: Some(false),
                api_key: Some("sk".into()),
            })
            .unwrap();
        assert_eq!(
            repo.list_models(provider.id, Duration::from_secs(2))
                .await
                .unwrap_err()
                .code,
            expected
        );
    }
    let slow = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Slow".into(),
            api_url: Some(format!("{}/v1", hung.base)),
            models_url: None,
            openai_api_mode: None,
            models: None,
            options: None,
            enabled: Some(false),
            api_key: Some("sk".into()),
        })
        .unwrap();
    assert_eq!(
        repo.list_models(slow.id, Duration::from_millis(150))
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::Timeout
    );
    // A listener that accepts and hangs up is the portable "network error". Connecting to a
    // closed port is not: Windows can filter it and report a timeout instead.
    let hangup = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let refused_base = format!("http://{}/v1", hangup.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((socket, _)) = hangup.accept().await {
            drop(socket);
        }
    });
    let refused = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Refused".into(),
            api_url: Some(refused_base),
            models_url: None,
            openai_api_mode: None,
            models: None,
            options: Some([("allowInsecureHttp".into(), json!(true))].into()),
            enabled: Some(false),
            api_key: Some("sk".into()),
        })
        .unwrap();
    assert_eq!(
        repo.list_models(refused.id, Duration::from_secs(2))
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::NetworkError
    );
}

fn validate_loopback_http() -> bool {
    crate::validate_provider_base_url(ProviderKind::Openai, "http://127.0.0.1:9/v1", false).is_ok()
        && crate::validate_provider_base_url(ProviderKind::Openai, "http://10.0.0.8/v1", false)
            .is_err()
}

#[tokio::test]
async fn adapter_dialects_and_reasoning_wire() {
    assert_eq!(
        effective_reasoning_effort(
            ProviderKind::Openai,
            "gpt-4o-mini",
            Some(ReasoningEffort::High)
        ),
        None
    );
    assert_eq!(
        effective_reasoning_effort(ProviderKind::Openai, "o4-mini", Some(ReasoningEffort::High)),
        Some(ReasoningEffort::High)
    );
    assert_eq!(
        effective_reasoning_effort(ProviderKind::Openai, "deepseek-reasoner", None),
        Some(ReasoningEffort::Medium)
    );
    assert_eq!(
        effective_reasoning_effort(
            ProviderKind::Openai,
            "deepseek-reasoner",
            Some(ReasoningEffort::Off)
        ),
        None
    );
    assert_eq!(
        effective_reasoning_effort(
            ProviderKind::Google,
            "gemini-2.5-pro",
            Some(ReasoningEffort::Medium)
        ),
        Some(ReasoningEffort::Medium)
    );

    let llm = crate::tests::scripted_llm().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let repo = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let custom_efforts = vec![
        ReasoningEffort::Low,
        ReasoningEffort::Medium,
        ReasoningEffort::High,
    ];
    let cases = [
        (
            ProviderKind::Openai,
            "o4-mini",
            OpenaiApiMode::ChatCompletions,
            Some(ReasoningEffort::High),
            "/v1/chat/completions",
            true,
            false,
            None,
        ),
        (
            ProviderKind::Openai,
            "gpt-4o-mini",
            OpenaiApiMode::ChatCompletions,
            Some(ReasoningEffort::High),
            "/v1/chat/completions",
            false,
            false,
            None,
        ),
        (
            ProviderKind::Openai,
            "o4-mini",
            OpenaiApiMode::Responses,
            Some(ReasoningEffort::High),
            "/v1/responses",
            false,
            true,
            None,
        ),
        (
            ProviderKind::Openai,
            "deepseek-reasoner",
            OpenaiApiMode::ChatCompletions,
            None,
            "/v1/chat/completions",
            true,
            false,
            None,
        ),
        (
            ProviderKind::Openai,
            "deepseek-reasoner",
            OpenaiApiMode::ChatCompletions,
            Some(ReasoningEffort::Off),
            "/v1/chat/completions",
            false,
            false,
            None,
        ),
        (
            ProviderKind::Openai,
            "my-local-model",
            OpenaiApiMode::ChatCompletions,
            Some(ReasoningEffort::High),
            "/v1/chat/completions",
            true,
            false,
            Some(custom_efforts.clone()),
        ),
        (
            ProviderKind::Openai,
            "my-local-model",
            OpenaiApiMode::Responses,
            Some(ReasoningEffort::High),
            "/v1/responses",
            false,
            true,
            Some(custom_efforts),
        ),
    ];
    for (
        index,
        (kind, model, mode, effort, path, effort_field, reasoning_object, manual_efforts),
    ) in cases.into_iter().enumerate()
    {
        let models = manual_efforts
            .map(|efforts| {
                vec![ProviderModelEntry {
                    id: model.to_owned(),
                    display_name: None,
                    source: ModelSource::Manual,
                    supported_reasoning_efforts: efforts,
                    enabled: true,
                }]
            })
            .or_else(|| seed_model(kind, model));
        let provider = repo
            .create_provider(CreateProviderInput {
                kind,
                name: format!("Wire{index}"),
                api_url: Some(format!("{}/v1", llm.base)),
                models_url: None,
                openai_api_mode: Some(mode),
                models,
                options: None,
                enabled: Some(index != 0),
                api_key: Some("sk-wire".into()),
            })
            .unwrap();
        let conv = ChatPersistence::new(db.clone())
            .create_conversation(CreateConversationInput {
                provider_id: provider.id,
                model: Some(model.into()),
                title: Some("t".into()),
                worklist_id: None,
            })
            .unwrap();
        llm.scripts.lock().unwrap().push(json!({"finalText": "ok"}));
        let before = llm.requests.lock().unwrap().len();
        let mut params = chat_params(conv.id, "Hello");
        params.reasoning_effort = effort;
        params.max_tokens = Some(128);
        agent_for(&db, &cipher)
            .stream_chat(&format!("wire-{index}"), params, |_| {})
            .await
            .unwrap();
        let recorded = llm.requests.lock().unwrap();
        let (seen_path, body, _head) = recorded.get(before).cloned().unwrap();
        assert!(seen_path.contains(path), "{seen_path}");
        assert!(
            !body.contains("\"max_tokens\"")
                && !body.contains("\"max_output_tokens\"")
                && !body.contains("\"max_completion_tokens\""),
            "{body}"
        );
        let has_effort = body.contains("reasoning_effort");
        assert_eq!(has_effort, effort_field, "{model} {body}");
        if reasoning_object {
            let parsed: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(parsed["reasoning"]["effort"], "high", "{body}");
            assert!(parsed["reasoning"]["summary"].as_str().is_some(), "{body}");
        } else {
            assert!(!body.contains("\"reasoning\""), "{body}");
        }
        if model == "deepseek-reasoner" && effort.is_none() {
            assert!(body.contains("medium"), "{body}");
        }
    }

    let anth = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Anthropic,
            name: "Anth".into(),
            api_url: Some(llm.base.clone()),
            models_url: None,
            openai_api_mode: None,
            models: None,
            options: None,
            enabled: Some(false),
            api_key: Some("sk-anth".into()),
        })
        .unwrap();
    let bad = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: anth.id,
            model: Some("not-a-claude".into()),
            title: Some("bad".into()),
            worklist_id: None,
        })
        .unwrap();
    let err = agent_for(&db, &cipher)
        .stream_chat("bad-anth", chat_params(bad.id, "Hi"), |_| {})
        .await
        .unwrap_err();
    assert_eq!(err.code, RpcErrorCode::InvalidArgument);

    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText": "anth"}));
    let good = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: anth.id,
            model: Some("claude-sonnet-4-5".into()),
            title: Some("good".into()),
            worklist_id: None,
        })
        .unwrap();
    let before = llm.requests.lock().unwrap().len();
    agent_for(&db, &cipher)
        .stream_chat("good-anth", chat_params(good.id, "Hi"), |_| {})
        .await
        .unwrap();
    assert!(
        llm.requests.lock().unwrap()[before]
            .0
            .contains("/v1/messages"),
        "{}",
        llm.requests.lock().unwrap()[before].0
    );

    let gemini = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Google,
            name: "Gem".into(),
            api_url: Some(llm.base.clone()),
            models_url: None,
            openai_api_mode: None,
            models: None,
            options: None,
            enabled: Some(false),
            api_key: Some("gem-key".into()),
        })
        .unwrap();
    let unknown = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: gemini.id,
            model: Some("gemini-nope".into()),
            title: Some("nope".into()),
            worklist_id: None,
        })
        .unwrap();
    assert_eq!(
        agent_for(&db, &cipher)
            .stream_chat("bad-gem", chat_params(unknown.id, "Hi"), |_| {})
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::InvalidArgument
    );
    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText": "gem"}));
    let gem_conv = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: gemini.id,
            model: Some("gemini-2.5-flash".into()),
            title: Some("gem".into()),
            worklist_id: None,
        })
        .unwrap();
    let before = llm.requests.lock().unwrap().len();
    agent_for(&db, &cipher)
        .stream_chat("good-gem", chat_params(gem_conv.id, "Hi"), |_| {})
        .await
        .unwrap();
    let path = llm.requests.lock().unwrap()[before].0.clone();
    assert!(path.contains("/v1beta/models/"), "{path}");
    assert!(path.contains("streamGenerateContent"), "{path}");

    let local_openai = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "LocalGateway".into(),
            api_url: Some(format!("{}/v1", llm.base)),
            models_url: Some(format!("{}/api/tags", llm.base)),
            openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
            models: seed_model(ProviderKind::Openai, "llama3.2"),
            options: None,
            enabled: Some(false),
            api_key: Some("local-probe-key".into()),
        })
        .unwrap();
    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText": "ollama"}));
    let ol = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: local_openai.id,
            model: Some("llama3.2".into()),
            title: Some("ol".into()),
            worklist_id: None,
        })
        .unwrap();
    let before = llm.requests.lock().unwrap().len();
    let agent = agent_for(&db, &cipher);
    for (index, expected_chat_auth, expected_models_auth) in [
        (
            0usize,
            Some("authorization: bearer local-probe-key"),
            Some("authorization: bearer local-probe-key"),
        ),
        (1usize, Some("authorization: bearer local"), None),
    ] {
        if index == 1 {
            repo.clear_api_key(local_openai.id).unwrap();
        }
        llm.scripts
            .lock()
            .unwrap()
            .push(json!({"finalText": "ollama"}));
        agent
            .stream_chat(&format!("ol-{index}"), chat_params(ol.id, "Hi"), |_| {})
            .await
            .unwrap();
        assert_eq!(
            repo.list_models(local_openai.id, Duration::from_secs(2))
                .await
                .unwrap(),
            ["llama3.2"]
        );
        let requests = llm.requests.lock().unwrap();
        let (chat_path, _, chat_headers) = &requests[before + index * 2];
        assert_eq!(chat_path, "/v1/chat/completions");
        assert_eq!(
            chat_headers
                .to_ascii_lowercase()
                .lines()
                .find(|line| line.starts_with("authorization:")),
            expected_chat_auth
        );
        let (models_path, _, models_headers) = &requests[before + index * 2 + 1];
        assert_eq!(models_path, "/api/tags");
        assert_eq!(
            models_headers
                .to_ascii_lowercase()
                .lines()
                .find(|line| line.starts_with("authorization:")),
            expected_models_auth
        );
    }
}

#[tokio::test]
async fn reasoning_payloads_preserve_provider_budgets_levels_and_off() {
    let llm = crate::tests::scripted_llm().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let repo = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let store = ChatPersistence::new(db.clone());
    let agent = agent_for(&db, &cipher);
    let cases = [
        (
            ProviderKind::Anthropic,
            "claude-opus-4-5",
            Some(ReasoningEffort::High),
            "/output_config/effort",
            json!("high"),
        ),
        (
            ProviderKind::Anthropic,
            "claude-sonnet-4-5",
            Some(ReasoningEffort::High),
            "/thinking",
            json!({"type":"enabled","budget_tokens":16384}),
        ),
        (
            ProviderKind::Anthropic,
            "claude-sonnet-4-5",
            Some(ReasoningEffort::Off),
            "/thinking",
            json!({"type":"disabled"}),
        ),
        (
            ProviderKind::Anthropic,
            "claude-opus-4-6",
            Some(ReasoningEffort::Max),
            "/output_config/effort",
            json!("max"),
        ),
        (
            ProviderKind::Google,
            "gemini-2.5-flash",
            None,
            "/generationConfig/thinkingConfig",
            json!({"includeThoughts":true,"thinkingBudget":24576}),
        ),
        (
            ProviderKind::Google,
            "gemini-2.5-flash",
            Some(ReasoningEffort::Off),
            "/generationConfig/thinkingConfig",
            json!({"thinkingBudget":0}),
        ),
        (
            ProviderKind::Google,
            "gemini-3-flash-preview",
            Some(ReasoningEffort::Low),
            "/generationConfig/thinkingConfig",
            json!({"includeThoughts":true,"thinkingLevel":"LOW"}),
        ),
        (
            ProviderKind::Google,
            "gemini-4-argon",
            None,
            "/generationConfig/thinkingConfig",
            Value::Null,
        ),
        (
            ProviderKind::Openai,
            "gpt-5.2",
            Some(ReasoningEffort::Off),
            "/reasoning",
            json!({"effort":"none"}),
        ),
    ];
    for (index, (kind, model, effort, path, expected)) in cases.into_iter().enumerate() {
        let provider = repo
            .create_provider(CreateProviderInput {
                kind,
                name: format!("Reasoning {index}"),
                api_url: Some(if kind == ProviderKind::Openai {
                    format!("{}/v1", llm.base)
                } else {
                    llm.base.clone()
                }),
                models_url: None,
                openai_api_mode: (kind == ProviderKind::Openai).then_some(OpenaiApiMode::Responses),
                models: seed_model(kind, model),
                options: None,
                enabled: None,
                api_key: Some("mock-key".into()),
            })
            .unwrap();
        let conv = store
            .create_conversation(CreateConversationInput {
                provider_id: provider.id,
                model: None,
                title: None,
                worklist_id: None,
            })
            .unwrap();
        let mut params = chat_params(conv.id, "Hi");
        params.reasoning_effort = effort;
        llm.scripts.lock().unwrap().push(json!({"finalText": "ok"}));
        agent
            .stream_chat(&format!("reasoning-{index}"), params, |_| {})
            .await
            .unwrap();
        let requests = llm.requests.lock().unwrap();
        let body: Value = serde_json::from_str(&requests.last().unwrap().1).unwrap();
        assert_eq!(
            body.pointer(path).unwrap_or(&Value::Null),
            &expected,
            "{model}: {body}"
        );
        if model == "claude-opus-4-5" {
            assert_eq!(body["max_tokens"], 32_000);
            assert!(body.get("thinking").is_none(), "{body}");
        }
        if model == "claude-opus-4-6" {
            assert_eq!(
                body["thinking"],
                json!({"type":"adaptive","display":"summarized"})
            );
        }
    }
    assert!(!crate::is_known_anthropic_model("claude-3-5-sonnet-latest"));
    assert!(!crate::is_known_gemini_model("gemini-2.0-flash"));
}

#[tokio::test]
async fn model_listing_deduplicates_ids_and_rejects_malformed_lists() {
    let (db, secrets) = open_db();
    let repo = ProvidersRepository::new(db, secrets);
    for (index, (body, expected)) in [
        (
            r#"{"data":[{"id":" spaced "},{"id":" legit"},{"id":" spaced "}],"models":[{"name":"models/gemini"}]}"#,
            vec!["spaced", "legit", "gemini"],
        ),
        (r#"{"data":[{"id":"valid"},{"id":13}]}"#, vec!["valid"]),
        (
            r#"{"data":[{"id":"valid"}],"models":[{"name":null}]}"#,
            vec!["valid"],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let server = status_server(200, body, false).await;
        let provider = repo
            .create_provider(CreateProviderInput {
                kind: ProviderKind::Openai,
                name: format!("Probe{index}"),
                api_url: Some(server.base),
                models_url: None,
                openai_api_mode: None,
                models: None,
                options: None,
                enabled: None,
                api_key: None,
            })
            .unwrap();
        assert_eq!(
            repo.list_models(provider.id, Duration::from_secs(3))
                .await
                .unwrap(),
            expected
        );
        assert_eq!(
            repo.test_connection(provider.id).await.unwrap().model_count as usize,
            expected.len()
        );
    }
}

#[tokio::test]
async fn model_probe_reports_error_when_the_success_body_is_truncated() {
    let server = status_server_with_length(200, r#"{"data":["#, false, 100, "").await;
    let (db, secrets) = open_db();
    let repo = ProvidersRepository::new(db, secrets);
    let provider = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Truncated probe".into(),
            api_url: Some(server.base),
            models_url: None,
            openai_api_mode: None,
            models: None,
            options: None,
            enabled: None,
            api_key: None,
        })
        .unwrap();
    assert!(
        repo.list_models(provider.id, Duration::from_secs(2))
            .await
            .is_err()
    );
}

fn chat_params(conversation_id: i64, prompt: &str) -> AgentStreamStartParams {
    AgentStreamStartParams {
        conversation_id,
        provider_id: None,
        model: None,
        reasoning_effort: None,
        worklist_id: None,
        selected_track_ids: None,
        prompt: Some(prompt.into()),
        messages: None,
        skill_names: None,
        max_tokens: None,
    }
}

#[tokio::test]
async fn scoped_conversation_uses_whole_library_prompt_and_scoped_tools() {
    let llm = crate::tests::scripted_llm().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let repo = LibraryRepository::new(db.clone());
    let worklist = repo.create_worklist("Scoped", None).unwrap().id;
    let paths = [
        sample_track("scoped.wav", "Inside"),
        sample_track("other.wav", "Outside"),
    ];
    repo.upsert_tracks(&paths).unwrap();
    let tracks = repo
        .query_tracks(&rv_core::LibraryQuery::default())
        .unwrap()
        .rows;
    let inside = tracks
        .iter()
        .find(|track| track.path == "scoped.wav")
        .unwrap()
        .id;
    assert_eq!(tracks.len(), 2);
    repo.add_tracks_to_worklist(worklist, &[inside]).unwrap();
    let providers = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let provider = providers
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Scoped".into(),
            api_url: Some(format!("{}/v1", llm.base)),
            models_url: None,
            openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
            models: seed_model(ProviderKind::Openai, "gpt-4o-mini"),
            options: None,
            enabled: None,
            api_key: None,
        })
        .unwrap();
    let store = ChatPersistence::new(db.clone());
    let conversation = store
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: None,
            worklist_id: Some(Some(worklist)),
        })
        .unwrap();
    llm.scripts.lock().unwrap().push(json!({
        "toolCalls": [{"toolName":"library_overview","args":{}}],
        "finalText": "Overview done"
    }));
    let agent = agent_for(&db, &cipher);
    agent
        .stream_chat(
            "whole-library",
            chat_params(conversation.id, "Overview"),
            |_| {},
        )
        .await
        .unwrap();
    let stored = store.load_stored_messages(conversation.id).unwrap();
    let tool = stored
        .iter()
        .find(|message| message.role == "tool")
        .unwrap();
    let overview: Value = serde_json::from_str(tool.content.as_str().unwrap()).unwrap();
    assert_eq!(overview["totalTracks"], 1);

    let mut params = chat_params(conversation.id, "Overview of a playlist");
    params.worklist_id = Some(worklist);
    agent
        .stream_chat("explicit-worklist", params, |_| {})
        .await
        .unwrap();
    let requests = llm.requests.lock().unwrap();
    assert!(
        requests[0]
            .1
            .contains("You operate across the whole library")
    );
    assert!(!requests[0].1.contains("Target worklistId:"));
    assert!(
        requests
            .last()
            .unwrap()
            .1
            .contains(&format!("Target worklistId: {worklist}."))
    );
}

#[tokio::test]
async fn ts_rows_replay_block_order_signed_thinking_and_tool_errors() {
    let llm = crate::tests::scripted_llm().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let repo = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let provider = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Anthropic,
            name: "TS replay".into(),
            api_url: Some(llm.base.clone()),
            models_url: None,
            openai_api_mode: None,
            models: seed_model(ProviderKind::Anthropic, "claude-sonnet-4-5"),
            options: None,
            enabled: None,
            api_key: Some("local-key".into()),
        })
        .unwrap();
    let store = ChatPersistence::new(db.clone());
    let conversation = store
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: None,
            worklist_id: None,
        })
        .unwrap();
    store.save_raw_messages(conversation.id, &[
        json!({"role":"user","content":"inspect"}),
        json!({
            "role":"assistant","content":"🎧AB",
            "thinking":[{"content":"Signed","signature":"c2lnMQ=="},{"content":"","redacted":true,"signature":"ZW5jcnlwdGVk"}],
            "toolCalls":[{"id":"toolu_42","type":"function","function":{"name":"library_overview","arguments":"{}"}}],
            "blockOrder":[{"type":"text","length":2},{"type":"thinking","index":0},{"type":"tool-call","id":"toolu_42"},{"type":"text","length":2},{"type":"thinking","index":1}],
        }),
        json!({"role":"tool","toolCallId":"toolu_42","name":"library_overview","content":"tool rejected input","error":"invalid input"}),
    ]).unwrap();
    agent_for(&db, &cipher)
        .stream_chat(
            "ts-history",
            chat_params(conversation.id, "Continue"),
            |_| {},
        )
        .await
        .unwrap();
    let requests = llm.requests.lock().unwrap();
    let body: Value = serde_json::from_str(&requests[0].1).unwrap();
    let history = body["messages"].as_array().unwrap();
    assert_eq!(
        history[1]["content"],
        json!([
            {"type":"text","text":"🎧"},
            {"type":"thinking","thinking":"Signed","signature":"c2lnMQ=="},
            {"type":"tool_use","id":"toolu_42","name":"library_overview","input":{}},
            {"type":"text","text":"AB"},
            {"type":"redacted_thinking","data":"ZW5jcnlwdGVk"},
        ])
    );
    let tool_result = &history[2]["content"][0];
    assert_eq!(tool_result["tool_use_id"], "toolu_42");
    assert_eq!(tool_result["is_error"], true);
    assert!(
        tool_result["content"]
            .to_string()
            .contains("tool rejected input")
    );
}

#[tokio::test]
async fn fresh_user_message_id_appends_to_stored_tool_history() {
    assert_disjoint_followup_preserves_tool_history(&[
        json!({"id":"new-id","role":"user","content":"Continue"}),
    ])
    .await;
}

#[tokio::test]
async fn mixed_role_followup_appends_to_stored_tool_history() {
    assert_disjoint_followup_preserves_tool_history(&[
        json!({"id":"new-user","role":"user","content":"How many albums?"}),
        json!({"id":"new-answer","role":"assistant","content":"There are ten albums"}),
        json!({"id":"new-followup","role":"user","content":"Continue"}),
        json!({"id":"new-draft","role":"assistant","content":"Draft reply"}),
    ])
    .await;
}

fn transcript_conversation(base: &str) -> (AgentService, ChatPersistence, i64) {
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let repo = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let provider = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Transcript".into(),
            api_url: Some(format!("{base}/v1")),
            models_url: None,
            openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
            models: seed_model(ProviderKind::Openai, "gpt-4o-mini"),
            options: None,
            enabled: None,
            api_key: None,
        })
        .unwrap();
    let store = ChatPersistence::new(db.clone());
    let conversation = store
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: None,
            worklist_id: None,
        })
        .unwrap();
    (agent_for(&db, &cipher), store, conversation.id)
}

fn transcript_params(conversation_id: i64, messages: &[Value]) -> AgentStreamStartParams {
    serde_json::from_value(json!({
        "conversationId": conversation_id,
        "messages": messages,
    }))
    .unwrap()
}

fn two_turn_transcript() -> [Value; 4] {
    [
        json!({"role":"user","id":"u1","content":"First question"}),
        json!({"role":"assistant","id":"a1","content":"First answer"}),
        json!({"role":"user","id":"u2","content":"Second question","createdAt":"2026-01-01T00:00:00.000Z"}),
        json!({"role":"assistant","id":"a2","content":"Old second answer"}),
    ]
}

async fn assert_disjoint_followup_preserves_tool_history(followup: &[Value]) {
    let llm = crate::tests::scripted_llm().await;
    let (agent, store, conversation_id) = transcript_conversation(&llm.base);
    let prior = [
        json!({"role":"user","id":"old-user","content":"Inspect the library"}),
        json!({"role":"assistant","id":"old-call","content":"","toolCalls":[
            {"id":"call_overview","type":"function","function":{"name":"library_overview","arguments":"{}"}}
        ]}),
        json!({"role":"tool","id":"old-result","toolCallId":"call_overview","name":"library_overview","content":"42 tracks"}),
        json!({"role":"assistant","id":"old-answer","content":"The library has 42 tracks"}),
    ];
    store.save_raw_messages(conversation_id, &prior).unwrap();
    let params = transcript_params(conversation_id, followup);
    agent
        .stream_chat("disjoint-followup", params, |_| {})
        .await
        .unwrap();

    let saved = store.load_raw_messages(conversation_id).unwrap();
    assert_eq!(saved.len(), prior.len() + followup.len() + 1);
    assert_eq!(saved[..prior.len()], prior);
    assert_eq!(&saved[prior.len()..saved.len() - 1], followup);
    assert_eq!(saved.last().unwrap()["role"], "assistant");
    let requests = llm.requests.lock().unwrap();
    let request: Value = serde_json::from_str(&requests[0].1).unwrap();
    let messages = request["messages"].as_array().unwrap();
    let prompt = messages.last().unwrap();
    let user = followup
        .iter()
        .rfind(|message| message["role"] == "user")
        .unwrap();
    assert_eq!(prompt["role"], "user");
    assert_eq!(prompt["content"], user["content"]);
    assert!(messages.iter().any(|message| {
        message["role"] == "tool"
            && message["tool_call_id"] == "call_overview"
            && message["content"].to_string().contains("42 tracks")
    }));
}

#[tokio::test]
async fn retry_and_regeneration_cut_off_saved_turns_after_the_matched_user() {
    use crate::compaction::TS_CHECKPOINT_NAMESPACE;

    let llm = crate::tests::scripted_llm().await;
    let (agent, store, conversation_id) = transcript_conversation(&llm.base);
    let mut prior = two_turn_transcript();
    prior[0]["content"] = json!("First question ".repeat(300));
    for (run_id, cutoff) in [("retry-first", 1), ("regenerate", 3)] {
        store.save_raw_messages(conversation_id, &prior).unwrap();
        let mut params = transcript_params(conversation_id, &prior[..cutoff]);
        if run_id == "regenerate" {
            params.max_tokens = Some(400);
            llm.scripts
                .lock()
                .unwrap()
                .push(json!({"finalText": "Earlier summary"}));
        }
        let answer = format!("New {run_id} answer");
        llm.scripts
            .lock()
            .unwrap()
            .push(json!({"finalText": answer}));
        agent.stream_chat(run_id, params, |_| {}).await.unwrap();

        let requests = llm.requests.lock().unwrap();
        let request: Value = serde_json::from_str(&requests.last().unwrap().1).unwrap();
        let prompt = request["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(prompt["role"], "user");
        assert_eq!(
            prompt["content"],
            prior[cutoff - 1]["content"],
            "{run_id} used the wrong prompt"
        );

        let saved = store.load_raw_messages(conversation_id).unwrap();
        assert_eq!(saved.len(), cutoff + 1, "{run_id}");
        assert_eq!(saved[..cutoff], prior[..cutoff], "{run_id}");
        assert_eq!(saved[cutoff]["role"], "assistant");
        assert_eq!(saved[cutoff]["content"], answer);
        assert_ne!(saved[cutoff]["id"], prior[cutoff]["id"]);
    }
    let checkpoint = store
        .meta_get(TS_CHECKPOINT_NAMESPACE, &conversation_id.to_string())
        .unwrap()
        .unwrap();
    assert_eq!(checkpoint["sourceMessageCount"], 3);
}

#[tokio::test]
async fn retry_with_duplicate_user_ids_preserves_turns_before_the_last_match() {
    let llm = crate::tests::scripted_llm().await;
    let (agent, store, conversation_id) = transcript_conversation(&llm.base);
    let mut prior = two_turn_transcript();
    prior[0]["id"] = json!("x");
    prior[2]["id"] = json!("x");
    store.save_raw_messages(conversation_id, &prior).unwrap();
    let before = store.list_messages(conversation_id, None, None).unwrap();
    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText": "New second answer"}));
    agent
        .stream_chat(
            "duplicate-user-retry",
            transcript_params(conversation_id, &prior[2..3]),
            |_| {},
        )
        .await
        .unwrap();

    let saved = store.list_messages(conversation_id, None, None).unwrap();
    assert_eq!(saved.total, before.total);
    assert_eq!(saved.rows[..3], before.rows[..3]);
    assert_eq!(saved.rows[3].message["content"], "New second answer");
    let requests = llm.requests.lock().unwrap();
    let request: Value = serde_json::from_str(&requests[0].1).unwrap();
    let prompt = request["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(prompt["role"], "user");
    assert_eq!(prompt["content"], prior[2]["content"]);
}

#[tokio::test]
async fn assistant_match_with_no_reconciled_user_is_rejected() {
    let prior = two_turn_transcript();
    let incoming = [
        prior[0].clone(),
        prior[1].clone(),
        json!({"role":"assistant","id":"fresh","content":"Fresh answer"}),
    ];
    assert_assistant_only_request_is_rejected(&prior, &incoming).await;
}

#[tokio::test]
async fn disjoint_assistant_only_request_is_rejected() {
    assert_assistant_only_request_is_rejected(
        &two_turn_transcript(),
        &[json!({"role":"assistant","id":"fresh","content":"x"})],
    )
    .await;
}

async fn assert_assistant_only_request_is_rejected(prior: &[Value], incoming: &[Value]) {
    let llm = crate::tests::scripted_llm().await;
    let (agent, store, conversation_id) = transcript_conversation(&llm.base);
    store.save_raw_messages(conversation_id, prior).unwrap();
    let before = store.list_messages(conversation_id, None, None).unwrap();
    let error = agent
        .stream_chat(
            "assistant-only",
            transcript_params(conversation_id, incoming),
            |_| {},
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    assert_eq!(
        error.message,
        "Agent stream request requires a user message"
    );
    assert_eq!(
        store.list_messages(conversation_id, None, None).unwrap(),
        before
    );
    assert!(
        store
            .get_conversation(conversation_id)
            .unwrap()
            .title
            .is_none()
    );
    assert!(llm.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn errored_retry_preserves_saved_turns_and_checkpoint() {
    for saved_turns in [3, 4] {
        assert_interrupted_retry_preserves_saved_turns(
            saved_turns,
            json!({"httpStatus": 500}),
            RpcErrorCode::ProviderError,
        )
        .await;
    }
}

#[tokio::test]
async fn cancelled_retry_preserves_saved_turns_and_checkpoint() {
    for saved_turns in [3, 4] {
        assert_interrupted_retry_preserves_saved_turns(
            saved_turns,
            json!({"delayMs": 30_000}),
            RpcErrorCode::Cancelled,
        )
        .await;
    }
}

fn seed_retry_checkpoints(store: &ChatPersistence, conversation_id: i64) -> (Value, Value) {
    use crate::compaction::{
        CHECKPOINT_NAMESPACE, ContextCheckpoint, TS_CHECKPOINT_NAMESPACE, TsCheckpoint,
    };
    use rig::completion::Message;

    let source = store.load_stored_messages(conversation_id).unwrap();
    let history = source[..2]
        .iter()
        .map(|message| Arc::new(crate::agent::to_rig_message(message, "", None).unwrap()))
        .collect::<Vec<_>>();
    let conversation = store.get_conversation(conversation_id).unwrap();
    let compacted = [Arc::new(Message::user("Saved summary"))];
    let native = ContextCheckpoint::new(
        &history,
        &compacted,
        conversation.provider_id,
        &conversation.model,
        4000,
    )
    .unwrap();
    let portable = TsCheckpoint::new(
        &source[..3],
        &history,
        &Message::user("Second question"),
        &compacted,
        "reelvox:compaction:v2-cjk:maxTokens=4000".to_owned(),
    )
    .unwrap();
    let native = serde_json::to_value(native).unwrap();
    let portable = serde_json::to_value(portable).unwrap();
    for (namespace, checkpoint) in [
        (CHECKPOINT_NAMESPACE, &native),
        (TS_CHECKPOINT_NAMESPACE, &portable),
    ] {
        store
            .meta_set(namespace, &conversation_id.to_string(), checkpoint)
            .unwrap();
    }
    (native, portable)
}

async fn assert_interrupted_retry_preserves_saved_turns(
    saved_turns: usize,
    script: Value,
    expected: RpcErrorCode,
) {
    use crate::compaction::{CHECKPOINT_NAMESPACE, TS_CHECKPOINT_NAMESPACE};
    use rv_core::AgentStreamWireEvent;

    let llm = crate::tests::scripted_llm().await;
    let (agent, store, conversation_id) = transcript_conversation(&llm.base);
    let mut prior = two_turn_transcript();
    prior[0]["content"] = json!("First question ".repeat(300));
    store
        .save_raw_messages(conversation_id, &prior[..saved_turns])
        .unwrap();
    let before = store.list_messages(conversation_id, None, None).unwrap();
    let (native, portable) = seed_retry_checkpoints(&store, conversation_id);
    llm.scripts
        .lock()
        .unwrap()
        .extend([json!({"finalText": "Earlier summary"}), script]);

    let mut params = transcript_params(conversation_id, &prior[2..3]);
    params.max_tokens = Some(400);
    params.skill_names = Some(vec!["no-fixture-skill".into()]);
    let run_id = "interrupted-retry";
    let mut compacted = false;
    let mut end = None;
    agent
        .stream_chat_wire(run_id, params, |event| match event {
            AgentStreamWireEvent::Chunk { chunk, .. } if chunk["name"] == "context_compacted" => {
                compacted = true;
                if expected == RpcErrorCode::Cancelled {
                    assert!(agent.cancel_stream(run_id));
                }
            }
            AgentStreamWireEvent::End { error, .. } => end = error,
            _ => {}
        })
        .await
        .unwrap();

    assert!(compacted);
    assert_eq!(end.unwrap().code, expected);
    let saved = store.list_messages(conversation_id, None, None).unwrap();
    assert_eq!(saved.total, before.total);
    assert_eq!(saved, before);
    for (namespace, checkpoint) in [
        (CHECKPOINT_NAMESPACE, native),
        (TS_CHECKPOINT_NAMESPACE, portable),
    ] {
        assert_eq!(
            store
                .meta_get(namespace, &conversation_id.to_string())
                .unwrap(),
            Some(checkpoint),
            "interrupted retry with {saved_turns} stored messages replaced {namespace}"
        );
    }
}

#[tokio::test]
async fn failed_then_successful_retry_of_unanswered_user_commits_both_checkpoints_and_answer() {
    use crate::compaction::{CHECKPOINT_NAMESPACE, ContextCheckpoint, TS_CHECKPOINT_NAMESPACE};
    use rig::completion::Message;
    use rv_core::AgentStreamWireEvent;

    let llm = crate::tests::scripted_llm().await;
    let (agent, store, conversation_id) = transcript_conversation(&llm.base);
    let mut prior = two_turn_transcript();
    prior[0]["content"] = json!("First question ".repeat(300));
    let prior = &prior[..3];
    store.save_raw_messages(conversation_id, prior).unwrap();
    let (native, portable) = seed_retry_checkpoints(&store, conversation_id);
    let key = conversation_id.to_string();
    llm.scripts.lock().unwrap().extend([
        json!({"finalText": "Discarded summary"}),
        json!({"httpStatus": 500}),
        json!({"finalText": "New summary"}),
        json!({"finalText": "New second answer"}),
    ]);

    let assert_original = || {
        for (namespace, checkpoint) in [
            (CHECKPOINT_NAMESPACE, &native),
            (TS_CHECKPOINT_NAMESPACE, &portable),
        ] {
            assert_eq!(
                store.meta_get(namespace, &key).unwrap().as_ref(),
                Some(checkpoint),
                "{namespace}"
            );
        }
        assert_eq!(store.load_raw_messages(conversation_id).unwrap(), prior);
    };
    for (run, expected_error) in [
        ("failed-retry", Some(RpcErrorCode::ProviderError)),
        ("successful-retry", None),
    ] {
        let mut params = transcript_params(conversation_id, &prior[2..]);
        params.max_tokens = Some(400);
        params.skill_names = Some(vec!["no-fixture-skill".into()]);
        let mut compacted = false;
        let mut end = None;
        agent
            .stream_chat_wire(run, params, |event| match event {
                AgentStreamWireEvent::Chunk { chunk, .. }
                    if chunk["name"] == "context_compacted" =>
                {
                    compacted = true;
                    assert_original();
                }
                AgentStreamWireEvent::End { error, .. } => {
                    end = Some(error.map(|error| error.code))
                }
                _ => {}
            })
            .await
            .unwrap();
        assert!(compacted, "{run} did not compact the original history");
        assert_eq!(end, Some(expected_error));
        if expected_error.is_some() {
            assert_original();
        }
    }

    let saved = store.load_raw_messages(conversation_id).unwrap();
    assert_eq!(saved.len(), 4);
    assert_eq!(&saved[..3], prior);
    assert_eq!(saved[3]["role"], "assistant");
    assert_eq!(saved[3]["content"], "New second answer");
    let saved_checkpoint = store
        .meta_get(TS_CHECKPOINT_NAMESPACE, &key)
        .unwrap()
        .unwrap();
    assert_eq!(saved_checkpoint["sourceMessageCount"], 3);
    assert_eq!(
        saved_checkpoint["strategyKey"],
        "reelvox:compaction:v2-cjk:maxTokens=400"
    );
    assert_eq!(saved_checkpoint["sourceHash"], portable["sourceHash"]);
    let summary = "Summary of earlier conversation:\nNew summary";
    assert_eq!(saved_checkpoint["compactedMessages"][0]["content"], summary);
    let saved_native = store.meta_get(CHECKPOINT_NAMESPACE, &key).unwrap().unwrap();
    assert_eq!(saved_native["budget"], 400);
    let saved_native: ContextCheckpoint = serde_json::from_value(saved_native).unwrap();
    let conversation = store.get_conversation(conversation_id).unwrap();
    let history = store.load_stored_messages(conversation_id).unwrap()[..2]
        .iter()
        .map(|row| Arc::new(crate::agent::to_rig_message(row, "", None).unwrap()))
        .collect::<Vec<_>>();
    let patched = saved_native
        .apply(&history, conversation.provider_id, &conversation.model, 400)
        .unwrap();
    assert_eq!(
        patched,
        [Arc::new(Message::user(summary)), Arc::clone(&history[1])]
    );
}

#[tokio::test]
async fn retry_reusing_native_checkpoint_refreshes_stale_portable_checkpoint() {
    use crate::compaction::{CHECKPOINT_NAMESPACE, TS_CHECKPOINT_NAMESPACE};

    let llm = crate::tests::scripted_llm().await;
    let (agent, store, conversation_id) = transcript_conversation(&llm.base);
    let mut prior = two_turn_transcript();
    prior[0]["content"] = json!("First question ".repeat(300));
    store
        .save_raw_messages(conversation_id, &prior[..3])
        .unwrap();
    let (mut native, _) = seed_retry_checkpoints(&store, conversation_id);
    native["budget"] = json!(400);
    native.as_object_mut().unwrap().remove("retained_offsets");
    let key = conversation_id.to_string();
    store.meta_set(CHECKPOINT_NAMESPACE, &key, &native).unwrap();
    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText": "New second answer"}));

    let mut params = transcript_params(conversation_id, &prior[2..3]);
    params.max_tokens = Some(400);
    params.skill_names = Some(vec!["no-fixture-skill".into()]);
    agent
        .stream_chat("reuse-native-checkpoint", params, |event| {
            assert_ne!(event["name"], "context_compacted");
        })
        .await
        .unwrap();

    let requests = llm.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].1.contains("Saved summary"));
    let saved = store.load_raw_messages(conversation_id).unwrap();
    assert_eq!(&saved[..3], &prior[..3]);
    assert_eq!(saved[3]["content"], "New second answer");
    assert_eq!(
        store.meta_get(CHECKPOINT_NAMESPACE, &key).unwrap(),
        Some(native)
    );
    let portable = store
        .meta_get(TS_CHECKPOINT_NAMESPACE, &key)
        .unwrap()
        .unwrap();
    assert_eq!(
        portable["strategyKey"],
        "reelvox:compaction:v2-cjk:maxTokens=400"
    );
    assert_eq!(portable["compactedMessages"][0]["content"], "Saved summary");
}

#[tokio::test]
async fn retry_reusing_native_checkpoint_exports_the_retained_duplicate_rows() {
    use crate::compaction::{CHECKPOINT_NAMESPACE, ContextCheckpoint, TS_CHECKPOINT_NAMESPACE};
    use rig::completion::Message;

    for (separated, retain_both, legacy) in [
        (true, false, false),
        (false, false, false),
        (false, true, false),
        (true, false, true),
    ] {
        let llm = crate::tests::scripted_llm().await;
        let (agent, store, conversation_id) = transcript_conversation(&llm.base);
        let mut prior = vec![json!({
            "role": "user", "id": "u1", "content": "Same question", "metadata": {"marker": "first"}
        })];
        if separated {
            prior.push(json!({"role": "assistant", "content": "First answer"}));
        }
        prior.push(json!({
            "role": "user", "id": "u2", "content": "Same question", "metadata": {"marker": "second"}
        }));
        let prompt = json!({"role": "user", "id": "pending", "content": "Finish the answer"});
        prior.push(prompt.clone());
        store.save_raw_messages(conversation_id, &prior).unwrap();
        let source = store.load_stored_messages(conversation_id).unwrap();
        let history = source[..source.len() - 1]
            .iter()
            .map(|row| Arc::new(crate::agent::to_rig_message(row, "", None).unwrap()))
            .collect::<Vec<_>>();
        let mut compacted = vec![Arc::new(Message::user("Saved summary"))];
        if retain_both {
            compacted.push(Arc::clone(&history[0]));
        }
        compacted.push(Arc::clone(history.last().unwrap()));
        let conversation = store.get_conversation(conversation_id).unwrap();
        let native = ContextCheckpoint::new(
            &history,
            &compacted,
            conversation.provider_id,
            &conversation.model,
            400,
        )
        .unwrap();
        let mut native = json!(native);
        if legacy {
            native.as_object_mut().unwrap().remove("retained_offsets");
        }
        let key = conversation_id.to_string();
        store.meta_set(CHECKPOINT_NAMESPACE, &key, &native).unwrap();
        llm.scripts.lock().unwrap().extend([
            json!({"httpStatus": 500}),
            json!({"finalText": "Retried answer"}),
        ]);
        let mut params = transcript_params(conversation_id, &[prompt]);
        params.max_tokens = Some(400);
        params.skill_names = Some(vec!["no-fixture-skill".into()]);
        agent
            .stream_chat("interrupted-duplicates", params.clone(), |_| {})
            .await
            .unwrap();
        assert_eq!(store.load_raw_messages(conversation_id).unwrap(), prior);
        assert_eq!(store.meta_get(TS_CHECKPOINT_NAMESPACE, &key).unwrap(), None);
        agent
            .stream_chat("retry-duplicates", params, |_| {})
            .await
            .unwrap();

        let requests = llm.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(
            requests
                .iter()
                .all(|(_, body, _)| body.contains("Saved summary"))
        );
        let portable = store.meta_get(TS_CHECKPOINT_NAMESPACE, &key).unwrap();
        if legacy {
            assert_eq!(portable, None);
            continue;
        }
        let portable = portable.unwrap();
        let retained: Vec<_> = portable["compactedMessages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["content"] == "Same question")
            .cloned()
            .collect();
        let expected = if retain_both {
            vec![prior[0].clone(), prior[prior.len() - 2].clone()]
        } else {
            vec![prior[prior.len() - 2].clone()]
        };
        assert_eq!(
            retained, expected,
            "separated={separated}, retain_both={retain_both}"
        );
    }
}

#[tokio::test]
async fn recompaction_after_portable_checkpoint_reuse_preserves_the_retained_duplicate() {
    use crate::compaction::{CHECKPOINT_NAMESPACE, TS_CHECKPOINT_NAMESPACE, TsCheckpoint};
    use rig::completion::Message;

    let llm = crate::tests::scripted_llm().await;
    let (agent, store, conversation_id) = transcript_conversation(&llm.base);
    let key = conversation_id.to_string();
    let mut prior = vec![
        json!({"role":"user", "id":"u1", "content":"Same question"}),
        json!({"role":"assistant", "content":"First answer"}),
        json!({"role":"user", "id":"u2", "content":"Same question"}),
        json!({"role":"assistant", "content":"Second answer"}),
        json!({"role":"user", "id":"u3", "content":"Follow-up"}),
    ];
    store.save_raw_messages(conversation_id, &prior).unwrap();
    let source = store.load_stored_messages(conversation_id).unwrap();
    let history = source[..4]
        .iter()
        .map(|row| Arc::new(crate::agent::to_rig_message(row, "", None).unwrap()))
        .collect::<Vec<_>>();
    let portable = TsCheckpoint::new(
        &source,
        &history,
        &Message::user("Follow-up"),
        &[
            Arc::new(Message::user("Prior portable summary. ".repeat(31))),
            Arc::clone(&history[2]),
            Arc::clone(&history[3]),
        ],
        "reelvox:compaction:v2-cjk:maxTokens=400".into(),
    )
    .unwrap();
    let portable = json!(portable);
    assert_eq!(portable["compactedMessages"][1], prior[2]);
    store
        .meta_set(TS_CHECKPOINT_NAMESPACE, &key, &portable)
        .unwrap();
    assert_eq!(store.meta_get(CHECKPOINT_NAMESPACE, &key).unwrap(), None);

    prior.push(json!({"role":"assistant", "content":"Follow-up detail ".repeat(22)}));
    store.save_raw_messages(conversation_id, &prior).unwrap();
    let mut params = transcript_params(
        conversation_id,
        &[json!({"role":"user", "id":"u4", "content":"Continue with the next step"})],
    );
    params.max_tokens = Some(400);
    params.skill_names = Some(vec!["no-fixture-skill".into()]);
    llm.scripts.lock().unwrap().extend([
        json!({"finalText": "New summary"}),
        json!({"finalText": "Final answer"}),
    ]);
    agent
        .stream_chat("reuse-portable-duplicates", params, |chunk| {
            assert_ne!(chunk["type"], "RUN_ERROR", "{chunk}");
        })
        .await
        .unwrap();

    let requests = llm.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].1.contains("Prior portable summary"));
    let updated = store
        .meta_get(TS_CHECKPOINT_NAMESPACE, &key)
        .unwrap()
        .unwrap();
    assert_eq!(updated["sourceMessageCount"], 7);
    assert_ne!(updated["sourceHash"], portable["sourceHash"]);
    assert_eq!(
        updated["compactedMessages"][0]["content"],
        "Summary of earlier conversation:\nNew summary"
    );
    let retained: Vec<_> = updated["compactedMessages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["content"] == "Same question")
        .collect();
    assert_eq!(retained, [&prior[2]]);
    let native = store.meta_get(CHECKPOINT_NAMESPACE, &key).unwrap().unwrap();
    assert_eq!(native["retained_offsets"], json!([null, 2, 3, 4, 5]));
}

#[test]
fn portable_checkpoint_leaves_identical_idless_rows_unattributed() {
    use crate::compaction::TsCheckpoint;
    use rig::completion::Message;

    let question = stored_user("Same question");
    let source = [question.clone(), question, stored_user("Follow-up")];
    let convert = |row: &StoredMessage| crate::agent::to_rig_message(row, "", None);
    let history = source[..2]
        .iter()
        .map(|row| Arc::new(convert(row).unwrap()))
        .collect::<Vec<_>>();
    let prompt = Message::user("Follow-up");
    let checkpoint = TsCheckpoint::new(
        &source,
        &history,
        &prompt,
        &[Arc::clone(&history[1])],
        "test".into(),
    )
    .unwrap();
    let checkpoint: TsCheckpoint = serde_json::from_value(json!(checkpoint)).unwrap();
    let replayed = checkpoint
        .apply(&source, &history, &prompt, "test", convert)
        .unwrap();
    assert_eq!(replayed, [Arc::clone(&history[1])]);
    assert!(
        history
            .iter()
            .all(|message| !Arc::ptr_eq(message, &replayed[0]))
    );
    assert!(TsCheckpoint::new(&source, &history, &prompt, &replayed, "test".into()).is_none());
}

#[tokio::test]
async fn fresh_followup_after_unanswered_user_checkpoints_on_error() {
    use crate::compaction::TS_CHECKPOINT_NAMESPACE;

    let llm = crate::tests::scripted_llm().await;
    let (agent, store, conversation_id) = transcript_conversation(&llm.base);
    let mut incoming = two_turn_transcript();
    incoming[0]["content"] = json!("First question ".repeat(300));
    incoming[3] = json!({"role":"user","id":"u3","content":"Third question"});
    store
        .save_raw_messages(conversation_id, &incoming[..3])
        .unwrap();
    seed_retry_checkpoints(&store, conversation_id);
    llm.scripts.lock().unwrap().extend([
        json!({"finalText": "New summary"}),
        json!({"httpStatus": 500}),
    ]);

    let mut params = transcript_params(conversation_id, &incoming);
    params.max_tokens = Some(400);
    let mut compacted = false;
    agent
        .stream_chat("unanswered-followup", params, |chunk| {
            if chunk["name"] == "context_compacted" {
                compacted = true;
            }
        })
        .await
        .unwrap();

    assert!(compacted);
    assert_eq!(store.load_raw_messages(conversation_id).unwrap(), incoming);
    let checkpoint = store
        .meta_get(TS_CHECKPOINT_NAMESPACE, &conversation_id.to_string())
        .unwrap()
        .unwrap();
    assert_eq!(checkpoint["sourceMessageCount"], 4);
}

#[tokio::test]
async fn agent_applies_a_tanstack_compaction_checkpoint_only_to_its_matching_prefix() {
    let llm = crate::tests::scripted_llm().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let repo = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let provider = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "TS compaction".into(),
            api_url: Some(format!("{}/v1", llm.base)),
            models_url: None,
            openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
            models: seed_model(ProviderKind::Openai, "gpt-4o-mini"),
            options: None,
            enabled: None,
            api_key: None,
        })
        .unwrap();
    let store = ChatPersistence::new(db.clone());
    let conversation = store
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: None,
            worklist_id: None,
        })
        .unwrap();
    let key = conversation.id.to_string();
    store
        .meta_set(
            "@tanstack/ai-compaction",
            &key,
            &json!({
                "schemaVersion": 1, "sourceMessageCount": 2,
                "sourceHash": "bd18802b138c3b4a1304d676fa3248e3692ecd3fcb44f9aed3e6749237e7a45b",
                "strategyKey": "reelvox:compaction:v2-cjk:maxTokens=64000",
                "compactedMessages": [{"role":"user","content":"TS checkpoint summary"}],
            }),
        )
        .unwrap();
    let mut source = [
        json!({"role":"user","id":"old-user","content":"Old prompt 你好🎧","createdAt":"2026-10-01T00:00:00Z","metadata":{"10":1.0,"2":1e-7}}),
        json!({"role":"assistant","id":"old-answer","content":"Original answer"}),
        json!({"role":"user","id":"recent-user","content":"Keep this suffix"}),
        json!({"role":"assistant","id":"recent-answer","content":"Suffix answer"}),
    ];
    store.save_raw_messages(conversation.id, &source).unwrap();
    let agent = agent_for(&db, &cipher);
    agent
        .stream_chat(
            "ts-checkpoint",
            chat_params(conversation.id, "Continue"),
            |_| {},
        )
        .await
        .unwrap();
    let first = llm.requests.lock().unwrap()[0].1.clone();
    assert!(first.contains("TS checkpoint summary"), "{first}");
    assert!(
        first.contains("Keep this suffix") && first.contains("Continue"),
        "{first}"
    );
    assert!(!first.contains("Original answer"), "{first}");
    assert_eq!(
        store.load_stored_messages(conversation.id).unwrap()[1].content,
        "Original answer"
    );

    source[0]["content"] = json!("Changed source");
    store.save_raw_messages(conversation.id, &source).unwrap();
    agent
        .stream_chat(
            "stale-checkpoint",
            chat_params(conversation.id, "Continue"),
            |_| {},
        )
        .await
        .unwrap();
    let requests = llm.requests.lock().unwrap();
    let second = &requests[1].1;
    assert!(
        second.contains("Changed source") && second.contains("Original answer"),
        "{second}"
    );
    assert!(!second.contains("TS checkpoint summary"));
}

#[tokio::test]
async fn running_agent_preserves_prompt_text_and_classifies_provider_failures() {
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let repo = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let store = ChatPersistence::new(db.clone());
    let service = agent_for(&db, &cipher);
    let denied = status_server(
        401,
        r#"{"error":{"message":"provider denied this request"}}"#,
        false,
    )
    .await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let refused = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    for (base, code) in [
        (denied.base, RpcErrorCode::AuthFailed),
        (refused, RpcErrorCode::NetworkError),
    ] {
        let provider = repo
            .create_provider(CreateProviderInput {
                kind: ProviderKind::Openai,
                name: format!("{code:?}"),
                api_url: Some(format!("{base}/v1")),
                models_url: None,
                openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
                models: seed_model(ProviderKind::Openai, "gpt-4o-mini"),
                options: None,
                enabled: None,
                api_key: None,
            })
            .unwrap();
        let conv = store
            .create_conversation(CreateConversationInput {
                provider_id: provider.id,
                model: None,
                title: None,
                worklist_id: None,
            })
            .unwrap();
        let prompt = "  Preserve leading and trailing spaces.  ";
        let mut chunks = Vec::new();
        let mut end = None;
        service
            .stream_chat_wire(
                "stream-error",
                chat_params(conv.id, prompt),
                |event| match event {
                    rv_core::AgentStreamWireEvent::Chunk { chunk, .. } => chunks.push(chunk),
                    rv_core::AgentStreamWireEvent::End { error, .. } => end = error,
                },
            )
            .await
            .unwrap();
        let error = end.expect("stream ended with a classified error");
        assert_eq!(error.code, code);
        assert!(
            chunks
                .iter()
                .any(|chunk| chunk["type"] == "RUN_ERROR" && chunk["code"] == code.as_str())
        );
        if code == RpcErrorCode::AuthFailed {
            assert_eq!(error.message, "provider denied this request");
        }
        assert_eq!(
            store.load_stored_messages(conv.id).unwrap()[0].content,
            prompt
        );
    }
}

#[tokio::test]
async fn anthropic_multipart_thinking_and_native_signatures_survive_replay() {
    let llm = crate::tests::scripted_llm().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let repo = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let provider = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Anthropic,
            name: "Thinking".into(),
            api_url: Some(llm.base.clone()),
            models_url: None,
            openai_api_mode: None,
            models: seed_model(ProviderKind::Anthropic, "claude-sonnet-4-5"),
            options: None,
            enabled: None,
            api_key: Some("loopback-key".into()),
        })
        .unwrap();
    let store = ChatPersistence::new(db.clone());
    let conv = store
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: None,
            worklist_id: None,
        })
        .unwrap();
    llm.scripts.lock().unwrap().push(json!({"events":[
        {"type":"message_start","message":{"id":"answer-1","type":"message","role":"assistant","content":[],"model":"claude-sonnet-4-5","stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":50,"output_tokens":0}}},
        {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}},
        {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"First trace"}},
        {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"c2lnMQ=="}},
        {"type":"content_block_stop","index":0},
        {"type":"content_block_start","index":1,"content_block":{"type":"thinking","thinking":""}},
        {"type":"content_block_delta","index":1,"delta":{"type":"thinking_delta","thinking":"Second trace"}},
        {"type":"content_block_delta","index":1,"delta":{"type":"signature_delta","signature":"c2lnMg=="}},
        {"type":"content_block_stop","index":1},
        {"type":"content_block_start","index":2,"content_block":{"type":"text","text":""}},
        {"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"Done 😃"}},
        {"type":"content_block_stop","index":2},
        {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":24}},
        {"type":"message_stop"}
    ]}));
    let service = agent_for(&db, &cipher);
    let mut chunks = Vec::new();
    service
        .stream_chat(
            "parts",
            chat_params(conv.id, "Inspect these tracks"),
            |chunk| chunks.push(chunk),
        )
        .await
        .unwrap();
    let stored = store.load_stored_messages(conv.id).unwrap();
    let answer = stored.last().unwrap();
    let thinking = answer.thinking.as_ref().unwrap();
    assert_eq!(thinking.len(), 2);
    assert_eq!(thinking[0].content, "First trace");
    assert_eq!(thinking[1].content, "Second trace");
    assert_eq!(thinking[0].signature.as_deref(), Some("c2lnMQ=="));
    assert_eq!(thinking[1].signature.as_deref(), Some("c2lnMg=="));
    assert_eq!(answer.block_order.as_ref().unwrap()[2]["length"], 7);
    let starts = chunks
        .iter()
        .filter(|chunk| chunk["type"] == "REASONING_MESSAGE_START")
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 2);
    assert_ne!(starts[0]["messageId"], starts[1]["messageId"]);
    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText":"replayed"}));
    service
        .stream_chat("parts-replay", chat_params(conv.id, "Continue"), |_| {})
        .await
        .unwrap();
    let requests = llm.requests.lock().unwrap();
    let body = &requests.last().unwrap().1;
    assert!(
        body.contains("c2lnMQ==") && body.contains("c2lnMg=="),
        "{body}"
    );
}

#[tokio::test]
async fn anthropic_stream_keeps_interleaved_parts_in_wire_and_history() {
    let llm = crate::tests::scripted_llm().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let provider = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    )
    .create_provider(CreateProviderInput {
        kind: ProviderKind::Anthropic,
        name: "Interleaved parts".into(),
        api_url: Some(llm.base.clone()),
        models_url: None,
        openai_api_mode: None,
        models: seed_model(ProviderKind::Anthropic, "claude-sonnet-4-5"),
        options: None,
        enabled: None,
        api_key: Some("loopback-key".into()),
    })
    .unwrap();
    let store = ChatPersistence::new(db.clone());
    let conv = store
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: None,
            worklist_id: None,
        })
        .unwrap();
    llm.scripts.lock().unwrap().push(json!({"pauseAt":r#""partial_json":"}""#, "events":[
        {"type":"message_start","message":{"id":"answer-1","type":"message","role":"assistant","content":[],"model":"claude-sonnet-4-5","stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":50,"output_tokens":0}}},
        {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}},
        {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"A"}},
        {"type":"content_block_stop","index":0},
        {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}},
        {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":" "}},
        {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"X🎧"}},
        {"type":"content_block_stop","index":1},
        {"type":"content_block_start","index":2,"content_block":{"type":"thinking","thinking":"B"}},
        {"type":"content_block_stop","index":2},
        {"type":"content_block_start","index":3,"content_block":{"type":"text","text":"Y"}},
        {"type":"content_block_stop","index":3},
        {"type":"content_block_start","index":4,"content_block":{"type":"tool_use","id":"toolu_first","name":"library_overview","input":{}}},
        {"type":"content_block_delta","index":4,"delta":{"type":"input_json_delta","partial_json":"{"}},
        {"type":"content_block_start","index":5,"content_block":{"type":"text","text":" \n"}},
        {"type":"content_block_stop","index":5},
        {"type":"content_block_start","index":6,"content_block":{"type":"text","text":"Z"}},
        {"type":"content_block_stop","index":6},
        {"type":"content_block_start","index":7,"content_block":{"type":"thinking","thinking":"C"}},
        {"type":"content_block_stop","index":7},
        {"type":"content_block_start","index":8,"content_block":{"type":"tool_use","id":"toolu_second","name":"list_worklists","input":{}}},
        {"type":"content_block_stop","index":8},
        {"type":"content_block_delta","index":4,"delta":{"type":"input_json_delta","partial_json":"}"}},
        {"type":"content_block_stop","index":4},
        {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":24}},
        {"type":"message_stop"}
    ]}));
    let mut chunks = Vec::new();
    let agent = agent_for(&db, &cipher);
    tokio::time::timeout(
        Duration::from_secs(4),
        agent.stream_chat("interleaved", chat_params(conv.id, "Inspect"), |chunk| {
            if chunk["type"] == "REASONING_MESSAGE_CONTENT" && chunk["delta"] == "C" {
                assert!(chunks.iter().any(
                    |chunk: &Value| chunk["type"] == "TOOL_CALL_ARGS" && chunk["delta"] == "{"
                ));
                assert!(
                    chunks
                        .iter()
                        .any(|chunk| chunk["type"] == "TEXT_MESSAGE_CONTENT"
                            && chunk["delta"] == "Z")
                );
                assert!(chunks.iter().all(|chunk| chunk["type"] != "TOOL_CALL_END"));
                llm.continue_events.notify_one();
            }
            chunks.push(chunk);
        }),
    )
    .await
    .expect("stream must deliver text and reasoning before the first tool ends")
    .unwrap();
    let wire = chunks
        .iter()
        .skip_while(|chunk| chunk["type"] != "REASONING_START")
        .take_while(|chunk| chunk["type"] != "TOOL_CALL_RESULT")
        .filter(|chunk| chunk["type"] != "RUN_FINISHED")
        .map(|chunk| {
            (
                chunk["type"].as_str().unwrap(),
                chunk["delta"]
                    .as_str()
                    .or_else(|| chunk["toolCallId"].as_str())
                    .unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        wire,
        [
            ("REASONING_START", ""),
            ("REASONING_MESSAGE_START", ""),
            ("REASONING_MESSAGE_CONTENT", "A"),
            ("REASONING_MESSAGE_END", ""),
            ("REASONING_END", ""),
            ("TEXT_MESSAGE_START", ""),
            ("TEXT_MESSAGE_CONTENT", " "),
            ("TEXT_MESSAGE_CONTENT", "X🎧"),
            ("TEXT_MESSAGE_END", ""),
            ("REASONING_START", ""),
            ("REASONING_MESSAGE_START", ""),
            ("REASONING_MESSAGE_CONTENT", "B"),
            ("REASONING_MESSAGE_END", ""),
            ("REASONING_END", ""),
            ("TEXT_MESSAGE_START", ""),
            ("TEXT_MESSAGE_CONTENT", "Y"),
            ("TEXT_MESSAGE_END", ""),
            ("TOOL_CALL_START", "call-interleaved-0-4"),
            ("TOOL_CALL_ARGS", "{"),
            ("TEXT_MESSAGE_START", ""),
            ("TEXT_MESSAGE_CONTENT", " \n"),
            ("TEXT_MESSAGE_END", ""),
            ("TEXT_MESSAGE_START", ""),
            ("TEXT_MESSAGE_CONTENT", "Z"),
            ("TEXT_MESSAGE_END", ""),
            ("REASONING_START", ""),
            ("REASONING_MESSAGE_START", ""),
            ("REASONING_MESSAGE_CONTENT", "C"),
            ("REASONING_MESSAGE_END", ""),
            ("REASONING_END", ""),
            ("TOOL_CALL_START", "call-interleaved-0-8"),
            ("TOOL_CALL_ARGS", "{}"),
            ("TOOL_CALL_END", "call-interleaved-0-8"),
            ("TOOL_CALL_ARGS", "}"),
            ("TOOL_CALL_END", "call-interleaved-0-4"),
        ]
    );
    let page = store.list_messages(conv.id, None, None).unwrap();
    let messages = page
        .rows
        .into_iter()
        .map(|row| serde_json::from_value::<StoredMessage>(row.message).unwrap())
        .collect::<Vec<_>>();
    let answer = &messages[1];
    assert_eq!(answer.content, " X🎧Y \nZ");
    let thinking = answer.thinking.as_ref().unwrap();
    assert_eq!(
        thinking
            .iter()
            .map(|part| part.content.as_str())
            .collect::<Vec<_>>(),
        ["A", "B", "C"]
    );
    assert_eq!(
        json!(answer.block_order),
        json!([
            {"type":"thinking","index":0},
            {"type":"text","length":4},
            {"type":"thinking","index":1},
            {"type":"text","length":1},
            {"type":"tool-call","id":"toolu_first"},
            {"type":"text","length":2},
            {"type":"text","length":1},
            {"type":"thinking","index":2},
            {"type":"tool-call","id":"toolu_second"}
        ])
    );
    let calls = answer.tool_calls.as_ref().unwrap();
    for (index, id) in ["toolu_first", "toolu_second"].into_iter().enumerate() {
        assert_eq!(calls[index].id, id);
        assert_eq!(calls[index].function.arguments, "{}");
        assert_eq!(messages[index + 2].tool_call_id.as_deref(), Some(id));
    }
}

#[tokio::test]
async fn concurrent_chats_stay_scoped_and_aborted_runs_release_their_claim() {
    let llm = crate::tests::scripted_llm().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let providers = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let provider = providers
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Isolated".into(),
            api_url: Some(format!("{}/v1", llm.base)),
            models_url: None,
            openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
            models: seed_model(ProviderKind::Openai, "gpt-4o-mini"),
            options: None,
            enabled: None,
            api_key: None,
        })
        .unwrap();
    let worklists = LibraryRepository::new(db.clone());
    let left = worklists.create_worklist("Left", None).unwrap().id;
    let right = worklists.create_worklist("Right", None).unwrap().id;
    let store = ChatPersistence::new(db.clone());
    let create = |worklist, model| {
        store.create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model,
            title: Some("Scoped".into()),
            worklist_id: Some(Some(worklist)),
        })
    };
    assert_eq!(
        create(left, Some("   ".into())).unwrap_err().code,
        RpcErrorCode::InvalidArgument
    );
    let a = create(left, None).unwrap();
    let b = create(right, None).unwrap();
    assert_eq!(
        store
            .list_conversations(Some(left))
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        [a.id]
    );
    llm.scripts.lock().unwrap().extend([
        json!({"finalText":"slow", "delayMs":2000}),
        json!({"finalText":"right only"}),
    ]);
    let service = Arc::new(agent_for(&db, &cipher));
    let running = service.clone();
    let a_id = a.id;
    let handle = tokio::spawn(async move {
        let mut params = chat_params(a_id, "left project");
        params.worklist_id = Some(left);
        running.stream_chat("left", params, |_| {}).await
    });
    assert!(wait_until_request_recorded(&llm.requests, 0).await);
    let conflict = service
        .stream_chat("left-duplicate", chat_params(a.id, "conflict"), |_| {})
        .await
        .unwrap_err();
    assert_eq!(conflict.code, RpcErrorCode::Conflict);
    let mut right_params = chat_params(b.id, "right project");
    right_params.worklist_id = Some(right);
    service
        .stream_chat("right", right_params, |_| {})
        .await
        .unwrap();
    handle.abort();
    assert!(handle.await.unwrap_err().is_cancelled());
    assert_eq!(service.get_status().active_streams, 0);
    let right_messages = store.load_stored_messages(b.id).unwrap();
    assert!(right_messages.iter().any(|msg| msg.content == "right only"));
    assert!(
        right_messages
            .iter()
            .all(|msg| msg.content != "left project")
    );
    assert!(
        llm.requests.lock().unwrap()[1]
            .1
            .contains(&format!("Target worklistId: {right}."))
    );
    assert!(
        llm.requests.lock().unwrap()[0]
            .1
            .contains(&format!("Target worklistId: {left}."))
    );

    let invalid = json!({"role":"assistant","content":"Keep this","thinking":"invalid prior row"});
    store
        .save_raw_messages(a.id, std::slice::from_ref(&invalid))
        .unwrap();
    let request_count = llm.requests.lock().unwrap().len();
    assert_eq!(
        service
            .stream_chat("invalid", chat_params(a.id, "do not replace"), |_| {})
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(store.load_raw_messages(a.id).unwrap(), [invalid]);
    assert_eq!(llm.requests.lock().unwrap().len(), request_count);
    assert_eq!(crate::estimate_text_tokens_cjk("😀"), 3);
}

fn agent_for(db: &LibraryDatabase, cipher: &Arc<AesGcmCipher>) -> AgentService {
    agent_with_skills(
        db,
        cipher,
        SkillsService::new(db.clone(), std::env::temp_dir()),
    )
}

fn agent_with_skills(
    db: &LibraryDatabase,
    cipher: &Arc<AesGcmCipher>,
    skills: SkillsService,
) -> AgentService {
    let mcp = Arc::new(McpManager::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
        Arc::new(|_| {}),
        Arc::new(|_| {}),
    ));
    AgentService::new(
        db.clone(),
        ProvidersRepository::new(
            db.clone(),
            SecretStore::new(db.connection().clone(), cipher.clone()),
        ),
        skills,
        ChatPersistence::new(db.clone()),
        mcp,
        Arc::new(|_| {}),
        LibraryToolsDeps {
            db: db.clone(),
            default_worklist_id: Some(db.default_worklist_id()),
            media: Arc::new(RecordingMedia {
                transcodes: Mutex::new(Vec::new()),
                dsp: Mutex::new(DspWorkspaceSettings::default()),
            }),
            emit: Arc::new(|_| {}),
            on_edit: Arc::new(|_| {}),
        },
    )
}

#[tokio::test]
async fn library_tools_cover_every_name() {
    let (db, _secrets) = open_db();
    let repo = LibraryRepository::new(db.clone());
    let report = repo
        .upsert_tracks(&[
            sample_track("/music/a.flac", "Ada"),
            sample_track("/music/b.flac", "ada"),
        ])
        .unwrap();
    let mut ids = report
        .track_ids_by_key
        .values()
        .copied()
        .collect::<Vec<_>>();
    ids.sort_unstable();
    assert!(ids.len() >= 2);
    repo.add_tracks_to_worklist(db.default_worklist_id(), &ids)
        .unwrap();
    let events = Arc::new(Mutex::new(Vec::<LibraryChangeReason>::new()));
    let sink = events.clone();
    let receipts = Arc::new(Mutex::new(Vec::<String>::new()));
    let receipt_sink = receipts.clone();
    let media = Arc::new(RecordingMedia {
        transcodes: Mutex::new(Vec::new()),
        dsp: Mutex::new(DspWorkspaceSettings::default()),
    });
    let media_read = media.clone();
    let tools = create_library_tools(LibraryToolsDeps {
        db: db.clone(),
        default_worklist_id: Some(db.default_worklist_id()),
        media,
        emit: Arc::new(move |event| {
            if let BackendEvent::LibraryChanged(payload) = event {
                sink.lock().unwrap().push(payload.reason);
            }
        }),
        on_edit: Arc::new(move |receipt: EditReceipt| {
            receipt_sink.lock().unwrap().push(receipt.tool);
        }),
    });
    assert!(
        !tools
            .iter()
            .find(|tool| tool.name().as_str() == "library_overview")
            .unwrap()
            .definition()
            .parameters
            .to_string()
            .contains("additionalProperties")
    );
    assert!(
        !run_tool(&tools, "list_worklists", json!({}))
            .await
            .unwrap()
            .as_json()
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        run_tool(&tools, "library_overview", json!({}))
            .await
            .unwrap()
            .as_json()
            .unwrap()["totalTracks"]
            .as_i64()
            .unwrap()
            >= 2
    );
    let found = run_tool(
        &tools,
        "search_tracks",
        json!({
            "text": "Ada", "worklistId": db.default_worklist_id() as f64,
            "limit": 1.0, "offset": 0.0, "filters": {"minYear": 2019.0, "maxYear": 2020.0}
        }),
    )
    .await
    .unwrap();
    assert!(
        !found
            .as_json()
            .unwrap()
            .get("rows")
            .and_then(Value::as_array)
            .unwrap()
            .is_empty()
    );
    assert!(
        run_tool(&tools, "get_tracks", json!({"ids": []}))
            .await
            .is_err()
    );
    assert!(
        run_tool(
            &tools,
            "get_tracks",
            json!({"ids": (1..=201).collect::<Vec<_>>()})
        )
        .await
        .is_err()
    );
    let got = run_tool(&tools, "get_tracks", json!({"ids": [ids[0]]}))
        .await
        .unwrap();
    assert!(got.as_json().unwrap().as_array().unwrap().len() == 1);
    assert!(
        !run_tool(&tools, "list_albums", json!({}))
            .await
            .unwrap()
            .as_json()
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
    let albums = run_tool(&tools, "list_albums", json!({})).await.unwrap();
    let album_key = albums.as_json().unwrap()[0]["key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        !run_tool(&tools, "album_tracks", json!({"albumKey": album_key}))
            .await
            .unwrap()
            .as_json()
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
    for field in ["artist", "album", "genre", "year", "format"] {
        assert!(
            run_tool(&tools, "list_values", json!({"field": field}))
                .await
                .unwrap()
                .as_json()
                .is_some()
        );
    }
    assert!(
        run_tool(&tools, "list_artist_variants", json!({}))
            .await
            .unwrap()
            .as_json()
            .is_some()
    );
    for (name, args) in [
        ("search_tracks", json!({"limit":501})),
        ("search_tracks", json!({"limit":1.5})),
        ("search_tracks", json!({"offset":9_007_199_254_740_992.0})),
        (
            "search_tracks",
            json!({"filters":{"minYear":-9_007_199_254_740_992.0}}),
        ),
        ("search_tracks", json!({"filters":{"minBitrate":-1}})),
        ("search_tracks", json!({"filters":{"maxYear":null}})),
        ("get_tracks", json!({"ids":[9_007_199_254_740_992_i64]})),
        ("list_albums", json!({"worklistId":null})),
        (
            "update_tags",
            json!({"summary":"Invalid","edits":[{"trackId":ids[0]}]}),
        ),
        (
            "update_tags",
            json!({"summary":"Invalid","edits":[{"trackId":ids[0], "fields":{}, "cover":null}]}),
        ),
        (
            "set_cover",
            json!({"summary":"Invalid","trackIds":[ids[0]],"cover":{"kind":"copy_from_track","sourceTrackId":0}}),
        ),
        (
            "set_cover",
            json!({"summary":"Invalid","trackIds":[ids[0]],"cover":{"kind":"set_base64","base64":""}}),
        ),
        (
            "transcode_tracks",
            json!({"trackIds":[ids[0]],"presetId":"flac","destDir":17}),
        ),
    ] {
        assert!(run_tool(&tools, name, args).await.is_err(), "{name}");
    }
    assert!(receipts.lock().unwrap().is_empty());
    assert!(events.lock().unwrap().is_empty());
    run_tool(
        &tools,
        "update_tags",
        json!({"summary":"fix","edits":[{"trackId": ids[0] as f64,
            "fields": {"title": {"kind": "set", "values": ["Renamed"]}},
            "cover":{"kind":"copy_from_track","sourceTrackId":ids[1] as f64}}]}),
    )
    .await
    .unwrap();
    run_tool(
        &tools,
        "set_cover",
        json!({"summary":"cover","trackIds":[ids[0] as f64],
            "cover":{"kind":"copy_from_track","sourceTrackId":ids[1] as f64}}),
    )
    .await
    .unwrap();
    run_tool(
        &tools,
        "set_cover",
        json!({"summary":"cover","trackIds":[ids[0]],"cover":{"kind":"set_base64","base64":"aGVsbG8="}}),
    )
    .await
    .unwrap();
    run_tool(
        &tools,
        "set_cover",
        json!({"summary":"clear","trackIds":[ids[0]],"cover":{"kind":"clear"}}),
    )
    .await
    .unwrap();
    run_tool(&tools, "undo_edit", json!({"batchId": 4.0}))
        .await
        .unwrap();
    run_tool(
        &tools,
        "import_paths",
        json!({"paths": ["/music/new.flac"]}),
    )
    .await
    .unwrap();
    let before = repo
        .query_tracks(&rv_core::LibraryQuery {
            worklist_id: Some(db.default_worklist_id()),
            ..rv_core::LibraryQuery::default()
        })
        .unwrap()
        .total;
    run_tool(
        &tools,
        "remove_from_worklist",
        json!({"trackIds": [ids[0]]}),
    )
    .await
    .unwrap();
    let after = repo
        .query_tracks(&rv_core::LibraryQuery {
            worklist_id: Some(db.default_worklist_id()),
            ..rv_core::LibraryQuery::default()
        })
        .unwrap()
        .total;
    assert!(after < before);
    let out = std::env::temp_dir().join("out");
    run_tool(
        &tools,
        "transcode_tracks",
        json!({"trackIds":[ids[1]],"presetId":"flac","destDir":out}),
    )
    .await
    .unwrap();
    let recorded = media_read.transcodes.lock().unwrap();
    assert_eq!(recorded[0].dest_dir.as_deref(), out.to_str());
    assert_eq!(recorded[0].track_ids, vec![ids[1]]);
    let reasons = events.lock().unwrap().clone();
    assert!(reasons.contains(&LibraryChangeReason::Edit));
    assert!(reasons.contains(&LibraryChangeReason::Undo));
    assert!(reasons.contains(&LibraryChangeReason::Import));
    assert!(reasons.contains(&LibraryChangeReason::Worklists));
    let names = receipts.lock().unwrap().clone();
    assert!(names.contains(&"update_tags".to_owned()));
    assert!(names.contains(&"set_cover".to_owned()));
    assert!(names.contains(&"undo_edit".to_owned()));
    let _ = FieldAction::Keep;
    let _ = CoverEdit::CopyFromTrack { source_track_id: 1 };
}

#[tokio::test]
async fn library_tools_register_18_tools_9_skills_and_enforce_slot_b_backup_with_anti_clip_preamp()
{
    assert_eq!(crate::tool_names().len(), 18);
    assert_eq!(crate::tool_name::ALL.len(), 18);
    assert_eq!(crate::tool_name::WRITES.len(), 6);
    assert!(crate::tool_name::WRITES.contains(&crate::tool_name::APPLY_DSP_PRESET));
    assert_eq!(crate::builtin_skill_parse_count(), 9);

    let (db, _secrets) = open_db();
    let repo = LibraryRepository::new(db.clone());
    let report = repo
        .upsert_tracks(&[
            sample_track("/music/ed1.flac", "Artist"),
            sample_track("/music/ed2.flac", "Artist"),
            sample_track("/music/ed3.flac", "Artist"),
        ])
        .unwrap();
    let mut ids: Vec<i64> = report.track_ids_by_key.values().copied().collect();
    ids.sort_unstable();

    let prior_preset = DspPreset {
        id: "prior-ref".to_owned(),
        name: "Prior Reference".to_owned(),
        nodes: vec![DspChainNode {
            id: "peq-1".to_owned(),
            enabled: true,
            processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
                curve: rv_core::EqCurvePreset::Custom,
                auto_preamp: true,
                preamp_db: -2.0,
                bands: vec![PeqBandConfig {
                    enabled: true,
                    kind: PeqFilterKind::Peaking,
                    freq_hz: 1_000.0,
                    gain_db: 1.5,
                    q: 1.2,
                    channel: PeqChannelTarget::StereoLinked,
                }],
            }),
        }],
    };
    let media = Arc::new(RecordingMedia {
        transcodes: Mutex::new(Vec::new()),
        dsp: Mutex::new(DspWorkspaceSettings {
            enabled: true,
            nodes: prior_preset.nodes.clone(),
            selected_preset_id: Some("prior-ref".to_owned()),
            presets: vec![prior_preset],
        }),
    });
    let tools = create_library_tools(LibraryToolsDeps {
        db: db.clone(),
        default_worklist_id: Some(db.default_worklist_id()),
        media,
        emit: Arc::new(|_| {}),
        on_edit: Arc::new(|_| {}),
    });
    assert_eq!(tools.len(), 18);

    // Forensics & comparison ranking (pass worst first to prove ranking sorts it).
    let cmp_in = vec![ids[2], ids[1], ids[0]];
    let forensics_out = run_tool(
        &tools,
        crate::tool_name::ANALYZE_AUDIO_FORENSICS,
        json!({"trackIds": cmp_in, "forceReanalyze": true}),
    )
    .await
    .unwrap();
    assert_eq!(
        forensics_out.as_json().unwrap().as_array().unwrap().len(),
        3
    );

    // Snake case is rejected.
    assert!(
        run_tool(
            &tools,
            crate::tool_name::ANALYZE_AUDIO_FORENSICS,
            json!({"track_ids": ids}),
        )
        .await
        .is_err()
    );

    let cmp_out = run_tool(
        &tools,
        crate::tool_name::COMPARE_TRACK_MASTERINGS,
        json!({"trackIds": [ids[2], ids[1], ids[0]]}),
    )
    .await
    .unwrap();
    let cmp_json = cmp_out.as_json().unwrap();
    // variant 0 (ids[2]) is VerifiedLossless DR13, variant 1 (ids[1]) is PaddedBitDepth,
    // variant 2 (ids[0]) is clipped SuspectLossyTranscode.
    assert_eq!(cmp_json["recommendedTrackId"], ids[2]);
    let ranked = cmp_json["ranked"].as_array().unwrap();
    assert_eq!(ranked[0]["trackId"], ids[2]);
    assert_eq!(ranked[1]["trackId"], ids[1]);
    assert_eq!(ranked[2]["trackId"], ids[0]);

    let initial_dsp = run_tool(&tools, crate::tool_name::GET_DSP_CHAIN, json!({}))
        .await
        .unwrap();
    assert_eq!(
        initial_dsp.as_json().unwrap()["presets"][0]["name"],
        "Prior Reference"
    );

    // Apply +9.0 dB bass boost even with preampDb=0.0 -> must preserve Prior Reference in presets and set preampDb <= -9.2.
    let applied = run_tool(
        &tools,
        crate::tool_name::APPLY_DSP_PRESET,
        json!({
            "preset": {
                "id": "harman-bass",
                "name": "Harman Bass Boost",
                "nodes": [{
                    "id": "peq-bass",
                    "enabled": true,
                    "processor": {
                        "kind": "parametric-eq",
                        "curve": "custom",
                        "preampDb": 0.0,
                        "autoPreamp": false,
                        "bands": [{
                            "enabled": true,
                            "kind": "low-shelf",
                            "freqHz": 105.0,
                            "gainDb": 9.0,
                            "q": 0.707,
                            "channel": "stereo-linked"
                        }]
                    }
                }]
            },
            "enableDsp": true
        }),
    )
    .await
    .unwrap();
    let applied_json = applied.as_json().unwrap();
    assert_eq!(applied_json["enabled"], true);
    assert_eq!(applied_json["selectedPresetId"], "harman-bass");
    assert_eq!(applied_json["presets"][0]["name"], "Prior Reference");
    assert_eq!(applied_json["presets"][1]["name"], "Harman Bass Boost");
    let preamp = applied_json["nodes"][0]["processor"]["preampDb"]
        .as_f64()
        .unwrap();
    assert!(
        preamp <= -9.2,
        "expected anti-clipping preamp <= -9.2 dB for +9.0 dB boost, got {preamp}"
    );
}

#[tokio::test]
async fn skills_reject_disabled_only_and_traversal() {
    let (db, _) = open_db();
    let skills = SkillsService::new_sqlite(db);
    assert!(
        skills
            .list()
            .unwrap()
            .iter()
            .any(|skill| skill.name == "tag-conventions")
    );
    // Built-in skills cannot be disabled.
    assert_eq!(
        skills.set_enabled("album-cleanup", false).unwrap_err().code,
        RpcErrorCode::Conflict
    );
    let only = skills.tools(Some(&["tag-conventions".into()])).unwrap();
    assert!(only[0].run(json!({"name": "album-cleanup"})).await.is_err());

    skills
        .create_user_skill(SaveUserSkillInput {
            original_name: None,
            name: "demo-skill".to_owned(),
            display_name: Some("Demo".to_owned()),
            description: "Demo.".to_owned(),
            allowed_tools: vec![],
            markdown_body: "Body.\n".to_owned(),
            enabled: true,
        })
        .unwrap();
    skills
        .set_user_skill_resource("demo-skill", "references/guide.txt", b"guide")
        .unwrap();
    assert_eq!(
        skills
            .create_user_skill(SaveUserSkillInput {
                original_name: None,
                name: "demo-skill".to_owned(),
                display_name: None,
                description: "Dup.".to_owned(),
                allowed_tools: vec![],
                markdown_body: "Dup.\n".to_owned(),
                enabled: true,
            })
            .unwrap_err()
            .code,
        RpcErrorCode::AlreadyExists
    );
    let tools = skills.tools(None).unwrap();
    let loaded = tools[0].run(json!({"name": "demo-skill"})).await.unwrap();
    assert!(loaded.as_text().unwrap().contains("Body"));
    let resource = tools[1]
        .run(json!({"name": "demo-skill", "path": "references/guide.txt"}))
        .await
        .unwrap();
    assert_eq!(resource.as_text().unwrap(), "guide");
    assert!(
        tools[1]
            .run(json!({"name": "demo-skill", "path": "../SKILL.md"}))
            .await
            .is_err()
    );
    skills.set_enabled("demo-skill", false).unwrap();
    let err = skills.tools(None).unwrap()[0]
        .run(json!({"name": "demo-skill"}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("disabled") || err.to_string().contains("not allowed"));
    assert!(
        skills.tools(None).unwrap()[1]
            .run(json!({"name": "demo-skill", "path": "references/guide.txt"}))
            .await
            .is_err()
    );
    skills.delete_skill("demo-skill").unwrap();
    assert!(skills.get("demo-skill").is_err());
}

#[tokio::test]
async fn skill_catalog_embeds_assets_skills_and_protects_builtins_while_storing_user_skills_in_sqlite()
 {
    let (db, _) = open_db();
    let skills = SkillsService::new_sqlite(db);
    let catalog = skills.list().unwrap();
    assert_eq!(
        catalog
            .iter()
            .map(|item| item.name.as_str())
            .collect::<Vec<_>>(),
        [
            "album-cleanup",
            "artist-normalization",
            "audio-forensics",
            "headphone-eq-tuning",
            "import-new-music",
            "library-health-check",
            "metadata-lookup",
            "tag-conventions",
            "transcode-for-device",
        ]
    );
    assert!(
        catalog
            .iter()
            .all(|item| item.source == rv_core::SkillSourceKind::Builtin && item.enabled)
    );
    for item in &catalog {
        if item.name == "tag-conventions" {
            assert_eq!(
                item.resources,
                ["references/field-formats.md", "references/text-fidelity.md"]
            );
        } else {
            assert!(item.resources.is_empty(), "{}", item.name);
        }
    }
    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/skills");
    for item in std::fs::read_dir(assets).unwrap() {
        let entry = item.unwrap();
        if !entry.file_type().unwrap().is_dir() {
            continue;
        }
        let name = entry.file_name().into_string().unwrap();
        let detail = skills.get(&name).unwrap();
        let expected_raw = std::fs::read_to_string(entry.path().join("SKILL.md")).unwrap();
        assert_eq!(detail.raw_markdown, expected_raw);
    }

    // Built-in names cannot be overwritten by user skills.
    assert_eq!(
        skills
            .create_user_skill(SaveUserSkillInput {
                original_name: None,
                name: "album-cleanup".to_owned(),
                display_name: None,
                description: "Attempted override.".to_owned(),
                allowed_tools: vec![],
                markdown_body: "Not allowed.".to_owned(),
                enabled: true,
            })
            .unwrap_err()
            .code,
        RpcErrorCode::Conflict
    );

    let created = skills
        .create_user_skill(SaveUserSkillInput {
            original_name: None,
            name: "custom-album-rules".to_owned(),
            display_name: Some("Custom Album Rules".to_owned()),
            description: "Local rules.".to_owned(),
            allowed_tools: vec!["get_tracks".to_owned(), "list_values".to_owned()],
            markdown_body: "Local body.".to_owned(),
            enabled: true,
        })
        .unwrap();
    assert_eq!(created.summary.allowed_tools, ["get_tracks", "list_values"]);
    assert_eq!(created.body, "Local body.");
    assert_eq!(created.summary.source, rv_core::SkillSourceKind::User);

    let integration = skills
        .agent_integration(None, ProviderKind::Anthropic)
        .unwrap();
    assert_eq!(integration.state["activated"], json!([]));
    assert!(
        integration
            .instructions
            .contains("<skill name=\"custom-album-rules\">Local rules.</skill>")
    );
    assert!(!integration.instructions.contains("Local body."));
    assert!(
        crate::parse_skill(
            "--- lookalike
name: test
description: Foo
---
Body"
        )
        .is_err()
    );
    assert!(
        crate::parse_skill(
            "---
name: test
description: Foo
---wrong
Body"
        )
        .is_err()
    );
}

#[tokio::test]
async fn skill_activation_and_resource_results_match_agent_wire_shapes() {
    let llm = crate::tests::scripted_llm().await;
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = open_db();
    let legacy_skill_dir = dir.path().join("skills").join("custom-cleanup");
    for name in ["references", "assets", "notes"] {
        std::fs::create_dir_all(legacy_skill_dir.join(name)).unwrap();
    }
    std::fs::write(
        legacy_skill_dir.join("SKILL.md"),
        "---\nname: custom-cleanup\ndescription: Example cleanup. Trigger phrases: fix my tags.\ncompatibility: Local files\n---\nUse the custom workflow.\n",
    )
    .unwrap();
    std::fs::write(
        legacy_skill_dir.join("references/guide.md"),
        "A local guide.",
    )
    .unwrap();
    std::fs::write(legacy_skill_dir.join("assets/detail.bin"), [0x00, 0xff]).unwrap();
    std::fs::write(legacy_skill_dir.join("notes/hidden.txt"), "private").unwrap();
    // One-time legacy disk folder import brings `custom-cleanup` + `references/*` + `assets/*` into SQLite!
    let skills = SkillsService::new(db.clone(), dir.path());
    let selected = ["custom-cleanup".to_owned()];
    let integration = skills
        .agent_integration(Some(&selected), ProviderKind::Openai)
        .unwrap();
    assert!(integration.instructions.contains("## Available skills"));
    let load = &integration.tools[0];
    let read = &integration.tools[1];
    let args = json!({"name":"custom-cleanup"});
    let loaded = load.run(args.clone()).await.unwrap();
    let loaded = loaded.as_json().unwrap();
    assert_eq!(loaded["content"], "Use the custom workflow.");
    assert_eq!(loaded["compatibility"], "Local files");
    assert_eq!(loaded["scripts"], json!([]));
    assert_eq!(loaded["resources"].as_array().unwrap().len(), 2);
    let repeat = load.run(args).await.unwrap();
    assert!(
        repeat.as_json().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("already loaded")
    );
    let binary = read
        .run(json!({"skill":"custom-cleanup","path":"assets/detail.bin"}))
        .await
        .unwrap();
    assert_eq!(
        binary.as_json().unwrap(),
        &json!({"skill":"custom-cleanup","path":"assets/detail.bin","content":"AP8=","encoding":"base64"})
    );
    assert!(
        read.run(json!({"skill":"custom-cleanup","path":"notes/hidden.txt"}))
            .await
            .is_err()
    );

    let cipher = Arc::new(AesGcmCipher::generate());
    let repo = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let provider = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Skills wire".into(),
            api_url: Some(format!("{}/v1", llm.base)),
            models_url: None,
            openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
            models: seed_model(ProviderKind::Openai, "gpt-4o-mini"),
            options: None,
            enabled: None,
            api_key: None,
        })
        .unwrap();
    let store = ChatPersistence::new(db.clone());
    let conv = store
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: None,
            worklist_id: None,
        })
        .unwrap();
    llm.scripts.lock().unwrap().push(json!({
        "toolCalls":[
            {"toolName":"load_skill","args":{"name":"custom-cleanup"}},
            {"toolName":"read_skill_resource","args":{"skill":"custom-cleanup","path":"references/guide.md"}}
        ],
        "finalText":"Read the workflow."
    }));
    let agent = agent_with_skills(&db, &cipher, skills);
    let mut params = chat_params(conv.id, "Please fix my tags.");
    params.skill_names = Some(selected.into());
    let mut chunks = Vec::new();
    agent
        .stream_chat("skills-wire", params, |chunk| chunks.push(chunk))
        .await
        .unwrap();
    let request: Value = serde_json::from_str(&llm.requests.lock().unwrap()[0].1).unwrap();
    assert!(
        !request["messages"]
            .to_string()
            .contains("Use the custom workflow.")
    );
    assert!(request["messages"].to_string().contains("Example cleanup."));
    let tool = |name| {
        request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["function"]["name"] == name)
            .unwrap()
    };
    let update = &tool("update_tags")["function"]["parameters"];
    assert!(update["properties"].get("worklistId").is_none());
    for schema in [
        &update["properties"]["edits"]["items"]["properties"]["cover"],
        &tool("set_cover")["function"]["parameters"]["properties"]["cover"],
    ] {
        let branch = &schema["oneOf"][2];
        assert_eq!(branch["properties"]["kind"]["const"], "set_base64");
        assert!(branch["properties"].get("mime").is_none());
    }
    assert!(chunks.iter().any(|chunk| chunk["name"] == "skills:state"
        && chunk["value"]["catalog"][0]["name"] == "custom-cleanup"
        && chunk["value"]["activated"] == json!([])));
    let stored = store.load_stored_messages(conv.id).unwrap();
    let results: Vec<_> = stored
        .iter()
        .filter(|message| message.role == "tool")
        .map(|message| serde_json::from_str::<Value>(message.content.as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(results[0]["content"], "Use the custom workflow.");
    assert_eq!(
        results[1],
        json!({"skill":"custom-cleanup","path":"references/guide.md","content":"A local guide.","encoding":"utf8"})
    );
}

#[tokio::test]
async fn persistence_keeps_rows_and_drops_only_conversation_meta() {
    let (db, secrets) = open_db();
    let repo = ProvidersRepository::new(db.clone(), secrets);
    let provider = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Local".into(),
            api_url: Some("http://127.0.0.1:11434/v1".into()),
            models_url: None,
            openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
            models: seed_model(ProviderKind::Openai, "llama3.2"),
            options: None,
            enabled: None,
            api_key: None,
        })
        .unwrap();
    let worklist_id = db.default_worklist_id();
    let store = ChatPersistence::new(db);
    let a = store
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: Some("A".into()),
            worklist_id: Some(Some(worklist_id)),
        })
        .unwrap();
    let b = store
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: Some("B".into()),
            worklist_id: None,
        })
        .unwrap();
    assert_eq!(
        store.list_conversations(Some(worklist_id)).unwrap().len(),
        1
    );
    store.rename_conversation(a.id, "Renamed").unwrap();
    let message = |role: &str, text: &str, id: &str| StoredMessage {
        role: role.into(),
        content: json!(text),
        id: Some(id.into()),
        name: None,
        tool_call_id: None,
        tool_calls: None,
        thinking: None,
        block_order: None,
        error: None,
        mid_conversation_change: None,
        metadata: None,
        structured_output: None,
        created_at: Some("2026-01-01T00:00:00.000Z".into()),
    };
    store
        .save_stored_messages(
            a.id,
            &[
                message("user", "one", "u1"),
                message("assistant", "two", "a1"),
            ],
        )
        .unwrap();
    let first_id = store.list_messages(a.id, None, Some(10)).unwrap().rows[0].id;
    store
        .save_stored_messages(
            a.id,
            &[
                message("user", "one", "u1"),
                message("assistant", "changed", "a1"),
            ],
        )
        .unwrap();
    let page = store.list_messages(a.id, None, Some(10)).unwrap();
    assert_eq!(page.rows[0].id, first_id);
    assert_eq!(page.rows[0].created_at, "2026-01-01T00:00:00.000Z");
    assert!(page.rows[1].message.to_string().contains("changed"));
    store
        .save_stored_messages(a.id, &[message("user", "one", "u1")])
        .unwrap();
    assert_eq!(store.list_messages(a.id, None, None).unwrap().total, 1);
    let older = store.list_messages(a.id, None, Some(1)).unwrap().rows[0].id;
    assert_eq!(
        store
            .list_messages(a.id, Some(older + 1), Some(1))
            .unwrap()
            .rows
            .len(),
        1
    );
    store.meta_set("__keep__", "other", &json!(1)).unwrap();
    store
        .meta_set(
            "@tanstack/ai-compaction",
            &a.id.to_string(),
            &json!({"kept": true}),
        )
        .unwrap();
    store.delete_conversation(a.id).unwrap();
    assert!(store.list_messages(a.id, None, None).is_err());
    assert!(
        store
            .meta_get("@tanstack/ai-compaction", &a.id.to_string())
            .unwrap()
            .is_none()
    );
    assert!(store.meta_get("__keep__", "other").unwrap().is_some());
    assert_eq!(store.list_conversations(None).unwrap()[0].id, b.id);
    assert!(crate::estimate_message_tokens_cjk(&message("user", "你好世界", "cjk")) > 4);
}

#[tokio::test]
async fn agent_multiturn_usage_cancel_and_compact() {
    let llm = crate::tests::scripted_llm().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let repo = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let provider = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Agent".into(),
            api_url: Some(format!("{}/v1", llm.base)),
            models_url: None,
            openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
            models: seed_model(ProviderKind::Openai, "gpt-4o-mini"),
            options: None,
            enabled: None,
            api_key: Some("sk".into()),
        })
        .unwrap();
    let events = Arc::new(Mutex::new(Vec::<BackendEvent>::new()));
    let sink = events.clone();
    let receipts = Arc::new(Mutex::new(Vec::<String>::new()));
    let receipt_sink = receipts.clone();
    let service = AgentService::new(
        db.clone(),
        ProvidersRepository::new(
            db.clone(),
            SecretStore::new(db.connection().clone(), cipher.clone()),
        ),
        SkillsService::new(db.clone(), std::env::temp_dir()),
        ChatPersistence::new(db.clone()),
        Arc::new(McpManager::new(
            db.clone(),
            SecretStore::new(db.connection().clone(), cipher.clone()),
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        )),
        Arc::new(move |event| sink.lock().unwrap().push(event)),
        LibraryToolsDeps {
            db: db.clone(),
            default_worklist_id: Some(db.default_worklist_id()),
            media: Arc::new(RecordingMedia {
                transcodes: Mutex::new(Vec::new()),
                dsp: Mutex::new(DspWorkspaceSettings::default()),
            }),
            emit: Arc::new(|_| {}),
            on_edit: Arc::new(move |receipt: EditReceipt| {
                receipt_sink.lock().unwrap().push(receipt.tool)
            }),
        },
    );
    let conv = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: Some("gpt-4o-mini".into()),
            title: None,
            worklist_id: None,
        })
        .unwrap();
    llm.scripts.lock().unwrap().push(json!({
        "toolCalls": [{"toolName": "library_overview", "args": {}}],
        "toolCallUsage": {"promptTokens": 100, "completionTokens": 20, "totalTokens": 120, "reasoningTokens": 4},
        "finalText": "Overview done",
        "reasoningText": "thinking",
        "finalUsage": {"promptTokens": 30, "completionTokens": 10, "totalTokens": 40, "reasoningTokens": 6}
    }));
    let chunks = Arc::new(Mutex::new(Vec::<Value>::new()));
    let chunk_sink = chunks.clone();
    service
        .stream_chat("run-1", chat_params(conv.id, "Inspect"), move |chunk| {
            chunk_sink.lock().unwrap().push(chunk);
        })
        .await
        .unwrap();
    assert_eq!(
        ChatPersistence::new(db.clone())
            .get_conversation(conv.id)
            .unwrap()
            .title
            .as_deref(),
        Some("Inspect")
    );
    let chunks = chunks.lock().unwrap().clone();
    let seqs = chunks
        .iter()
        .map(|chunk| chunk["seq"].as_u64().expect("seq"))
        .collect::<Vec<_>>();
    assert!(seqs.windows(2).all(|pair| pair[1] > pair[0]), "{seqs:?}");
    let types = chunks
        .iter()
        .filter_map(|chunk| chunk.get("type").and_then(Value::as_str))
        .collect::<Vec<_>>();
    assert_eq!(
        types.iter().filter(|kind| **kind == "RUN_FINISHED").count(),
        2
    );
    assert!(types.contains(&"RUN_STARTED"));
    assert!(types.contains(&"TOOL_CALL_START"));
    assert!(types.contains(&"TOOL_CALL_RESULT"));
    assert!(types.contains(&"TEXT_MESSAGE_START"));
    assert!(types.contains(&"TEXT_MESSAGE_END"));
    assert!(types.contains(&"REASONING_START"));
    assert!(types.contains(&"REASONING_END"));
    let usage = chunks
        .iter()
        .filter(|chunk| chunk["type"] == "RUN_FINISHED")
        .map(|chunk| extract_usage_from_run_finished_chunk(chunk.get("usage"), None).unwrap())
        .map(|usage| {
            (
                usage.input_tokens,
                usage.output_tokens,
                usage.reasoning_tokens,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(usage, [(100, 20, Some(4)), (30, 10, Some(6))]);
    let first_finish = types
        .iter()
        .position(|kind| *kind == "RUN_FINISHED")
        .unwrap();
    let tool_result = types
        .iter()
        .position(|kind| *kind == "TOOL_CALL_RESULT")
        .unwrap();
    assert!(first_finish < tool_result);
    let stored = ChatPersistence::new(db.clone())
        .load_stored_messages(conv.id)
        .unwrap();
    let tool_turn = stored
        .iter()
        .find(|message| message.tool_calls.is_some())
        .expect("tool turn");
    let order = tool_turn.block_order.as_ref().expect("tool block order");
    assert!(
        order.iter().any(|block| block["type"] == "tool-call"),
        "{order:?}"
    );
    let final_turn = stored
        .iter()
        .rev()
        .find(|message| message.role == "assistant" && message.tool_calls.is_none())
        .expect("final assistant");
    let final_order = final_turn.block_order.as_ref().expect("final block order");
    assert!(
        final_order.iter().any(|block| block["type"] == "thinking"),
        "{final_order:?}"
    );
    assert!(
        final_order.iter().any(|block| block["type"] == "text"),
        "{final_order:?}"
    );
    assert!(stored.iter().any(|message| message.role == "tool"));
    let trailing = stored
        .iter()
        .rev()
        .find(|message| message.role == "assistant")
        .unwrap();
    assert!(
        trailing.thinking.as_ref().unwrap()[0]
            .content
            .contains("thinking")
    );
    assert!(trailing.metadata.as_ref().unwrap().get("usage").is_some());
    let tool_ids: Vec<_> = chunks
        .iter()
        .filter(|chunk| chunk["type"] == "TOOL_CALL_START" || chunk["type"] == "TOOL_CALL_RESULT")
        .map(|chunk| chunk["toolCallId"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(tool_ids[0], tool_ids[1]);

    ChatPersistence::new(db.clone())
        .save_stored_messages(
            conv.id,
            &[
                stored_user("same"),
                stored_assistant("first"),
                stored_user("same"),
            ],
        )
        .unwrap();
    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText": "kept"}));
    service
        .stream_chat("run-repeat", chat_params(conv.id, "same"), |_| {})
        .await
        .unwrap();
    let after = ChatPersistence::new(db.clone())
        .load_stored_messages(conv.id)
        .unwrap();
    assert!(
        after
            .iter()
            .filter(|message| message.role == "user" && message.content.as_str() == Some("same"))
            .count()
            >= 2
    );

    let cancel_conv = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: Some("cancel".into()),
            worklist_id: None,
        })
        .unwrap();
    llm.scripts.lock().unwrap().push(json!({
        "finalText": "slow",
        "delayMs": 2000,
        "finalUsage": {"promptTokens": 9, "completionTokens": 9, "totalTokens": 18}
    }));
    let service = Arc::new(service);
    let running = service.clone();
    let seen_before_cancel = llm.requests.lock().unwrap().len();
    let handle = tokio::spawn(async move {
        running
            .stream_chat("cancel-me", chat_params(cancel_conv.id, "Abort"), |_| {})
            .await
    });
    wait_for_active_streams(&service, 1).await;
    assert_eq!(service.get_status().active_streams, 1);
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event, BackendEvent::AgentStatus(_)))
    );
    assert!(service.cancel_stream("cancel-me"));
    handle.await.unwrap().unwrap();
    assert_eq!(service.get_status().active_streams, 0);
    if !wait_until_request_recorded(&llm.requests, seen_before_cancel).await {
        llm.scripts.lock().unwrap().clear();
    }

    let cancel_by_conversation = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: Some("cancel-conversation".into()),
            worklist_id: None,
        })
        .unwrap();
    llm.scripts.lock().unwrap().push(json!({
        "finalText": "slow-conversation",
        "delayMs": 2000,
        "finalUsage": {"promptTokens": 1, "completionTokens": 1, "totalTokens": 2}
    }));
    let running = service.clone();
    let conversation_id = cancel_by_conversation.id;
    let seen_before_conversation = llm.requests.lock().unwrap().len();
    let handle = tokio::spawn(async move {
        running
            .stream_chat(
                "cancel-conversation",
                chat_params(conversation_id, "Abort conversation"),
                |_| {},
            )
            .await
    });
    wait_for_active_streams(&service, 1).await;
    assert_eq!(service.get_status().active_streams, 1);
    assert!(service.cancel_conversation(conversation_id) >= 1);
    handle.await.unwrap().unwrap();
    assert_eq!(service.get_status().active_streams, 0);
    if !wait_until_request_recorded(&llm.requests, seen_before_conversation).await {
        llm.scripts.lock().unwrap().clear();
    }
    let cancelled = ChatPersistence::new(db.clone())
        .load_stored_messages(cancel_conv.id)
        .unwrap();
    assert!(cancelled.iter().all(|message| {
        message
            .metadata
            .as_ref()
            .and_then(|meta| meta.get("usage"))
            .is_none()
    }));

    let compact = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: Some("compact".into()),
            worklist_id: None,
        })
        .unwrap();
    assert!(
        !service
            .compact_conversation(compact.id)
            .await
            .unwrap()
            .compacted
    );
    let bulky = "x".repeat(800);
    ChatPersistence::new(db.clone())
        .save_stored_messages(
            compact.id,
            &[
                stored_user(&bulky),
                stored_assistant(&bulky),
                stored_user(&format!("{bulky} more")),
                stored_assistant(&format!("reply {bulky}")),
            ],
        )
        .unwrap();
    llm.scripts.lock().unwrap().push(json!({"httpStatus": 500}));
    assert!(service.compact_conversation(compact.id).await.is_err());
    let seen_before_hold = llm.requests.lock().unwrap().len();
    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText": "summary", "delayMs": 2000}));
    let service2 = service.clone();
    let compact_id = compact.id;
    let handle = tokio::spawn(async move {
        service2
            .stream_chat("hold", chat_params(compact_id, "hold"), |_| {})
            .await
    });
    wait_for_active_streams(&service, 1).await;
    assert_eq!(service.get_status().active_streams, 1);
    assert_eq!(
        service
            .compact_conversation(compact.id)
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::Conflict
    );
    service.cancel_stream("hold");
    let _ = handle.await;
    wait_until_request_recorded(&llm.requests, seen_before_hold).await;
    llm.scripts.lock().unwrap().clear();
    ChatPersistence::new(db.clone())
        .meta_set(
            "@tanstack/ai-compaction",
            &compact.id.to_string(),
            &json!(1),
        )
        .unwrap();
    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText": "Earlier summary"}));
    let done = service.compact_conversation(compact.id).await.unwrap();
    assert!(done.compacted);
    assert!(done.messages_after < done.messages_before);
    let compacted = ChatPersistence::new(db.clone())
        .load_stored_messages(compact.id)
        .unwrap();
    assert_eq!(compacted.len(), 3);
    assert!(compacted[0].content.to_string().contains("Earlier summary"));
    assert!(
        ChatPersistence::new(db.clone())
            .meta_get("@tanstack/ai-compaction", &compact.id.to_string())
            .unwrap()
            .is_none()
    );
    repo.delete_provider(provider.id).unwrap();
    let fallback = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Fallback".into(),
            api_url: Some(format!("{}/v1", llm.base)),
            models_url: None,
            openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
            models: seed_model(ProviderKind::Openai, "gpt-4o-mini"),
            options: None,
            enabled: None,
            api_key: Some("sk2".into()),
        })
        .unwrap();
    assert!(fallback.enabled);
    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText": "via default"}));
    assert!(
        service
            .compact_conversation(compact.id)
            .await
            .unwrap()
            .compacted
    );

    let tiny = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: fallback.id,
            model: None,
            title: Some("tiny".into()),
            worklist_id: None,
        })
        .unwrap();
    ChatPersistence::new(db.clone())
        .save_stored_messages(
            tiny.id,
            &[
                stored_user("hi"),
                stored_assistant("ok"),
                stored_user("next"),
                stored_assistant("done"),
            ],
        )
        .unwrap();
    ChatPersistence::new(db.clone())
        .meta_set("@tanstack/ai-compaction", &tiny.id.to_string(), &json!(1))
        .unwrap();
    let skipped = service.compact_conversation(tiny.id).await.unwrap();
    assert!(!skipped.compacted);
    assert_eq!(skipped.tokens_after, skipped.tokens_before);
    assert_eq!(skipped.messages_after, skipped.messages_before);
    assert!(
        ChatPersistence::new(db.clone())
            .meta_get("@tanstack/ai-compaction", &tiny.id.to_string())
            .unwrap()
            .is_some()
    );

    let paired = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: fallback.id,
            model: None,
            title: Some("paired".into()),
            worklist_id: None,
        })
        .unwrap();
    let long = "y".repeat(800);
    let mut tool_assistant = stored_assistant("call");
    tool_assistant.tool_calls = Some(vec![crate::StoredToolCall {
        id: "call-keep".into(),
        call_type: "function".into(),
        function: crate::StoredFunction {
            name: "lookup".into(),
            arguments: "{}".into(),
        },
        metadata: None,
    }]);
    let mut tool_message = stored_user("tool-body");
    tool_message.role = "tool".into();
    tool_message.tool_call_id = Some("call-keep".into());
    tool_message.name = Some("lookup".into());
    ChatPersistence::new(db.clone())
        .save_stored_messages(
            paired.id,
            &[
                stored_user(&long),
                stored_assistant(&long),
                tool_assistant,
                tool_message,
            ],
        )
        .unwrap();
    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText": "paired summary"}));
    let paired_result = service.compact_conversation(paired.id).await.unwrap();
    assert!(paired_result.compacted);
    let paired_messages = ChatPersistence::new(db.clone())
        .load_stored_messages(paired.id)
        .unwrap();
    let call_at = paired_messages
        .iter()
        .position(|message| {
            message
                .tool_calls
                .as_ref()
                .is_some_and(|calls| !calls.is_empty())
        })
        .expect("assistant tool call kept with its result");
    assert_eq!(paired_messages[call_at + 1].role, "tool");
    assert_eq!(
        paired_messages[call_at + 1].tool_call_id.as_deref(),
        Some("call-keep")
    );
}

fn stored_user(text: &str) -> StoredMessage {
    StoredMessage {
        role: "user".into(),
        content: json!(text),
        id: None,
        name: None,
        tool_call_id: None,
        tool_calls: None,
        thinking: None,
        block_order: None,
        error: None,
        mid_conversation_change: None,
        metadata: None,
        structured_output: None,
        created_at: None,
    }
}

fn stored_assistant(text: &str) -> StoredMessage {
    StoredMessage {
        role: "assistant".into(),
        content: json!(text),
        id: None,
        name: None,
        tool_call_id: None,
        tool_calls: None,
        thinking: None,
        block_order: None,
        error: None,
        mid_conversation_change: None,
        metadata: None,
        structured_output: None,
        created_at: None,
    }
}

#[test]
fn schema_depth_and_unions_are_capped() {
    let mut nested = json!({"type": "string"});
    for _ in 0..30 {
        nested = json!({"type": "object", "properties": {"child": nested}});
    }
    let capped = to_json_schema(&nested);
    assert_eq!(capped["type"], "object");
    let union = to_json_schema(&json!({
        "type": "object",
        "properties": {"choice": {"anyOf": [{"type": "string"}, {"type": "number"}]}},
        "$defs": {"Id": {"type": "string"}}
    }));
    assert!(union["properties"]["choice"]["anyOf"].is_array());
    assert_eq!(union["$defs"]["Id"]["type"], "string");
}

#[tokio::test]
async fn mcp_streamable_json_sse_and_oauth() {
    let server = oauth_mcp_server().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let opened = Arc::new(Mutex::new(Vec::<String>::new()));
    let opened_sink = opened.clone();
    let manager = Arc::new(McpManager::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
        Arc::new(|_| {}),
        Arc::new(move |url| opened_sink.lock().unwrap().push(url)),
    ));
    let disabled = manager
        .create_server(CreateMcpServerInput {
            name: "Off".into(),
            url: format!("{}/mcp", server.base),
            enabled: Some(false),
            tool_policy: None,
            auth_kind: None,
            proxy_override: None,
            client_id: None,
            allow_insecure_http: Some(false),
            secret: None,
        })
        .unwrap();
    assert_eq!(
        manager.connect(disabled.id).await.unwrap_err().code,
        RpcErrorCode::InvalidArgument
    );
    let json_server = manager
        .create_server(CreateMcpServerInput {
            name: "Docs".into(),
            url: format!("{}/mcp", server.base),
            enabled: Some(true),
            tool_policy: Some(
                [
                    ("hidden".into(), rv_core::McpToolPolicy::Disabled),
                    ("ping".into(), rv_core::McpToolPolicy::AlwaysAllow),
                    ("blank".into(), rv_core::McpToolPolicy::AlwaysAllow),
                ]
                .into(),
            ),
            auth_kind: Some(McpAuthKind::Token),
            proxy_override: None,
            client_id: None,
            allow_insecure_http: Some(false),
            secret: Some(McpSecretInput {
                token: Some("access-1".into()),
                headers: None,
                client_secret: None,
                proxy_password: None,
            }),
        })
        .unwrap();
    let status = manager.connect(json_server.id).await.unwrap();
    assert_eq!(status.state, McpConnectionState::Connected);
    let tools = manager.list_tools(Some(json_server.id)).unwrap();
    assert!(
        tools.iter().any(
            |tool| tool.raw_name == "hidden" && tool.policy == rv_core::McpToolPolicy::Disabled
        )
    );
    assert!(
        tools
            .iter()
            .any(|tool| tool.raw_name == "ping"
                && tool.policy == rv_core::McpToolPolicy::AlwaysAllow)
    );
    assert!(
        tools
            .iter()
            .any(|tool| tool.raw_name == "blank" && tool.description.is_empty()),
        "{tools:?}"
    );
    let agent_tools = manager.build_agent_tools().unwrap();
    assert!(
        agent_tools
            .iter()
            .any(|tool| tool.name().as_str().contains("ping"))
    );
    assert!(
        agent_tools
            .iter()
            .all(|tool| !tool.name().as_str().contains("hidden"))
    );
    let blank = agent_tools
        .iter()
        .find(|tool| tool.name().as_str().contains("blank"))
        .expect("blank tool");
    assert!(
        blank.definition().description.contains("Docs: blank"),
        "{}",
        blank.definition().description
    );
    assert!(
        server
            .posts
            .lock()
            .unwrap()
            .iter()
            .any(|head| { head.contains("mcp-protocol-version") }),
        "{:?}",
        server.posts.lock().unwrap()
    );
    let llm = crate::tests::scripted_llm().await;
    let mcp_provider = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    )
    .create_provider(CreateProviderInput {
        kind: ProviderKind::Openai,
        name: "McpAgent".into(),
        api_url: Some(format!("{}/v1", llm.base)),
        models_url: None,
        openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
        models: seed_model(ProviderKind::Openai, "gpt-4o-mini"),
        options: None,
        enabled: None,
        api_key: Some("sk".into()),
    })
    .unwrap();
    let mcp_conv = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: mcp_provider.id,
            model: Some("gpt-4o-mini".into()),
            title: Some("mcp".into()),
            worklist_id: None,
        })
        .unwrap();
    llm.scripts.lock().unwrap().push(json!({
        "toolCalls": [
            {"toolName": "mcp_docs__ping", "args": {}},
            {"toolName": "get_tracks", "args": {"ids": [0]}},
            {"toolName": "mcp_docs__blank", "args": {}}
        ],
        "finalText": "ponged"
    }));
    let mcp_chunks = Arc::new(Mutex::new(Vec::<Value>::new()));
    let mcp_sink = mcp_chunks.clone();
    let mcp_agent = AgentService::new(
        db.clone(),
        ProvidersRepository::new(
            db.clone(),
            SecretStore::new(db.connection().clone(), cipher.clone()),
        ),
        SkillsService::new(db.clone(), std::env::temp_dir()),
        ChatPersistence::new(db.clone()),
        manager.clone(),
        Arc::new(|_| {}),
        LibraryToolsDeps {
            db: db.clone(),
            default_worklist_id: Some(db.default_worklist_id()),
            media: Arc::new(RecordingMedia {
                transcodes: Mutex::new(Vec::new()),
                dsp: Mutex::new(DspWorkspaceSettings::default()),
            }),
            emit: Arc::new(|_| {}),
            on_edit: Arc::new(|_| {}),
        },
    );
    mcp_agent
        .stream_chat(
            "mcp-ping",
            chat_params(mcp_conv.id, "Ping docs"),
            move |chunk| {
                mcp_sink.lock().unwrap().push(chunk);
            },
        )
        .await
        .unwrap();
    let mcp_chunks = mcp_chunks.lock().unwrap().clone();
    let tool_start = mcp_chunks
        .iter()
        .find(|chunk| chunk["type"] == "TOOL_CALL_START")
        .expect("TOOL_CALL_START");
    assert_eq!(tool_start["toolCallName"], "mcp_docs__ping");
    let tool_result = mcp_chunks
        .iter()
        .find(|chunk| chunk["type"] == "TOOL_CALL_RESULT")
        .expect("TOOL_CALL_RESULT");
    assert!(
        tool_result["content"].to_string().contains("pong"),
        "{tool_result}"
    );
    assert!(tool_result.get("error").is_none());
    let stored = ChatPersistence::new(db.clone())
        .load_stored_messages(mcp_conv.id)
        .unwrap();
    for (name, output, error) in [
        (
            "get_tracks",
            "ids must contain positive integers",
            "ids must contain positive integers",
        ),
        ("mcp_docs__blank", " \t", "Tool execution failed"),
    ] {
        let message = stored
            .iter()
            .find(|message| message.name.as_deref() == Some(name))
            .unwrap();
        let wire_call = mcp_chunks
            .iter()
            .find(|chunk| chunk["type"] == "TOOL_CALL_START" && chunk["toolCallName"] == name)
            .unwrap();
        let result = mcp_chunks
            .iter()
            .find(|chunk| {
                chunk["type"] == "TOOL_CALL_RESULT"
                    && chunk["toolCallId"] == wire_call["toolCallId"]
                    && chunk["messageId"]
                        == format!("tool-{}", message.tool_call_id.as_deref().unwrap())
            })
            .unwrap();
        assert_eq!(result["content"], output);
        assert_eq!(result["error"], error);
        assert_eq!(message.content, output);
        assert_eq!(message.error.as_deref(), Some(error));
    }
    manager.disconnect(json_server.id).await.unwrap();
    assert!(
        !server.deletes.lock().unwrap().is_empty(),
        "session DELETE must be recorded before waiting"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let deletes = server.deletes.lock().unwrap().clone();
    assert!(
        deletes.iter().any(|headers| {
            headers.contains("authorization") && headers.contains("mcp-session-id")
        }),
        "{deletes:?}"
    );

    server.sse.store(true, std::sync::atomic::Ordering::SeqCst);
    let sse = manager
        .create_server(CreateMcpServerInput {
            name: "Events".into(),
            url: format!("{}/mcp", server.base),
            enabled: Some(true),
            tool_policy: None,
            auth_kind: Some(McpAuthKind::Headers),
            proxy_override: None,
            client_id: None,
            allow_insecure_http: None,
            secret: Some(McpSecretInput {
                token: None,
                headers: Some([("X-Test".into(), "1".into())].into()),
                client_secret: None,
                proxy_password: None,
            }),
        })
        .unwrap();
    assert_eq!(
        manager.connect(sse.id).await.unwrap().state,
        McpConnectionState::Connected
    );
    let disabled = manager
        .update_server(UpdateMcpServerInput {
            id: sse.id,
            name: None,
            url: None,
            enabled: Some(false),
            tool_policy: None,
            auth_kind: None,
            proxy_override: None,
            client_id: None,
            allow_insecure_http: None,
        })
        .expect("update_server while connected must not panic on a current-thread runtime");
    assert!(!disabled.enabled);
    manager.disconnect(sse.id).await.unwrap();

    let missing = manager
        .create_server(CreateMcpServerInput {
            name: "NeedsAuth".into(),
            url: format!("{}/mcp", server.base),
            enabled: Some(true),
            tool_policy: None,
            auth_kind: Some(McpAuthKind::Oauth),
            proxy_override: None,
            client_id: None,
            allow_insecure_http: None,
            secret: None,
        })
        .unwrap();
    server.sse.store(false, std::sync::atomic::Ordering::SeqCst);
    let auth = manager.connect(missing.id).await.unwrap();
    assert_eq!(auth.state, McpConnectionState::AuthRequired);

    let header = format!(
        "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
        server.base
    );
    assert!(
        resource_metadata_url(&format!("{}/mcp", server.base), Some(&header))
            .contains("oauth-protected-resource")
    );

    let start = manager.clone();
    let id = missing.id;
    let task = tokio::spawn(async move { start.oauth_start(id).await });
    let auth_url = wait_open(&opened).await;
    let redirect = reqwest::Url::parse(&auth_url).unwrap();
    let callback = redirect
        .query_pairs()
        .find(|(key, _)| key == "redirect_uri")
        .unwrap()
        .1
        .into_owned();
    assert!(auth_url.contains("resource="), "{auth_url}");
    assert_eq!(
        redirect
            .query_pairs()
            .find(|(key, _)| key == "scope")
            .unwrap()
            .1,
        "tools:read"
    );
    let bad = loopback_client()
        .get(format!("{callback}?code=nope&state=bad"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    assert!(
        bad.text()
            .await
            .unwrap()
            .contains("OAuth state parameter mismatch")
    );
    let mismatch = task.await.unwrap().unwrap_err();
    assert!(
        mismatch.message.contains("OAuth state parameter mismatch"),
        "{mismatch:?}"
    );
    opened.lock().unwrap().clear();
    let start = manager.clone();
    let id = missing.id;
    let task = tokio::spawn(async move { start.oauth_start(id).await });
    let auth_url = wait_open(&opened).await;
    let followed = loopback_client().get(auth_url).send().await.unwrap();
    assert!(followed.status().is_success());
    let connected = task.await.unwrap().unwrap();
    assert_eq!(connected.state, McpConnectionState::Connected);
    assert!(
        server
            .token_bodies
            .lock()
            .unwrap()
            .iter()
            .any(|body| body.contains("code_verifier") && body.contains("resource="))
    );
    assert!(pkce_s256("verifier").len() > 10);

    let pre = manager
        .create_server(CreateMcpServerInput {
            name: "Pre".into(),
            url: format!("{}/mcp", server.base),
            enabled: Some(true),
            tool_policy: None,
            auth_kind: Some(McpAuthKind::Oauth),
            proxy_override: None,
            client_id: Some("pre-client".into()),
            allow_insecure_http: None,
            secret: Some(McpSecretInput {
                token: None,
                headers: None,
                client_secret: Some("pre-secret".into()),
                proxy_password: None,
            }),
        })
        .unwrap();
    opened.lock().unwrap().clear();
    let start = manager.clone();
    let id = pre.id;
    let task = tokio::spawn(async move { start.oauth_start(id).await });
    let auth_url = wait_open(&opened).await;
    loopback_client().get(auth_url).send().await.unwrap();
    assert_eq!(
        task.await.unwrap().unwrap().state,
        McpConnectionState::Connected
    );
    let headers = server
        .controls
        .token_headers
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap();
    assert!(
        headers
            .lines()
            .any(|line| line == "authorization: Basic cHJlLWNsaWVudDpwcmUtc2VjcmV0"),
        "{headers}"
    );
    assert!(
        !server
            .token_bodies
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .contains("pre-secret")
    );
    assert!(
        server
            .register_hits
            .load(std::sync::atomic::Ordering::SeqCst)
            >= 1
    );

    manager.disconnect(pre.id).await.unwrap();
    let oauth_secrets = SecretStore::new(db.connection().clone(), cipher);
    let oauth = crate::oauth::McpOAuthProvider::new(
        pre.id,
        "Pre",
        Some("pre-client".into()),
        &oauth_secrets,
        Arc::new(|_| {}),
    );
    oauth.discover(&pre.url, None).await.unwrap();
    oauth
        .save_tokens(&crate::oauth::OAuthTokens {
            access_token: "expired".into(),
            token_type: "Bearer".into(),
            expires_in: Some(0),
            refresh_token: Some("refresh-1".into()),
            scope: None,
        })
        .unwrap();
    opened.lock().unwrap().clear();
    let refreshed = manager.connect(pre.id).await.unwrap();
    assert_eq!(refreshed.state, McpConnectionState::Connected);
    assert!(opened.lock().unwrap().is_empty());
    assert!(
        server
            .token_bodies
            .lock()
            .unwrap()
            .iter()
            .any(|body| body.contains("refresh_token"))
    );

    server
        .reject_refresh
        .store(true, std::sync::atomic::Ordering::SeqCst);
    oauth
        .save_tokens(&crate::oauth::OAuthTokens {
            access_token: "expired".into(),
            token_type: "Bearer".into(),
            expires_in: Some(0),
            refresh_token: Some("revoked-refresh".into()),
            scope: None,
        })
        .unwrap();
    opened.lock().unwrap().clear();
    let rejected = manager.connect(pre.id).await.unwrap();
    assert_eq!(rejected.state, McpConnectionState::AuthRequired);
    assert!(
        rejected
            .last_error
            .as_deref()
            .unwrap_or("")
            .contains("www-authenticate:"),
        "rejected refresh must keep the WWW-Authenticate challenge: {rejected:?}"
    );
    assert!(
        opened.lock().unwrap().is_empty(),
        "rejected refresh must not open a browser during connect"
    );
    assert!(
        oauth_secrets
            .get_secret(&format!("mcp-oauth:{}", pre.id), "tokens")
            .unwrap()
            .is_none(),
        "stale tokens must be cleared"
    );
    assert!(server.token_bodies.lock().unwrap().iter().any(|body| {
        body.contains("grant_type=refresh_token") && body.contains("revoked-refresh")
    }));

    opened.lock().unwrap().clear();
    let start = manager.clone();
    let id = pre.id;
    let task = tokio::spawn(async move { start.oauth_start(id).await });
    let auth_url = wait_open(&opened).await;
    loopback_client().get(auth_url).send().await.unwrap();
    assert_eq!(
        task.await.unwrap().unwrap().state,
        McpConnectionState::Connected
    );

    let cancel_server = manager
        .create_server(CreateMcpServerInput {
            name: "CancelMe".into(),
            url: format!("{}/mcp", server.base),
            enabled: Some(true),
            tool_policy: None,
            auth_kind: Some(McpAuthKind::Oauth),
            proxy_override: None,
            client_id: None,
            allow_insecure_http: None,
            secret: None,
        })
        .unwrap();
    let start = manager.clone();
    let id = cancel_server.id;
    opened.lock().unwrap().clear();
    let task = tokio::spawn(async move { start.oauth_start(id).await });
    let _ = wait_open(&opened).await;
    manager.oauth_cancel(cancel_server.id);
    let cancelled = task.await.unwrap();
    assert!(cancelled.is_err());

    // Visual-only network MCP: verify `McpAuthKind::Auto` discovers OAuth 2.1 on 401 RFC 9728 endpoints!
    let auto_oauth = manager
        .create_server(CreateMcpServerInput {
            name: "AutoOauthProbe".into(),
            url: format!("{}/mcp", server.base),
            enabled: Some(true),
            tool_policy: None,
            auth_kind: None, // defaults to Auto
            proxy_override: None,
            client_id: None,
            allow_insecure_http: None,
            secret: None,
        })
        .unwrap();
    let auto_status = manager.connect(auto_oauth.id).await.unwrap();
    assert_eq!(auto_status.state, McpConnectionState::AuthRequired);
    assert_eq!(auto_status.negotiated_auth, Some(McpAuthKind::Oauth));
}

#[tokio::test]
async fn streamable_mcp_resumes_primed_requests_and_accepts_json_batches() {
    let fixture = oauth_mcp_server().await;
    fixture
        .resume
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (db, secrets) = open_db();
    let manager = McpManager::new(db, secrets, Arc::new(|_| {}), Arc::new(|_| {}));
    let server = manager
        .create_server(CreateMcpServerInput {
            name: "Resumable".into(),
            url: format!("{}/mcp", fixture.base),
            enabled: Some(true),
            tool_policy: None,
            auth_kind: Some(McpAuthKind::Headers),
            proxy_override: None,
            client_id: None,
            allow_insecure_http: None,
            secret: Some(McpSecretInput {
                headers: Some(BTreeMap::from([("X-Test".into(), "1".into())])),
                ..McpSecretInput::default()
            }),
        })
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(5), manager.connect(server.id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.state, McpConnectionState::Connected, "{result:?}");
    assert_eq!(result.tool_count, 3);
    let requests = fixture.posts.lock().unwrap();
    let resumed = requests
        .iter()
        .find(|request| request.contains("last-event-id: tool-cursor"))
        .unwrap();
    assert!(resumed.starts_with("get /mcp "));
    assert!(resumed.contains("mcp-session-id: sess-1"));
    assert!(resumed.contains("mcp-protocol-version:"));
    assert!(resumed.contains("x-test: 1"));
    assert_eq!(
        fixture
            .controls
            .resume_gets
            .load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    assert!(
        requests
            .iter()
            .all(|request| !request.contains("last-event-id: corrupted"))
    );
}

#[tokio::test]
async fn persistent_sse_returns_before_eof() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0_u8; 4096];
                let header_end = loop {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let length = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                while buf.len() < header_end + length {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let body = String::from_utf8_lossy(
                    &buf[header_end..header_end + length.min(buf.len().saturating_sub(header_end))],
                )
                .to_string();
                let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let method = value.get("method").and_then(Value::as_str).unwrap_or("");
                let id = value.get("id").cloned().unwrap_or(Value::Null);
                if id.is_null() {
                    let _ = socket
                        .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                }
                let result = if method == "initialize" {
                    json!({"protocolVersion": "2025-03-26", "capabilities": {"tools": {}}, "serverInfo": {"name": "hold", "version": "1"}})
                } else if method == "tools/list" {
                    json!({"tools": [{"name": "ping", "description": "hello", "inputSchema": {"type": "object", "properties": {}}}]})
                } else {
                    json!({"content": [{"type": "text", "text": "pong"}], "isError": false})
                };
                let payload = json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
                let event = format!("data: {payload}\n\n");
                let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nmcp-session-id: held\r\nConnection: keep-alive\r\n\r\n";
                let _ = socket.write_all(headers.as_bytes()).await;
                let _ = socket.write_all(event.as_bytes()).await;
                let _ = tokio::time::sleep(Duration::from_secs(5)).await;
            });
        }
    });
    let (db, secrets) = open_db();
    let manager = McpManager::new(db.clone(), secrets, Arc::new(|_| {}), Arc::new(|_| {}));
    let server = manager
        .create_server(CreateMcpServerInput {
            name: "Hold".into(),
            url: format!("{base}/mcp"),
            enabled: Some(true),
            tool_policy: None,
            auth_kind: Some(McpAuthKind::None),
            proxy_override: None,
            client_id: None,
            allow_insecure_http: Some(true),
            secret: None,
        })
        .unwrap();
    let started = tokio::time::Instant::now();
    let status = manager.connect(server.id).await.unwrap();
    assert_eq!(status.state, McpConnectionState::Connected);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "connect waited {:?}",
        started.elapsed()
    );
    let tool = manager
        .build_agent_tools()
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let started = tokio::time::Instant::now();
    let output = tool.run(json!({})).await.unwrap();
    assert!(output.as_text().unwrap_or("").contains("pong") || output.as_json().is_some());
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "call waited {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn connected_mcp_refreshes_expiry_and_401_without_reinitializing() {
    let server = oauth_mcp_server().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let make_secrets = || SecretStore::new(db.connection().clone(), cipher.clone());
    let manager = McpManager::new(
        db.clone(),
        make_secrets(),
        Arc::new(|_| {}),
        Arc::new(|_| panic!("unexpected authorization launch")),
    );
    let configured = manager
        .create_server(CreateMcpServerInput {
            name: "Connected OAuth".into(),
            url: format!("{}/mcp", server.base),
            enabled: Some(true),
            tool_policy: None,
            auth_kind: Some(McpAuthKind::Oauth),
            proxy_override: None,
            client_id: Some("pre-client".into()),
            allow_insecure_http: None,
            secret: None,
        })
        .unwrap();
    let secrets = make_secrets();
    let vault = crate::oauth::McpOAuthProvider::new(
        configured.id,
        &configured.name,
        configured.client_id,
        &secrets,
        Arc::new(|_| {}),
    );
    vault.discover(&configured.url, None).await.unwrap();
    let token = |access: &str, ttl, refresh: &str| crate::oauth::OAuthTokens {
        access_token: access.into(),
        token_type: "Bearer".into(),
        expires_in: Some(ttl),
        refresh_token: Some(refresh.into()),
        scope: None,
    };
    vault
        .save_tokens(&token("access-1", 600, "initial"))
        .unwrap();
    assert_eq!(
        manager.connect(configured.id).await.unwrap().state,
        McpConnectionState::Connected
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if server.posts.lock().unwrap().iter().any(|head| {
            head.starts_with("get /mcp ")
                && head.contains("mcp-session-id: sess-1")
                && head.contains("mcp-protocol-version:")
        }) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let ping = manager
        .build_agent_tools()
        .unwrap()
        .into_iter()
        .find(|tool| tool.name().as_str().ends_with("__ping"))
        .unwrap();
    for (access, expiry, refresh) in [
        ("access-1", 0, "expiry-refresh"),
        ("stale-until-401", 600, "challenge-refresh"),
    ] {
        vault.save_tokens(&token(access, expiry, refresh)).unwrap();
        let pong = ping.run(json!({})).await.unwrap();
        assert!(
            pong.as_text().is_some_and(|text| text.contains("pong"))
                || pong
                    .as_json()
                    .is_some_and(|json| json.to_string().contains("pong"))
        );
        assert_eq!(
            vault.tokens().await.unwrap().unwrap().access_token,
            "refreshed"
        );
        assert!(
            server
                .token_bodies
                .lock()
                .unwrap()
                .iter()
                .any(|body| body.contains(&format!("refresh_token={refresh}")))
        );
    }
    assert_eq!(
        server
            .posts
            .lock()
            .unwrap()
            .iter()
            .filter(|head| head.starts_with("post /mcp ") && !head.contains("mcp-session-id:"))
            .count(),
        1
    );
    manager.disconnect(configured.id).await.unwrap();
    let deletes = server.deletes.lock().unwrap();
    let delete = deletes.last().unwrap();
    assert!(delete.contains("mcp-session-id: sess-1") && delete.contains("mcp-protocol-version:"));
    assert!(delete.contains("authorization: bearer refreshed"));
}

#[tokio::test]
async fn mcp_connection_cannot_publish_after_a_concurrent_update_or_delete() {
    use tokio::sync::Notify;

    let server = oauth_mcp_server().await;
    let (db, secrets) = open_db();
    let manager = Arc::new(McpManager::new(
        db,
        secrets,
        Arc::new(|_| {}),
        Arc::new(|_| {}),
    ));
    for delete in [false, true] {
        let record = manager
            .create_server(CreateMcpServerInput {
                name: format!("Race {delete}"),
                url: format!("{}/mcp", server.base),
                enabled: None,
                tool_policy: None,
                proxy_override: None,
                client_id: None,
                allow_insecure_http: None,
                auth_kind: Some(McpAuthKind::Headers),
                secret: Some(McpSecretInput {
                    token: None,
                    headers: Some([("X-Test".into(), "1".into())].into()),
                    client_secret: None,
                    proxy_password: None,
                }),
            })
            .unwrap();
        let before = server.posts.lock().unwrap().len();
        let gate = Arc::new(Notify::new());
        *server.controls.initialize_gate.lock().unwrap() = Some(gate.clone());
        let id = record.id;
        let connect = manager.clone();
        let job = tokio::spawn(async move { connect.connect(id).await });
        assert!(wait_until_request_recorded(&server.posts, before).await);
        if delete {
            manager.delete_server(id).await.unwrap();
        } else {
            manager
                .update_server(UpdateMcpServerInput {
                    id,
                    name: None,
                    url: Some(format!("{}/mcp?changed", server.base)),
                    enabled: None,
                    tool_policy: None,
                    auth_kind: None,
                    proxy_override: None,
                    client_id: None,
                    allow_insecure_http: None,
                })
                .unwrap();
        }
        gate.notify_one();
        *server.controls.initialize_gate.lock().unwrap() = None;
        let error = tokio::time::timeout(Duration::from_secs(3), job)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.code, RpcErrorCode::Conflict);
        let status = manager
            .statuses()
            .unwrap()
            .into_iter()
            .find(|status| status.server_id == id);
        if delete {
            assert!(status.is_none());
            assert_eq!(
                manager.get_server(id).unwrap_err().code,
                RpcErrorCode::NotFound
            );
        } else {
            assert_eq!(status.unwrap().state, McpConnectionState::Disconnected);
            assert!(manager.list_tools(Some(id)).unwrap().is_empty());
        }
        assert!(manager.build_agent_tools().unwrap().is_empty());
    }
}

#[tokio::test]
async fn mcp_delete_rolls_back_both_secret_namespaces_and_catalog_on_failure() {
    let (db, secrets) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let store = || SecretStore::new(db.connection().clone(), cipher.clone());
    drop(secrets);
    let manager = McpManager::new(db.clone(), store(), Arc::new(|_| {}), Arc::new(|_| {}));
    let server = manager
        .create_server(CreateMcpServerInput {
            name: "Atomic delete".into(),
            url: "http://127.0.0.1:9/mcp".into(),
            enabled: None,
            tool_policy: None,
            proxy_override: None,
            client_id: None,
            allow_insecure_http: None,
            auth_kind: Some(McpAuthKind::Oauth),
            secret: None,
        })
        .unwrap();
    let secrets = store();
    let static_ns = format!("mcp:{}", server.id);
    let oauth_ns = format!("mcp-oauth:{}", server.id);
    secrets
        .set_secret(&static_ns, "clientSecret", "fixture-static")
        .unwrap();
    secrets
        .set_secret(&oauth_ns, "tokens", "fixture-oauth")
        .unwrap();
    db.with_conn(|conn| {
        conn.execute_batch("CREATE TRIGGER deny_oauth_delete BEFORE DELETE ON encrypted_secrets
            WHEN OLD.namespace LIKE 'mcp-oauth:%' BEGIN SELECT RAISE(ABORT, 'fixture denial'); END;")?;
        Ok(())
    }).unwrap();
    assert!(manager.delete_server(server.id).await.is_err());
    assert_eq!(manager.get_server(server.id).unwrap().name, "Atomic delete");
    assert_eq!(
        secrets.require_secret(&static_ns, "clientSecret").unwrap(),
        "fixture-static"
    );
    assert_eq!(
        secrets.require_secret(&oauth_ns, "tokens").unwrap(),
        "fixture-oauth"
    );
    db.with_conn(|conn| {
        conn.execute("DROP TRIGGER deny_oauth_delete", [])?;
        Ok(())
    })
    .unwrap();
    manager.delete_server(server.id).await.unwrap();
    assert!(manager.get_server(server.id).is_err());
    assert!(secrets.list_keys(&static_ns).unwrap().is_empty());
    assert!(secrets.list_keys(&oauth_ns).unwrap().is_empty());
}

#[tokio::test]
async fn only_oauth_forbiddens_trigger_auth_and_challenged_scopes_override_metadata() {
    let ordinary_bearer = status_server_with_length(
        403,
        "policy denied",
        false,
        "policy denied".len(),
        "WWW-Authenticate: Bearer realm=\"music\"\r\n",
    )
    .await;
    let scope_body = status_server(403, r#"{"error":"insufficient_scope"}"#, false).await;
    let server = oauth_mcp_server().await;
    *server.controls.challenge_scope.lock().unwrap() = Some("tools:write offline_access");
    let (db, secrets) = open_db();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let open = opened.clone();
    let manager = Arc::new(McpManager::new(
        db,
        secrets,
        Arc::new(|_| {}),
        Arc::new(move |url| open.lock().unwrap().push(url)),
    ));
    let create = |name: &str, url, auth_kind| {
        manager
            .create_server(CreateMcpServerInput {
                name: name.into(),
                url,
                enabled: None,
                tool_policy: None,
                proxy_override: None,
                client_id: None,
                allow_insecure_http: None,
                auth_kind: Some(auth_kind),
                secret: None,
            })
            .unwrap()
    };
    for (name, url, kind) in [
        ("Policy denied", ordinary_bearer.base, McpAuthKind::Oauth),
        (
            "No OAuth provider",
            scope_body.base.clone(),
            McpAuthKind::None,
        ),
    ] {
        let id = create(name, url, kind).id;
        let failure = manager.connect(id).await.unwrap_err();
        assert_eq!(failure.code, RpcErrorCode::McpConnectFailed);
        assert!(failure.message.contains("403"));
    }
    let json_scope = create("OAuth JSON challenge", scope_body.base, McpAuthKind::Oauth);
    assert_eq!(
        manager.connect(json_scope.id).await.unwrap().state,
        McpConnectionState::AuthRequired
    );
    assert!(opened.lock().unwrap().is_empty());
    let scoped = create(
        "Scope challenge",
        format!("{}/mcp", server.base),
        McpAuthKind::Oauth,
    );
    let status = manager.connect(scoped.id).await.unwrap();
    assert_eq!(status.state, McpConnectionState::AuthRequired);
    assert!(
        status
            .last_error
            .unwrap()
            .starts_with("Authorization required www-authenticate:")
    );
    let start = manager.clone();
    let job = tokio::spawn(async move { start.oauth_start(scoped.id).await });
    let authorization = wait_open(&opened).await;
    let url = reqwest::Url::parse(&authorization).unwrap();
    assert_eq!(
        url.query_pairs().find(|(key, _)| key == "scope").unwrap().1,
        "tools:write offline_access"
    );
    assert_eq!(
        url.query_pairs()
            .find(|(key, _)| key == "prompt")
            .unwrap()
            .1,
        "consent"
    );
    let registration: Value =
        serde_json::from_str(&server.controls.registration_bodies.lock().unwrap()[0]).unwrap();
    assert_eq!(registration["scope"], "tools:write offline_access");
    assert_eq!(
        server.controls.metadata_requests.lock().unwrap()[0],
        "/.well-known/oauth-protected-resource/scope-challenge"
    );
    assert!(
        loopback_client()
            .get(url)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert_eq!(
        job.await.unwrap().unwrap().state,
        McpConnectionState::Connected
    );
}

#[tokio::test]
async fn oauth_preserves_query_identity_prefers_bound_metadata_and_leaves_scope_unset() {
    use std::sync::atomic::Ordering::Relaxed;

    let server = oauth_mcp_server().await;
    server.controls.omit_resource_scopes.store(true, Relaxed);
    server.controls.bound_metadata.store(true, Relaxed);
    let endpoint = format!("{}/mcp?tenant=music%2Flibrary", server.base);
    *server.controls.resource.lock().unwrap() = Some(endpoint.clone());
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let secrets = || SecretStore::new(db.connection().clone(), cipher.clone());
    let manager = McpManager::new(db.clone(), secrets(), Arc::new(|_| {}), Arc::new(|_| {}));
    let configured = manager
        .create_server(CreateMcpServerInput {
            name: "Query-scoped resource".into(),
            url: endpoint.clone(),
            enabled: None,
            tool_policy: None,
            proxy_override: None,
            client_id: None,
            allow_insecure_http: None,
            auth_kind: Some(McpAuthKind::Oauth),
            secret: None,
        })
        .unwrap();
    let store = secrets();
    let provider = crate::oauth::McpOAuthProvider::new(
        configured.id,
        &configured.name,
        None,
        &store,
        Arc::new(|_| {}),
    );

    let (_, auth) = provider.discover(&endpoint, None).await.unwrap();
    assert_eq!(auth.scopes_supported, ["server:admin"]);
    assert_eq!(
        server.controls.metadata_requests.lock().unwrap().as_slice(),
        ["/.well-known/oauth-protected-resource/mcp?tenant=music%2Flibrary"]
    );
    *server.controls.resource.lock().unwrap() = Some(format!("{}/mcp?tenant=other", server.base));
    assert!(
        provider
            .discover(&endpoint, None)
            .await
            .unwrap_err()
            .message
            .contains("Protected resource does not match")
    );
    *server.controls.resource.lock().unwrap() = Some(endpoint.clone());

    let bound_path = "/.well-known/oauth-protected-resource/bound?tenant=music%2Flibrary";
    let challenge = format!("Bearer resource_metadata=\"{}{bound_path}\"", server.base);
    let (_, auth) = provider
        .discover(&endpoint, Some(&challenge))
        .await
        .unwrap();
    let redirect = "http://127.0.0.1:12345/oauth/callback";
    let info = provider.ensure_client(&auth, redirect).await.unwrap();
    let registration: Value =
        serde_json::from_str(&server.controls.registration_bodies.lock().unwrap()[0]).unwrap();
    assert!(registration.get("scope").is_none());
    let authorization = provider
        .authorization_url(&auth, &info.client_id, redirect)
        .await
        .unwrap();
    let authorization = reqwest::Url::parse(&authorization).unwrap();
    assert!(authorization.query_pairs().all(|(key, _)| key != "scope"));
    assert_eq!(
        authorization
            .query_pairs()
            .find(|(key, _)| key == "resource")
            .unwrap()
            .1,
        endpoint
    );

    provider
        .save_tokens(&crate::oauth::OAuthTokens {
            access_token: "access-1".into(),
            token_type: "Bearer".into(),
            expires_in: Some(3600),
            refresh_token: None,
            scope: None,
        })
        .unwrap();
    *server.controls.issuer.lock().unwrap() = Some(format!("{}/other-issuer", server.base));
    server.controls.metadata_requests.lock().unwrap().clear();
    assert_eq!(
        manager.connect(configured.id).await.unwrap().state,
        McpConnectionState::Connected
    );
    assert_eq!(
        server.controls.metadata_requests.lock().unwrap().as_slice(),
        [bound_path]
    );
}

#[tokio::test]
async fn oauth_resource_issuer_and_stored_credentials_are_bound_to_the_server() {
    let server = oauth_mcp_server().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let store = || SecretStore::new(db.connection().clone(), cipher.clone());
    let opened = Arc::new(Mutex::new(Vec::new()));
    let open = opened.clone();
    let manager = Arc::new(McpManager::new(
        db.clone(),
        store(),
        Arc::new(|_| {}),
        Arc::new(move |url| open.lock().unwrap().push(url)),
    ));
    let summary = manager
        .create_server(CreateMcpServerInput {
            name: "Issuer bound".into(),
            url: format!("{}/mcp", server.base),
            enabled: None,
            tool_policy: None,
            proxy_override: None,
            client_id: None,
            allow_insecure_http: None,
            auth_kind: Some(McpAuthKind::Oauth),
            secret: None,
        })
        .unwrap();
    let secrets = store();
    let vault = crate::oauth::McpOAuthProvider::new(
        summary.id,
        &summary.name,
        None,
        &secrets,
        Arc::new(|_| {}),
    );
    let redirect = "http://127.0.0.1:12345/oauth/callback";
    let (_, initial) = vault.discover(&summary.url, None).await.unwrap();
    vault.ensure_client(&initial, redirect).await.unwrap();
    vault
        .save_tokens(&crate::oauth::OAuthTokens {
            access_token: "access-1".into(),
            token_type: "Bearer".into(),
            expires_in: Some(0),
            refresh_token: Some("must-stay-with-issuer".into()),
            scope: None,
        })
        .unwrap();
    assert_eq!(
        server
            .register_hits
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    *server.controls.resource.lock().unwrap() = Some(format!("{}/mc", server.base));
    let error = manager.connect(summary.id).await.unwrap_err();
    assert!(
        error.message.contains("Protected resource does not match"),
        "{error:?}"
    );
    *server.controls.resource.lock().unwrap() = None;
    *server.controls.echoed_issuer.lock().unwrap() =
        Some(format!("{}/incorrect-issuer", server.base));
    let error = manager.connect(summary.id).await.unwrap_err();
    assert!(error.message.contains("issuer does not match"), "{error:?}");
    *server.controls.echoed_issuer.lock().unwrap() = None;

    let update = |url| {
        manager
            .update_server(UpdateMcpServerInput {
                id: summary.id,
                name: None,
                url: Some(url),
                enabled: None,
                tool_policy: None,
                auth_kind: None,
                proxy_override: None,
                client_id: None,
                allow_insecure_http: None,
            })
            .unwrap()
    };
    update(format!("{}?different-tenant", summary.url));
    assert_eq!(
        manager.connect(summary.id).await.unwrap().state,
        McpConnectionState::AuthRequired
    );
    update(summary.url.clone());
    *server.controls.issuer.lock().unwrap() = Some(format!("{}/new-issuer", server.base));
    assert_eq!(
        manager.connect(summary.id).await.unwrap().state,
        McpConnectionState::AuthRequired
    );
    assert!(server.token_bodies.lock().unwrap().is_empty());
    assert!(
        server
            .posts
            .lock()
            .unwrap()
            .iter()
            .all(|header| !header.contains("authorization: bearer access-1"))
    );
    let start = manager.clone();
    let id = summary.id;
    let job = tokio::spawn(async move { start.oauth_start(id).await });
    let url = wait_open(&opened).await;
    assert_eq!(
        server
            .register_hits
            .load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    assert!(
        loopback_client()
            .get(url)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert_eq!(
        job.await.unwrap().unwrap().state,
        McpConnectionState::Connected
    );
    assert!(
        server
            .token_bodies
            .lock()
            .unwrap()
            .iter()
            .all(|body| !body.contains("must-stay-with-issuer"))
    );
}

#[tokio::test]
async fn agent_saves_a_reusable_ts_checkpoint_when_tools_first_exceed_the_budget() {
    use crate::compaction::{TS_CHECKPOINT_NAMESPACE, TsCheckpoint};
    use rig::completion::Message;

    let llm = crate::tests::scripted_llm().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let repo = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let provider = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Tool compaction".into(),
            api_url: Some(format!("{}/v1", llm.base)),
            models_url: None,
            openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
            models: seed_model(ProviderKind::Openai, "gpt-4o-mini"),
            options: None,
            enabled: None,
            api_key: None,
        })
        .unwrap();
    let store = ChatPersistence::new(db.clone());
    let conversation = store
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: None,
            worklist_id: None,
        })
        .unwrap();
    store
        .save_stored_messages(
            conversation.id,
            &[
                stored_user("Old question that can be compacted"),
                stored_assistant("Old answer"),
            ],
        )
        .unwrap();
    let track = sample_track("large.wav", &"Long artist name ".repeat(1200));
    let id = LibraryRepository::new(db.clone())
        .upsert_tracks(&[track])
        .unwrap()
        .track_ids_by_key["large.wav"];
    llm.scripts.lock().unwrap().push(json!({
        "toolCalls": [
            {"toolName":"get_tracks","args":{"ids":[id]}},
            {"toolName":"get_tracks","args":{"ids":[id]}}
        ],
        "finalText": "Analyzed the tracks"
    }));
    let mut params = chat_params(conversation.id, "Read the track tags");
    params.skill_names = Some(vec![]);
    params.max_tokens = Some(2_000);
    agent_for(&db, &cipher)
        .stream_chat("tool-budget", params, |_| {})
        .await
        .unwrap();

    let portable = store
        .meta_get(TS_CHECKPOINT_NAMESPACE, &conversation.id.to_string())
        .unwrap()
        .unwrap();
    assert_eq!(portable["sourceMessageCount"], 6);
    let compacted = portable["compactedMessages"].as_array().unwrap();
    let tool_ids = compacted
        .iter()
        .filter_map(|row| row["toolCallId"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(tool_ids, ["call_1", "call_2"]);
    assert!(compacted.iter().all(|row| row["content"] != "Old answer"));
    let checkpoint: TsCheckpoint = serde_json::from_value(portable).unwrap();
    let source = store.load_stored_messages(conversation.id).unwrap();
    let convert = |message: &StoredMessage| crate::agent::to_rig_message(message, "", None);
    let mut history = source
        .iter()
        .filter_map(convert)
        .map(Arc::new)
        .collect::<Vec<_>>();
    let results = history[4..6]
        .iter()
        .map(|message| {
            let Message::User { content } = message.as_ref() else {
                panic!("expected tool results");
            };
            content[0].as_tool_result().unwrap().clone()
        })
        .collect();
    history.splice(4..6, [Arc::new(Message::tool_results(results))]);
    let replayed = checkpoint
        .apply(
            &source,
            &history,
            &Message::user("Next prompt"),
            "reelvox:compaction:v2-cjk:maxTokens=2000",
            convert,
        )
        .expect("saved checkpoint must match the persisted transcript");
    assert!(Arc::ptr_eq(
        replayed.last().unwrap(),
        history.last().unwrap()
    ));
    assert!(
        replayed
            .iter()
            .any(|message| Arc::ptr_eq(message, &history[3]))
    );
    assert!(
        replayed
            .iter()
            .any(|message| Arc::ptr_eq(message, &history[4]))
    );
    assert!(replayed.len() < history.len());
}

#[tokio::test]
async fn portable_checkpoint_replays_reasoning_after_parallel_tool_results() {
    use crate::compaction::{CHECKPOINT_NAMESPACE, ContextCheckpoint, TS_CHECKPOINT_NAMESPACE};

    let llm = crate::tests::scripted_llm().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let provider = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    )
    .create_provider(CreateProviderInput {
        kind: ProviderKind::Openai,
        name: "Responses replay".into(),
        api_url: Some(format!("{}/v1", llm.base)),
        models_url: None,
        openai_api_mode: Some(OpenaiApiMode::Responses),
        models: seed_model(ProviderKind::Openai, "gpt-5-mini"),
        options: None,
        enabled: None,
        api_key: None,
    })
    .unwrap();
    let store = ChatPersistence::new(db.clone());
    let conversation = store
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: None,
            worklist_id: None,
        })
        .unwrap();
    store
        .save_stored_messages(
            conversation.id,
            &[
                stored_user(&"archived question ".repeat(265)),
                stored_assistant("Old answer"),
            ],
        )
        .unwrap();
    let track = sample_track("detail.wav", &"Enriched tags ".repeat(60));
    let id = LibraryRepository::new(db.clone())
        .upsert_tracks(&[track])
        .unwrap()
        .track_ids_by_key["detail.wav"];
    let reasoning = json!({
        "type": "reasoning", "id": "rs_parallel", "encrypted_content": "parallel-ciphertext",
        "summary": [{"type": "summary_text", "text": "Inspect both scopes"}]
    });
    let call = |id: &str, name: &str, arguments: Value| {
        json!({
            "type": "function_call", "id": format!("fc_{id}"), "call_id": id,
            "name": name, "arguments": arguments.to_string(), "status": "completed"
        })
    };
    let responses = |output: Vec<Value>| {
        json!({"events": [{"type": "response.completed", "response": {
            "id": "resp_tool", "object": "response", "status": "completed", "output": output,
            "usage": {"input_tokens": 10, "output_tokens": 5, "total_tokens": 15}
        }}]})
    };
    llm.scripts.lock().unwrap().extend([
        responses(vec![
            reasoning.clone(),
            call("call_1", "library_overview", json!({})),
            call("call_2", "library_overview", json!({})),
        ]),
        responses(vec![call("call_3", "get_tracks", json!({"ids": [id]}))]),
        json!({"httpStatus": 500}),
        json!({"finalText": "Analyzed the tracks"}),
        json!({"finalText": "Follow-up answer"}),
    ]);
    let budget = 2000;
    let agent = agent_for(&db, &cipher);
    let params = |prompt| {
        let mut params = chat_params(conversation.id, prompt);
        params.skill_names = Some(vec!["no-fixture-skill".into()]);
        params.max_tokens = Some(budget);
        params
    };
    let mut compacted = 0;
    agent
        .stream_chat(
            "responses-tool-budget",
            params("Read the library"),
            |chunk| {
                assert_ne!(chunk["type"], "RUN_ERROR", "{chunk}");
                compacted += usize::from(chunk["name"] == "context_compacted");
            },
        )
        .await
        .unwrap();
    assert_eq!(compacted, 1);
    let key = conversation.id.to_string();
    let portable = store
        .meta_get(TS_CHECKPOINT_NAMESPACE, &key)
        .unwrap()
        .unwrap();
    assert_eq!(portable["sourceMessageCount"], 8);
    let saved = store.load_stored_messages(conversation.id).unwrap();
    let replay = &saved[3].metadata.as_ref().unwrap()["assistantReplay"];
    let scope = replay["scope"]
        .as_str()
        .expect("the transcript has native replay");
    let history = saved
        .iter()
        .map(|row| Arc::new(crate::agent::to_rig_message(row, scope, None).unwrap()))
        .collect::<Vec<_>>();
    let native: ContextCheckpoint =
        serde_json::from_value(store.meta_get(CHECKPOINT_NAMESPACE, &key).unwrap().unwrap())
            .unwrap();
    assert!(
        native
            .apply(&history, provider.id, &conversation.model, budget)
            .is_none()
    );
    let request_count = llm.requests.lock().unwrap().len();
    agent
        .stream_chat(
            "responses-portable-replay",
            params("What did you find?"),
            |chunk| {
                assert_ne!(chunk["type"], "RUN_ERROR", "{chunk}");
                assert_ne!(chunk["name"], "context_compacted");
            },
        )
        .await
        .unwrap();

    let requests = llm.requests.lock().unwrap();
    assert_eq!(requests.len(), request_count + 1);
    let (path, body, _) = &requests[request_count];
    assert_eq!(path, "/v1/responses");
    assert!(!body.contains("archived question"));
    let body: Value = serde_json::from_str(body).unwrap();
    let input = body["input"].as_array().unwrap();
    assert!(input.contains(&reasoning), "missing retained reasoning");
    for kind in ["function_call", "function_call_output"] {
        let ids: Vec<_> = input
            .iter()
            .filter(|item| item["type"] == kind)
            .map(|item| item["call_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["call_1", "call_2", "call_3"], "{kind}");
    }
    let compacted = portable["compactedMessages"].as_array().unwrap();
    let retained = compacted
        .iter()
        .find(|row| row["toolCalls"][0]["id"] == "call_1")
        .unwrap();
    assert_eq!(&retained["metadata"]["assistantReplay"], replay);
    let first_result = compacted
        .iter()
        .find(|row| row["toolCallId"] == "call_1")
        .unwrap();
    assert_eq!(
        first_result["content"],
        "[Tool result cleared during compaction]"
    );
    let replayed_result = input
        .iter()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == "call_1")
        .unwrap();
    assert_eq!(replayed_result["output"], first_result["content"]);
}

#[tokio::test]
async fn stream_seq_length_and_context_budget() {
    let llm = crate::tests::scripted_llm().await;
    let (db, _) = open_db();
    let cipher = Arc::new(AesGcmCipher::generate());
    let repo = ProvidersRepository::new(
        db.clone(),
        SecretStore::new(db.connection().clone(), cipher.clone()),
    );
    let provider = repo
        .create_provider(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Budget".into(),
            api_url: Some(format!("{}/v1", llm.base)),
            models_url: None,
            openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
            models: seed_model(ProviderKind::Openai, "gpt-4o-mini"),
            options: None,
            enabled: None,
            api_key: Some("sk".into()),
        })
        .unwrap();
    let service = agent_for(&db, &cipher);
    let conv = ChatPersistence::new(db.clone())
        .create_conversation(CreateConversationInput {
            provider_id: provider.id,
            model: Some("gpt-4o-mini".into()),
            title: Some("budget".into()),
            worklist_id: None,
        })
        .unwrap();
    let bulky = "z".repeat(500);
    ChatPersistence::new(db.clone())
        .save_stored_messages(
            conv.id,
            &[
                stored_user(&bulky),
                stored_assistant(&bulky),
                stored_user(&format!("u {bulky}")),
                stored_assistant(&format!("a {bulky}")),
            ],
        )
        .unwrap();
    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText": "Earlier summary"}));
    llm.scripts.lock().unwrap().push(json!({
        "textDeltas": [" ", " ", "ok"],
        "finishReason": "length",
        "finalText": "ok"
    }));
    let mut params = chat_params(conv.id, "continue please");
    params.max_tokens = Some(400);
    let chunks = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = chunks.clone();
    service
        .stream_chat("budget", params, move |chunk| {
            sink.lock().unwrap().push(chunk)
        })
        .await
        .unwrap();
    let requests = llm.requests.lock().unwrap().clone();
    assert!(
        requests.iter().any(|(path, body, _)| {
            path.contains("chat/completions") && body.contains("Summarize the earlier turns")
        }),
        "{requests:?}"
    );
    assert!(
        requests
            .iter()
            .all(|(_, body, _)| !body.contains("\"max_tokens\"")),
        "{requests:?}"
    );
    let chunks = chunks.lock().unwrap().clone();
    let spaces = chunks
        .iter()
        .filter(|chunk| chunk["type"] == "TEXT_MESSAGE_CONTENT" && chunk["delta"] == " ")
        .collect::<Vec<_>>();
    assert!(spaces.len() >= 2, "{chunks:?}");
    assert_ne!(spaces[0]["seq"], spaces[1]["seq"]);
    let finished = chunks
        .iter()
        .rev()
        .find(|chunk| chunk["type"] == "RUN_FINISHED")
        .unwrap_or_else(|| panic!("{chunks:#?}"));
    assert_eq!(finished["finishReason"], "length");
    let compacted = chunks
        .iter()
        .find(|chunk| chunk["name"] == "context_compacted")
        .unwrap();
    assert!(
        compacted["value"]["tokensBefore"].as_i64().unwrap()
            > compacted["value"]["tokensAfter"].as_i64().unwrap()
    );
    let store = ChatPersistence::new(db.clone());
    assert!(
        store
            .meta_get(
                crate::compaction::CHECKPOINT_NAMESPACE,
                &conv.id.to_string()
            )
            .unwrap()
            .is_some()
    );
    let portable = store
        .meta_get("@tanstack/ai-compaction", &conv.id.to_string())
        .unwrap()
        .unwrap();
    assert_eq!(portable["schemaVersion"], 1);
    assert_eq!(portable["sourceMessageCount"], 5);
    assert_eq!(
        portable["strategyKey"],
        "reelvox:compaction:v2-cjk:maxTokens=400"
    );
    let messages = portable["compactedMessages"].as_array().unwrap();
    assert!(messages.len() < 5);
    assert_eq!(messages.last().unwrap()["content"], "continue please");
    assert!(
        store
            .load_stored_messages(conv.id)
            .unwrap()
            .iter()
            .any(|message| message.content.as_str() == Some(bulky.as_str()))
    );

    let mut system = stored_user("Retain these instructions");
    system.role = "system".to_owned();
    store
        .save_stored_messages(
            conv.id,
            &[
                system.clone(),
                stored_user(&bulky),
                stored_assistant(&bulky),
                stored_user(&format!("question: {bulky}")),
                stored_assistant(&format!("answer: {bulky}")),
            ],
        )
        .unwrap();
    llm.scripts
        .lock()
        .unwrap()
        .push(json!({"finalText":"Short summary"}));
    assert!(
        service
            .compact_conversation(conv.id)
            .await
            .unwrap()
            .compacted
    );
    assert_eq!(store.load_stored_messages(conv.id).unwrap()[0], system);
    assert!(
        store
            .meta_get("@tanstack/ai-compaction", &conv.id.to_string())
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .meta_get(
                crate::compaction::CHECKPOINT_NAMESPACE,
                &conv.id.to_string()
            )
            .unwrap()
            .is_none()
    );
}

fn loopback_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::limited(4))
        .build()
        .unwrap()
}

async fn wait_for_active_streams(service: &AgentService, expected: i64) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if service.get_status().active_streams == expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn wait_until_request_recorded<T>(requests: &Arc<Mutex<Vec<T>>>, before: usize) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if requests.lock().unwrap().len() > before {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    requests.lock().unwrap().len() > before
}

async fn wait_open(opened: &Arc<Mutex<Vec<String>>>) -> String {
    for _ in 0..100 {
        if let Some(url) = opened.lock().unwrap().last().cloned() {
            return url;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("authorization url was not opened");
}

struct OauthMcp {
    base: String,
    sse: Arc<std::sync::atomic::AtomicBool>,
    deletes: Arc<Mutex<Vec<String>>>,
    posts: Arc<Mutex<Vec<String>>>,
    token_bodies: Arc<Mutex<Vec<String>>>,
    register_hits: Arc<std::sync::atomic::AtomicUsize>,
    reject_refresh: Arc<std::sync::atomic::AtomicBool>,
    resume: Arc<std::sync::atomic::AtomicBool>,
    controls: Arc<OAuthMockControls>,
}

#[derive(Default)]
struct OAuthMockControls {
    resume_gets: std::sync::atomic::AtomicUsize,
    initialize_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    challenge_scope: Mutex<Option<&'static str>>,
    resource: Mutex<Option<String>>,
    metadata_requests: Mutex<Vec<String>>,
    omit_resource_scopes: std::sync::atomic::AtomicBool,
    bound_metadata: std::sync::atomic::AtomicBool,
    issuer: Mutex<Option<String>>,
    echoed_issuer: Mutex<Option<String>>,
    token_headers: Mutex<Vec<String>>,
    registration_bodies: Mutex<Vec<String>>,
}

async fn oauth_mcp_server() -> OauthMcp {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    let sse = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let deletes = Arc::new(Mutex::new(Vec::new()));
    let posts = Arc::new(Mutex::new(Vec::new()));
    let token_bodies = Arc::new(Mutex::new(Vec::new()));
    let register_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let reject_refresh = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let resume = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let controls = Arc::new(OAuthMockControls::default());
    let control_task = controls.clone();
    let resume_task = resume.clone();
    let pending_resume = Arc::new(Mutex::new(None::<String>));
    let sse_task = sse.clone();
    let deletes_task = deletes.clone();
    let posts_task = posts.clone();
    let tokens_task = token_bodies.clone();
    let register_task = register_hits.clone();
    let reject_task = reject_refresh.clone();
    let advertised = base.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let sse_task = sse_task.clone();
            let deletes_task = deletes_task.clone();
            let posts_task = posts_task.clone();
            let tokens_task = tokens_task.clone();
            let register_task = register_task.clone();
            let reject_task = reject_task.clone();
            let resume_task = resume_task.clone();
            let pending_resume = pending_resume.clone();
            let controls = control_task.clone();
            let advertised = advertised.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0_u8; 4096];
                let header_end = loop {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let length = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                while buf.len() < header_end + length {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let body = String::from_utf8_lossy(
                    &buf[header_end..header_end + length.min(buf.len().saturating_sub(header_end))],
                )
                .to_string();
                let request = head.lines().next().unwrap_or("");
                let mut parts = request.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let target = parts.next().unwrap_or("/");
                let path = target.split('?').next().unwrap_or("/");
                let lower_head = head.to_ascii_lowercase();
                if method == "DELETE" {
                    deletes_task.lock().unwrap().push(lower_head);
                    let _ = socket.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                    return;
                }
                if path.ends_with("/oauth-protected-resource")
                    || path.contains("oauth-protected-resource/")
                {
                    controls
                        .metadata_requests
                        .lock()
                        .unwrap()
                        .push(target.to_owned());
                    let issuer = if controls
                        .bound_metadata
                        .load(std::sync::atomic::Ordering::Relaxed)
                        && path.ends_with("/bound")
                    {
                        advertised.clone()
                    } else {
                        controls
                            .issuer
                            .lock()
                            .unwrap()
                            .clone()
                            .unwrap_or_else(|| advertised.clone())
                    };
                    let mut payload = json!({
                        "resource": controls.resource.lock().unwrap().clone().unwrap_or_else(|| format!("{advertised}/mcp")),
                        "authorization_servers": [issuer],
                    });
                    if !controls
                        .omit_resource_scopes
                        .load(std::sync::atomic::Ordering::Relaxed)
                    {
                        payload["scopes_supported"] = json!(["tools:read"]);
                    }
                    write_json(&mut socket, 200, &payload.to_string(), None).await;
                    return;
                }
                if path.contains("oauth-authorization-server")
                    || path.contains("openid-configuration")
                {
                    let configured_issuer = if controls
                        .bound_metadata
                        .load(std::sync::atomic::Ordering::Relaxed)
                        && path == "/.well-known/oauth-authorization-server"
                    {
                        advertised.clone()
                    } else {
                        controls
                            .issuer
                            .lock()
                            .unwrap()
                            .clone()
                            .unwrap_or_else(|| advertised.clone())
                    };
                    let payload = json!({
                        "issuer": controls.echoed_issuer.lock().unwrap().clone().unwrap_or(configured_issuer),
                        "authorization_endpoint": format!("{advertised}/authorize"),
                        "token_endpoint": format!("{advertised}/token"),
                        "registration_endpoint": format!("{advertised}/register"),
                        "token_endpoint_auth_methods_supported": ["client_secret_basic", "none"],
                        "scopes_supported": ["server:admin"]
                    });
                    write_json(&mut socket, 200, &payload.to_string(), None).await;
                    return;
                }
                if path == "/register" {
                    register_task.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    controls.registration_bodies.lock().unwrap().push(body);
                    write_json(
                        &mut socket,
                        201,
                        r#"{"client_id":"dyn-client","client_secret":"dyn-secret"}"#,
                        None,
                    )
                    .await;
                    return;
                }
                if path == "/authorize" {
                    let url = reqwest::Url::parse(&format!("http://127.0.0.1{target}")).unwrap();
                    let redirect = url
                        .query_pairs()
                        .find(|(key, _)| key == "redirect_uri")
                        .map(|(_, value)| value.into_owned())
                        .unwrap_or_default();
                    let state = url
                        .query_pairs()
                        .find(|(key, _)| key == "state")
                        .map(|(_, value)| value.into_owned())
                        .unwrap_or_default();
                    let location = format!("{redirect}?code=good-code&state={state}");
                    let raw = format!(
                        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = socket.write_all(raw.as_bytes()).await;
                    return;
                }
                if path == "/token" {
                    tokens_task.lock().unwrap().push(body.clone());
                    controls.token_headers.lock().unwrap().push(head.clone());
                    if reject_task.load(std::sync::atomic::Ordering::SeqCst)
                        && body.contains("grant_type=refresh_token")
                    {
                        let payload = r#"{"error":"invalid_grant"}"#;
                        let raw = format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                            payload.len()
                        );
                        let _ = socket.write_all(raw.as_bytes()).await;
                        return;
                    }
                    write_json(&mut socket, 200, r#"{"access_token":"refreshed","token_type":"Bearer","expires_in":3600,"refresh_token":"refresh-2"}"#, None).await;
                    return;
                }
                if path == "/mcp" {
                    posts_task.lock().unwrap().push(lower_head.clone());
                    let authed = lower_head.contains("authorization: bearer access-1")
                        || lower_head.contains("authorization: bearer refreshed")
                        || lower_head.contains("x-test: 1");
                    if !authed {
                        let scope = *controls.challenge_scope.lock().unwrap();
                        let metadata_path = if scope.is_some() {
                            "/scope-challenge"
                        } else {
                            ""
                        };
                        let mut header = format!(
                            "Bearer resource_metadata=\"{advertised}/.well-known/oauth-protected-resource{metadata_path}\""
                        );
                        let mut status = "401 Unauthorized";
                        if let Some(scope) = scope {
                            header.push_str(&format!(
                                ", error=\"insufficient_scope\", scope=\"{scope}\""
                            ));
                            status = "403 Forbidden";
                        }
                        let raw = format!(
                            "HTTP/1.1 {status}\r\nWWW-Authenticate: {header}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = socket.write_all(raw.as_bytes()).await;
                        return;
                    }
                    if method == "GET" && lower_head.contains("last-event-id:") {
                        if !lower_head.contains("last-event-id: tool-cursor") {
                            write_json(&mut socket, 400, "wrong cursor", None).await;
                            return;
                        }
                        if controls
                            .resume_gets
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                            == 0
                        {
                            write_json(&mut socket, 503, "retry later", None).await;
                            return;
                        }
                        let payload = pending_resume.lock().unwrap().take().unwrap();
                        let event = format!("event: message\rdata: {payload}\r\n\n");
                        let raw = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{event}",
                            event.len()
                        );
                        let _ = socket.write_all(raw.as_bytes()).await;
                        return;
                    }
                    let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                    let method_name = value.get("method").and_then(Value::as_str).unwrap_or("");
                    if method_name == "initialize" {
                        let gate = controls.initialize_gate.lock().unwrap().clone();
                        if let Some(gate) = gate {
                            gate.notified().await;
                        }
                    }
                    let id = value.get("id").cloned().unwrap_or(Value::Null);
                    if method_name == "notifications/initialized" || id.is_null() {
                        let _ = socket.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                        return;
                    }
                    let result = if method_name == "initialize" {
                        let version = value
                            .pointer("/params/protocolVersion")
                            .and_then(Value::as_str)
                            .unwrap_or("2025-03-26");
                        json!({"protocolVersion": version, "capabilities": {"tools": {}}, "serverInfo": {"name": "loop", "version": "1"}})
                    } else if method_name == "tools/list" {
                        json!({"tools": [
                            {"name": "ping", "description": "says data: hello", "inputSchema": {"type": "object", "properties": {}}},
                            {"name": "hidden", "description": "off", "inputSchema": {"type": "object", "properties": {}}},
                            {"name": "blank", "description": "", "inputSchema": {"type": "object", "properties": {}}}
                        ]})
                    } else if value.pointer("/params/name").and_then(Value::as_str) == Some("blank")
                    {
                        json!({"content": [{"type": "text", "text": " \t"}], "isError": true})
                    } else {
                        json!({"content": [{"type": "text", "text": "pong"}], "isError": false})
                    };
                    let payload = json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
                    if resume_task.load(std::sync::atomic::Ordering::SeqCst) {
                        if method_name == "initialize" {
                            write_json(&mut socket, 200, &format!("[{payload}]"), Some("sess-1"))
                                .await;
                            return;
                        }
                        if method_name == "tools/list" {
                            *pending_resume.lock().unwrap() = Some(payload);
                            let priming =
                                "retry: 1\rid: tool-cursor\r\rid: corrupted\ndata: {bad json}\n\n";
                            let raw = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{priming}",
                                priming.len()
                            );
                            let _ = socket.write_all(raw.as_bytes()).await;
                            return;
                        }
                    }
                    if sse_task.load(std::sync::atomic::Ordering::SeqCst) {
                        let event = format!("event: message\ndata: {payload}\n\n");
                        let raw = format!(
                            "HTTP/1.1 200 OK\r\nmcp-session-id: sess-1\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{event}",
                            event.len()
                        );
                        let _ = socket.write_all(raw.as_bytes()).await;
                    } else {
                        write_json(&mut socket, 200, &payload, Some("sess-1")).await;
                    }
                }
            });
        }
    });
    OauthMcp {
        base,
        sse,
        deletes,
        posts,
        token_bodies,
        register_hits,
        reject_refresh,
        resume,
        controls,
    }
}

async fn write_json(
    socket: &mut tokio::net::TcpStream,
    status: u16,
    body: &str,
    session: Option<&str>,
) {
    let session = session
        .map(|value| format!("mcp-session-id: {value}\r\n"))
        .unwrap_or_default();
    let raw = format!(
        "HTTP/1.1 {status} OK\r\n{session}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(raw.as_bytes()).await;
}
