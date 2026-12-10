//! Desktop shell hooks, quit confirmation, and floating tool-window tracking.
//!
//! `QuitGuard` and `ToolWindowManager` follow the quit-confirmation and window-tracking
//! host contracts. URL checks follow the loopback rule plus `https`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
// Used only by the platform-specific "reveal in file manager" paths below; on other
// targets the import would be unused and `clippy -D warnings` fails the Linux build.
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rv_core::{
    BackendEvent, LocateTrackPayload, OpenImageViewerInput, OpenToolWindowInput, OpenedResult,
    RpcErrorPayload, WindowBounds, WorkspaceChangedPayload, WorkspaceState,
};
use uuid::Uuid;

use crate::error::{internal_error, invalid_argument, io_error};

/// `https` anywhere, or `http` only when the host is loopback.
pub fn is_safe_external_url(raw: &str) -> bool {
    if raw.trim() != raw || raw.chars().any(char::is_control) {
        return false;
    }
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    match parsed.scheme() {
        "https" => parsed.host_str().is_some(),
        "http" => parsed.host_str().is_some_and(rv_core::is_loopback_host),
        _ => false,
    }
}

/// Opens a safe external URL. Loopback HTTP is fetched in-process when `auto_follow` is set.
pub fn dispatch_external_auth_url_with(
    url: &str,
    auto_follow: bool,
    open_fn: impl FnOnce(&str) -> Result<(), RpcErrorPayload>,
) -> Result<(), RpcErrorPayload> {
    if !is_safe_external_url(url) {
        return Err(invalid_argument("Refusing to open an unsafe external URL"));
    }
    if auto_follow && is_http_loopback_url(url) {
        rv_ai::spawn_loopback_get(url);
        return Ok(());
    }
    open_fn(url)
}

fn is_http_loopback_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    parsed.scheme() == "http" && parsed.host_str().is_some_and(rv_core::is_loopback_host)
}

pub(crate) fn validate_image_source(src: &str) -> Result<(), RpcErrorPayload> {
    use std::io::Read;

    const MAX_IMAGE_DATA_URL_BYTES: usize = 16 * 1024 * 1024;
    let bad_source = || {
        invalid_argument(
            "Image viewer requires a cover URL, an image data URL, or a local image file",
        )
    };
    let data = src
        .split_once(':')
        .and_then(|(scheme, data)| scheme.eq_ignore_ascii_case("data").then_some(data));
    if data.is_some() && src.len() > MAX_IMAGE_DATA_URL_BYTES {
        return Err(invalid_argument("Image data URL must be at most 16 MiB"));
    }
    if src.trim() != src || src.chars().any(char::is_control) {
        return Err(bad_source());
    }
    if let Some(data) = data {
        let (header, payload) = data.split_once(',').ok_or_else(bad_source)?;
        let mut fields = header.split(';');
        let mime = fields.next().unwrap_or("").to_ascii_lowercase();
        if !matches!(
            mime.as_str(),
            "image/png" | "image/jpeg" | "image/jpg" | "image/webp" | "image/gif" | "image/bmp"
        ) || payload.is_empty()
        {
            return Err(bad_source());
        }
        while let Some(param) = fields.next() {
            if param.eq_ignore_ascii_case("base64") {
                if fields.next().is_some()
                    || !payload
                        .trim_end_matches('=')
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"+/".contains(&byte))
                    || payload.trim_end_matches('=').is_empty()
                {
                    return Err(bad_source());
                }
                break;
            }
            if !param
                .split_once('=')
                .is_some_and(|(key, value)| !key.is_empty() && !value.is_empty())
            {
                return Err(bad_source());
            }
        }
        return Ok(());
    }
    if let Some(cover) = src.strip_prefix("rv-media://cover/") {
        let track_id = cover.split_once('?').map_or(cover, |(id, _)| id);
        if track_id.starts_with(|ch: char| ('1'..='9').contains(&ch))
            && track_id.bytes().all(|byte| byte.is_ascii_digit())
            && track_id
                .parse::<u64>()
                .is_ok_and(|id| id <= 9_007_199_254_740_991)
            && !src.contains('#')
        {
            return Ok(());
        }
        return Err(bad_source());
    }
    let path = if let Some(hashless) = src.strip_prefix("file://") {
        if hashless.contains(['\\', '?', '#'])
            || hashless.split('/').any(|segment| {
                let segment = segment.to_ascii_lowercase().replace("%2e", ".");
                segment == ".." || segment.contains("%2f") || segment.contains("%5c")
            })
        {
            return Err(bad_source());
        }
        let url = url::Url::parse(src).map_err(|_| bad_source())?;
        if url.host_str().is_some_and(|host| host != "localhost") {
            return Err(bad_source());
        }
        url.to_file_path().map_err(|_| bad_source())?
    } else {
        PathBuf::from(src)
    };
    if !is_absolute_local_path(&path)
        || !std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file())
    {
        return Err(bad_source());
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut header = [0; 12];
    let mut file = std::fs::File::open(&path).map_err(|_| bad_source())?;
    let mut count = 0;
    while count < header.len() {
        let read = file.read(&mut header[count..]).map_err(|_| bad_source())?;
        if read == 0 {
            break;
        }
        count += read;
    }
    let header = &header[..count];
    let matches = match extension.as_str() {
        "png" => rv_media::detect_image_mime(header) == Some("image/png"),
        "jpg" | "jpeg" => rv_media::detect_image_mime(header) == Some("image/jpeg"),
        "webp" => rv_media::detect_image_mime(header) == Some("image/webp"),
        "gif" => header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a"),
        "bmp" => header.starts_with(b"BM"),
        _ => false,
    };
    if matches { Ok(()) } else { Err(bad_source()) }
}

