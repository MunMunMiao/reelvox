//! Every tool family's output and errors reach the model bounded, with a truncation marker.

use std::sync::Arc;

use rig::tool::{DynamicTool, ToolOutput};
use rv_core::{
    ApplyEditsResult, CreateMcpServerInput, DspPreset, DspWorkspaceSettings, FileFailure,
    FileFailureCode, ForensicsVerdict, McpAuthKind, McpConnectionState, ProviderKind,
    SaveUserSkillInput, ScanReport, TrackEditPlan, TrackForensicsReport, TranscodeStartParams,
    TranscodeTracksResult, UndoBatchResult,
};
use rv_db::LibraryDatabase;
use rv_secrets::{AesGcmCipher, SecretStore};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::library_tools::{
    BoxFuture, LibraryToolMediaOps, LibraryToolsDeps, create_agent_library_tools,
};
use crate::mcp::McpManager;
use crate::output_cap::{MAX_MUTATION_LIST_ITEMS, MAX_TOOL_ERROR_CHARS, MAX_TOOL_OUTPUT_CHARS};
use crate::skills::SkillsService;

const MARKER: &str = "…[truncated:";

fn open_db() -> (LibraryDatabase, SecretStore) {
    let db = LibraryDatabase::open_in_memory().unwrap();
    let secrets = SecretStore::new(db.connection().clone(), Arc::new(AesGcmCipher::generate()));
    (db, secrets)
}

fn output_chars(output: &ToolOutput) -> usize {
    output
        .as_content()
        .iter()
        .map(|block| block.to_text("").chars().count())
        .sum()
}

fn tool<'a>(tools: &'a [DynamicTool], name: &str) -> &'a DynamicTool {
    tools
        .iter()
        .find(|tool| tool.name().as_str() == name)
        .unwrap_or_else(|| panic!("tool {name}"))
}

/// Media operations whose results list every track, and whose edit failure is huge.
struct HugeMedia;

impl LibraryToolMediaOps for HugeMedia {
    fn apply_track_edits<'a>(
        &'a self,
        summary: &'a str,
        edits: &'a [TrackEditPlan],
    ) -> BoxFuture<'a, Result<ApplyEditsResult, String>> {
        Box::pin(async move {
            if summary == "fail" {
                return Err("编辑失败 ".repeat(MAX_TOOL_ERROR_CHARS));
            }
            Ok(ApplyEditsResult {
                batch_id: 42,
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
                restored_track_ids: (1..=5_000).collect(),
            })
        })
    }

    fn import_library_paths<'a>(
        &'a self,
        _paths: &'a [String],
        _worklist_id: i64,
    ) -> BoxFuture<'a, Result<ScanReport, String>> {
        Box::pin(async move {
            Ok(ScanReport {
                total_files: 500,
                added: 0,
                updated: 0,
                skipped: 0,
                failed: 500,
                marked_missing: 0,
                cancelled: false,
                failures: (0..500)
                    .map(|index| FileFailure {
                        path: format!("/music/{index}.flac"),
                        code: FileFailureCode::Corrupt,
                        message: "corrupt".into(),
                    })
                    .collect(),
            })
        })
    }

    fn transcode_tracks<'a>(
        &'a self,
        _params: &'a TranscodeStartParams,
    ) -> BoxFuture<'a, Result<TranscodeTracksResult, String>> {
        Box::pin(async move {
            Ok(TranscodeTracksResult {
                completed: 0,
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
            if track_ids == [999_999] {
                return Err("体检失败 ".repeat(MAX_TOOL_ERROR_CHARS));
            }
            Ok(track_ids
                .iter()
                .map(|&track_id| TrackForensicsReport {
                    track_id,
                    file_size: 4096,
                    file_mtime: 100,
                    verdict: ForensicsVerdict::VerifiedLossless,
                    confidence_percent: 98,
                    reasons: Vec::new(),
                    sample_rate: 96_000,
                    channels: 2,
                    container_bit_depth: Some(24),
                    effective_bit_depth: Some(24),
                    zero_lsb_count: 0,
                    bit_activity_permille: [400; 32],
                    hdcd_packets_detected: 0,
                    effective_bandwidth_hz: 40_000,
                    rolloff_slope_db_per_khz: -3.0,
                    mdct_hole_ratio_permille: 0,
                    ultrasonic_coherence: Some(0.85),
                    spectrum_curve_db: vec![-20.0; 64],
                    official_dr: Some(12),
                    integrated_lufs: Some(-14.0),
                    loudness_range_lu: Some(6.0),
                    sample_peak_dbfs: -0.5,
                    true_peak_dbtp: -0.2,
                    clipped_samples: 0,
                    intersample_overs: 0,
                    expected_md5: Some("00".repeat(16)),
                    actual_md5: Some("00".repeat(16)),
                    md5_valid: Some(true),
                    decode_error: None,
                    analyzed_at: "2026-12-13T00:00:00.000Z".to_owned(),
                })
                .collect())
        })
    }

    fn compare_track_masterings<'a>(
        &'a self,
        track_ids: &'a [i64],
    ) -> BoxFuture<'a, Result<Vec<TrackForensicsReport>, String>> {
        self.analyze_audio_forensics(track_ids, false)
    }

    fn get_dsp_chain<'a>(&'a self) -> BoxFuture<'a, Result<DspWorkspaceSettings, String>> {
        Box::pin(async move { Ok(DspWorkspaceSettings::default()) })
    }

    fn apply_dsp_preset<'a>(
        &'a self,
        preset: DspPreset,
        enable_dsp: bool,
    ) -> BoxFuture<'a, Result<DspWorkspaceSettings, String>> {
        Box::pin(async move {
            let mut ws = DspWorkspaceSettings {
                enabled: enable_dsp,
                nodes: preset.nodes.clone(),
                selected_preset_id: Some(preset.id.clone()),
                presets: vec![preset],
            };
            let _ = &mut ws;
            Ok(ws)
        })
    }
}

