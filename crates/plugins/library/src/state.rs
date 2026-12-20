use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::{App, Context, SharedString, Subscription, Task};
use rv_app::{AppService, PlaybackUiSnapshot};
use rv_core::{
    AppSettings, CORE_COLUMN_IDS, ColumnId, ColumnPreset, ColumnWidthMode, LibraryFilters,
    LibraryPage, LibraryQuery, LibrarySettings, MenuAction, Overview, SortDir, SortField, SortSpec,
    TrackClipboard, TrackRow, ViewCounts, WorklistColumnOverride, WorklistSummary,
    normalize_visible_columns,
};
use rv_plugin_api::{HostEvent, PlayerSnapshot, PluginHost};

mod reload;
mod selection_and_clip;
mod worklists;

pub(crate) use worklists::{WorklistActionsMenuState, WorklistDraft};

pub(crate) const PLAYLIST_HISTORY_LIMIT: usize = 50;

#[derive(Debug, Clone)]
pub(crate) struct PlaylistUndoEntry {
    pub(crate) worklist_id: i64,
    pub(crate) order: Vec<i64>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PendingLocate {
    pub(crate) track_id: i64,
    pub(crate) worklist_id: Option<i64>,
}

#[derive(Debug, Default)]
pub(crate) struct SettingsWriteQueue {
    pub(crate) in_flight: bool,
    pub(crate) in_flight_library: Option<LibrarySettings>,
    pub(crate) confirmed_revision: u64,
    pub(crate) confirmed_settings: Option<AppSettings>,
    pub(crate) pending_library: Option<LibrarySettings>,
}

/// Plugin-owned state for worklist tabs, query/reload, selection, clipboard, and column presets.
pub struct LibraryState {
    pub(crate) tab_id: SharedString,
    pub(crate) host: PluginHost,
    pub(crate) app: Arc<AppService>,
    pub(crate) settings: AppSettings,
    pub(crate) settings_revision: u64,
    pub(crate) settings_writes: SettingsWriteQueue,
    pub(crate) column_presets: Vec<ColumnPreset>,
    pub(crate) worklist_column_override: Option<WorklistColumnOverride>,
    pub(crate) effective_columns: Vec<ColumnId>,
    pub(crate) effective_auto_size: bool,
    pub(crate) worklists: Vec<WorklistSummary>,
    pub(crate) active_worklist_id: Option<i64>,
    pub(crate) query: LibraryQuery,
    pub(crate) tracks_page: Option<LibraryPage>,
    pub(crate) tracks_revision: u64,
    pub(crate) tracks_loading: bool,
    pub(crate) tracks_error: Option<String>,
    pub(crate) track_row_ids: Vec<i64>,
    pub(crate) track_row_index: HashMap<i64, usize>,
    pub(crate) view_counts: Option<ViewCounts>,
    pub(crate) library_overview: Option<Overview>,
    pub(crate) write_revision: u64,
    pub(crate) host_library_revision: u64,
    pub(crate) order_commits_in_flight: HashSet<i64>,
    pub(crate) player: PlayerSnapshot,
    pub(crate) selected_track_ids: Arc<[i64]>,
    pub(crate) selected_track_id_set: HashSet<i64>,
    pub(crate) active_track_id: Option<i64>,
    pub(crate) selection_anchor: Option<i64>,
    pub(crate) track_clipboard: Option<TrackClipboard>,
    pub(crate) playlist_undo: Vec<PlaylistUndoEntry>,
    pub(crate) playlist_redo: Vec<PlaylistUndoEntry>,
    pub(crate) worklist_draft: Option<WorklistDraft>,
    pub(crate) worklist_actions_menu: Option<WorklistActionsMenuState>,
    pub(crate) worklist_menu_seq: u64,
    pub(crate) clear_confirm_worklist_id: Option<i64>,
    pub(crate) column_settings_worklist_id: Option<i64>,
    pub(crate) worklist_error: Option<String>,
    pub(crate) drop_target_worklist_id: Option<i64>,
    pub(crate) pending_locate: Option<PendingLocate>,
    pub(crate) last_located_track: Option<(u64, i64)>,
    pub(crate) locate_seq: u64,
    pub(crate) reload_seq: u64,
    pub(crate) _reload_task: Option<Task<()>>,
    pub(crate) _worklists_task: Option<Task<()>>,
    pub(crate) _locate_lookup_task: Option<Task<()>>,
    pub(crate) _host_sub: Subscription,
}

impl std::fmt::Debug for LibraryState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibraryState")
            .field("tab_id", &self.tab_id)
            .field("active_worklist_id", &self.active_worklist_id)
            .field("tracks_revision", &self.tracks_revision)
            .field("selected_len", &self.selected_track_ids.len())
            .finish_non_exhaustive()
    }
}