fn is_absolute_local_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};

    path.is_absolute()
        && !path.components().any(|component| match component {
            Component::ParentDir => true,
            Component::Prefix(prefix) => !matches!(
                prefix.kind(),
                Prefix::Disk(_)
                    | Prefix::VerbatimDisk(_)
                    | Prefix::UNC(_, _)
                    | Prefix::VerbatimUNC(_, _)
            ),
            _ => false,
        })
}

#[cfg(all(test, windows))]
#[test]
fn reveal_validates_windows_unc_paths() {
    for path in [
        r"\\server\share\track.flac",
        "//server/share/track.flac",
        r"\\?\UNC\server\share\track.flac",
    ] {
        assert!(is_absolute_local_path(Path::new(path)), "{path}");
    }
    for path in [
        r"\\server\share\..\track.flac",
        r"\\.\pipe\device",
        r"\\server",
    ] {
        assert!(!is_absolute_local_path(Path::new(path)), "{path}");
    }
}

type RevealCb = Arc<dyn Fn(&Path) -> Result<(), RpcErrorPayload> + Send + Sync>;
type UrlCb = Arc<dyn Fn(&str) -> Result<(), RpcErrorPayload> + Send + Sync>;
type IdCb = Arc<dyn Fn(&str) + Send + Sync>;
type ConfirmCb = Arc<dyn Fn(&str, bool) + Send + Sync>;
type ToolWindowCb = Arc<dyn Fn(&OpenToolWindowInput) -> Result<(), RpcErrorPayload> + Send + Sync>;
type WorkspaceCb = Arc<dyn Fn(&WorkspaceState, &str) -> Result<(), RpcErrorPayload> + Send + Sync>;
type ImageCb =
    Arc<dyn Fn(&OpenImageViewerInput) -> Result<OpenedResult, RpcErrorPayload> + Send + Sync>;
type LocateCb = Arc<dyn Fn(i64, Option<i64>) -> Result<(), RpcErrorPayload> + Send + Sync>;
type CloseImageCb = Arc<dyn Fn() -> Result<(), RpcErrorPayload> + Send + Sync>;
type AllowQuit = Box<dyn FnOnce(&str) + Send>;
type BoundsUpdated = Arc<dyn Fn(&str, WindowBounds) + Send + Sync>;

/// OS and window operations the service asks the shell to perform.
pub trait DesktopShellHooks: Send + Sync {
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), RpcErrorPayload>;
    fn open_external_url(&self, url: &str) -> Result<(), RpcErrorPayload>;
    fn on_quit_requested(&self, _request_id: &str) {}
    fn on_quit_ack(&self, _request_id: &str) {}
    fn on_confirm_quit(&self, _request_id: &str, _allow: bool) {}
    fn open_tool_window(&self, _params: &OpenToolWindowInput) -> Result<(), RpcErrorPayload> {
        Ok(())
    }
    fn close_tool_window(&self, _window_id: &str) -> Result<(), RpcErrorPayload> {
        Ok(())
    }
    fn sync_workspace(
        &self,
        _workspace: &WorkspaceState,
        _sender_window_id: &str,
    ) -> Result<(), RpcErrorPayload> {
        Ok(())
    }
    fn open_image_viewer(
        &self,
        _input: &OpenImageViewerInput,
    ) -> Result<OpenedResult, RpcErrorPayload> {
        Ok(OpenedResult { opened: false })
    }
    fn close_image_viewer(&self) -> Result<(), RpcErrorPayload> {
        Ok(())
    }
    fn locate_track(
        &self,
        _track_id: i64,
        _worklist_id: Option<i64>,
    ) -> Result<(), RpcErrorPayload> {
        Ok(())
    }
}

