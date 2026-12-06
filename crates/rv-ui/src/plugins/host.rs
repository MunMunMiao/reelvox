use std::sync::Arc;

use gpui_kit::{App, Entity, Pixels, RenderImage, SharedString, Size, WeakEntity, Window};
use rv_app::AppService;
use rv_audio::{PlayerStateSnapshot, PlayerStatus};
use rv_core::{Locale, TabRecord, WorklistSummary};
use rv_plugin_api::{
    CoverLoad, HostEvent, HostEventBus, HostServices, Invocation, NewTab, NowPlaying,
};
use rv_ui_kit::{components::ToastTone, theme::MonoTheme};
use serde_json::Value;
use tokio::runtime::Handle;

use super::PluginRegistry;
use crate::state::{DockLayoutSlice, SettingsTab, TrackSelectionSlice, WorkbenchState};

#[derive(Debug)]
pub(crate) struct WorkbenchHost {
    pub(crate) state: WeakEntity<WorkbenchState>,
    pub(crate) events: Entity<HostEventBus>,
    pub(crate) appearance: Entity<(Locale, MonoTheme)>,
    pub(crate) selection: Entity<TrackSelectionSlice>,
    pub(crate) dock_layout: Entity<DockLayoutSlice>,
    pub(crate) worklists: Entity<(Option<i64>, Vec<WorklistSummary>)>,
}

impl WorkbenchHost {
    pub(crate) fn emit(&self, event: HostEvent, cx: &mut App) {
        self.events.update(cx, |_, cx| cx.emit(event));
    }

    pub(crate) fn now_playing_from_snapshot(snapshot: &PlayerStateSnapshot) -> Option<NowPlaying> {
        Some(NowPlaying {
            track_id: snapshot.track_id?,
            title: snapshot.title.clone(),
            artist: snapshot.artist.clone(),
            has_cover: snapshot.has_cover,
            cover_hash: snapshot.cover_hash.clone(),
        })
    }

    fn live_workbench(&self) -> Entity<WorkbenchState> {
        self.state
            .upgrade()
            .expect("plugin is attached to a live workbench")
    }
}

impl HostServices for WorkbenchHost {
    fn app(&self, cx: &App) -> Arc<AppService> {
        self.live_workbench().read(cx).app().clone()
    }

    fn tokio(&self, cx: &App) -> Handle {
        self.live_workbench().read(cx).tokio_handle().clone()
    }

    fn locale(&self, cx: &App) -> Locale {
        self.appearance.read(cx).0
    }

    fn theme(&self, cx: &App) -> MonoTheme {
        self.appearance.read(cx).1
    }

    fn is_rtl(&self, cx: &App) -> bool {
        rv_i18n::is_rtl_locale(self.locale(cx))
    }

    fn note_text_editing(&self, active: bool, cx: &mut App) {
        let _ = self
            .state
            .update(cx, |state, _| state.note_text_editing(active));
    }

    fn pane_size(&self, tab_id: &str, window: &Window, cx: &App) -> Size<Pixels> {
        crate::dock::DockZoneView::pane_size(self.dock_layout.read(cx), tab_id, window)
    }

    fn cover_thumbnail(
        &self,
        track_id: i64,
        hash: Option<&str>,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        let state = self.state.upgrade()?;
        state
            .read(cx)
            .cached_cover_image(track_id, hash)
            .unwrap_or_else(|| {
                state.update(cx, |state, cx| {
                    state.resolve_cover_image(track_id, hash, cx)
                })
            })
    }

    fn cover_full(&self, track_id: i64, hash: Option<&str>, cx: &mut App) -> CoverLoad {
        self.state
            .update(cx, |state, cx| state.resolve_full_cover(track_id, hash, cx))
            .unwrap_or(CoverLoad::Missing)
    }

