//! Reactive slice for track selection state so selection changes avoid root-wide notifies.
//!
//! The selected ids are shared as `Arc<[i64]>` and the membership set as `Arc<I64Set>`, so
//! the slice and every view hold the same snapshot instead of copying it per change. Toggles
//! update the set in place; only a wholesale replacement rebuilds it. The selection summary
//! (a SQL aggregate, 100k ids on select-all) is computed off the GPUI thread and tagged with
//! the selection and library revisions it describes.
//!
//! A visible-row bitset (the former `rv_app::TrackSelectionModel`) was rejected here: it
//! needs its own O(N) index rebuilt on every reload (duplicating `track_row_index`), cannot
//! hold selected ids that a filter has hidden, and allocates on every read while every
//! consumer here reads a borrowed slice or the shared set.

use super::{I64Set, TrackSelectMode, WorkbenchState, empty_summary};
use gpui_kit::{AppContext, Context, Entity, WeakEntity};
use rv_core::SelectionSummary;
use rv_plugin_api::HostEvent;
use std::sync::Arc;

/// Fine-grained reactive slice holding track selection IDs, anchor, active track, and summary.
#[derive(Clone, Debug)]
pub struct TrackSelectionSlice {
    selected_track_ids: Arc<[i64]>,
    selection_revision: u64,
    selected_track_id_set: Arc<I64Set>,
    active_track_id: Option<i64>,
    selection_anchor: Option<i64>,
    selection_summary: SelectionSummary,
}

impl TrackSelectionSlice {
    pub(super) fn new(empty_summary: SelectionSummary) -> Self {
        Self {
            selected_track_ids: Arc::from([]),
            selection_revision: 0,
            selected_track_id_set: Arc::new(super::i64_set_with_capacity(0)),
            active_track_id: None,
            selection_anchor: None,
            selection_summary: empty_summary,
        }
    }

    pub fn selected_track_ids(&self) -> &[i64] {
        &self.selected_track_ids
    }

    /// The selected ids as a shared snapshot (cheap to clone into a task or a pane).
    pub fn selected_track_ids_arc(&self) -> &Arc<[i64]> {
        &self.selected_track_ids
    }

    pub fn selection_revision(&self) -> u64 {
        self.selection_revision
    }

    pub fn selected_track_id_set(&self) -> &Arc<I64Set> {
        &self.selected_track_id_set
    }

    pub fn active_track_id(&self) -> Option<i64> {
        self.active_track_id
    }

    pub fn selection_anchor(&self) -> Option<i64> {
        self.selection_anchor
    }

    pub fn selection_summary(&self) -> &SelectionSummary {
        &self.selection_summary
    }

    fn sync(&mut self, state: &WorkbenchState, cx: &mut Context<Self>) {
        let changed = self.selection_revision != state.selection_revision
            || self.active_track_id != state.active_track_id
            || self.selection_anchor != state.selection_anchor
            || !Arc::ptr_eq(&self.selected_track_ids, &state.selected_track_ids)
            || self.selection_summary != state.selection_summary;
        if !changed {
            return;
        }
        self.selected_track_ids = Arc::clone(&state.selected_track_ids);
        self.selection_revision = state.selection_revision;
        self.selected_track_id_set = Arc::clone(&state.selected_track_id_set);
        self.active_track_id = state.active_track_id;
        self.selection_anchor = state.selection_anchor;
        if self.selection_summary != state.selection_summary {
            self.selection_summary = state.selection_summary.clone();
        }
        cx.notify();
    }
}

impl WorkbenchState {
    pub fn selection_slice(&self) -> &Entity<TrackSelectionSlice> {
        &self.selection_slice
    }

    pub fn selected_track_ids(&self) -> &[i64] {
        &self.selected_track_ids
    }

    /// The selected ids as a shared snapshot.
    pub fn selected_track_ids_arc(&self) -> &Arc<[i64]> {
        &self.selected_track_ids
    }

    pub fn active_track_id(&self) -> Option<i64> {
        self.active_track_id
    }

    pub fn selection_summary(&self) -> &SelectionSummary {
        &self.selection_summary
    }

    pub fn select_tracks(&mut self, track_ids: Vec<i64>, cx: &mut Context<Self>) {
        let next_active = track_ids.first().copied();
        if *self.selected_track_ids == *track_ids
            && self.active_track_id == next_active
            && self.selection_anchor == next_active
        {
            return;
        }
        self.replace_selection(track_ids);
        self.active_track_id = next_active;
        self.selection_anchor = next_active;
        self.refresh_selection(cx);
    }