/// Production hooks. Callbacks, when set, replace the OS default for that call.
#[derive(Default)]
pub struct ProductionDesktopShellHooks {
    reveal: Mutex<Option<RevealCb>>,
    open_url: Mutex<Option<UrlCb>>,
    quit_requested: Mutex<Option<IdCb>>,
    quit_ack: Mutex<Option<IdCb>>,
    confirm_quit: Mutex<Option<ConfirmCb>>,
    open_tool_window: Mutex<Option<ToolWindowCb>>,
    close_tool_window: Mutex<Option<IdResultCb>>,
    sync_workspace: Mutex<Option<WorkspaceCb>>,
    open_image_viewer: Mutex<Option<ImageCb>>,
    close_image_viewer: Mutex<Option<CloseImageCb>>,
    locate_track: Mutex<Option<LocateCb>>,
}

impl std::fmt::Debug for ProductionDesktopShellHooks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProductionDesktopShellHooks")
            .finish_non_exhaustive()
    }
}

type IdResultCb = Arc<dyn Fn(&str) -> Result<(), RpcErrorPayload> + Send + Sync>;

impl ProductionDesktopShellHooks {
    pub fn with_reveal(
        self,
        callback: impl Fn(&Path) -> Result<(), RpcErrorPayload> + Send + Sync + 'static,
    ) -> Self {
        *lock(&self.reveal) = Some(Arc::new(callback));
        self
    }

    pub fn with_open_external_url(
        self,
        callback: impl Fn(&str) -> Result<(), RpcErrorPayload> + Send + Sync + 'static,
    ) -> Self {
        *lock(&self.open_url) = Some(Arc::new(callback));
        self
    }

    pub fn with_quit_requested(self, callback: impl Fn(&str) + Send + Sync + 'static) -> Self {
        *lock(&self.quit_requested) = Some(Arc::new(callback));
        self
    }

    pub fn with_quit_ack(self, callback: impl Fn(&str) + Send + Sync + 'static) -> Self {
        *lock(&self.quit_ack) = Some(Arc::new(callback));
        self
    }

    pub fn with_confirm_quit(self, callback: impl Fn(&str, bool) + Send + Sync + 'static) -> Self {
        *lock(&self.confirm_quit) = Some(Arc::new(callback));
        self
    }

    pub fn with_open_tool_window(
        self,
        callback: impl Fn(&OpenToolWindowInput) -> Result<(), RpcErrorPayload> + Send + Sync + 'static,
    ) -> Self {
        *lock(&self.open_tool_window) = Some(Arc::new(callback));
        self
    }

    pub fn with_close_tool_window(
        self,
        callback: impl Fn(&str) -> Result<(), RpcErrorPayload> + Send + Sync + 'static,
    ) -> Self {
        *lock(&self.close_tool_window) = Some(Arc::new(callback));
        self
    }

    pub fn with_sync_workspace(
        self,
        callback: impl Fn(&WorkspaceState, &str) -> Result<(), RpcErrorPayload> + Send + Sync + 'static,
    ) -> Self {
        *lock(&self.sync_workspace) = Some(Arc::new(callback));
        self
    }

    pub fn with_open_image_viewer(
        self,
        callback: impl Fn(&OpenImageViewerInput) -> Result<OpenedResult, RpcErrorPayload>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        *lock(&self.open_image_viewer) = Some(Arc::new(callback));
        self
    }

    pub fn with_close_image_viewer(
        self,
        callback: impl Fn() -> Result<(), RpcErrorPayload> + Send + Sync + 'static,
    ) -> Self {
        *lock(&self.close_image_viewer) = Some(Arc::new(callback));
        self
    }

    pub fn with_locate_track(
        self,
        callback: impl Fn(i64, Option<i64>) -> Result<(), RpcErrorPayload> + Send + Sync + 'static,
    ) -> Self {
        *lock(&self.locate_track) = Some(Arc::new(callback));
        self
    }
}

