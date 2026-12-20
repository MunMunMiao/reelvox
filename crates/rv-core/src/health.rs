//! Platform, RPC errors, event topics, and process info.
//! Wire values match `shared/contracts/health.ts` and `AppInfoSchema`.

use crate::wire::{define_str_enum, impl_display_as_str, wire_structs};

pub use crate::telemetry::{
    DEFAULT_SLOW_CALL_THRESHOLD_US, EventBridgeTelemetrySnapshot, InvocationMetricsRegistry,
    InvocationSpan, LATENCY_BUCKET_BOUNDS_US, LATENCY_BUCKET_COUNT, MAX_DYNAMIC_OPERATIONS,
    MetricCategory, MetricOp, OVERFLOW_OPERATION_NAME, OperationMetricsSnapshot, SlowCallHook,
    SqliteTelemetrySnapshot, TelemetrySnapshot,
};

define_str_enum! {
    /// Host platform identifiers used by the Electron contracts (`darwin` / `win32` / `linux`).
    pub enum SupportedPlatform {
        Darwin => "darwin",
        Win32 => "win32",
        Linux => "linux",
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

define_str_enum! {
    /// Stable kebab-case RPC error codes. All 25 variants from `RpcErrorCodeSchema`.
    pub enum RpcErrorCode {
        InvalidArgument => "invalid-argument",
        NotFound => "not-found",
        AlreadyExists => "already-exists",
        Conflict => "conflict",
        Busy => "busy",
        PermissionDenied => "permission-denied",
        IoError => "io-error",
        DatabaseError => "database-error",
        WriteFailed => "write-failed",
        CoverInvalid => "cover-invalid",
        MediaUnavailable => "media-unavailable",
        UnplayableFormat => "unplayable-format",
        Cancelled => "cancelled",
        Timeout => "timeout",
        Internal => "internal",
        AuthFailed => "auth-failed",
        RateLimited => "rate-limited",
        ProviderError => "provider-error",
        NetworkError => "network-error",
        KeyringError => "keyring-error",
        SecretMissing => "secret-missing",
        SkillInvalid => "skill-invalid",
        McpAuthRequired => "mcp-auth-required",
        McpConnectFailed => "mcp-connect-failed",
        McpOauthFailed => "mcp-oauth-failed",
    }
}

impl_display_as_str!(SupportedPlatform, RpcErrorCode);

fn detail_suffix(detail: &Option<String>) -> String {
    match detail {
        Some(detail) => format!(" ({detail})"),
        None => String::new(),
    }
}

wire_structs! {
    /// JSON error body pushed across RPC and agent-stream failures.
    #[derive(thiserror::Error)]
    #[error("{code}: {message}{detail}", detail = detail_suffix(detail))]
    plain eq pub struct RpcErrorPayload {
        code: RpcErrorCode,
        #[serde(deserialize_with = "crate::wire::bounded_string::<1, {usize::MAX}, _>")]
        message: String,
        @null detail: String,
    }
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

define_str_enum! {
    /// Topics of `BackendEvent`. Serialized as the exact colon-separated strings.
    pub enum BackendEventTopic {
        LibraryChanged => "library:changed",
        SettingsChanged => "settings:changed",
        WorkspaceChanged => "workspace:changed",
        QuitRequested => "quit:requested",
        McpStatus => "mcp:status",
        AgentStatus => "agent:status",
        MenuAction => "menu:action",
        ImageViewerShow => "image-viewer:show",
        ImageViewerHide => "image-viewer:hide",
        WindowsLocateTrack => "windows:locateTrack",
        TranscodeQueueChanged => "transcode:queueChanged",
        ForensicsQueueChanged => "forensics:queueChanged",
    }
}

/// `gpui-kit` version this workspace is pinned to.
pub const GPUI_KIT_VERSION: &str = "1.0.0";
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

wire_structs! {
    /// Process identity returned by `app.info`, adapted for the Rust shell.
    camel eq pub struct AppInfo {
        app_version: String,
        rust_version: String,
        gpui_kit_version: String,
        rig_version: String,
        platform: String,
        arch: String,
        taglib_version: String,
        sqlite_version: String,
        @null ffmpeg_version: String,
        @null ffprobe_version: String,
        data_dir: String,
        logs_dir: String,
    }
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

    /// Human-readable OS and CPU architecture label for UI display
    /// (e.g. `"macOS (aarch64)"`, `"Windows (x86_64)"`, `"Linux (x86_64)"`),
    /// leaving the wire `platform` and `arch` fields unchanged.
    pub fn platform_display(&self) -> String {
        let os = match self.platform.as_str() {
            "darwin" => "macOS",
            "win32" => "Windows",
            "linux" => "Linux",
            other => other,
        };
        let arch = match self.arch.as_str() {
            "arm64" => "aarch64",
            "x64" => "x86_64",
            "ia32" => "x86",
            other => other,
        };
        format!("{os} ({arch})")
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

    #[test]
    fn platform_display_formats_human_readable_os_and_arch() {
        let mut info = AppInfo::new("1.2.3", "2.3.2", "3.45.1", "/data", "/logs");
        info.platform = "darwin".into();
        info.arch = "arm64".into();
        assert_eq!(info.platform_display(), "macOS (aarch64)");

        info.platform = "win32".into();
        info.arch = "x64".into();
        assert_eq!(info.platform_display(), "Windows (x86_64)");

        info.platform = "linux".into();
        info.arch = "x64".into();
        assert_eq!(info.platform_display(), "Linux (x86_64)");

        info.platform = "freebsd".into();
        info.arch = "riscv64".into();
        assert_eq!(info.platform_display(), "freebsd (riscv64)");
    }
}
