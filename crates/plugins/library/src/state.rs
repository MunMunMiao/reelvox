use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::{App, Context, Pixels, Point, SharedString, Subscription, Task};
use rv_app::{AppService, PlaybackUiSnapshot};
use rv_core::{
    AppSettings, ColumnId, LibraryFilters, LibraryPage, LibraryQuery, LibrarySettings, MenuAction,
    Overview, SortDir, SortField, SortSpec, TrackClipboard, TrackRow, ViewCounts, WorklistSummary,
};
use rv_i18n::t;
use rv_plugin_api::{HostEvent, PlayerSnapshot, PluginHost};
use rv_ui_kit::components::ToastTone;

mod reload;
mod selection_and_clip;
mod worklists;

pub(crate) use selection_and_clip::InlineTagField;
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

/// Plugin-owned state for worklist tabs, query/reload, selection, clipboard, and column settings.
pub struct LibraryState {
    pub(crate) tab_id: SharedString,
    pub(crate) host: PluginHost,
    pub(crate) app: Arc<AppService>,
    pub(crate) settings: AppSettings,
    pub(crate) settings_revision: u64,
    pub(crate) settings_writes: SettingsWriteQueue,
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

        let saved_worklist_id = settings
            .startup
            .restore_workspace
            .then_some(settings.workspace.active_worklist_id)
            .flatten();
        let active_worklist_id = resolve_active_worklist_id(
            &worklists,
            host.services().active_worklist_id(cx),
            saved_worklist_id,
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
        &self.settings.library.columns
    }

    pub fn column_widths(&self) -> &BTreeMap<String, i64> {
        &self.settings.library.column_widths
    }

    pub fn auto_size_columns(&self) -> bool {
        self.settings.library.auto_size_columns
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

    pub(crate) fn handle_host_event(&mut self, event: &HostEvent, cx: &mut Context<Self>) {
        match event {
            HostEvent::PlayerChanged(snapshot) => {
                self.player = snapshot.clone();
                cx.notify();
            }
            HostEvent::LibraryChanged { revision } => {
                self.refresh_worklists(cx);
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
            }
            HostEvent::CoversChanged => {
                cx.notify();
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
            MenuAction::ViewColumnReset => self.reset_columns(cx),
            MenuAction::ViewColumnToggleTitle => self.toggle_column_checked(ColumnId::Title, cx),
            MenuAction::ViewColumnToggleArtist => self.toggle_column_checked(ColumnId::Artist, cx),
            MenuAction::ViewColumnToggleAlbum => self.toggle_column_checked(ColumnId::Album, cx),
            MenuAction::ViewColumnToggleAlbumArtist => {
                self.toggle_column_checked(ColumnId::AlbumArtist, cx);
            }
            MenuAction::ViewColumnToggleGenre => self.toggle_column_checked(ColumnId::Genre, cx),
            MenuAction::ViewColumnToggleTrackNo => {
                self.toggle_column_checked(ColumnId::TrackNo, cx);
            }
            MenuAction::ViewColumnToggleDiscNo => self.toggle_column_checked(ColumnId::DiscNo, cx),
            MenuAction::ViewColumnToggleYear => self.toggle_column_checked(ColumnId::Year, cx),
            MenuAction::ViewColumnToggleFormat => self.toggle_column_checked(ColumnId::Format, cx),
            MenuAction::ViewColumnToggleDuration => {
                self.toggle_column_checked(ColumnId::Duration, cx);
            }
            MenuAction::ViewColumnToggleCover => self.toggle_column_checked(ColumnId::Cover, cx),
            MenuAction::ViewColumnToggleSampleSpec => {
                self.toggle_column_checked(ColumnId::SampleSpec, cx);
            }
            MenuAction::ViewColumnToggleBitrate => {
                self.toggle_column_checked(ColumnId::Bitrate, cx);
            }
            MenuAction::ViewColumnToggleSize => self.toggle_column_checked(ColumnId::Size, cx),
            MenuAction::ViewColumnTogglePath => self.toggle_column_checked(ColumnId::Path, cx),
            MenuAction::ViewColumnToggleAddedAt => {
                self.toggle_column_checked(ColumnId::AddedAt, cx);
            }
            MenuAction::ViewFilterClear => self.clear_filters(cx),
            MenuAction::ViewFilterCoverAll => self.set_filter_cover(None, cx),
            MenuAction::ViewFilterCoverPresent => self.set_filter_cover(Some(true), cx),
            MenuAction::ViewFilterCoverMissing => self.set_filter_cover(Some(false), cx),
            MenuAction::ViewFilterFormatAll => self.set_filter_format(None, cx),
            MenuAction::ViewFilterFormatFlac => self.set_filter_format(Some("flac".into()), cx),
            MenuAction::ViewFilterFormatMp3 => self.set_filter_format(Some("mp3".into()), cx),
            MenuAction::ViewFilterFormatM4a => self.set_filter_format(Some("m4a".into()), cx),
            MenuAction::ViewFilterFormatAac => self.set_filter_format(Some("aac".into()), cx),
            MenuAction::ViewFilterFormatOpus => self.set_filter_format(Some("opus".into()), cx),
            MenuAction::ViewFilterFormatWav => self.set_filter_format(Some("wav".into()), cx),
            MenuAction::ViewFilterFormatOgg => self.set_filter_format(Some("ogg".into()), cx),
            MenuAction::ViewFilterFormatAiff => self.set_filter_format(Some("aiff".into()), cx),
            _ => {}
        }
    }

    fn toggle_column_checked(&mut self, col: ColumnId, cx: &mut Context<Self>) {
        if self.settings.library.columns.len() <= 1 && self.settings.library.columns.contains(&col)
        {
            let locale = self.host.services().locale(cx);
            self.host.services().push_toast(
                t(locale, "library.columns.keepOne").to_owned(),
                ToastTone::Warn,
                cx,
            );
            return;
        }
        self.toggle_column(col, cx);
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

    pub fn set_worklist_actions_menu_anchor(
        &mut self,
        worklist_id: Option<i64>,
        anchor: Option<Point<Pixels>>,
        focus_first: bool,
        cx: &mut Context<Self>,
    ) {
        self.open_worklist_actions_menu(worklist_id, anchor, focus_first, cx);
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