impl DesktopShellHooks for ProductionDesktopShellHooks {
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), RpcErrorPayload> {
        if !is_absolute_local_path(path) {
            return Err(invalid_argument("Reveal requires an absolute local path"));
        }
        let metadata = path
            .metadata()
            .map_err(crate::error::map_domain_error_to_rpc)?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(invalid_argument(
                "Reveal requires a regular file or directory",
            ));
        }
        if let Some(callback) = lock(&self.reveal).clone() {
            return callback(path);
        }
        reveal_with_os(path)
    }

    fn open_external_url(&self, url: &str) -> Result<(), RpcErrorPayload> {
        if !is_safe_external_url(url) {
            return Err(invalid_argument("Refusing to open an unsafe external URL"));
        }
        if let Some(callback) = lock(&self.open_url).clone() {
            return callback(url);
        }
        let auto_follow = std::env::var("RV_OAUTH_LOOPBACK_AUTO_FOLLOW").as_deref() == Ok("1");
        dispatch_external_auth_url_with(url, auto_follow, |url| {
            open::that_detached(url).map_err(|error| io_error(error.to_string()))
        })
    }

    fn on_quit_requested(&self, request_id: &str) {
        if let Some(callback) = lock(&self.quit_requested).clone() {
            callback(request_id);
        }
    }

    fn on_quit_ack(&self, request_id: &str) {
        if let Some(callback) = lock(&self.quit_ack).clone() {
            callback(request_id);
        }
    }

    fn on_confirm_quit(&self, request_id: &str, allow: bool) {
        if let Some(callback) = lock(&self.confirm_quit).clone() {
            callback(request_id, allow);
        }
    }

    fn open_tool_window(&self, params: &OpenToolWindowInput) -> Result<(), RpcErrorPayload> {
        if let Some(callback) = lock(&self.open_tool_window).clone() {
            return callback(params);
        }
        Ok(())
    }

    fn close_tool_window(&self, window_id: &str) -> Result<(), RpcErrorPayload> {
        if let Some(callback) = lock(&self.close_tool_window).clone() {
            return callback(window_id);
        }
        Ok(())
    }

    fn sync_workspace(
        &self,
        workspace: &WorkspaceState,
        sender_window_id: &str,
    ) -> Result<(), RpcErrorPayload> {
        if let Some(callback) = lock(&self.sync_workspace).clone() {
            return callback(workspace, sender_window_id);
        }
        Ok(())
    }

    fn open_image_viewer(
        &self,
        input: &OpenImageViewerInput,
    ) -> Result<OpenedResult, RpcErrorPayload> {
        if let Some(callback) = lock(&self.open_image_viewer).clone() {
            return callback(input);
        }
        Ok(OpenedResult { opened: false })
    }

    fn close_image_viewer(&self) -> Result<(), RpcErrorPayload> {
        if let Some(callback) = lock(&self.close_image_viewer).clone() {
            return callback();
        }
        Ok(())
    }

    fn locate_track(&self, track_id: i64, worklist_id: Option<i64>) -> Result<(), RpcErrorPayload> {
        if let Some(callback) = lock(&self.locate_track).clone() {
            return callback(track_id, worklist_id);
        }
        Ok(())
    }
}

fn reveal_with_os(path: &Path) -> Result<(), RpcErrorPayload> {
    if path.is_file() {
        reveal_file(path)
    } else {
        open::that_detached(path).map_err(|error| io_error(error.to_string()))
    }
}

