#![forbid(unsafe_code)]
//! Desktop application service.
//!
//! [`AppService`] owns the library database, OS capabilities, playback, secrets, agent, and the
//! shell hooks the GPUI process uses. [`AppService::dispatch`] covers every
//! method in [`rv_core::RPC_METHODS`].

mod dispatch;
mod dsp_ops;
mod error;
mod forensics_queue;
mod library_session;
mod logging;
mod lyrics_ops;
mod media_ops;
mod playback_controller;
mod service;
mod shell;
mod spectrogram_ops;
mod transcode_queue;
mod transport;
mod ui_ops;
mod validate;
pub mod worker;
mod worklist_ops;

#[cfg(test)]
mod tests;

pub use error::{AppError, map_domain_error_to_rpc, redact_rpc_payload};
pub use forensics_queue::{
    ForensicsJobPhase, ForensicsJobRecord, is_ffmpeg_required_forensics_report,
};
pub use library_session::{LibraryReloadBundle, LibrarySession, LibraryWriteOutcome};
pub use logging::init_tracing;
pub use lyrics_ops::ResolvedTrackLyrics;
pub use media_ops::{AppMediaOps, MediaOperation, MediaPhase, MediaProgress};
pub use playback_controller::{PlaybackController, PlaybackUiSnapshot, monotonic_ms};
pub use rv_audio::{AudioTap, AudioTapLease, AudioTapSnapshot, PlayerStatus, TapPoint};
pub use rv_core::{LyricsReadSource, LyricsSaveTarget, LyricsSettings};
pub use rv_dsp::DspNodeMeterReadout;
pub use rv_media::lyrics::{
    LoadedLyrics, LyricsKind, LyricsPluginSettings, LyricsWritePlan, SaveLyricsResult,
    TrackLyricsSnapshot,
};
pub use rv_media::{TrackEditCapabilities, UnifiedMetadataEditRequest};
pub use service::{
    AppService, AppServiceConfig, EventBatchGuard, desktop_secret_cipher,
    detect_window_decorations_mode_from_env,
};
pub use shell::{
    DesktopShellHooks, HeadlessDesktopShellHooks, HeadlessShellLog, ProductionDesktopShellHooks,
    QuitGuard, ToolWindowHandle, ToolWindowHooks, ToolWindowManager, ToolWindowManagerDeps,
    ToolWindowOpenParams, dispatch_external_auth_url_with, is_safe_external_url,
};
pub use transcode_queue::{EnqueueTranscodeInput, TranscodeJobPhase, TranscodeJobRecord};
pub use transport::PlayerTransport;
pub use ui_ops::ProxyTestInput;

/// Crate name marker so the workspace member links its dependencies.
pub const CRATE_NAME: &str = "rv-app";
