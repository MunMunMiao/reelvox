use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{App, Context, Entity, Pixels, RenderImage, SharedString, Size, WeakEntity, Window};
use rv_app::AppService;
use rv_components::ToastTone;
use rv_core::{Locale, TabRecord, WorklistSummary};
use rv_plugin_api::{
    CoverLoad, HostEvent, HostEventBus, HostServices, Invocation, KeepAliveId, KeepAliveKind,
    MenuContext, MenuItemAction, PlayerSnapshot, PluginHost, ResolvedTrackMenuAction,
    ResolvedTrackMenuItem, TabVisibility,
};
use rv_ui_kit::theme::MonoTheme;
use serde_json::Value;
use tokio::{runtime::Handle, task::AbortHandle};

use crate::canvas::CanvasLayoutSlice;
use crate::plugins::PluginRegistry;
use crate::state::{
    CoverResolveContext, CoverTick, CoverTier, ImportDialogMode, SettingsTab, SharedCoverCache,
    TrackSelectionSlice, WorkbenchState,
};

/// Fine-grained read snapshot for `WorkbenchHost` so `HostServices` reads inside `plan_command` /
/// `on_reopen` never contend with an active `Entity<WorkbenchState>::update` borrow.
#[derive(Debug, Default)]
pub(crate) struct HostSnapshotSlice {
    pub(crate) tabs: BTreeMap<String, TabRecord>,
    pub(crate) running_tabs: HashSet<(String, String)>,
    pub(crate) player: PlayerSnapshot,
    pub(crate) native_dialogs: bool,
    pub(crate) last_edit_batch_id: Option<i64>,
}

type HostStateOp = Box<dyn FnOnce(&mut WorkbenchState, &mut Context<WorkbenchState>)>;

#[derive(Clone, Default)]
pub(crate) struct HostStateQueue(Rc<RefCell<Option<Vec<HostStateOp>>>>);

impl fmt::Debug for HostStateQueue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HostStateQueue")
            .field(
                "queued",
                &self.0.borrow().as_ref().map_or(0, |ops| ops.len()),
            )
            .finish()
    }
}

impl HostStateQueue {
    pub(crate) fn enter(&self) -> bool {
        let mut slot = self.0.borrow_mut();
        if slot.is_some() {
            return false;
        }
        *slot = Some(Vec::new());
        true
    }

    pub(crate) fn push(&self, op: HostStateOp) -> Result<(), HostStateOp> {
        let mut slot = self.0.borrow_mut();
        match slot.as_mut() {
            Some(queue) => {
                queue.push(op);
                Ok(())
            }
            None => Err(op),
        }
    }

    pub(crate) fn take_ops(&self) -> Vec<HostStateOp> {
        self.0
            .borrow_mut()
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    pub(crate) fn exit(&self) {
        *self.0.borrow_mut() = None;
    }
}

#[derive(Clone, Debug)]
pub(crate) struct WorkbenchHost {
    pub(crate) state: WeakEntity<WorkbenchState>,
    pub(crate) app: Arc<AppService>,
    pub(crate) tokio: Handle,
    pub(crate) events: Entity<HostEventBus>,
    pub(crate) appearance: Entity<(Locale, MonoTheme)>,
    pub(crate) selection: Entity<TrackSelectionSlice>,
    pub(crate) canvas_layout: Entity<CanvasLayoutSlice>,
    pub(crate) worklists: Entity<(Option<i64>, Vec<WorklistSummary>)>,
    pub(crate) snapshot: Entity<HostSnapshotSlice>,
    pub(crate) track_titles: Entity<HashMap<i64, String>>,
    pub(crate) search_query: Entity<Option<SharedString>>,
    pub(crate) modal_open: Entity<bool>,
    pub(crate) covers: SharedCoverCache,
    pub(crate) cover_tick: Entity<CoverTick>,
    pub(crate) pending_ops: HostStateQueue,
}

impl WorkbenchHost {
    pub(crate) fn emit(&self, event: HostEvent, cx: &mut App) {
        self.events.update(cx, |_, cx| cx.emit(event));
    }

    fn cover_ctx(&self) -> CoverResolveContext<'_> {
        CoverResolveContext {
            app: &self.app,
            cover_tick: &self.cover_tick,
            events: &self.events,
        }
    }

    fn update_state(
        &self,
        cx: &mut App,
        op: impl FnOnce(&mut WorkbenchState, &mut Context<WorkbenchState>) + 'static,
    ) {
        if let Err(op) = self.pending_ops.push(Box::new(op)) {
            let _ = self.state.update(cx, op);
        }
    }
}