fn reveal_file(path: &Path) -> Result<(), RpcErrorPayload> {
    #[cfg(target_os = "macos")]
    {
        let status = Command::new("open")
            .arg("-R")
            .arg(path)
            .status()
            .map_err(|error| io_error(error.to_string()))?;
        if status.success() {
            Ok(())
        } else {
            Err(internal_error(format!(
                "open -R exited with {status} for {}",
                path.display()
            )))
        }
    }
    #[cfg(target_os = "windows")]
    {
        let spec = format!("/select,{}", path.display());
        let status = Command::new("explorer")
            .arg(spec)
            .status()
            .map_err(|error| io_error(error.to_string()))?;
        if status.success() {
            Ok(())
        } else {
            Err(internal_error(format!(
                "explorer exited with {status} for {}",
                path.display()
            )))
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let directory = path.parent().unwrap_or(path);
        open::that_detached(directory).map_err(|error| io_error(error.to_string()))
    }
}

/// Recorded shell activity for tests. Never starts Finder, Explorer, or a browser.
#[derive(Debug, Default)]
struct HeadlessState {
    pub revealed_paths: Vec<PathBuf>,
    pub opened_external_urls: Vec<String>,
    pub quit_requests: Vec<String>,
    pub quit_acks: Vec<String>,
    pub quit_confirms: Vec<(String, bool)>,
    pub opened_tool_windows: Vec<OpenToolWindowInput>,
    pub closed_tool_windows: Vec<String>,
    pub synced_workspaces: Vec<(WorkspaceState, String)>,
    pub opened_image_viewers: Vec<OpenImageViewerInput>,
    pub image_viewer_closes: usize,
    pub located_tracks: Vec<(i64, Option<i64>)>,
    pub open_image_viewer_result: bool,
    pub fail_reveal: bool,
    pub fail_open_external: bool,
    pub fail_open_tool_window: bool,
    pub fail_close_tool_window: bool,
    pub fail_sync_workspace: bool,
    pub fail_open_image_viewer: bool,
    pub fail_close_image_viewer: bool,
    pub fail_locate_track: bool,
}

impl HeadlessState {
    fn fresh() -> Self {
        Self {
            open_image_viewer_result: true,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HeadlessShellLog {
    pub revealed_paths: Vec<PathBuf>,
    pub opened_external_urls: Vec<String>,
    pub quit_requests: Vec<String>,
    pub quit_acks: Vec<String>,
    pub quit_confirms: Vec<(String, bool)>,
    pub opened_tool_windows: Vec<OpenToolWindowInput>,
    pub closed_tool_windows: Vec<String>,
    pub synced_workspaces: Vec<(WorkspaceState, String)>,
    pub opened_image_viewers: Vec<OpenImageViewerInput>,
    pub image_viewer_closes: usize,
    pub located_tracks: Vec<(i64, Option<i64>)>,
}

/// In-memory [`DesktopShellHooks`] used by tests and headless embeds.
#[derive(Debug)]
pub struct HeadlessDesktopShellHooks {
    state: Mutex<HeadlessState>,
}

impl Default for HeadlessDesktopShellHooks {
    fn default() -> Self {
        Self {
            state: Mutex::new(HeadlessState::fresh()),
        }
    }
}

impl HeadlessDesktopShellHooks {
    pub fn log(&self) -> HeadlessShellLog {
        let state = lock(&self.state);
        HeadlessShellLog {
            revealed_paths: state.revealed_paths.clone(),
            opened_external_urls: state.opened_external_urls.clone(),
            quit_requests: state.quit_requests.clone(),
            quit_acks: state.quit_acks.clone(),
            quit_confirms: state.quit_confirms.clone(),
            opened_tool_windows: state.opened_tool_windows.clone(),
            closed_tool_windows: state.closed_tool_windows.clone(),
            synced_workspaces: state.synced_workspaces.clone(),
            opened_image_viewers: state.opened_image_viewers.clone(),
            image_viewer_closes: state.image_viewer_closes,
            located_tracks: state.located_tracks.clone(),
        }
    }

    pub fn set_open_image_viewer_result(&self, opened: bool) {
        lock(&self.state).open_image_viewer_result = opened;
    }

    pub fn set_fail_reveal(&self, fail: bool) {
        lock(&self.state).fail_reveal = fail;
    }

    pub fn set_fail_open_external(&self, fail: bool) {
        lock(&self.state).fail_open_external = fail;
    }

    pub fn set_fail_open_tool_window(&self, fail: bool) {
        lock(&self.state).fail_open_tool_window = fail;
    }

    pub fn set_fail_close_tool_window(&self, fail: bool) {
        lock(&self.state).fail_close_tool_window = fail;
    }

    pub fn set_fail_open_image_viewer(&self, fail: bool) {
        lock(&self.state).fail_open_image_viewer = fail;
    }
}

impl DesktopShellHooks for HeadlessDesktopShellHooks {
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), RpcErrorPayload> {
        let mut state = lock(&self.state);
        if state.fail_reveal {
            return Err(io_error(format!("reveal failed for {}", path.display())));
        }
        state.revealed_paths.push(path.to_path_buf());
        Ok(())
    }

    fn open_external_url(&self, url: &str) -> Result<(), RpcErrorPayload> {
        if !is_safe_external_url(url) {
            return Err(invalid_argument(format!("Refusing to open URL: {url}")));
        }
        let mut state = lock(&self.state);
        if state.fail_open_external {
            return Err(io_error(format!("open external failed for {url}")));
        }
        state.opened_external_urls.push(url.to_owned());
        Ok(())
    }

    fn on_quit_requested(&self, request_id: &str) {
        lock(&self.state).quit_requests.push(request_id.to_owned());
    }

    fn on_quit_ack(&self, request_id: &str) {
        lock(&self.state).quit_acks.push(request_id.to_owned());
    }

    fn on_confirm_quit(&self, request_id: &str, allow: bool) {
        lock(&self.state)
            .quit_confirms
            .push((request_id.to_owned(), allow));
    }

    fn open_tool_window(&self, params: &OpenToolWindowInput) -> Result<(), RpcErrorPayload> {
        let mut state = lock(&self.state);
        if state.fail_open_tool_window {
            return Err(internal_error("tool window open failed"));
        }
        state.opened_tool_windows.push(params.clone());
        Ok(())
    }

    fn close_tool_window(&self, window_id: &str) -> Result<(), RpcErrorPayload> {
        let mut state = lock(&self.state);
        if state.fail_close_tool_window {
            return Err(internal_error("close tool window failed"));
        }
        state.closed_tool_windows.push(window_id.to_owned());
        Ok(())
    }

    fn sync_workspace(
        &self,
        workspace: &WorkspaceState,
        sender_window_id: &str,
    ) -> Result<(), RpcErrorPayload> {
        let mut state = lock(&self.state);
        if state.fail_sync_workspace {
            return Err(internal_error("sync workspace failed"));
        }
        state
            .synced_workspaces
            .push((workspace.clone(), sender_window_id.to_owned()));
        Ok(())
    }

    fn open_image_viewer(
        &self,
        input: &OpenImageViewerInput,
    ) -> Result<OpenedResult, RpcErrorPayload> {
        let mut state = lock(&self.state);
        if state.fail_open_image_viewer {
            return Err(internal_error("image viewer open failed"));
        }
        let opened = state.open_image_viewer_result;
        state.opened_image_viewers.push(input.clone());
        Ok(OpenedResult { opened })
    }

    fn close_image_viewer(&self) -> Result<(), RpcErrorPayload> {
        let mut state = lock(&self.state);
        if state.fail_close_image_viewer {
            return Err(internal_error("image viewer close failed"));
        }
        state.image_viewer_closes += 1;
        Ok(())
    }

    fn locate_track(&self, track_id: i64, worklist_id: Option<i64>) -> Result<(), RpcErrorPayload> {
        let mut state = lock(&self.state);
        if state.fail_locate_track {
            return Err(internal_error("locate track failed"));
        }
        state.located_tracks.push((track_id, worklist_id));
        Ok(())
    }
}

enum TimerCancel {
    Watch(tokio::sync::watch::Sender<bool>),
    Thread(std::sync::mpsc::Sender<()>),
}

struct PendingQuit {
    request_id: String,
    acked: bool,
    generation: u64,
    cancel: TimerCancel,
    on_allow: Option<AllowQuit>,
}

struct GuardInner {
    active: bool,
    media_active_count: usize,
    confirmed_allow: bool,
    generation: u64,
    pending: Option<PendingQuit>,
}

/// Quit confirmation gate. One unacknowledged request auto-allows after the timeout.
#[derive(Clone)]
pub struct QuitGuard {
    inner: Arc<Mutex<GuardInner>>,
}

impl std::fmt::Debug for QuitGuard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("QuitGuard").finish_non_exhaustive()
    }
}

impl Default for QuitGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl QuitGuard {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(GuardInner {
                active: false,
                media_active_count: 0,
                confirmed_allow: false,
                generation: 0,
                pending: None,
            })),
        }
    }

    pub fn is_active(&self) -> bool {
        let inner = lock(&self.inner);
        inner.active || inner.media_active_count > 0
    }

    pub fn has_active_media_jobs(&self) -> bool {
        lock(&self.inner).media_active_count > 0
    }

    pub fn set_active(&self, active: bool) {
        let mut inner = lock(&self.inner);
        inner.active = active;
        if !active && inner.media_active_count == 0 {
            inner.confirmed_allow = false;
        }
    }

    pub(crate) fn set_media_active_count(&self, count: usize) {
        let mut inner = lock(&self.inner);
        inner.media_active_count = count;
        if !inner.active && count == 0 {
            inner.confirmed_allow = false;
        }
    }

    pub fn request_quit<P, A>(&self, on_prompt: P, on_allow: A, ack_timeout: Duration) -> bool
    where
        P: FnOnce(&str) + Send + 'static,
        A: FnOnce(&str) + Send + 'static,
    {
        let request_id = {
            let mut inner = lock(&self.inner);
            if (!inner.active && inner.media_active_count == 0) || inner.confirmed_allow {
                return false;
            }
            if inner.pending.is_some() {
                return true;
            }
            inner.generation = inner.generation.wrapping_add(1);
            let generation = inner.generation;
            let request_id = Uuid::new_v4().to_string();
            let cancel = spawn_ack_timer(
                Arc::clone(&self.inner),
                request_id.clone(),
                generation,
                ack_timeout,
            );
            inner.pending = Some(PendingQuit {
                request_id: request_id.clone(),
                acked: false,
                generation,
                cancel,
                on_allow: Some(Box::new(on_allow)),
            });
            request_id
        };
        on_prompt(&request_id);
        true
    }

    pub fn ack(&self, request_id: &str) -> bool {
        let mut inner = lock(&self.inner);
        let Some(pending) = inner.pending.as_mut() else {
            return false;
        };
        if pending.request_id != request_id {
            return false;
        }
        pending.acked = true;
        cancel_timer(&pending.cancel);
        true
    }

    pub fn confirm(&self, request_id: &str, allow: bool) -> bool {
        let on_allow = {
            let mut inner = lock(&self.inner);
            let Some(pending) = inner.pending.as_ref() else {
                return false;
            };
            if pending.request_id != request_id {
                return false;
            }
            let pending = inner.pending.take().expect("pending checked");
            cancel_timer(&pending.cancel);
            if allow {
                inner.confirmed_allow = true;
                pending.on_allow
            } else {
                None
            }
        };
        if let Some(on_allow) = on_allow {
            on_allow(request_id);
        }
        true
    }

    pub fn dispose(&self) {
        let mut inner = lock(&self.inner);
        if let Some(pending) = inner.pending.take() {
            cancel_timer(&pending.cancel);
        }
        inner.active = false;
        inner.media_active_count = 0;
        inner.confirmed_allow = false;
        inner.generation = inner.generation.wrapping_add(1);
    }
}