impl LibraryState {
    pub fn new(tab_id: SharedString, host: PluginHost, cx: &mut Context<Self>) -> Self {
        let app = host.services().app(cx);
        let initial_snapshot = app.settings_snapshot().ok();
        let settings_revision_confirmed = initial_snapshot.as_ref().map_or(0, |snap| snap.revision);
        let settings = initial_snapshot
            .as_ref()
            .map(|snap| snap.settings.clone())
            .or_else(|| app.get_settings().ok())
            .unwrap_or_default();
        let worklists = host.services().worklists(cx);

        let saved_worklist_id = settings.workspace.active_worklist_id;
        let active_worklist_id = resolve_active_worklist_id(
            &worklists,
            host.services().active_worklist_id(cx),
            saved_worklist_id,
        );

        let column_presets = app.list_column_presets_blocking().unwrap_or_default();
        let worklist_column_override =
            active_worklist_id.and_then(|wid| app.get_worklist_columns_blocking(wid).ok());
        let (effective_columns, effective_auto_size) = compute_effective_columns_and_mode(
            &settings.library,
            &column_presets,
            worklist_column_override.as_ref(),
        );

        let search = host
            .services()
            .search_query(cx)
            .map(|value| value.to_string())
            .filter(|value| !value.trim().is_empty());

        let query = LibraryQuery {
            worklist_id: active_worklist_id,
            sort: active_worklist_id.map(|_| SortSpec {
                field: SortField::WorklistPosition,
                dir: SortDir::Asc,
            }),
            text: search,
            ..LibraryQuery::default()
        };

        let host_selected = host.services().selected_track_ids(cx);
        let selected_set: HashSet<i64> = host_selected.iter().copied().collect();
        let active_track_id = host.services().active_track_id(cx);
        let player = host.services().player(cx);

        let bus = host.services().events(cx);
        let host_sub = cx.subscribe(&bus, |this, _, event, cx| {
            this.handle_host_event(event, cx);
        });

        let mut state = Self {
            tab_id,
            host,
            app,
            settings_writes: SettingsWriteQueue {
                in_flight: false,
                in_flight_library: None,
                confirmed_revision: settings_revision_confirmed,
                confirmed_settings: initial_snapshot.map(|snap| snap.settings),
                pending_library: None,
            },
            settings,
            settings_revision: 0,
            column_presets,
            worklist_column_override,
            effective_columns,
            effective_auto_size,
            worklists,
            active_worklist_id,
            query,
            tracks_page: None,
            tracks_revision: 0,
            tracks_loading: true,
            tracks_error: None,
            track_row_ids: Vec::new(),
            track_row_index: HashMap::new(),
            view_counts: None,
            library_overview: None,
            write_revision: 0,
            host_library_revision: 0,
            order_commits_in_flight: HashSet::new(),
            player,
            selected_track_ids: host_selected,
            selected_track_id_set: selected_set,
            active_track_id,
            selection_anchor: active_track_id,
            track_clipboard: None,
            playlist_undo: Vec::new(),
            playlist_redo: Vec::new(),
            worklist_draft: None,
            worklist_actions_menu: None,
            worklist_menu_seq: 0,
            clear_confirm_worklist_id: None,
            column_settings_worklist_id: None,
            worklist_error: None,
            drop_target_worklist_id: None,
            pending_locate: None,
            last_located_track: None,
            locate_seq: 0,
            reload_seq: 0,
            _reload_task: None,
            _worklists_task: None,
            _locate_lookup_task: None,
            _host_sub: host_sub,
        };

        state.reload(cx);
        state
    }