impl HostServices for WorkbenchHost {
    fn app(&self, _cx: &App) -> Arc<AppService> {
        Arc::clone(&self.app)
    }

    fn tokio(&self, _cx: &App) -> Handle {
        self.tokio.clone()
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
        self.update_state(cx, move |state, _| state.note_text_editing(active));
    }

    fn pane_size(&self, tab_id: &str, window: &Window, cx: &App) -> Size<Pixels> {
        self.canvas_layout
            .read(cx)
            .tab_pane_size(tab_id)
            .or_else(|| {
                self.state
                    .upgrade()
                    .and_then(|state| state.read(cx).tool_window_pane_size(tab_id, window, cx))
            })
            .unwrap_or_else(|| window.viewport_size())
    }

    fn cover_thumbnail(
        &self,
        track_id: i64,
        hash: Option<&str>,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        let image = self
            .covers
            .cached_thumbnail(track_id, hash)
            .unwrap_or_else(|| {
                self.covers
                    .resolve_thumbnail(track_id, hash, self.cover_ctx(), cx)
            });
        if image.is_none() {
            // Register a `gpui-fast` read dependency on `CoverTick` only for unloaded placeholder
            // rows/tiles so loaded artwork stays unaffected by unrelated cover completions.
            let _ = self.cover_tick.read(cx);
        }
        image
    }

    fn cover_full(&self, track_id: i64, hash: Option<&str>, cx: &mut App) -> CoverLoad {
        let load = self
            .covers
            .resolve_tier(CoverTier::Full, track_id, hash, self.cover_ctx(), cx);
        if matches!(load, CoverLoad::Loading) {
            let _ = self.cover_tick.read(cx);
        }
        load
    }

    fn cover_display(
        &self,
        track_id: i64,
        hash: Option<&str>,
        max_edge_px: u32,
        cx: &mut App,
    ) -> CoverLoad {
        let load = self
            .covers
            .resolve_display(track_id, hash, max_edge_px, self.cover_ctx(), cx);
        if matches!(load, CoverLoad::Loading) {
            let _ = self.cover_tick.read(cx);
        }
        load
    }

    fn peek_cover_display(
        &self,
        track_id: i64,
        hash: Option<&str>,
        max_edge_px: u32,
        _cx: &App,
    ) -> Option<CoverLoad> {
        self.covers.peek_display(track_id, hash, max_edge_px)
    }

    fn cached_cover_preview(
        &self,
        track_id: i64,
        hash: Option<&str>,
        max_edge_px: u32,
        _cx: &App,
    ) -> Option<Arc<RenderImage>> {
        self.covers.cached_preview(track_id, hash, max_edge_px)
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
        self.snapshot.read(cx).tabs.get(tab_id).cloned()
    }

    fn set_tab_state(&self, tab_id: &str, value: Value, cx: &mut App) {
        let tab_id = tab_id.to_owned();
        self.update_state(cx, move |state, cx| {
            state.update_tab_state(&tab_id, value, cx)
        });
    }

    fn set_tab_state_quiet(&self, tab_id: &str, value: Value, cx: &mut App) {
        let tab_id = tab_id.to_owned();
        self.update_state(cx, move |state, cx| {
            state.update_tab_state_quiet(&tab_id, value);
            state.sync_host_tabs(cx);
        });
    }

    fn set_tab_state_and_title(
        &self,
        tab_id: &str,
        value: Value,
        title: Option<String>,
        cx: &mut App,
    ) {
        let tab_id = tab_id.to_owned();
        self.update_state(cx, move |state, cx| {
            state.set_tab_title(&tab_id, title);
            state.update_tab_state(&tab_id, value, cx);
        });
    }

    fn set_tab_title(&self, tab_id: &str, title: Option<String>, cx: &mut App) {
        let host = self.clone();
        let tab_id = tab_id.to_owned();
        self.update_state(cx, move |state, cx| {
            if state
                .find_tab_record(&tab_id)
                .is_some_and(|tab| tab.title != title)
            {
                let is_workspace_tab = state.workspace().tabs.contains_key(&tab_id);
                state.set_tab_title(&tab_id, title);
                if is_workspace_tab {
                    state.publish_workspace(cx);
                } else {
                    state.sync_host_tabs(cx);
                    cx.notify();
                }
                host.emit(
                    HostEvent::TabStateChanged {
                        tab_id: tab_id.into(),
                    },
                    cx,
                );
            }
        });
    }