fn spawn_ack_timer(
    inner: Arc<Mutex<GuardInner>>,
    request_id: String,
    generation: u64,
    ack_timeout: Duration,
) -> TimerCancel {
    if tokio::runtime::Handle::try_current().is_ok() {
        let (tx, mut rx) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(ack_timeout) => {
                    fire_timeout(&inner, &request_id, generation);
                }
                changed = rx.changed() => {
                    if changed.is_err() {
                        fire_timeout(&inner, &request_id, generation);
                    }
                }
            }
        });
        TimerCancel::Watch(tx)
    } else {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if rx.recv_timeout(ack_timeout).is_err() {
                fire_timeout(&inner, &request_id, generation);
            }
        });
        TimerCancel::Thread(tx)
    }
}

fn fire_timeout(inner: &Mutex<GuardInner>, request_id: &str, generation: u64) {
    let should = {
        let guard = lock(inner);
        match guard.pending.as_ref() {
            Some(pending) => {
                pending.request_id == request_id
                    && pending.generation == generation
                    && !pending.acked
            }
            None => false,
        }
    };
    if !should {
        return;
    }
    let (fired_id, on_allow) = {
        let mut guard = lock(inner);
        let Some(pending) = guard.pending.as_ref() else {
            return;
        };
        if pending.request_id != request_id || pending.generation != generation || pending.acked {
            return;
        }
        let pending = guard.pending.take().expect("pending checked");
        let fired_id = pending.request_id.clone();
        guard.confirmed_allow = true;
        (fired_id, pending.on_allow)
    };
    if let Some(on_allow) = on_allow {
        on_allow(&fired_id);
    }
}

