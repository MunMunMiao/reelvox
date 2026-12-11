//! Playback, cover/audio resolution, diagnostics, and app commands.

use crate::health::RpcErrorPayload;
use crate::ids::{FrontendLogLevel, LogLevel};
use crate::wire::wire_structs;

wire_structs! {
    camel eq pub struct PlayableInfo {
        track_id: i64, container: String, codec: String, @null mime: String,
        @null direct_url: String, @null transcode_url: String, duration_ms: i64,
        @null cue_start_ms: i64, @null cue_end_ms: i64, @null unplayable: RpcErrorPayload,
    }
    #[derive(Copy)]
    camel eq pub struct CacheStatus { bytes: i64, files: i64, limit_bytes: i64 }
    camel eq pub struct ResolvedCover { file_path: String, mime: String, version: String }
    camel eq pub struct ResolvedAudio {
        file_path: String, mime: String, container: String, codec: String,
        @null cue_start_ms: i64, @null cue_end_ms: i64, duration_ms: i64, size_bytes: i64,
    }
    plain eq pub struct FrontendLogEntry {
        level: FrontendLogLevel,
        #[serde(deserialize_with = "crate::wire::bounded_string::<1, 128, _>")] source: String,
        #[serde(deserialize_with = "crate::wire::bounded_string::<1, 4096, _>")] message: String,
        #[serde(deserialize_with = "crate::wire::nullable_log_detail")] detail: Option<String>,
    }
    camel eq pub struct LogsStatus {
        dir: String, retention_days: i64, file_count: i64, total_bytes: i64, log_level: LogLevel,
    }
    camel eq pub struct DiagnosticsExport { path: String, size_bytes: i64, log_file_count: i64 }
    #[derive(Copy)]
    plain eq pub struct OkResult { #[serde(deserialize_with = "crate::wire::literal_true")] ok: bool }
    #[derive(Copy)]
    plain eq pub struct QuitGuardState { active: bool }
    camel eq pub struct QuitAckParams { request_id: String }
    camel eq pub struct ConfirmQuitParams { request_id: String, allow: bool }
    #[derive(Default)]
    plain eq pub struct EmptyParams {}
}

impl OkResult {
    pub const OK: Self = Self { ok: true };
}