    fn open_cover_lightbox(
        &self,
        track_id: i64,
        title: String,
        subtitle: Option<String>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let _ = self.state.update(cx, |state, cx| {
            let hash = state
                .track_by_id(track_id)
                .and_then(|track| track.cover_hash.as_deref());
            let src = crate::cover::cover_source(track_id, hash);
            state.open_image_viewer_at(src, title, subtitle, Some(window.window_handle()), cx);
        });
    }

    fn events(&self, _cx: &App) -> Entity<HostEventBus> {
        self.events.clone()
    }

    fn notify_plugin_settings_changed(&self, plugin: &'static str, cx: &mut App) {
        self.emit(HostEvent::PluginSettingsChanged { plugin }, cx);
    }

    fn tab(&self, tab_id: &str, cx: &App) -> Option<TabRecord> {
        self.state
            .upgrade()?
            .read(cx)
            .workspace()
            .tabs
            .get(tab_id)
            .cloned()
    }

    fn set_tab_state(&self, tab_id: &str, value: Value, cx: &mut App) {
        let _ = self
            .state
            .update(cx, |state, cx| state.update_tab_state(tab_id, value, cx));
    }

    fn set_tab_state_quiet(&self, tab_id: &str, value: Value, cx: &mut App) {
        let _ = self
            .state
            .update(cx, |state, _| state.update_tab_state_quiet(tab_id, value));
    }

    fn set_tab_state_and_title(
        &self,
        tab_id: &str,
        value: Value,
        title: Option<String>,
        cx: &mut App,
    ) {
        let _ = self.state.update(cx, |state, cx| {
            state.set_tab_title(tab_id, title);
            state.update_tab_state(tab_id, value, cx);
        });
    }

    fn tab_is_popped_out(&self, tab_id: &str, cx: &App) -> bool {
        self.dock_layout.read(cx).tab_is_popped_out(tab_id)
    }

    fn set_tab_title(&self, tab_id: &str, title: Option<String>, cx: &mut App) {
        let _ = self.state.update(cx, |state, cx| {
            if state
                .workspace()
                .tabs
                .get(tab_id)
                .is_some_and(|tab| tab.title != title)
            {
                state.set_tab_title(tab_id, title);
                state.publish_workspace(cx);
                self.emit(
                    HostEvent::TabStateChanged {
                        tab_id: tab_id.into(),
                    },
                    cx,
                );
            }
        });
    }

    fn drafts_changed(&self, cx: &mut App) {
        let _ = self.state.update(cx, |state, cx| {
            state.sync_quit_guard(cx);
            cx.notify();
        });
    }

    fn tabs_of(&self, plugin: &str, cx: &App) -> Vec<TabRecord> {
        let Some(state) = self.state.upgrade() else {
            return vec![];
        };
        state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .filter(|tab| tab.plugin == plugin)
            .cloned()
            .collect()
    }

    fn open_tab(&self, plugin: &'static str, tab: NewTab, cx: &mut App) -> SharedString {
        let Some(plugin_impl) = PluginRegistry::global(cx).get(plugin) else {
            return SharedString::default();
        };
        let zone = plugin_impl.manifest().default_zone;
        self.state
            .update(cx, |state, cx| {
                state.open_contributed_tab(plugin, zone, tab, cx).into()
            })
            .unwrap_or_default()
    }

    fn focus_tab(&self, tab_id: &str, cx: &mut App) {
        let _ = self.state.update(cx, |state, cx| {
            state.focus_existing_tab(tab_id.to_owned(), cx)
        });
    }

    fn close_tab(&self, tab_id: &str, cx: &mut App) {
        let _ = self.state.update(cx, |state, cx| {
            state.request_close_dock_tab(tab_id.to_owned(), cx)
        });
    }

    fn begin_long_task(&self, tab_id: &str, cx: &mut App) {
        let _ = self
            .state
            .update(cx, |state, cx| state.begin_long_task(tab_id, cx));
    }

    fn end_long_task(&self, tab_id: &str, cx: &mut App) {
        let _ = self
            .state
            .update(cx, |state, cx| state.end_long_task(tab_id, cx));
    }

