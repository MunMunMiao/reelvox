use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::{AppContext as _, Context};
use rv_app::LibraryReloadBundle;
use rv_core::{
    LibraryFilters, RpcErrorPayload, SortDir, SortField, SortSpec, TrackIdParams,
    TrackWorklistsParams,
};
use rv_ui_kit::components::ToastTone;

use super::{LibraryState, PendingLocate};

impl LibraryState {
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self._reload_task = None;
        self.reload_seq = self.reload_seq.saturating_add(1);
        let seq = self.reload_seq;
        self.query.worklist_id = self.active_worklist_id;
        self.tracks_loading = true;
        self.tracks_error = None;
        cx.notify();

        let query = self.query.clone();
        let app = self.app.clone();
        let task =
            cx.background_spawn(
                async move { app.library_session().load_page_blocking(&query, true) },
            );
        self._reload_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.finish_reload(seq, result, cx);
            });
        }));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn reload_blocking_for_test(&mut self, cx: &mut Context<Self>) {
        self.reload_seq = self.reload_seq.saturating_add(1);
        let seq = self.reload_seq;
        self.query.worklist_id = self.active_worklist_id;
        let result = self
            .app
            .library_session()
            .load_page_blocking(&self.query, true);
        self.finish_reload(seq, result, cx);
    }

    fn finish_reload(
        &mut self,
        seq: u64,
        result: Result<LibraryReloadBundle, RpcErrorPayload>,
        cx: &mut Context<Self>,
    ) {
        if seq != self.reload_seq {
            return;
        }
        self.tracks_loading = false;
        match result {
            Ok(bundle) => self.apply_bundle_inner(bundle, cx),
            Err(err) => {
                self.tracks_error = Some(err.message);
                if let Some(pending) = self.pending_locate.take() {
                    self.host
                        .services()
                        .report_locate_result(pending.track_id, false, cx);
                }
                cx.notify();
            }
        }
    }

    pub(crate) fn apply_bundle_inner(
        &mut self,
        bundle: LibraryReloadBundle,
        cx: &mut Context<Self>,
    ) {
        self.tracks_error = None;
        self.tracks_loading = false;
        self.worklists = bundle.worklists;
        self.view_counts = bundle.counts;
        self.library_overview = bundle.overview;
        self.write_revision = self.write_revision.max(bundle.write_revision);

        let switched_worklist = self.reconcile_active_worklist(cx);
        if switched_worklist {
            self.tracks_page = None;
            self.track_row_ids.clear();
            self.track_row_index.clear();
            self.reload(cx);
            return;
        }

        let mut row_ids = Vec::with_capacity(bundle.page.rows.len());
        let mut row_index = HashMap::with_capacity(bundle.page.rows.len());
        for (idx, row) in bundle.page.rows.iter().enumerate() {
            row_ids.push(row.id);
            row_index.insert(row.id, idx);
        }
        self.track_row_ids = row_ids;
        self.track_row_index = row_index;
        self.tracks_page = Some(bundle.page);
        self.tracks_revision = self.tracks_revision.saturating_add(1);

        self.reconcile_selection_after_reload(cx);
        self.resolve_pending_locate_after_reload(cx);
        cx.notify();
    }

    fn reconcile_selection_after_reload(&mut self, cx: &mut Context<Self>) {
        if self.selected_track_ids.is_empty() && self.active_track_id.is_none() {
            return;
        }
        let filtered: Vec<i64> = self
            .selected_track_ids
            .iter()
            .copied()
            .filter(|id| self.track_row_index.contains_key(id))
            .collect();
        let next_active = self
            .active_track_id
            .filter(|id| self.track_row_index.contains_key(id))
            .or_else(|| filtered.first().copied());
        let next_anchor = self
            .selection_anchor
            .filter(|id| self.track_row_index.contains_key(id))
            .or(next_active);

        let changed = filtered.as_slice() != self.selected_track_ids.as_ref()
            || next_active != self.active_track_id;
        if changed {
            self.selected_track_ids = Arc::from(filtered);
            self.active_track_id = next_active;
            self.selection_anchor = next_anchor;
            self.sync_selection_to_host(cx);
        }
    }

    pub fn locate_track(
        &mut self,
        track_id: i64,
        worklist_id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        self._locate_lookup_task = None;
        self.locate_seq = self.locate_seq.saturating_add(1);
        let worklist_matches = worklist_id.is_none() || worklist_id == self.active_worklist_id;
        if worklist_matches && !self.tracks_loading && self.track_index(track_id).is_some() {
            self.pending_locate = None;
            self.select_located_track(track_id, cx);
            return;
        }

        self.pending_locate = Some(PendingLocate {
            track_id,
            worklist_id,
        });
        if let Some(target_worklist) = worklist_id
            && self.is_valid_worklist_id(target_worklist)
            && self.active_worklist_id != Some(target_worklist)
        {
            self.select_worklist(target_worklist, cx);
            return;
        }
        if !self.tracks_loading {
            self.resolve_pending_locate_after_reload(cx);
        }
    }

    fn resolve_pending_locate_after_reload(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_locate else {
            return;
        };
        let worklist_matches =
            pending.worklist_id.is_none() || pending.worklist_id == self.active_worklist_id;
        if worklist_matches && self.track_index(pending.track_id).is_some() {
            self.pending_locate = None;
            self.select_located_track(pending.track_id, cx);
            return;
        }

        if self.has_active_filters() {
            self.query.text = None;
            self.query.filters = None;
            self.query.offset = None;
            self.host.services().set_search_query(None, cx);
            self.reload(cx);
            return;
        }

        if pending.worklist_id.is_none() {
            let seq = self.locate_seq;
            let app = self.app.clone();
            let track_id = pending.track_id;
            let active_worklist = self.active_worklist_id;
            let lookup = cx.background_spawn(async move {
                app.track_worklists(&TrackWorklistsParams { track_id })
                    .map(|res| res.worklist_ids)
            });
            self._locate_lookup_task = Some(cx.spawn(async move |this, cx| {
                let result = lookup.await;
                let _ = this.update(cx, |state, cx| {
                    if state.locate_seq != seq || state.pending_locate.is_none() {
                        return;
                    }
                    if let Ok(ids) = result
                        && let Some(other_id) = ids.into_iter().find(|id| {
                            Some(*id) != active_worklist && state.is_valid_worklist_id(*id)
                        })
                    {
                        state.select_worklist(other_id, cx);
                        return;
                    }
                    state.pending_locate = None;
                    state
                        .host
                        .services()
                        .report_locate_result(track_id, false, cx);
                });
            }));
            return;
        }

        self.pending_locate = None;
        self.host
            .services()
            .report_locate_result(pending.track_id, false, cx);
    }

    fn select_located_track(&mut self, track_id: i64, cx: &mut Context<Self>) {
        self.selected_track_ids = Arc::from([track_id]);
        self.active_track_id = Some(track_id);
        self.selection_anchor = Some(track_id);
        self.locate_seq = self.locate_seq.saturating_add(1);
        self.last_located_track = Some((self.locate_seq, track_id));
        self.sync_selection_to_host(cx);
        self.host
            .services()
            .report_locate_result(track_id, true, cx);
        cx.notify();
    }

    pub fn set_sort(
        &mut self,
        sort: Option<SortSpec>,
        then_by: Vec<SortSpec>,
        cx: &mut Context<Self>,
    ) {
        self.query.sort = sort;
        self.query.then_by = if then_by.is_empty() {
            None
        } else {
            Some(then_by)
        };
        self.query.offset = None;
        self.reload(cx);
    }

    pub fn clear_sort(&mut self, cx: &mut Context<Self>) {
        let already_cleared = self
            .query
            .sort
            .is_none_or(|spec| spec.field == SortField::WorklistPosition)
            && self.query.then_by.as_ref().is_none_or(Vec::is_empty);
        if already_cleared {
            return;
        }
        self.query.sort = Some(SortSpec {
            field: SortField::WorklistPosition,
            dir: SortDir::Asc,
        });
        self.query.then_by = None;
        self.query.offset = None;
        self.reload(cx);
    }

    pub fn set_filter_cover(&mut self, has_cover: Option<bool>, cx: &mut Context<Self>) {
        let current = self.query.filters.as_ref().and_then(|f| f.has_cover);
        if current == has_cover {
            return;
        }
        let filters = self
            .query
            .filters
            .get_or_insert_with(LibraryFilters::default);
        filters.has_cover = has_cover;
        if *filters == LibraryFilters::default() {
            self.query.filters = None;
        }
        self.query.offset = None;
        self.reload(cx);
    }

    pub fn set_filter_format(&mut self, format: Option<String>, cx: &mut Context<Self>) {
        let current = self.query.filters.as_ref().and_then(|f| f.format.as_ref());
        if current == format.as_ref() {
            return;
        }
        let filters = self
            .query
            .filters
            .get_or_insert_with(LibraryFilters::default);
        filters.format = format;
        if *filters == LibraryFilters::default() {
            self.query.filters = None;
        }
        self.query.offset = None;
        self.reload(cx);
    }

    pub fn clear_filters(&mut self, cx: &mut Context<Self>) {
        let had_search = self.query.text.take().is_some();
        let had_filters = self.query.filters.take().is_some();
        if had_search {
            self.host.services().set_search_query(None, cx);
        }
        if had_search || had_filters {
            self.query.offset = None;
            self.reload(cx);
        }
    }

    pub fn reveal_track(&mut self, track_id: i64, cx: &mut Context<Self>) {
        let locale = self.host.services().locale(cx);
        let app = self.app.clone();
        let task =
            cx.background_spawn(async move { app.reveal_track(&TrackIdParams { id: track_id }) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if result.is_err() {
                let _ = this.update(cx, |state, cx| {
                    state.host.services().push_toast(
                        rv_i18n::t(locale, "library.contextMenu.revealError").to_owned(),
                        ToastTone::Err,
                        cx,
                    );
                });
            }
        })
        .detach();
    }
}