    pub(crate) fn set_plugin_selection(
        &mut self,
        worklist_id: Option<i64>,
        track_ids: Arc<[i64]>,
        active_id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let mut worklist_changed = false;
        if let Some(wid) = worklist_id
            && self.workspace.active_worklist_id != Some(wid)
        {
            self.workspace.active_worklist_id = Some(wid);
            self.sync_plugin_worklists(cx);
            if self.workspace_published {
                self.settings.workspace.active_worklist_id = Some(wid);
                self.schedule_workspace_persist(cx);
            }
            worklist_changed = true;
        }
        let selection_changed = self.selected_track_ids.as_ref() != track_ids.as_ref()
            || self.active_track_id != active_id;
        if selection_changed {
            self.selected_track_ids = Arc::clone(&track_ids);
            let mut set = super::i64_set_with_capacity(track_ids.len());
            for &id in track_ids.iter() {
                set.insert(id);
            }
            self.selected_track_id_set = Arc::new(set);
            self.active_track_id = active_id;
            self.selection_anchor = active_id;
            self.selection_revision = self.selection_revision.wrapping_add(1);
            self.refresh_selection(cx);
        } else if worklist_changed {
            cx.notify();
        }
    }

    pub fn select_track_mode(
        &mut self,
        track_id: i64,
        mode: TrackSelectMode,
        cx: &mut Context<Self>,
    ) {
        if mode == TrackSelectMode::Replace
            && *self.selected_track_ids == [track_id]
            && self.active_track_id == Some(track_id)
            && self.selection_anchor == Some(track_id)
        {
            return;
        }
        match mode {
            TrackSelectMode::Replace => {
                self.replace_selection(vec![track_id]);
                self.selection_anchor = Some(track_id);
                self.active_track_id = Some(track_id);
            }
            TrackSelectMode::Toggle => {
                self.toggle_selected_id(track_id);
                self.active_track_id = Some(track_id);
                self.selection_anchor = Some(track_id);
            }
            TrackSelectMode::Range => {
                let anchor = self.selection_anchor.unwrap_or(track_id);
                let range = match (
                    self.track_index_by_id(anchor),
                    self.track_index_by_id(track_id),
                ) {
                    (Some(start), Some(end)) => {
                        &self.track_row_ids[start.min(end)..=start.max(end)]
                    }
                    _ => std::slice::from_ref(&track_id),
                };
                let unchanged =
                    *self.selected_track_ids == *range && self.active_track_id == Some(track_id);
                if unchanged {
                    return;
                }
                let range = range.to_vec();
                self.replace_selection(range);
                self.active_track_id = Some(track_id);
            }
        }
        self.refresh_selection(cx);
    }

    pub(super) fn refresh_selection(&mut self, cx: &mut Context<Self>) {
        self.request_selection_summary(cx);
        self.sync_selection_slice(cx);
    }

    pub(super) fn sync_selection_slice(&mut self, cx: &mut Context<Self>) {
        let slice = self.selection_slice.clone();
        let revision_changed = slice.read(cx).selection_revision() != self.selection_revision;
        slice.update(cx, |slice, cx| slice.sync(self, cx));
        if revision_changed {
            self.plugin_services.emit(HostEvent::SelectionChanged, cx);
        }
    }

    pub(super) fn reset_track_selection(&mut self) {
        self.replace_selection(Vec::new());
        self.active_track_id = None;
        self.selection_anchor = None;
        self.pending_locate_track_id = None;
        self.selection_summary = empty_summary();
        self.summary_key = (self.selection_revision, self.library_revision);
        self.selection_summary_task = None;
    }

    /// Recomputes the selection summary off the GPUI thread when the selection or the library
    /// changed since the current one was computed. A superseded request is dropped (cancelled if
    /// it has not started) and its result is ignored if it already ran.
    pub(super) fn request_selection_summary(&mut self, cx: &mut Context<Self>) {
        let key = (self.selection_revision, self.library_revision);
        if self.summary_key == key {
            return;
        }
        if self.selected_track_ids.is_empty() {
            self.selection_summary = empty_summary();
            self.summary_key = key;
            self.selection_summary_task = None;
            return;
        }
        let ids = Arc::clone(&self.selected_track_ids);
        let app = Arc::clone(&self.app);
        let task = cx.background_spawn(async move {
            app.selection_summary(&ids)
                .unwrap_or_else(|_| empty_summary())
        });
        self.selection_summary_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let summary = task.await;
            let _ = this.update(cx, |state, cx| {
                if (state.selection_revision, state.library_revision) != key {
                    return;
                }
                state.selection_summary = summary;
                state.summary_key = key;
                state.selection_summary_task = None;
                state.sync_selection_slice(cx);
            });
        }));
    }

    /// Adopts a summary computed together with a reload for exactly this selection.
    pub(super) fn adopt_selection_summary(&mut self, summary: SelectionSummary, key: (u64, u64)) {
        if (self.selection_revision, self.library_revision) == key {
            self.selection_summary = summary;
            self.summary_key = key;
            self.selection_summary_task = None;
        }
    }
}
