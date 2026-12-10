#![forbid(unsafe_code)]
//! Contracts for built-in plugins and the services their host provides.

use std::fmt;
use std::rc::Rc;

use gpui_kit::{AnyView, App, Pixels, SharedString, Size, Window};
use rv_core::TabRecord;
use serde_json::Value;

mod host;
mod manifest;
pub mod pane;
pub mod realtime;
pub mod settings;
mod state;
pub mod tab_store;
pub mod tasks;

pub use host::{
    CoverLoad, DEFAULT_KEEP_ALIVE_HEARTBEAT, DEFAULT_KEEP_ALIVE_TTL, HostEvent, HostEventBus,
    HostServices, KeepAliveId, KeepAliveKind, NowPlaying, PlayerSnapshot, PluginHost,
    TabVisibility,
};
pub use manifest::{
    CommandContribution, DEFAULT_MIN_SIZE, EntryManifest, Invocation, LaunchPlan,
    LauncherContribution, MenuContext, MenuContribution, MenuGroup, MenuItemAction, NativeMenuSlot,
    PluginCategory, ReopenAction, ResolvedTrackMenuAction, ResolvedTrackMenuItem, SelectionScope,
    SettingsPageContribution, SettingsSearchContribution, Shortcut, SubmenuItem, SurfaceKind,
};
pub use state::{decode_state, encode_state, track_set_key};
pub use tasks::TrackedTaskOptions;

/// One compiled-in plugin crate (e.g. `rv-plugin-lyrics`), grouping 1..N launch entries
/// and optional module-level settings pages.
pub trait PluginModule: 'static {
    fn id(&self) -> &'static str;

    /// Localized module display name used to group `settings_pages` in Settings and Command Center.
    fn name_key(&self) -> &'static str;

    fn entries(&self) -> &[Rc<dyn PluginEntry>];

    fn settings_pages(&self) -> &[SettingsPageContribution] {
        &[]
    }

    fn settings_page(
        &self,
        _page_id: &str,
        _host: PluginHost,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyView> {
        None
    }

    fn settings_search_entries(
        &self,
        _host: &PluginHost,
        _views: &[(&'static str, AnyView)],
        _cx: &App,
    ) -> Vec<SettingsSearchContribution> {
        Vec::new()
    }
}

/// Concrete [`PluginModule`] for plugins that contribute entries without custom settings pages.
pub struct SimplePluginModule {
    id: &'static str,
    name_key: &'static str,
    entries: Vec<Rc<dyn PluginEntry>>,
}

impl fmt::Debug for SimplePluginModule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SimplePluginModule")
            .field("id", &self.id)
            .field("name_key", &self.name_key)
            .field("entries", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl SimplePluginModule {
    #[expect(
        clippy::new_ret_no_self,
        reason = "SimplePluginModule::new returns the trait object directly so settings-free plugins need no Rc::new wrapper"
    )]
    pub fn new(
        id: &'static str,
        name_key: &'static str,
        entries: Vec<Rc<dyn PluginEntry>>,
    ) -> Rc<dyn PluginModule> {
        Rc::new(Self {
            id,
            name_key,
            entries,
        })
    }
}

impl PluginModule for SimplePluginModule {
    fn id(&self) -> &'static str {
        self.id
    }

    fn name_key(&self) -> &'static str {
        self.name_key
    }

    fn entries(&self) -> &[Rc<dyn PluginEntry>] {
        &self.entries
    }
}

/// One launchable plugin entry form (`"启动形态"`) registered by a [`PluginModule`].
pub trait PluginEntry: 'static {
    fn manifest(&self) -> &EntryManifest;

    /// Minimum pixel size required at the given canvas `(col_span, row_span)`.
    /// Defaults to `self.manifest().min_size`.
    fn min_size_for_span(&self, _span: (u16, u16)) -> Size<Pixels> {
        self.manifest().min_size
    }

    /// Optional preferred maximum pixel height for a given canvas `(col_span, row_span)`.
    /// Applied in `FollowNoOverflow` mode when every item in an independent horizontal
    /// row band specifies a cap, donating surplus height to elastic sibling bands.
    fn preferred_max_height_for_span(&self, _span: (u16, u16)) -> Option<Pixels> {
        None
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyView;

    /// Build the `LaunchPlan` for a no-arg launch (`LauncherContribution`).
    /// Defaults to `launcher.run_id` with `Value::Null` state and `None` title.
    fn plan_default(&self, _host: &PluginHost, _cx: &mut App) -> Option<LaunchPlan> {
        let launcher = self.manifest().launcher.as_ref()?;
        Some(LaunchPlan {
            run_id: launcher.run_id.to_owned(),
            state: Value::Null,
            title: None,
        })
    }

    /// Build the `LaunchPlan` for a contributed command (`menu_items`, `commands`, or cross-plugin command).
    fn plan_command(
        &self,
        _command_id: &str,
        _invocation: Invocation,
        _host: &PluginHost,
        _cx: &mut App,
    ) -> Option<LaunchPlan> {
        None
    }

    /// Called when `plan_default` or `plan_command` returns a `run_id` that already exists in the workspace.
    /// `command_id` and `invocation` are `Some` for command launches and `None` for no-arg default launches.
    fn on_reopen(
        &self,
        _existing: &TabRecord,
        _command_id: Option<&str>,
        _invocation: Option<&Invocation>,
        _plan: &LaunchPlan,
        _host: &PluginHost,
        _cx: &mut App,
    ) -> ReopenAction {
        ReopenAction::Focus
    }

    /// Whether the tab holds unsaved data for its current subject, in the record or in the
    /// plugin's own tab stores. The host keeps no dirty flag: the tab marker, close
    /// confirmation and quit guard ask this each time, mounted or not. Report changes that
    /// only touch a tab store with [`HostServices::drafts_changed`].
    fn has_unsaved_changes(&self, _tab: &TabRecord, _cx: &App) -> bool {
        false
    }

    /// A workspace snapshot from outside this window's tabs is about to install `incoming`.
    /// `previous` is the live record when the tab keeps its subject. The plugin copies unsaved
    /// local data the snapshot would drop into `incoming` and returns `true`, so the host
    /// persists it; it also discards caches of data the snapshot supersedes.
    fn reconcile_replaced_tab(
        &self,
        _previous: Option<&TabRecord>,
        _incoming: &mut TabRecord,
        _cx: &mut App,
    ) -> bool {
        false
    }

    /// Defaults to `O(1)` `run_id` comparison; overridden by `chat` so `"new"` -> `"session:<id>"`
    /// in-place promotion never retires the mounted view on workspace sync echoes.
    fn tab_subject_changed(&self, previous: &TabRecord, current: &TabRecord) -> bool {
        previous.run_id != current.run_id
    }
}

#[cfg(test)]
mod tests;