fn cancel_timer(cancel: &TimerCancel) {
    match cancel {
        TimerCancel::Watch(sender) => {
            let _ = sender.send(true);
        }
        TimerCancel::Thread(sender) => {
            let _ = sender.send(());
        }
    }
}

/// Parameters stored for one floating tool window. Same shape as [`OpenToolWindowInput`].
pub type ToolWindowOpenParams = OpenToolWindowInput;

/// Live window the manager can focus or close.
#[derive(Clone)]
pub struct ToolWindowHandle {
    pub is_destroyed: Arc<dyn Fn() -> bool + Send + Sync>,
    pub is_minimized: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub restore: Option<Arc<dyn Fn() + Send + Sync>>,
    pub focus: Arc<dyn Fn() + Send + Sync>,
    pub close: Arc<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for ToolWindowHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ToolWindowHandle")
            .finish_non_exhaustive()
    }
}

/// Callbacks the platform window invokes as the user moves or closes it.
#[derive(Clone)]
pub struct ToolWindowHooks {
    pub on_bounds_changed: Arc<dyn Fn(WindowBounds) + Send + Sync>,
    pub on_closed_by_user: Arc<dyn Fn() + Send + Sync>,
    pub on_destroyed: Arc<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for ToolWindowHooks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ToolWindowHooks")
            .finish_non_exhaustive()
    }
}

/// Platform glue for [`ToolWindowManager`].
pub struct ToolWindowManagerDeps {
    pub create_window: Arc<
        dyn Fn(ToolWindowOpenParams, ToolWindowHooks) -> Result<ToolWindowHandle, RpcErrorPayload>
            + Send
            + Sync,
    >,
    pub get_main_window: Arc<dyn Fn() -> Option<ToolWindowHandle> + Send + Sync>,
    pub broadcast: Arc<dyn Fn(BackendEvent) + Send + Sync>,
    pub on_closed: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    pub on_bounds_updated: Option<BoundsUpdated>,
}

impl std::fmt::Debug for ToolWindowManagerDeps {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ToolWindowManagerDeps")
            .finish_non_exhaustive()
    }
}

struct ToolWindowInner {
    deps: ToolWindowManagerDeps,
    windows: Mutex<HashMap<String, ToolWindowHandle>>,
    programmatic_closes: Mutex<HashSet<String>>,
}