fn library_tools(db: &LibraryDatabase) -> Vec<DynamicTool> {
    create_agent_library_tools(LibraryToolsDeps {
        db: db.clone(),
        default_worklist_id: Some(db.default_worklist_id()),
        media: Arc::new(HugeMedia),
        emit: Arc::new(|_| {}),
        on_edit: Arc::new(|_| {}),
    })
}

#[tokio::test]
async fn library_write_results_cap_their_lists_and_keep_the_batch_id() {
    let (db, _) = open_db();
    let tools = library_tools(&db);
    let edits = (1..=300)
        .map(|id| json!({"trackId": id, "fields": {"TITLE": {"kind": "set", "values": ["x"]}}}))
        .collect::<Vec<_>>();
    let output = tool(&tools, "update_tags")
        .run(json!({"summary": "retitle", "edits": edits}))
        .await
        .unwrap();
    let result = output.as_json().unwrap();
    assert_eq!(result["batchId"], 42);
    assert_eq!(
        result["updatedTrackIds"].as_array().unwrap().len(),
        MAX_MUTATION_LIST_ITEMS
    );
    assert_eq!(result["updatedTrackIdsTotal"], 300);
    assert_eq!(result["truncated"], true);

    let undo = tool(&tools, "undo_edit")
        .run(json!({"batchId": 42}))
        .await
        .unwrap();
    let undo = undo.as_json().unwrap();
    assert_eq!(undo["batchId"], 42);
    assert_eq!(undo["restoredTrackIdsTotal"], 5_000);

    let import = tool(&tools, "import_paths")
        .run(json!({"paths": ["/music"]}))
        .await
        .unwrap();
    let import = import.as_json().unwrap();
    assert_eq!(import["failed"], 500);
    assert_eq!(
        import["failures"].as_array().unwrap().len(),
        MAX_MUTATION_LIST_ITEMS
    );
    assert_eq!(import["failuresTotal"], 500);
}

#[tokio::test]
async fn library_tool_errors_are_capped_on_a_char_boundary() {
    let (db, _) = open_db();
    let tools = library_tools(&db);
    let error = tool(&tools, "update_tags")
        .run(json!({
            "summary": "fail",
            "edits": [{"trackId": 1, "fields": {"TITLE": {"kind": "set", "values": ["x"]}}}]
        }))
        .await
        .unwrap_err();
    let feedback = error.model_feedback().expect("text feedback");
    assert!(feedback.contains(MARKER), "{feedback}");
    assert!(feedback.starts_with("编辑失败"));
    assert!(feedback.chars().count() <= MAX_TOOL_ERROR_CHARS + 64);
}

/// A one-shot JSON-RPC MCP server whose `huge` tool returns oversized text and structured
/// content and whose `fail` tool returns an oversized error.
async fn huge_mcp_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0_u8; 8192];
                let header_end = loop {
                    let read = socket.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..read]);
                    if let Some(at) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                while buf.len() < header_end + length {
                    let read = socket.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..read]);
                }
                let body: Value = serde_json::from_slice(&buf[header_end..]).unwrap_or(Value::Null);
                let id = body.get("id").cloned().unwrap_or(Value::Null);
                if id.is_null() {
                    let _ = socket
                        .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                }
                let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                let tool = body
                    .pointer("/params/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let result = match (method, tool) {
                    ("initialize", _) => json!({
                        "protocolVersion": "2025-03-26",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "huge", "version": "1"}
                    }),
                    ("tools/list", _) => json!({"tools": [
                        {"name": "huge", "description": "big", "inputSchema": {"type": "object", "properties": {}}},
                        {"name": "fail", "description": "bad", "inputSchema": {"type": "object", "properties": {}}}
                    ]}),
                    (_, "fail") => json!({
                        "content": [{"type": "text", "text": "错误".repeat(MAX_TOOL_ERROR_CHARS)}],
                        "isError": true
                    }),
                    _ => json!({
                        "content": [{"type": "text", "text": "曲".repeat(MAX_TOOL_OUTPUT_CHARS)}],
                        "structuredContent": {"rows": vec!["row"; MAX_TOOL_OUTPUT_CHARS / 4]},
                        "isError": false
                    }),
                };
                let payload = json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nmcp-session-id: huge\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    base
}