    pub fn host(&self) -> &PluginHost {
        &self.host
    }

    pub fn app(&self) -> &Arc<AppService> {
        &self.app
    }

    pub fn worklists(&self) -> &[WorklistSummary] {
        &self.worklists
    }

    pub fn active_worklist_id(&self) -> Option<i64> {
        self.active_worklist_id
    }

    pub fn active_worklist(&self) -> Option<&WorklistSummary> {
        let id = self.active_worklist_id?;
        self.worklists.iter().find(|worklist| worklist.id == id)
    }

    pub fn is_active_worklist_watched(&self) -> bool {
        self.active_worklist()
            .is_some_and(WorklistSummary::is_watched_folder)
    }

    pub fn is_worklist_watched(&self, worklist_id: i64) -> bool {
        self.worklists
            .iter()
            .find(|worklist| worklist.id == worklist_id)
            .is_some_and(WorklistSummary::is_watched_folder)
    }

    pub fn column_presets(&self) -> &[ColumnPreset] {
        &self.column_presets
    }

    pub fn worklist_column_override(&self) -> Option<&WorklistColumnOverride> {
        self.worklist_column_override.as_ref()
    }

    pub fn active_worklist_preset_id(&self) -> Option<i64> {
        if let Some(pid) = self
            .worklist_column_override
            .as_ref()
            .and_then(|ov| ov.preset_id)
        {
            return Some(pid);
        }
        let default_preset = self.column_presets.iter().find(|p| p.is_default)?;
        let width_mode = if self.effective_auto_size {
            ColumnWidthMode::Adaptive
        } else {
            ColumnWidthMode::Fixed
        };
        (self.effective_columns == normalize_visible_columns(&default_preset.columns)
            && width_mode == default_preset.width_mode)
            .then_some(default_preset.id)
    }

    pub fn query(&self) -> &LibraryQuery {
        &self.query
    }

    pub fn tracks_page(&self) -> Option<&LibraryPage> {
        self.tracks_page.as_ref()
    }

    pub fn tracks(&self) -> &[TrackRow] {
        self.tracks_page
            .as_ref()
            .map_or(&[], |page| page.rows.as_slice())
    }

    pub fn track_row_ids(&self) -> &[i64] {
        &self.track_row_ids
    }

    pub fn track_index(&self, track_id: i64) -> Option<usize> {
        self.track_row_index.get(&track_id).copied()
    }

    pub fn track_by_id(&self, track_id: i64) -> Option<&TrackRow> {
        let idx = self.track_index(track_id)?;
        self.tracks().get(idx)
    }

    pub fn tracks_revision(&self) -> u64 {
        self.tracks_revision
    }

    pub fn tracks_loading(&self) -> bool {
        self.tracks_loading
    }

    pub fn tracks_error(&self) -> Option<&str> {
        self.tracks_error.as_deref()
    }

    pub fn view_counts(&self) -> Option<&ViewCounts> {
        self.view_counts.as_ref()
    }

    pub fn library_overview(&self) -> Option<&Overview> {
        self.library_overview.as_ref()
    }

    pub fn settings(&self) -> &AppSettings {
        &self.settings
    }

    pub fn settings_revision(&self) -> u64 {
        self.settings_revision
    }

    pub fn player(&self) -> &PlayerSnapshot {
        &self.player
    }

    pub fn playback_snapshot(&self) -> PlaybackUiSnapshot {
        self.app.playback().snapshot()
    }

    pub fn library_columns(&self) -> &[ColumnId] {
        &self.effective_columns
    }

    pub fn column_widths(&self) -> &BTreeMap<String, i64> {
        &self.settings.library.column_widths
    }

    pub fn auto_size_columns(&self) -> bool {
        self.effective_auto_size
    }

    pub fn column_weights(&self) -> &BTreeMap<String, i64> {
        &self.settings.library.column_weights
    }

    pub fn selected_track_ids(&self) -> &[i64] {
        &self.selected_track_ids
    }

    pub fn selected_track_ids_arc(&self) -> &Arc<[i64]> {
        &self.selected_track_ids
    }