    fn drafts_changed(&self, cx: &mut App) {
        self.update_state(cx, |state, cx| {
            state.sync_quit_guard(cx);
            cx.notify();
        });
    }

    fn has_running_tab(&self, entry_id: &str, run_id: &str, cx: &App) -> bool {
        self.snapshot
            .read(cx)
            .running_tabs
            .iter()
            .any(|(plugin, run)| plugin == entry_id && run == run_id)
    }

    fn rebind_tab_run_id(&self, tab_id: &str, new_run_id: String, cx: &mut App) -> bool {
        self.state
            .update(cx, |state, cx| {
                state.rebind_tab_run_id(tab_id, new_run_id, cx)
            })
            .unwrap_or(false)
    }

    fn launch_default(&self, entry_id: &'static str, cx: &mut App) {
        self.update_state(cx, move |state, cx| {
            state.launch_default_entry(entry_id, None, cx);
        });
    }

    fn close_tab(&self, tab_id: &str, cx: &mut App) {
        let tab_id = tab_id.to_owned();
        self.update_state(cx, move |state, cx| {
            state.request_close_tab_anywhere(tab_id, cx);
        });
    }

    fn tab_visibility(&self, tab_id: &str, cx: &App) -> TabVisibility {
        self.state.upgrade().map_or(TabVisibility::Hidden, |state| {
            state.read(cx).tab_runtime.visibility(tab_id)
        })
    }

    fn acquire_keep_alive(
        &self,
        tab_id: &str,
        kind: KeepAliveKind,
        ttl: Duration,
        cx: &mut App,
    ) -> KeepAliveId {
        self.state
            .update(cx, |state, cx| {
                state.acquire_keep_alive(tab_id, kind, ttl, cx)
            })
            .unwrap_or(KeepAliveId(0))
    }

    fn renew_keep_alive(&self, id: KeepAliveId, ttl: Duration, cx: &mut App) -> bool {
        self.state
            .update(cx, |state, _| {
                state.tab_runtime.renew_keep_alive(id, ttl, Instant::now())
            })
            .unwrap_or(false)
    }

    fn release_keep_alive(&self, id: KeepAliveId, cx: &mut App) {
        let _ = self
            .state
            .update(cx, |state, cx| state.release_keep_alive(id, cx));
    }

    fn register_tab_task(
        &self,
        tab_id: &str,
        abort: AbortHandle,
        cancel: Option<Box<dyn FnOnce() + Send>>,
        keep_alive: Option<KeepAliveId>,
        cx: &mut App,
    ) -> u64 {
        if let Some(state) = self.state.upgrade()
            && self.snapshot.read(cx).tabs.contains_key(tab_id)
        {
            return state.update(cx, |state, _| {
                state
                    .tab_runtime
                    .register_task(tab_id, abort, cancel, keep_alive)
            });
        }
        if let Some(cancel) = cancel {
            cancel();
        }
        abort.abort();
        0
    }

    fn unregister_tab_task(&self, task_id: u64, cx: &mut App) {
        let _ = self
            .state
            .update(cx, |state, _| state.tab_runtime.unregister_task(task_id));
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
        self.track_titles.read(cx).get(&track_id).cloned()
    }

    fn locate_track(&self, track_id: i64, worklist_id: Option<i64>, cx: &mut App) {
        self.update_state(cx, move |state, cx| {
            state.locate_track(track_id, worklist_id, cx);
        });
    }

    fn import_paths_to_worklist(&self, paths: Vec<String>, worklist_id: Option<i64>, cx: &mut App) {
        self.update_state(cx, move |state, cx| {
            state.import_paths_to_worklist(paths, worklist_id, false, true, cx);
        });
    }

    fn reload_library(&self, cx: &mut App) {
        self.update_state(cx, WorkbenchState::reload_library);
    }

    fn last_edit_batch_id(&self, cx: &App) -> Option<i64> {
        self.snapshot.read(cx).last_edit_batch_id
    }

    fn set_last_edit_batch_id(&self, id: Option<i64>, cx: &mut App) {
        self.update_state(cx, move |state, cx| state.set_last_edit_batch_id(id, cx));
    }

    fn reload_after_write(&self, cx: &mut App) {
        self.update_state(cx, WorkbenchState::reload_after_write);
    }

    fn modal_open(&self, cx: &App) -> bool {
        *self.modal_open.read(cx)
    }

