//! Track-page reloads and locate-track requests.

use super::*;
use rv_plugin_api::HostEvent;

#[derive(Clone, Copy)]
pub(super) struct LocateTrack {
    pub(super) id: i64,
    pub(super) worklist_id: Option<i64>,
}

pub(super) struct TrackReload {
    pub(super) query: LibraryQuery,
    pub(super) worklists: Option<Vec<WorklistSummary>>,
    pub(super) roots: Option<Vec<LibraryRootRow>>,
    pub(super) page: Result<PreparedPage, rv_core::RpcErrorPayload>,
    pub(super) playing_id: Option<i64>,
    pub(super) playing_track: Option<TrackRow>,
    pub(super) counts: Option<ViewCounts>,
    pub(super) overview: Option<Overview>,
    /// Summary of the planned selection (or of the located track); `None` when neither the
    /// selection nor the library changed since the last one.
    pub(super) selection: Option<SelectionSummary>,
}

/// A table page with its id list and id → row index, built where the page was loaded so the
/// GPUI thread only swaps pointers.
pub(super) struct PreparedPage {
    pub(super) page: LibraryPage,
    pub(super) ids: Arc<[i64]>,
    pub(super) index: Arc<I64Map<usize>>,
}

impl PreparedPage {
    pub(super) fn new(page: LibraryPage) -> Self {
        let ids: Arc<[i64]> = page.rows.iter().map(|row| row.id).collect();
        let mut index = i64_map_with_capacity(ids.len());
        for (position, id) in ids.iter().enumerate() {
            index.entry(*id).or_insert(position);
        }
        Self {
            page,
            ids,
            index: Arc::new(index),
        }
    }
}

/// What a reload has to fetch besides the page, decided on the GPUI thread at spawn time.
pub(super) struct ReloadPlan {
    pub(super) reload_library: bool,
    pub(super) locate: Option<LocateTrack>,
    pub(super) playing_id: Option<i64>,
    /// The selection to summarize alongside the page, when it or the library changed since
    /// the current summary was computed.
    pub(super) summarize: Option<Arc<[i64]>>,
    /// View counts and overview are stale for this worklist and library revision.
    pub(super) counts: bool,
}

/// Revisions a reload's results describe, so they are applied only while still current.
#[derive(Clone, Copy)]
struct ReloadKeys {
    selection: (u64, u64),
    library_revision: u64,
}

impl WorkbenchState {
    pub fn reload_tracks(&mut self, cx: &mut Context<Self>) {
        // Existing fixtures assert against the queried rows in the same GPUI update.
        #[cfg(test)]
        if !self.async_track_reloads {
            self.reload_tracks_silent(cx);
            self.sync_selection_slice(cx);
            cx.notify();
            return;
        }
        self.reload_tracks_async(cx);
    }