    pub fn is_track_selected(&self, track_id: i64) -> bool {
        self.selected_track_id_set.contains(&track_id)
    }

    pub fn sync_selection_from_host(&mut self, cx: &App) {
        let host_selected = self.host.services().selected_track_ids(cx);
        let host_active = self.host.services().active_track_id(cx);
        if host_selected.as_ref() != self.selected_track_ids.as_ref()
            || host_active != self.active_track_id
        {
            self.selected_track_ids = host_selected;
            self.selected_track_id_set = self.selected_track_ids.iter().copied().collect();
            self.active_track_id = host_active;
            self.selection_anchor = host_active;
        }
    }

    pub fn active_track_id(&self) -> Option<i64> {
        self.active_track_id
    }

    pub fn selection_anchor(&self) -> Option<i64> {
        self.selection_anchor
    }

    pub fn track_clipboard(&self) -> Option<&TrackClipboard> {
        self.track_clipboard.as_ref()
    }

    pub fn last_located_track(&self) -> Option<(u64, i64)> {
        self.last_located_track
    }

    pub(crate) fn recompute_effective_columns(&mut self) {
        let (next_cols, next_auto) = compute_effective_columns_and_mode(
            &self.settings.library,
            &self.column_presets,
            self.worklist_column_override.as_ref(),
        );
        if next_cols != self.effective_columns || next_auto != self.effective_auto_size {
            self.effective_columns = next_cols;
            self.effective_auto_size = next_auto;
            self.settings_revision = self.settings_revision.wrapping_add(1);
        }
    }

    pub(crate) fn handle_host_event(&mut self, event: &HostEvent, cx: &mut Context<Self>) {
        match event {
            HostEvent::PlayerChanged(snapshot) => {
                self.player = snapshot.clone();
                cx.notify();
            }
            HostEvent::LibraryChanged { revision } => {
                self.refresh_worklists(cx);
                self.refresh_column_presets_and_override_async(cx);
                let app_write_rev = self.app.library_session().current_write_revision();
                let should_reload = if *revision == 0 {
                    true
                } else if app_write_rev > self.write_revision {
                    self.write_revision = app_write_rev;
                    true
                } else {
                    app_write_rev == 0 && *revision > self.host_library_revision
                };
                self.host_library_revision = self.host_library_revision.max(*revision);
                if should_reload {
                    self.reload(cx);
                } else {
                    cx.notify();
                }
            }
            HostEvent::SearchQueryChanged => {
                let next = self
                    .host
                    .services()
                    .search_query(cx)
                    .map(|value| value.to_string())
                    .filter(|value| !value.trim().is_empty());
                if self.query.text != next {
                    self.query.text = next;
                    self.query.offset = None;
                    self.reload(cx);
                }
            }
            HostEvent::SelectionChanged => {
                let host_selected = self.host.services().selected_track_ids(cx);
                let host_active = self.host.services().active_track_id(cx);
                if host_selected.as_ref() != self.selected_track_ids.as_ref()
                    || host_active != self.active_track_id
                {
                    self.selected_track_ids = host_selected;
                    self.selected_track_id_set = self.selected_track_ids.iter().copied().collect();
                    self.active_track_id = host_active;
                    self.selection_anchor = host_active;
                    cx.notify();
                }
            }
            HostEvent::LocateRequested {
                track_id,
                worklist_id,
            } => {
                self.locate_track(*track_id, *worklist_id, cx);
            }
            HostEvent::MenuAction(action) => {
                self.handle_menu_action(action, cx);
            }
            HostEvent::PluginSettingsChanged { plugin } if *plugin == crate::ID => {
                self.refresh_settings_async(cx);
                self.refresh_column_presets_and_override_async(cx);
            }
            _ => {}
        }
    }

    pub(crate) fn finish_background_write(
        &mut self,
        write_rev: u64,
        force_reload: bool,
        cx: &mut Context<Self>,
    ) {
        let unseen_write = write_rev > self.write_revision;
        self.write_revision = self.write_revision.max(write_rev);
        if unseen_write || force_reload {
            self.reload(cx);
        } else {
            cx.notify();
        }
        self.host.services().reload_after_write(cx);
    }