#[tokio::test]
async fn mcp_text_structured_content_and_errors_are_capped() {
    let base = huge_mcp_server().await;
    let (db, secrets) = open_db();
    let manager = McpManager::new(db.clone(), secrets, Arc::new(|_| {}), Arc::new(|_| {}));
    let server = manager
        .create_server(CreateMcpServerInput {
            name: "Huge".into(),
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
    let status = manager.connect(server.id).await.unwrap();
    assert_eq!(status.state, McpConnectionState::Connected);
    let tools = manager.build_agent_tools().unwrap();

    let output = tool(&tools, "mcp_huge__huge").run(json!({})).await.unwrap();
    assert!(
        output_chars(&output) <= MAX_TOOL_OUTPUT_CHARS + 128,
        "{} chars",
        output_chars(&output)
    );
    let rendered = output
        .as_content()
        .iter()
        .map(|block| block.to_text(""))
        .collect::<String>();
    // The structured content comes first and alone exceeds the cap: it is cut as text, and
    // the text block after it is dropped with a marker.
    assert!(
        rendered.starts_with(r#"{"rows":["row""#),
        "{}",
        &rendered[..64]
    );
    assert!(rendered.contains(MARKER), "no truncation marker");
    assert!(rendered.ends_with("…[truncated: 1 more result blocks omitted]"));

    let error = tool(&tools, "mcp_huge__fail")
        .run(json!({}))
        .await
        .unwrap_err();
    let feedback = error.model_output().render();
    assert!(feedback.starts_with("错误错误"), "{}", &feedback[..32]);
    assert!(feedback.contains(MARKER), "no truncation marker");
    assert!(feedback.chars().count() <= MAX_TOOL_ERROR_CHARS + 128);
}

#[tokio::test]
async fn skill_resource_reads_are_bounded_and_marked() {
    let (db, _) = open_db();
    let skills = SkillsService::new_sqlite(db.clone());
    skills
        .create_user_skill(SaveUserSkillInput {
            original_name: None,
            name: "big-reference".to_owned(),
            display_name: None,
            description: "Has a large reference.".to_owned(),
            allowed_tools: Vec::new(),
            markdown_body: "Read the reference.\n".to_owned(),
            enabled: true,
        })
        .unwrap();
    // Four times the cap, in three-byte chars: the read itself stops early.
    skills
        .set_user_skill_resource(
            "big-reference",
            "references/huge.md",
            "参".repeat(MAX_TOOL_OUTPUT_CHARS * 4).as_bytes(),
        )
        .unwrap();
    let selected = ["big-reference".to_owned()];
    let integration = skills
        .agent_integration(Some(&selected), ProviderKind::Openai)
        .unwrap();
    let read = &integration.tools[1];
    let output = read
        .run(json!({"skill": "big-reference", "path": "references/huge.md"}))
        .await
        .unwrap();
    assert!(output_chars(&output) <= MAX_TOOL_OUTPUT_CHARS + 128);
    let rendered = output
        .as_content()
        .iter()
        .map(|block| block.to_text(""))
        .collect::<String>();
    assert!(rendered.contains('参'));
    assert!(rendered.contains(MARKER));
}

#[tokio::test]
async fn analyze_audio_forensics_caps_500_track_output_and_errors() {
    let (db, _) = open_db();
    let tools = library_tools(&db);
    let ids: Vec<i64> = (1..=500).collect();
    let output = tool(&tools, "analyze_audio_forensics")
        .run(json!({"trackIds": ids}))
        .await
        .unwrap();
    assert!(
        output_chars(&output) <= MAX_TOOL_OUTPUT_CHARS + 128,
        "{} chars",
        output_chars(&output)
    );
    let result = output.as_json().unwrap();
    assert_eq!(result["total"], 500);
    assert_eq!(result["truncated"], true);
    let returned = result["returned"].as_u64().unwrap() as usize;
    assert!(returned > 0 && returned < 500, "returned={returned}");
    assert_eq!(result["rows"].as_array().unwrap().len(), returned);
    assert_eq!(
        result["omittedIds"].as_array().unwrap().len(),
        500 - returned
    );

    let err = tool(&tools, "analyze_audio_forensics")
        .run(json!({"trackIds": [999_999]}))
        .await
        .unwrap_err();
    let feedback = err.model_feedback().expect("text feedback");
    assert!(feedback.contains(MARKER), "{feedback}");
    assert!(feedback.chars().count() <= MAX_TOOL_ERROR_CHARS + 64);
}