    /// Synchronously reload tracks from SQLite into in-memory state (for playground/test fixtures).
    pub fn reload_tracks_sync(&mut self, cx: &mut Context<Self>) {
        self.reload_tracks_silent(cx);
        self.sync_selection_slice(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn enable_async_track_reloads_for_test(&mut self) {
        self.async_track_reloads = true;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn gate_track_reload_for_test(&mut self, gate: crate::test_support::CompletionGate) {
        self.next_track_reload_gate = Some(gate);
    }

    /// Track reloads started (sync or async) since boot.
    #[cfg(test)]
    pub(crate) fn track_reloads_started_for_test(&self) -> usize {
        self.track_reloads_started
    }

    fn reload_plan(&self, locate: Option<LocateTrack>) -> (ReloadPlan, ReloadKeys) {
        let keys = ReloadKeys {
            selection: (self.selection_revision, self.library_revision),
            library_revision: self.library_revision,
        };
        let summarize = (locate.is_none()
            && self.summary_key != keys.selection
            && !self.selected_track_ids.is_empty())
        .then(|| Arc::clone(&self.selected_track_ids));
        let plan = ReloadPlan {
            reload_library: self.library_reload_pending,
            locate,
            playing_id: self.playback_snapshot.player_state.track_id,
            summarize,
            counts: self.counts_key != Some((self.query.worklist_id, self.library_revision)),
        };
        (plan, keys)
    }

    pub fn reload_tracks_async(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.track_reloads_started += 1;
        }
        self.search_debounce = None;
        self.track_query_revision = self.track_query_revision.wrapping_add(1);
        let revision = self.track_query_revision;
        let locate_revision = self.locate_request_revision;
        let locate = self.locate_request;
        self.query.worklist_id = self.active_worklist_id();
        let query = self.query.clone();
        let (plan, keys) = self.reload_plan(locate);
        #[cfg(test)]
        {
            self.last_reload_plan = (plan.counts, plan.summarize.is_some());
        }
        let app = self.app.clone();
        #[cfg(test)]
        if locate.is_some() && !self.async_track_reloads {
            let result = load_track_query(&app, query, plan);
            self.apply_track_reload(result, keys, cx);
            return;
        }
        self.tracks_loading = true;
        self.clear_tracks_for_worklist(query.worklist_id, cx);
        #[cfg(any(test, feature = "test-support"))]
        let gate = self.next_track_reload_gate.take();
        cx.notify();
        let task = cx.background_spawn(async move { load_track_query(&app, query, plan) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            #[cfg(any(test, feature = "test-support"))]
            let finished = crate::test_support::CompletionGate::wait(gate).await;
            let stale = this
                .update(cx, |state, cx| {
                    if state.track_query_revision == revision
                        && state.locate_request_revision == locate_revision
                    {
                        state.apply_track_reload(result, keys, cx);
                        None
                    } else {
                        // Superseded: a newer reload owns the table. Drop its rows off-thread.
                        Some(result)
                    }
                })
                .ok()
                .flatten();
            if let Some(stale) = stale {
                cx.background_spawn(async move { drop(stale) }).detach();
            }
            #[cfg(any(test, feature = "test-support"))]
            let _ = finished.map(|finished| finished.send(()));
        })
        .detach();
    }

    fn apply_track_reload(
        &mut self,
        result: TrackReload,
        keys: ReloadKeys,
        cx: &mut Context<Self>,
    ) {
        let reload_library = std::mem::take(&mut self.library_reload_pending);
        let locate = self.locate_request.take();
        if let Some(worklists) = result.worklists {
            self.install_worklists(worklists, cx);
        }
        if let Some(roots) = result.roots {
            self.library_roots = roots;
        }
        let switched = locate.is_some() && result.query.worklist_id != self.active_worklist_id();
        if switched {
            self.workspace.active_worklist_id = result.query.worklist_id;
            self.reset_track_selection();
        }
        if locate.is_some()
            && self.command_center_mode == CommandCenterMode::Search
            && self.query.text != result.query.text
        {
            self.command_center_query = result.query.text.clone().unwrap_or_default();
        }
        self.query = result.query;
        if reload_library {
            let playing_id = self.playback_snapshot.player_state.track_id;
            self.playing_track = result
                .playing_track
                .filter(|row| Some(row.id) == playing_id);
            if playing_id != result.playing_id
                && let Some(id) = playing_id
            {
                let app = self.app.clone();
                let revision = self.library_revision;
                let task = cx.background_spawn(async move { get_track_row(&app, id) });
                cx.spawn(async move |this, cx| {
                    let row = task.await;
                    let _ = this.update(cx, |state, cx| {
                        if state.library_revision == revision
                            && state.playback_snapshot.player_state.track_id == Some(id)
                            && state.playing_track.is_none()
                        {
                            state.playing_track = row;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        self.apply_track_page(self.query.worklist_id, result.page, cx);
        let counted = result.counts.is_some() && result.overview.is_some();
        if let Some(counts) = result.counts {
            self.view_counts = counts;
        }
        if let Some(overview) = result.overview {
            self.overview = overview;
        }
        if counted {
            self.counts_key = Some((self.query.worklist_id, keys.library_revision));
        }
        if let Some(locate) = locate {
            self.finish_locate(locate.id, result.selection, cx);
        } else if let Some(summary) = result.selection {
            self.adopt_selection_summary(summary, keys.selection);
        }
        self.request_selection_summary(cx);
        self.sync_selection_slice(cx);
        if switched {
            self.publish_workspace(cx);
        }
        cx.notify();
    }

    pub fn reload_library(&mut self, cx: &mut Context<Self>) {
        self.library_revision = self.library_revision.wrapping_add(1);
        self.plugin_services.emit(
            HostEvent::LibraryChanged {
                revision: self.library_revision,
            },
            cx,
        );
        self.library_reload_pending = true;
        self.reload_tracks(cx);
    }

    pub(super) fn reload_worklists(&mut self, cx: &mut Context<Self>) {
        if let Ok(worklists) = self.app.list_worklists() {
            self.install_worklists(worklists, cx);
        } else {
            self.sync_worklist_query();
        }
    }

    /// Replaces the worklist list and, when a worklist-wide change is pending, refreshes the
    /// playback queue if its worklist's summary changed.
    pub(super) fn install_worklists(
        &mut self,
        worklists: Vec<WorklistSummary>,
        cx: &mut Context<Self>,
    ) {
        let was_watched = self
            .active_worklist()
            .is_some_and(WorklistSummary::is_watched_folder);
        let _previous = std::mem::replace(&mut self.worklists, worklists);
        self.queue_worklist_check = false;
        self.sync_worklist_query();
        self.sync_plugin_worklists(cx);
        let now_watched = self
            .active_worklist()
            .is_some_and(WorklistSummary::is_watched_folder);
        if was_watched != now_watched {
            self.reapply_appearance(cx);
        }
    }

    fn sync_worklist_query(&mut self) {
        if !self
            .worklists
            .iter()
            .any(|worklist| Some(worklist.id) == self.workspace.active_worklist_id)
        {
            // A deleted active worklist hands over to the one its delete chose.
            let fallback = self
                .delete_fallback
                .filter(|(deleted, fallback)| {
                    self.workspace.active_worklist_id == Some(*deleted)
                        && self.worklists.iter().any(|list| list.id == *fallback)
                })
                .map(|(_, fallback)| fallback);
            self.workspace.active_worklist_id =
                fallback.or_else(|| default_worklist_id(&self.worklists));
        }
        if self.query.worklist_id != self.active_worklist_id() {
            self.reset_track_selection();
            self.query.offset = Some(0);
        }
        self.query.worklist_id = self.active_worklist_id();
    }

    fn reload_roots(&mut self) {
        if let Ok(roots) = self.app.list_roots() {
            self.library_roots = roots;
        }
    }

    /// Synchronous reload on the calling thread: initial test/playground loads only.
    pub(super) fn reload_tracks_silent(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.track_reloads_started += 1;
        }
        self.search_debounce = None;
        let reload_library = std::mem::take(&mut self.library_reload_pending);
        if reload_library {
            self.reload_worklists(cx);
            self.reload_roots();
        }
        self.track_query_revision = self.track_query_revision.wrapping_add(1);
        self.query.worklist_id = self.active_worklist_id();
        let worklist_id = self.query.worklist_id;
        let result = query_tracks_for_table(&self.app, &self.query);
        if reload_library {
            self.playing_track = query_playing_track(
                &self.app,
                self.playback_snapshot.player_state.track_id,
                &result,
            );
        }
        self.apply_track_page(worklist_id, result.map(PreparedPage::new), cx);
        let key = Some((worklist_id, self.library_revision));
        #[cfg(test)]
        {
            self.last_reload_plan = (self.counts_key != key, false);
        }
        if self.counts_key != key {
            let params = WorklistIdParams { worklist_id };
            if let (Ok(counts), Ok(overview)) =
                (self.app.view_counts(&params), self.app.overview(&params))
            {
                self.view_counts = counts;
                self.overview = overview;
                self.counts_key = key;
            }
        }
        self.request_selection_summary(cx);
    }

    fn clear_tracks_for_worklist(&mut self, worklist_id: Option<i64>, cx: &mut Context<Self>) {
        if self.tracks_worklist_id != worklist_id {
            self.clear_tracks_page_state(cx);
            self.tracks_worklist_id = worklist_id;
            self.tracks_query = None;
        }
    }

    fn apply_track_page(
        &mut self,
        worklist_id: Option<i64>,
        result: Result<PreparedPage, rv_core::RpcErrorPayload>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(page) => {
                self.install_tracks_page(page, cx);
                self.tracks_worklist_id = worklist_id;
                self.tracks_query = Some(self.query.clone());
                self.tracks_error = None;
            }
            Err(error) => {
                self.tracks_error = Some(error.to_string());
                self.clear_tracks_for_worklist(worklist_id, cx);
            }
        }
        self.tracks_loading = false;
    }

    pub fn locate_track(
        &mut self,
        track_id: i64,
        worklist_id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        if !self.is_entry_mounted("library") {
            self.pending_locate_track_id = None;
            self.push_toast(
                self.t("shell.layout.locateUnavailable"),
                ToastTone::Warn,
                cx,
            );
            self.plugin_services
                .emit(HostEvent::LocateFailed { track_id }, cx);
            return;
        }
        let _ = self.focus_or_place_canvas_entry("library", cx);
        self.locate_request_revision = self.locate_request_revision.wrapping_add(1);
        let replaced = self.locate_request.replace(LocateTrack {
            id: track_id,
            worklist_id,
        });
        if let Some(previous) = replaced
            && previous.id != track_id
        {
            self.plugin_services.emit(
                HostEvent::LocateFailed {
                    track_id: previous.id,
                },
                cx,
            );
        }
        self.reload_tracks_async(cx);
    }

    pub fn locate_track_from_shell(
        &mut self,
        track_id: i64,
        worklist_id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        self.locate_track(track_id, worklist_id, cx);
    }

    fn finish_locate(
        &mut self,
        track_id: i64,
        selection: Option<SelectionSummary>,
        cx: &mut Context<Self>,
    ) {
        if self.tracks_error.is_some() || self.track_index_by_id(track_id).is_none() {
            self.pending_locate_track_id = None;
            self.push_toast(self.t("library.locate.missing"), ToastTone::Err, cx);
            self.plugin_services
                .emit(HostEvent::LocateFailed { track_id }, cx);
            return;
        }
        self.replace_selection(vec![track_id]);
        self.active_track_id = Some(track_id);
        self.selection_anchor = Some(track_id);
        self.pending_locate_track_id = Some(track_id);
        self.pending_locate_revision = self.pending_locate_revision.wrapping_add(1);
        if let Some(summary) = selection {
            self.selection_summary = summary;
            self.summary_key = (self.selection_revision, self.library_revision);
            self.selection_summary_task = None;
        }
        self.sync_selection_slice(cx);
        self.plugin_services
            .emit(HostEvent::LocateFinished { track_id }, cx);
        self.plugin_services.emit(
            HostEvent::LocateRequested {
                track_id,
                worklist_id: self.active_worklist_id(),
            },
            cx,
        );
        if self.native_dialogs {
            cx.defer(crate::app::focus_main_window);
        }
    }

    pub fn take_pending_locate_track_id(&mut self) -> Option<i64> {
        self.pending_locate_track_id.take()
    }

    pub fn peek_pending_locate_track_id(&self) -> Option<i64> {
        self.pending_locate_track_id
    }

    pub fn clear_pending_locate_track_id(&mut self) {
        self.pending_locate_track_id = None;
    }

    pub fn pending_locate_revision(&self) -> u64 {
        self.pending_locate_revision
    }

    pub fn library_revision(&self) -> u64 {
        self.library_revision
    }
}
