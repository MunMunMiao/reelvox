//! Platform, RPC errors, event topics, and process info.
//! Wire values match `shared/contracts/health.ts` and `AppInfoSchema`.

use serde::{Deserialize, Serialize};
use std::fmt;

pub use crate::telemetry::{
    DEFAULT_SLOW_CALL_THRESHOLD_US, EventBridgeTelemetrySnapshot, InvocationMetricsRegistry,
    InvocationSpan, LATENCY_BUCKET_BOUNDS_US, LATENCY_BUCKET_COUNT, MAX_DYNAMIC_OPERATIONS,
    MetricCategory, MetricOp, OVERFLOW_OPERATION_NAME, OperationMetricsSnapshot, SlowCallHook,
    SqliteTelemetrySnapshot, TelemetrySnapshot,
};

/// Host platform identifiers used by the Electron contracts (`darwin` / `win32` / `linux`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SupportedPlatform {
    #[serde(rename = "darwin")]
    Darwin,
    #[serde(rename = "win32")]
    Win32,
    #[serde(rename = "linux")]
    Linux,
}

impl SupportedPlatform {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Darwin => "darwin",
            Self::Win32 => "win32",
            Self::Linux => "linux",
        }
    }
}

impl fmt::Display for SupportedPlatform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Platform this binary was compiled for.
pub fn current_platform() -> SupportedPlatform {
    #[cfg(target_os = "macos")]
    {
        SupportedPlatform::Darwin
    }
    #[cfg(target_os = "windows")]
    {
        SupportedPlatform::Win32
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        SupportedPlatform::Linux
    }
}

/// Stable kebab-case RPC error codes. All 25 variants from `RpcErrorCodeSchema`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RpcErrorCode {
    InvalidArgument,
    NotFound,
    AlreadyExists,
    Conflict,
    Busy,
    PermissionDenied,
    IoError,
    DatabaseError,
    WriteFailed,
    CoverInvalid,
    MediaUnavailable,
    UnplayableFormat,
    Cancelled,
    Timeout,
    Internal,
    AuthFailed,
    RateLimited,
    ProviderError,
    NetworkError,
    KeyringError,
    SecretMissing,
    SkillInvalid,
    McpAuthRequired,
    McpConnectFailed,
    McpOauthFailed,
}

impl RpcErrorCode {
    pub const ALL: [Self; 25] = [
        Self::InvalidArgument,
        Self::NotFound,
        Self::AlreadyExists,
        Self::Conflict,
        Self::Busy,
        Self::PermissionDenied,
        Self::IoError,
        Self::DatabaseError,
        Self::WriteFailed,
        Self::CoverInvalid,
        Self::MediaUnavailable,
        Self::UnplayableFormat,
        Self::Cancelled,
        Self::Timeout,
        Self::Internal,
        Self::AuthFailed,
        Self::RateLimited,
        Self::ProviderError,
        Self::NetworkError,
        Self::KeyringError,
        Self::SecretMissing,
        Self::SkillInvalid,
        Self::McpAuthRequired,
        Self::McpConnectFailed,
        Self::McpOauthFailed,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid-argument",
            Self::NotFound => "not-found",
            Self::AlreadyExists => "already-exists",
            Self::Conflict => "conflict",
            Self::Busy => "busy",
            Self::PermissionDenied => "permission-denied",
            Self::IoError => "io-error",
            Self::DatabaseError => "database-error",
            Self::WriteFailed => "write-failed",
            Self::CoverInvalid => "cover-invalid",
            Self::MediaUnavailable => "media-unavailable",
            Self::UnplayableFormat => "unplayable-format",
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
            Self::Internal => "internal",
            Self::AuthFailed => "auth-failed",
            Self::RateLimited => "rate-limited",
            Self::ProviderError => "provider-error",
            Self::NetworkError => "network-error",
            Self::KeyringError => "keyring-error",
            Self::SecretMissing => "secret-missing",
            Self::SkillInvalid => "skill-invalid",
            Self::McpAuthRequired => "mcp-auth-required",
            Self::McpConnectFailed => "mcp-connect-failed",
            Self::McpOauthFailed => "mcp-oauth-failed",
        }
    }
}

impl fmt::Display for RpcErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

fn detail_suffix(detail: &Option<String>) -> String {
    match detail {
        Some(detail) => format!(" ({detail})"),
        None => String::new(),
    }
}

/// JSON error body pushed across RPC and agent-stream failures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}{detail}", detail = detail_suffix(detail))]
pub struct RpcErrorPayload {
    pub code: RpcErrorCode,
    #[serde(deserialize_with = "crate::wire::bounded_string::<1, {usize::MAX}, _>")]
    pub message: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub detail: Option<String>,
}

impl RpcErrorPayload {
    pub fn new(
        code: RpcErrorCode,
        message: impl Into<String>,
        detail: impl Into<Option<String>>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            detail: detail.into(),
        }
    }

    pub fn code(&self) -> RpcErrorCode {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }
}

