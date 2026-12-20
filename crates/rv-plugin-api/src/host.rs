use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{App, Entity, EventEmitter, Pixels, RenderImage, SharedString, Size, Window};
use rv_app::{AppService, PlayerStatus};
use rv_components::ToastTone;
use rv_core::{Locale, TabRecord, WorklistSummary};
use rv_ui_kit::theme::MonoTheme;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

use crate::state::try_encode_state;
use crate::{Invocation, MenuContext, ResolvedTrackMenuItem, decode_state};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabVisibility {
    Visible,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeepAliveId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepAliveKind {
    /// Prevents auto-discard while background work is active. Tab close cancels the work.
    BackgroundWork,
    /// Guards app quit and requires confirmation before tab close cancels the job.
    CriticalJob,
    /// Guards app quit while a disk write commits, even after the tab closes.
    AtomicWrite,
}

pub const DEFAULT_KEEP_ALIVE_TTL: Duration = Duration::from_secs(30);
pub const DEFAULT_KEEP_ALIVE_HEARTBEAT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq)]
pub struct NowPlaying {
    pub track_id: i64,
    /// May be empty while loading or for untitled tracks. Plugins choose their own fallback.
    pub title: String,
    pub artist: Option<String>,
    pub has_cover: bool,
    pub cover_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerSnapshot {
    pub status: PlayerStatus,
    pub track: Option<NowPlaying>,
    pub current_time: f64,
    pub duration: f64,
    /// False while a transport command is still pending on the audio thread.
    pub committed: bool,
}

impl PlayerSnapshot {
    pub fn track_id(&self) -> Option<i64> {
        self.track.as_ref().map(|track| track.track_id)
    }
}

impl Default for PlayerSnapshot {
    fn default() -> Self {
        Self {
            status: PlayerStatus::Idle,
            track: None,
            current_time: 0.0,
            duration: 0.0,
            committed: true,
        }
    }
}

#[derive(Debug)]
pub enum HostEvent {
    PlayerChanged(PlayerSnapshot),
    SelectionChanged,
    AiCatalogChanged,
    McpStatusChanged,
    AgentStatus {
        running_conversation_ids: Vec<i64>,
    },
    LocateRequested {
        track_id: i64,
        worklist_id: Option<i64>,
    },
    LocateFinished {
        track_id: i64,
    },
    /// A locate failed or was superseded before the library selected the track.
    LocateFailed {
        track_id: i64,
    },
    LibraryChanged {
        revision: u64,
    },
    CoversChanged,
    TranscodeQueueChanged,
    ForensicsQueueChanged,
    DspSettingsChanged,
    SearchQueryChanged,
    MenuAction(rv_core::MenuAction),
    TabStateChanged {
        tab_id: SharedString,
    },
    TabVisibilityChanged {
        tab_id: SharedString,
        visibility: TabVisibility,
    },
    TabKeepAliveExpired {
        tab_id: SharedString,
        id: KeepAliveId,
    },
    /// The host unloaded a hidden view while retaining its tab record.
    TabDiscarded {
        tab_id: SharedString,
    },
    TabClosed {
        tab_id: SharedString,
    },
    /// A plugin's persisted settings changed (e.g. from the Settings dialog or a tab's
    /// quick-config popover). Open views of that plugin reload them on receipt.
    PluginSettingsChanged {
        plugin: &'static str,
    },
}

#[derive(Debug)]
pub struct HostEventBus;

impl EventEmitter<HostEvent> for HostEventBus {}

#[derive(Debug)]
pub enum CoverLoad {
    Ready(Arc<RenderImage>),
    Loading,
    Missing,
}

/// The host operations available to plugins.
pub trait HostServices {
    fn app(&self, cx: &App) -> Arc<AppService>;
    fn tokio(&self, cx: &App) -> Handle;
    fn locale(&self, cx: &App) -> Locale;
    fn theme(&self, cx: &App) -> MonoTheme;
    fn is_rtl(&self, cx: &App) -> bool;
    fn note_text_editing(&self, active: bool, cx: &mut App);
    fn pane_size(&self, tab_id: &str, window: &Window, cx: &App) -> Size<Pixels>;
    fn cover_thumbnail(
        &self,
        track_id: i64,
        cover_hash: Option<&str>,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>>;
    fn cover_full(&self, track_id: i64, cover_hash: Option<&str>, cx: &mut App) -> CoverLoad;
    /// Resolve a cover sized for on-screen display up to `max_edge_px` physical pixels.
    ///
    /// Hosts serve a bounded display tier (`128`, `512`, or `1024` px) so non-zooming views
    /// such as the player block avoid decoding and uploading multi-thousand-pixel textures.
    fn cover_display(
        &self,
        track_id: i64,
        cover_hash: Option<&str>,
        max_edge_px: u32,
        cx: &mut App,
    ) -> CoverLoad {
        if max_edge_px <= 128 {
            match self.cover_thumbnail(track_id, cover_hash, cx) {
                Some(image) => CoverLoad::Ready(image),
                None => CoverLoad::Loading,
            }
        } else {
            self.cover_full(track_id, cover_hash, cx)
        }
    }
    /// Non-spawning lookup of the exact display tier status (`None` if neither cached nor
    /// currently decoding). Used to filter `HostEvent::CoversChanged` without extra renders.
    fn peek_cover_display(
        &self,
        _track_id: i64,
        _cover_hash: Option<&str>,
        _max_edge_px: u32,
        _cx: &App,
    ) -> Option<CoverLoad> {
        None
    }
    /// Non-spawning lookup of the best already-cached cover image at or below `max_edge_px`
    /// (for instant placeholders while a higher display tier decodes).
    fn cached_cover_preview(
        &self,
        _track_id: i64,
        _cover_hash: Option<&str>,
        _max_edge_px: u32,
        _cx: &App,
    ) -> Option<Arc<RenderImage>> {
        None
    }
    fn open_cover_lightbox(
        &self,
        track_id: i64,
        title: String,
        subtitle: Option<String>,
        window: &mut Window,
        cx: &mut App,
    );
    fn events(&self, cx: &App) -> Entity<HostEventBus>;
    /// Tell open views of `plugin` that its persisted settings changed.
    fn notify_plugin_settings_changed(&self, plugin: &'static str, cx: &mut App);
    fn tab(&self, tab_id: &str, cx: &App) -> Option<TabRecord>;
    fn set_tab_state(&self, tab_id: &str, state: Value, cx: &mut App);
    /// Update the live tab state before a later, debounced publish.
    fn set_tab_state_quiet(&self, tab_id: &str, state: Value, cx: &mut App);
    fn set_tab_state_and_title(
        &self,
        tab_id: &str,
        state: Value,
        title: Option<String>,
        cx: &mut App,
    );
    fn set_tab_title(&self, tab_id: &str, title: Option<String>, cx: &mut App);
    /// Unsaved data held outside tab records changed: recheck the quit guard and repaint.
    fn drafts_changed(&self, cx: &mut App);
    fn has_running_tab(&self, entry_id: &str, run_id: &str, cx: &App) -> bool;
    fn rebind_tab_run_id(&self, tab_id: &str, new_run_id: String, cx: &mut App) -> bool;
    fn launch_default(&self, entry_id: &'static str, cx: &mut App);
    fn close_tab(&self, tab_id: &str, cx: &mut App);
    fn tab_visibility(&self, tab_id: &str, cx: &App) -> TabVisibility;
    fn acquire_keep_alive(
        &self,
        tab_id: &str,
        kind: KeepAliveKind,
        ttl: Duration,
        cx: &mut App,
    ) -> KeepAliveId;
    /// Returns false when the lease has expired or already been released.
    fn renew_keep_alive(&self, id: KeepAliveId, ttl: Duration, cx: &mut App) -> bool;
    fn release_keep_alive(&self, id: KeepAliveId, cx: &mut App);
    fn register_tab_task(
        &self,
        tab_id: &str,
        abort: AbortHandle,
        cancel: Option<Box<dyn FnOnce() + Send>>,
        keep_alive: Option<KeepAliveId>,
        cx: &mut App,
    ) -> u64;
    fn unregister_tab_task(&self, task_id: u64, cx: &mut App);
    fn worklists(&self, cx: &App) -> Vec<WorklistSummary>;
    fn active_worklist_id(&self, cx: &App) -> Option<i64>;
    fn selected_track_ids(&self, cx: &App) -> Arc<[i64]>;
    fn active_track_id(&self, cx: &App) -> Option<i64>;
    /// Non-blocking O(1) lookup of a loaded library track's title from the host's in-memory page.
    fn cached_track_title(&self, track_id: i64, cx: &App) -> Option<String>;
    fn locate_track(&self, track_id: i64, worklist_id: Option<i64>, cx: &mut App);
    fn import_paths_to_worklist(&self, paths: Vec<String>, worklist_id: Option<i64>, cx: &mut App);
    fn reload_library(&self, cx: &mut App);
    fn last_edit_batch_id(&self, cx: &App) -> Option<i64>;
    fn set_last_edit_batch_id(&self, id: Option<i64>, cx: &mut App);
    fn reload_after_write(&self, cx: &mut App);
    fn modal_open(&self, cx: &App) -> bool;
    fn open_settings_page(&self, plugin: &'static str, page: &'static str, cx: &mut App);
    fn open_settings_detail(
        &self,
        plugin: &'static str,
        page: &'static str,
        _item: Option<&str>,
        cx: &mut App,
    ) {
        self.open_settings_page(plugin, page, cx);
    }
    fn open_tool_window_entry(&self, _entry_id: &'static str, _cx: &mut App) {}
    fn bump_ai_catalog(&self, cx: &mut App);
    fn native_dialogs_enabled(&self, cx: &App) -> bool;
    fn player(&self, cx: &App) -> PlayerSnapshot;
    /// Auditions `track_id` at `seconds`: seeks the loaded current track and guarantees
    /// playback, or loads the track directly at the offset.
    fn seek_or_play_track(&self, track_id: i64, seconds: f64, cx: &mut App);
    fn run_plugin_command(
        &self,
        plugin: &'static str,
        command: &'static str,
        invocation: Invocation,
        cx: &mut App,
    );
    fn push_toast(&self, message: String, tone: ToastTone, cx: &mut App);
    fn track_menu_items(&self, ctx: &MenuContext, cx: &App) -> Vec<ResolvedTrackMenuItem>;
    fn set_selection(
        &self,
        worklist_id: Option<i64>,
        selected_ids: Arc<[i64]>,
        active_id: Option<i64>,
        cx: &mut App,
    );
    fn search_query(&self, cx: &App) -> Option<SharedString>;
    fn set_search_query(&self, _query: Option<SharedString>, _cx: &mut App) {}
    fn report_locate_result(&self, _track_id: i64, _found: bool, _cx: &mut App) {}
    fn open_import_files_dialog(&self, _worklist_id: Option<i64>, _cx: &mut App) {}
    fn open_import_folder_dialog(&self, _worklist_id: Option<i64>, _cx: &mut App) {}
    fn open_watched_folder_dialog(&self, _cx: &mut App) {}
}

/// A plugin's access to the host, optionally scoped to an existing tab.
#[derive(Clone)]
pub struct PluginHost {
    services: Rc<dyn HostServices>,
    tab_id: Option<SharedString>,
}

rv_core::impl_debug_non_exhaustive!(PluginHost, tab_id);

impl PluginHost {
    pub fn new(services: Rc<dyn HostServices>, tab_id: Option<SharedString>) -> Self {
        Self { services, tab_id }
    }

    pub fn services(&self) -> &dyn HostServices {
        self.services.as_ref()
    }

    pub fn tab_id(&self) -> Option<&SharedString> {
        self.tab_id.as_ref()
    }

    /// Read the current tab state, using the type's default when it is absent or invalid.
    pub fn state<T: DeserializeOwned + Default>(&self, cx: &App) -> T {
        self.tab_id
            .as_deref()
            .and_then(|tab_id| self.services.tab(tab_id, cx))
            .map(|tab| decode_state(&tab.state))
            .unwrap_or_default()
    }

    /// Write a serializable value to the current tab.
    pub fn set_state<T: Serialize>(&self, value: &T, cx: &mut App) {
        if let Some(tab_id) = self.tab_id.as_deref()
            && let Some(state) = try_encode_state(value)
        {
            self.services.set_tab_state(tab_id, state, cx);
        }
    }

    /// Read the current tab's plugin-assigned runtime ID, if scoped to an existing tab.
    pub fn run_id(&self, cx: &App) -> Option<String> {
        self.tab_id
            .as_deref()
            .and_then(|tab_id| self.services.tab(tab_id, cx))
            .map(|tab| tab.run_id)
    }

    /// Update the current tab's dynamic title (falling back to the localized entry name when `None`).
    pub fn set_title(&self, title: Option<String>, cx: &mut App) {
        if let Some(tab_id) = self.tab_id.as_deref() {
            self.services.set_tab_title(tab_id, title, cx);
        }
    }

    /// Promote or rebind the current tab's `run_id` in place without remounting its view.
    pub fn rebind_run_id(&self, new_run_id: impl Into<String>, cx: &mut App) -> bool {
        let Some(tab_id) = self.tab_id.as_deref() else {
            return false;
        };
        self.services
            .rebind_tab_run_id(tab_id, new_run_id.into(), cx)
    }

    pub fn t(&self, key: &str, cx: &App) -> String {
        rv_i18n::t(self.services.locale(cx), key).to_owned()
    }

    pub fn t_args(&self, key: &str, args: &[(&str, &str)], cx: &App) -> String {
        rv_i18n::t_args(self.services.locale(cx), key, args)
    }
}