/// Tracks floating tool windows without persisting them into `WorkspaceState`.
#[derive(Clone)]
pub struct ToolWindowManager {
    inner: Arc<ToolWindowInner>,
}

impl std::fmt::Debug for ToolWindowManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ToolWindowManager")
            .finish_non_exhaustive()
    }
}

impl ToolWindowManager {
    pub fn new(deps: ToolWindowManagerDeps) -> Self {
        Self {
            inner: Arc::new(ToolWindowInner {
                deps,
                windows: Mutex::new(HashMap::new()),
                programmatic_closes: Mutex::new(HashSet::new()),
            }),
        }
    }

    pub fn open_window_ids(&self) -> Vec<String> {
        lock(&self.inner.windows).keys().cloned().collect()
    }

    pub fn open_tool_window(&self, params: ToolWindowOpenParams) -> Result<(), RpcErrorPayload> {
        if let Some(existing) = lock(&self.inner.windows).get(&params.window_id).cloned()
            && !(existing.is_destroyed)()
        {
            if existing.is_minimized.as_ref().is_some_and(|probe| probe())
                && let Some(restore) = &existing.restore
            {
                restore();
            }
            (existing.focus)();
            return Ok(());
        }
        let window_id = params.window_id.clone();
        let manager = self.clone();
        let bounds_updated = self.inner.deps.on_bounds_updated.clone();
        let hooks = ToolWindowHooks {
            on_bounds_changed: Arc::new(move |bounds| {
                if let Some(callback) = &bounds_updated {
                    callback(&window_id, bounds);
                }
            }),
            on_closed_by_user: {
                let manager = manager.clone();
                let window_id = params.window_id.clone();
                Arc::new(move || manager.on_closed_by_user(&window_id))
            },
            on_destroyed: {
                let window_id = params.window_id.clone();
                Arc::new(move || manager.on_destroyed(&window_id))
            },
        };
        let handle = (self.inner.deps.create_window)(params.clone(), hooks)?;
        lock(&self.inner.windows).insert(params.window_id, handle);
        Ok(())
    }

    pub fn close_tool_window(&self, window_id: &str) {
        self.close_handle(window_id, true);
    }

    pub fn sync_workspace(&self, workspace: WorkspaceState, sender_window_id: &str) {
        (self.inner.deps.broadcast)(BackendEvent::WorkspaceChanged(WorkspaceChangedPayload {
            workspace,
            sender_window_id: sender_window_id.to_owned(),
        }));
    }

    pub fn locate_track(&self, track_id: i64, worklist_id: Option<i64>) {
        self.focus_main(true);
        (self.inner.deps.broadcast)(BackendEvent::WindowsLocateTrack(LocateTrackPayload {
            track_id,
            worklist_id,
        }));
    }

    pub fn close_all(&self) {
        let handles = {
            let windows = lock(&self.inner.windows);
            let mut programmatic = lock(&self.inner.programmatic_closes);
            for window_id in windows.keys() {
                programmatic.insert(window_id.clone());
            }
            windows.values().cloned().collect::<Vec<_>>()
        };
        for handle in handles {
            if !(handle.is_destroyed)() {
                (handle.close)();
            }
        }
        lock(&self.inner.windows).clear();
    }

    fn close_handle(&self, window_id: &str, programmatic: bool) {
        let existing = lock(&self.inner.windows).get(window_id).cloned();
        if let Some(existing) = existing {
            if !(existing.is_destroyed)() {
                if programmatic {
                    lock(&self.inner.programmatic_closes).insert(window_id.to_owned());
                }
                (existing.close)();
            } else {
                lock(&self.inner.windows).remove(window_id);
            }
        } else {
            lock(&self.inner.windows).remove(window_id);
        }
    }

    fn on_closed_by_user(&self, window_id: &str) {
        let expected = lock(&self.inner.programmatic_closes).remove(window_id);
        lock(&self.inner.windows).remove(window_id);
        if !expected && let Some(on_closed) = &self.inner.deps.on_closed {
            on_closed(window_id);
        }
    }

    fn on_destroyed(&self, window_id: &str) {
        lock(&self.inner.programmatic_closes).remove(window_id);
        lock(&self.inner.windows).remove(window_id);
    }

    fn focus_main(&self, restore_if_minimized: bool) {
        let Some(main) = (self.inner.deps.get_main_window)() else {
            return;
        };
        if (main.is_destroyed)() {
            return;
        }
        if restore_if_minimized
            && main.is_minimized.as_ref().is_some_and(|probe| probe())
            && let Some(restore) = &main.restore
        {
            restore();
        }
        (main.focus)();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}