    fn handle_menu_action(&mut self, action: &MenuAction, cx: &mut Context<Self>) {
        match action {
            MenuAction::WorklistNew => self.create_worklist(None, None, cx),
            MenuAction::WorklistNewWatched => {
                self.host.services().open_watched_folder_dialog(cx);
            }
            MenuAction::WorklistRename => {
                if let Some(id) = self.active_worklist_id {
                    self.start_rename_worklist(id, cx);
                }
            }
            MenuAction::WorklistDuplicate => {
                if let Some(id) = self.active_worklist_id {
                    self.duplicate_worklist(id, cx);
                }
            }
            MenuAction::WorklistDelete => {
                if let Some(id) = self.active_worklist_id {
                    if self.worklists.len() <= 1 {
                        self.request_clear_worklist(id, cx);
                    } else {
                        self.delete_worklist(id, cx);
                    }
                }
            }
            MenuAction::WorklistRemoveSelected => {
                let ids = self.selected_track_ids.to_vec();
                if !ids.is_empty() {
                    self.remove_tracks_from_active_worklist(ids, cx);
                }
            }
            MenuAction::EditUndo => self.undo_last_edit_batch(cx),
            MenuAction::PlaybackToggle => {
                self.app.playback().toggle_play_pause();
            }
            _ => {}
        }
    }

    pub(crate) fn sync_tab_state(&self, cx: &mut App) {
        let state = crate::LibraryTabState {
            active_worklist_id: self.active_worklist_id,
        };
        if let Ok(encoded) = serde_json::to_value(state) {
            self.host
                .services()
                .set_tab_state(&self.tab_id, encoded, cx);
        }
    }

    pub fn is_valid_worklist_id(&self, id: i64) -> bool {
        self.worklists.iter().any(|worklist| worklist.id == id)
    }

    pub(crate) fn has_active_filters(&self) -> bool {
        let text_active = self
            .query
            .text
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let filter_active = self
            .query
            .filters
            .as_ref()
            .is_some_and(|f| f != &LibraryFilters::default());
        text_active || filter_active
    }
}

pub(crate) fn compute_effective_columns_and_mode(
    library: &LibrarySettings,
    presets: &[ColumnPreset],
    worklist_override: Option<&WorklistColumnOverride>,
) -> (Vec<ColumnId>, bool) {
    let default_preset = presets
        .iter()
        .find(|p| p.is_default)
        .or_else(|| presets.first());
    if let Some(ov) = worklist_override {
        let non_default_override = match default_preset {
            Some(def) => {
                ov.preset_id != Some(def.id)
                    || normalize_visible_columns(&ov.columns)
                        != normalize_visible_columns(&def.columns)
                    || ov.width_mode != def.width_mode
            }
            None => true,
        };
        let default_customized = default_preset.is_some_and(|def| {
            normalize_visible_columns(&def.columns) != CORE_COLUMN_IDS
                || def.width_mode != ColumnWidthMode::Adaptive
        });
        if non_default_override || default_customized {
            return (
                normalize_visible_columns(&ov.columns),
                ov.width_mode == ColumnWidthMode::Adaptive,
            );
        }
    }
    if normalize_visible_columns(&library.columns) != CORE_COLUMN_IDS || !library.auto_size_columns
    {
        return (
            normalize_visible_columns(&library.columns),
            library.auto_size_columns,
        );
    }
    if let Some(ov) = worklist_override {
        return (
            normalize_visible_columns(&ov.columns),
            ov.width_mode == ColumnWidthMode::Adaptive,
        );
    }
    (
        normalize_visible_columns(&library.columns),
        library.auto_size_columns,
    )
}

pub(crate) fn resolve_active_worklist_id(
    worklists: &[WorklistSummary],
    host_active: Option<i64>,
    settings_active: Option<i64>,
) -> Option<i64> {
    host_active
        .filter(|id| worklists.iter().any(|w| w.id == *id))
        .or_else(|| settings_active.filter(|id| worklists.iter().any(|w| w.id == *id)))
        .or_else(|| {
            worklists
                .iter()
                .find(|w| w.is_default)
                .or_else(|| worklists.first())
                .map(|w| w.id)
        })
}
