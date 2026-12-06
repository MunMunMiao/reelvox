use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, Entity, EventEmitter, Pixels, RenderImage, SharedString, Size, Window};
use rv_app::AppService;
use rv_core::{DockZoneId, Locale, TabRecord, WorklistSummary};
use rv_ui_kit::{components::ToastTone, theme::MonoTheme};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::runtime::Handle;

use crate::state::try_encode_state;
use crate::{Invocation, decode_state};

#[derive(Debug, Clone)]
pub struct NowPlaying {
    pub track_id: i64,
    /// May be empty while loading or for untitled tracks. Plugins choose their own fallback.
    pub title: String,
    pub artist: Option<String>,
    pub has_cover: bool,
    pub cover_hash: Option<String>,
}

#[derive(Debug)]
pub enum HostEvent {
    PlayerChanged {
        now_playing: Option<NowPlaying>,
    },
    SelectionChanged,
    AiCatalogChanged,
    McpStatusChanged,
    AgentStatus {
        running_conversation_ids: Vec<i64>,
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
    TabStateChanged {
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
pub struct NewTab {
    pub title: Option<String>,
    pub state: Value,
    /// With no override, use the command's originating group or the active group in the default zone.
    pub zone: Option<DockZoneId>,
}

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
    fn tab_is_popped_out(&self, tab_id: &str, cx: &App) -> bool;
    fn set_tab_title(&self, tab_id: &str, title: Option<String>, cx: &mut App);
    /// Unsaved data held outside tab records changed: recheck the quit guard and repaint.
    fn drafts_changed(&self, cx: &mut App);
    fn tabs_of(&self, plugin: &str, cx: &App) -> Vec<TabRecord>;
    fn open_tab(&self, plugin: &'static str, tab: NewTab, cx: &mut App) -> SharedString;
    fn focus_tab(&self, tab_id: &str, cx: &mut App);
    fn close_tab(&self, tab_id: &str, cx: &mut App);
    fn begin_long_task(&self, tab_id: &str, cx: &mut App);
    fn end_long_task(&self, tab_id: &str, cx: &mut App);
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
    fn bump_ai_catalog(&self, cx: &mut App);
    fn native_dialogs_enabled(&self, cx: &App) -> bool;
    fn now_playing(&self, cx: &App) -> Option<NowPlaying>;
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
}

/// A plugin's access to the host, optionally scoped to an existing tab.
#[derive(Clone)]
pub struct PluginHost {
    services: Rc<dyn HostServices>,
    tab_id: Option<SharedString>,
}

impl fmt::Debug for PluginHost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PluginHost")
            .field("tab_id", &self.tab_id)
            .finish_non_exhaustive()
    }
}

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

    /// Return the ID of the first tab whose decoded state satisfies `matches`.
    pub fn find_tab<T: DeserializeOwned + Default>(
        &self,
        plugin: &str,
        cx: &App,
        matches: impl Fn(&T) -> bool,
    ) -> Option<SharedString> {
        self.services
            .tabs_of(plugin, cx)
            .into_iter()
            .find(|tab| matches(&decode_state::<T>(&tab.state)))
            .map(|tab| tab.id.into())
    }

    pub fn t(&self, key: &str, cx: &App) -> String {
        rv_i18n::t(self.services.locale(cx), key).to_owned()
    }

    pub fn t_args(&self, key: &str, args: &[(&str, &str)], cx: &App) -> String {
        rv_i18n::t_args(self.services.locale(cx), key, args)
    }
}