    fn open_settings_page(&self, plugin: &'static str, page: &'static str, cx: &mut App) {
        let tab = SettingsTab::Plugin { plugin, page };
        self.update_state(cx, move |state, cx| state.open_settings(tab, cx));
    }

    fn open_settings_detail(
        &self,
        plugin: &'static str,
        page: &'static str,
        item: Option<&str>,
        cx: &mut App,
    ) {
        let item = item.map(str::to_owned);
        self.update_state(cx, move |state, cx| {
            state.open_settings_with_item(SettingsTab::Plugin { plugin, page }, item, cx);
        });
    }

    fn open_tool_window_entry(&self, entry_id: &'static str, cx: &mut App) {
        self.update_state(cx, move |state, cx| {
            let _ = state.open_entry_in_tool_window(entry_id, cx);
        });
    }

    fn open_watched_folder_dialog(&self, cx: &mut App) {
        self.update_state(cx, WorkbenchState::open_watched_folder_dialog);
    }

    fn bump_ai_catalog(&self, cx: &mut App) {
        self.update_state(cx, |state, cx| state.notify_ai_catalog_changed(cx));
    }

    fn native_dialogs_enabled(&self, cx: &App) -> bool {
        self.snapshot.read(cx).native_dialogs
    }

    fn player(&self, cx: &App) -> PlayerSnapshot {
        self.snapshot.read(cx).player.clone()
    }

    fn seek_or_play_track(&self, track_id: i64, seconds: f64, cx: &mut App) {
        self.update_state(cx, move |state, cx| {
            state.play_track_at(track_id, seconds, cx);
        });
    }

    fn run_plugin_command(
        &self,
        plugin: &'static str,
        command: &'static str,
        invocation: Invocation,
        cx: &mut App,
    ) {
        self.update_state(cx, move |state, cx| {
            state.run_plugin_command(plugin, command, invocation, None, cx);
        });
    }

    fn push_toast(&self, message: String, tone: ToastTone, cx: &mut App) {
        self.update_state(cx, move |state, cx| state.push_toast(message, tone, cx));
    }

    fn track_menu_items(&self, ctx: &MenuContext, cx: &App) -> Vec<ResolvedTrackMenuItem> {
        let registry = PluginRegistry::global(cx);
        let host = PluginHost::new(Rc::new(self.clone()), None);
        let locale = self.locale(cx);
        registry
            .menu_items(ctx)
            .into_iter()
            .filter_map(|(plugin_id, item)| {
                let entry = registry.entry(plugin_id)?;
                let label: SharedString =
                    rv_i18n::t(locale, (item.label_key)(ctx)).to_owned().into();
                let enabled = (item.enabled)(ctx);
                let action = match item.action {
                    MenuItemAction::Command(cmd) => ResolvedTrackMenuAction::Command(cmd),
                    MenuItemAction::Submenu(builder) => {
                        ResolvedTrackMenuAction::Submenu(builder(ctx, &host, cx))
                    }
                };
                Some(ResolvedTrackMenuItem {
                    plugin_id,
                    item_id: item.id,
                    group: item.group,
                    icon: entry.manifest().icon,
                    label,
                    enabled,
                    action,
                })
            })
            .collect()
    }

    fn set_selection(
        &self,
        worklist_id: Option<i64>,
        selected_ids: Arc<[i64]>,
        active_id: Option<i64>,
        cx: &mut App,
    ) {
        self.update_state(cx, move |state, cx| {
            state.set_plugin_selection(worklist_id, selected_ids, active_id, cx);
        });
    }

    fn search_query(&self, cx: &App) -> Option<SharedString> {
        self.search_query.read(cx).clone()
    }

    fn set_search_query(&self, query: Option<SharedString>, cx: &mut App) {
        self.update_state(cx, move |state, cx| state.set_search_query(query, cx));
    }

    fn report_locate_result(&self, track_id: i64, found: bool, cx: &mut App) {
        self.update_state(cx, move |state, cx| {
            state.report_locate_result(track_id, found, cx)
        });
    }

    fn open_import_files_dialog(&self, worklist_id: Option<i64>, cx: &mut App) {
        self.update_state(cx, move |state, cx| {
            state.open_import_dialog_for_worklist(ImportDialogMode::Files, worklist_id, cx);
        });
    }

    fn open_import_folder_dialog(&self, worklist_id: Option<i64>, cx: &mut App) {
        self.update_state(cx, move |state, cx| {
            state.open_import_dialog_for_worklist(ImportDialogMode::Folder, worklist_id, cx);
        });
    }
}