    fn worklists(&self, cx: &App) -> Vec<WorklistSummary> {
        self.worklists.read(cx).1.clone()
    }

    fn active_worklist_id(&self, cx: &App) -> Option<i64> {
        self.worklists.read(cx).0
    }

    fn selected_track_ids(&self, cx: &App) -> Arc<[i64]> {
        self.selection.read(cx).selected_track_ids_arc().clone()
    }

    fn active_track_id(&self, cx: &App) -> Option<i64> {
        self.selection.read(cx).active_track_id()
    }

    fn cached_track_title(&self, track_id: i64, cx: &App) -> Option<String> {
        self.state
            .upgrade()?
            .read(cx)
            .track_by_id(track_id)?
            .title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .map(str::to_owned)
    }

    fn locate_track(&self, track_id: i64, worklist_id: Option<i64>, cx: &mut App) {
        let _ = self.state.update(cx, |state, cx| {
            state.locate_track(track_id, worklist_id, cx)
        });
    }

    fn import_paths_to_worklist(&self, paths: Vec<String>, worklist_id: Option<i64>, cx: &mut App) {
        let _ = self.state.update(cx, |state, cx| {
            state.import_paths_to_worklist(paths, worklist_id, false, true, cx);
        });
    }

    fn reload_library(&self, cx: &mut App) {
        let _ = self.state.update(cx, WorkbenchState::reload_library);
    }

    fn last_edit_batch_id(&self, cx: &App) -> Option<i64> {
        self.state.upgrade()?.read(cx).last_edit_batch_id()
    }

    fn set_last_edit_batch_id(&self, id: Option<i64>, cx: &mut App) {
        let _ = self
            .state
            .update(cx, |state, cx| state.set_last_edit_batch_id(id, cx));
    }

    fn reload_after_write(&self, cx: &mut App) {
        let _ = self.state.update(cx, WorkbenchState::reload_after_write);
    }

    fn modal_open(&self, cx: &App) -> bool {
        self.state
            .upgrade()
            .is_some_and(|state| state.read(cx).modal_open())
    }

    fn open_settings_page(&self, plugin: &'static str, page: &'static str, cx: &mut App) {
        let tab = SettingsTab::Plugin { plugin, page };
        let _ = self
            .state
            .update(cx, |state, cx| state.open_settings(tab, cx));
    }

    fn bump_ai_catalog(&self, cx: &mut App) {
        let _ = self
            .state
            .update(cx, |state, cx| state.notify_ai_catalog_changed(cx));
    }

    fn native_dialogs_enabled(&self, cx: &App) -> bool {
        self.live_workbench().read(cx).native_dialogs_enabled()
    }

    fn now_playing(&self, cx: &App) -> Option<NowPlaying> {
        Self::now_playing_from_snapshot(self.state.upgrade()?.read(cx).player_snapshot())
    }

    fn seek_or_play_track(&self, track_id: i64, seconds: f64, cx: &mut App) {
        let _ = self.state.update(cx, |state, cx| {
            let snapshot = state.player_snapshot();
            if snapshot.track_id == Some(track_id)
                && !matches!(snapshot.status, PlayerStatus::Idle | PlayerStatus::Error)
            {
                state.seek_and_play(seconds, cx);
            } else {
                state.play_track_at(track_id, seconds, cx);
            }
        });
    }

    fn run_plugin_command(
        &self,
        plugin: &'static str,
        command: &'static str,
        invocation: Invocation,
        cx: &mut App,
    ) {
        let _ = self.state.update(cx, |state, cx| {
            state.run_plugin_command(plugin, command, invocation, None, cx)
        });
    }

    fn push_toast(&self, message: String, tone: ToastTone, cx: &mut App) {
        let _ = self
            .state
            .update(cx, |state, cx| state.push_toast(message, tone, cx));
    }
}