/// Topics of `BackendEvent`. Serialized as the exact colon-separated strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BackendEventTopic {
    #[serde(rename = "library:changed")]
    LibraryChanged,
    #[serde(rename = "settings:changed")]
    SettingsChanged,
    #[serde(rename = "workspace:changed")]
    WorkspaceChanged,
    #[serde(rename = "quit:requested")]
    QuitRequested,
    #[serde(rename = "mcp:status")]
    McpStatus,
    #[serde(rename = "agent:status")]
    AgentStatus,
    #[serde(rename = "menu:action")]
    MenuAction,
    #[serde(rename = "image-viewer:show")]
    ImageViewerShow,
    #[serde(rename = "image-viewer:hide")]
    ImageViewerHide,
    #[serde(rename = "windows:locateTrack")]
    WindowsLocateTrack,
    #[serde(rename = "transcode:queueChanged")]
    TranscodeQueueChanged,
}

impl BackendEventTopic {
    pub const ALL: [Self; 11] = [
        Self::LibraryChanged,
        Self::SettingsChanged,
        Self::WorkspaceChanged,
        Self::QuitRequested,
        Self::McpStatus,
        Self::AgentStatus,
        Self::MenuAction,
        Self::ImageViewerShow,
        Self::ImageViewerHide,
        Self::WindowsLocateTrack,
        Self::TranscodeQueueChanged,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LibraryChanged => "library:changed",
            Self::SettingsChanged => "settings:changed",
            Self::WorkspaceChanged => "workspace:changed",
            Self::QuitRequested => "quit:requested",
            Self::McpStatus => "mcp:status",
            Self::AgentStatus => "agent:status",
            Self::MenuAction => "menu:action",
            Self::ImageViewerShow => "image-viewer:show",
            Self::ImageViewerHide => "image-viewer:hide",
            Self::WindowsLocateTrack => "windows:locateTrack",
            Self::TranscodeQueueChanged => "transcode:queueChanged",
        }
    }
}

/// `gpui-kit` version this workspace is pinned to.
pub const GPUI_KIT_VERSION: &str = "0.13.0";
/// `rig` version this workspace is pinned to.
pub const RIG_VERSION: &str = "0.47.2";

/// Compiler version captured while building `rv-core`.
pub fn rustc_version() -> &'static str {
    env!("RV_RUSTC_VERSION")
}

/// Maps a Rust target arch (`std::env::consts::ARCH`) to Node's `process.arch`.
pub fn normalize_node_arch(arch: &str) -> &str {
    match arch {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        "x86" => "ia32",
        other => other,
    }
}

/// Process identity returned by `app.info`, adapted for the Rust shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub app_version: String,
    pub rust_version: String,
    pub gpui_kit_version: String,
    pub rig_version: String,
    pub platform: String,
    pub arch: String,
    pub taglib_version: String,
    pub sqlite_version: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub ffmpeg_version: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub ffprobe_version: Option<String>,
    pub data_dir: String,
    pub logs_dir: String,
}

impl AppInfo {
    pub fn new(
        app_version: impl Into<String>,
        taglib_version: impl Into<String>,
        sqlite_version: impl Into<String>,
        data_dir: impl Into<String>,
        logs_dir: impl Into<String>,
    ) -> Self {
        Self {
            app_version: app_version.into(),
            rust_version: rustc_version().to_owned(),
            gpui_kit_version: GPUI_KIT_VERSION.to_owned(),
            rig_version: RIG_VERSION.to_owned(),
            platform: current_platform().as_str().to_owned(),
            arch: normalize_node_arch(std::env::consts::ARCH).to_owned(),
            taglib_version: taglib_version.into(),
            sqlite_version: sqlite_version.into(),
            ffmpeg_version: None,
            ffprobe_version: None,
            data_dir: data_dir.into(),
            logs_dir: logs_dir.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_arch_names_match_process_arch() {
        assert_eq!(normalize_node_arch("aarch64"), "arm64");
        assert_eq!(normalize_node_arch("x86_64"), "x64");
        assert_eq!(normalize_node_arch("x86"), "ia32");
        assert_eq!(normalize_node_arch("riscv64"), "riscv64");

        let info = AppInfo::new("1.2.3", "2.3.2", "3.45.1", "/data", "/logs");
        assert_eq!(info.arch, normalize_node_arch(std::env::consts::ARCH));
        assert_eq!(info.app_version, "1.2.3");
        assert_eq!(info.taglib_version, "2.3.2");
        assert_eq!(info.sqlite_version, "3.45.1");
        assert_eq!(info.platform, current_platform().as_str());
        assert_eq!(info.data_dir, "/data");
        assert_eq!(info.logs_dir, "/logs");
        assert_ne!(info.arch, "aarch64");
    }
}
