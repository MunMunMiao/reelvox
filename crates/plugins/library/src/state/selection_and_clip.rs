use std::collections::BTreeMap;
use std::sync::Arc;

use gpui_kit::{AppContext as _, Context};
use rv_components::ToastTone;
use rv_core::{
    AppSettings, ColumnId, ColumnWidthMode, LibrarySettings, PasteMode, PasteTracksParams,
    ReorderWorklistParams, RpcErrorPayload, SelectionOutput, SetWorklistColumnsParams,
    SettingsPatch, SettingsSnapshot, SortDir, SortField, SortSpec, TrackClipboard,
    TrackClipboardMode, UndoBatchParams, WorklistReorder, normalize_visible_columns,
};
use rv_i18n::{t, t_args};

use super::{LibraryState, PLAYLIST_HISTORY_LIMIT, PlaylistUndoEntry};

fn trim_history(entries: &mut Vec<PlaylistUndoEntry>) {
    if entries.len() > PLAYLIST_HISTORY_LIMIT {
        let excess = entries.len() - PLAYLIST_HISTORY_LIMIT;
        entries.drain(..excess);
    }
}

fn is_manual_order(state: &LibraryState) -> bool {
    matches!(
        state.query.sort,
        Some(SortSpec {
            field: SortField::WorklistPosition,
            dir: SortDir::Asc,
        })
    ) && state.query.then_by.as_ref().is_none_or(Vec::is_empty)
}

fn switch_query_to_worklist_position(state: &mut LibraryState) -> bool {
    if is_manual_order(state) {
        return false;
    }
    state.query.sort = Some(SortSpec {
        field: SortField::WorklistPosition,
        dir: SortDir::Asc,
    });
    state.query.then_by = None;
    state.query.offset = None;
    true
}

impl LibraryState {
    pub(crate) fn sync_selection_to_host(&mut self, cx: &mut Context<Self>) {
        self.selected_track_id_set = self.selected_track_ids.iter().copied().collect();
        self.host.services().set_selection(
            self.active_worklist_id,
            self.selected_track_ids.clone(),
            self.active_track_id,
            cx,
        );
    }

    pub(crate) fn clear_selection_internal(&mut self, cx: &mut Context<Self>) {
        self.selected_track_ids = Arc::from([]);
        self.active_track_id = None;
        self.selection_anchor = None;
        self.sync_selection_to_host(cx);
    }

    pub fn apply_selection_output(&mut self, output: SelectionOutput, cx: &mut Context<Self>) {
        self.selected_track_ids = Arc::from(output.selected_ids);
        self.active_track_id = output.active_id;
        self.selection_anchor = output.anchor_id;
        self.sync_selection_to_host(cx);
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<i64> = self.track_row_ids.clone();
        let active = self.active_track_id.or_else(|| ids.first().copied());
        let anchor = self.selection_anchor.or_else(|| ids.first().copied());
        self.apply_selection_output(
            SelectionOutput {
                selected_ids: ids,
                active_id: active,
                anchor_id: anchor,
            },
            cx,
        );
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.clear_selection_internal(cx);
        cx.notify();
    }

    pub fn play_next_tracks(&mut self, track_ids: Vec<i64>, cx: &mut Context<Self>) {
        self.enqueue_playback_tracks(track_ids, true, cx);
    }

    pub fn append_tracks_to_queue(&mut self, track_ids: Vec<i64>, cx: &mut Context<Self>) {
        self.enqueue_playback_tracks(track_ids, false, cx);
    }

    fn enqueue_playback_tracks(
        &mut self,
        track_ids: Vec<i64>,
        play_next: bool,
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<i64> = track_ids.into_iter().filter(|&id| id > 0).collect();
        let Some(&first_id) = ids.first() else {
            return;
        };

        let queue_empty = self.app.transport().state().queue.is_empty();
        if queue_empty {
            let query = self.query.clone();
            self.app
                .playback()
                .play_or_toggle_track(first_id, Some(query));
        }

        let ids_for_queue = if queue_empty { ids[1..].to_vec() } else { ids };
        if !ids_for_queue.is_empty() {
            drop(self.app.playback().run_serialized(move |app| {
                let snap = app.transport().state();
                let Some(template) = snap.queue.first().copied() else {
                    return;
                };
                let mut next_queue = (*snap.queue).clone();
                let insert_at = if play_next {
                    snap.track_id
                        .and_then(|curr_id| next_queue.iter().position(|q| q.id == curr_id))
                        .map(|ix| (ix + 1).min(next_queue.len()))
                        .unwrap_or(next_queue.len())
                } else {
                    next_queue.len()
                };
                let new_items = ids_for_queue.into_iter().map(|id| {
                    let mut item = template;
                    item.id = id;
                    item
                });
                next_queue.splice(insert_at..insert_at, new_items);
                app.transport().set_queue(next_queue);
            }));
        }

        let locale = self.host.services().locale(cx);
        let key = if play_next {
            "library.contextMenu.queuedNextToast"
        } else {
            "library.contextMenu.queuedEndToast"
        };
        self.host
            .services()
            .push_toast(t(locale, key).to_owned(), ToastTone::Ok, cx);
    }

    pub fn copy_tracks(
        &mut self,
        track_ids: Vec<i64>,
        mode: TrackClipboardMode,
        cx: &mut Context<Self>,
    ) {
        let Some(from_worklist_id) = self.active_worklist_id else {
            return;
        };
        if track_ids.is_empty() {
            return;
        }
        if matches!(mode, TrackClipboardMode::Cut) && self.is_worklist_watched(from_worklist_id) {
            self.push_watched_locked_toast(cx);
            return;
        }
        let rows: Vec<_> = track_ids
            .iter()
            .filter_map(|id| self.track_by_id(*id).cloned())
            .collect();
        let tsv = crate::table::formatting::format_tracks_tsv_localized(
            self.host.services().locale(cx),
            &rows,
            self.library_columns(),
        );
        if !tsv.is_empty() {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(tsv));
        }
        self.track_clipboard = Some(TrackClipboard {
            track_ids,
            from_worklist_id,
            mode,
        });
        cx.notify();
    }

    pub fn paste_tracks_after(&mut self, after_track_id: Option<i64>, cx: &mut Context<Self>) {
        let Some(target_worklist_id) = self.active_worklist_id else {
            return;
        };
        if self.is_worklist_watched(target_worklist_id) {
            self.push_watched_locked_toast(cx);
            return;
        }
        if self.order_commits_in_flight.contains(&target_worklist_id) {
            return;
        }
        let Some(clip) = self.track_clipboard.clone() else {
            return;
        };
        if clip.track_ids.is_empty() {
            return;
        }
        self.order_commits_in_flight.insert(target_worklist_id);
        let mode = match clip.mode {
            TrackClipboardMode::Copy => PasteMode::Copy,
            TrackClipboardMode::Cut => PasteMode::Cut,
        };
        let params = PasteTracksParams {
            target_worklist_id,
            source_worklist_id: clip.from_worklist_id,
            mode,
            track_ids: clip.track_ids,
            insert_after_track_id: after_track_id,
            view_order: Some(self.track_row_ids.clone()),
        };
        let app = self.app.clone();
        let clear_cut = matches!(clip.mode, TrackClipboardMode::Cut);
        let task = cx
            .background_spawn(async move { app.library_session().paste_tracks_blocking(&params) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.order_commits_in_flight.remove(&target_worklist_id);
                match result {
                    Ok(outcome) => {
                        let res = outcome.result;
                        let changed = res.order != res.previous_order;
                        if changed {
                            state.push_playlist_undo(target_worklist_id, res.previous_order);
                        }
                        if clear_cut {
                            state.track_clipboard = None;
                        }
                        let inserted = res.inserted_track_ids;
                        if let Some(first) = inserted.first().copied() {
                            state.apply_selection_output(
                                SelectionOutput {
                                    selected_ids: inserted.clone(),
                                    active_id: Some(first),
                                    anchor_id: Some(first),
                                },
                                cx,
                            );
                        }
                        let switched = if !inserted.is_empty() {
                            switch_query_to_worklist_position(state)
                        } else {
                            false
                        };
                        let locale = state.host.services().locale(cx);
                        let pasted_count = inserted.len().to_string();
                        state.host.services().push_toast(
                            t_args(locale, "library.table.pasted", &[("count", &pasted_count)]),
                            ToastTone::Ok,
                            cx,
                        );
                        state.refresh_worklists(cx);
                        state.finish_background_write(outcome.revision, switched, cx);
                    }
                    Err(err) => {
                        state
                            .host
                            .services()
                            .push_toast(err.message, ToastTone::Err, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub fn reorder_tracks_in_active_worklist(
        &mut self,
        ordered_track_ids: Vec<i64>,
        cx: &mut Context<Self>,
    ) {
        self.commit_worklist_reorder_with_toast(
            ordered_track_ids,
            Some("library.table.reordered"),
            cx,
        );
    }

    pub(crate) fn commit_worklist_reorder_with_toast(
        &mut self,
        ordered_track_ids: Vec<i64>,
        toast_key: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        let Some(worklist_id) = self.active_worklist_id else {
            return;
        };
        if self.order_commits_in_flight.contains(&worklist_id) {
            return;
        }
        self.order_commits_in_flight.insert(worklist_id);
        let params = ReorderWorklistParams {
            worklist_id,
            reorder: WorklistReorder::Visible {
                visible: self.track_row_ids.clone(),
                next_visible: ordered_track_ids,
            },
        };
        let app = self.app.clone();
        let task = cx.background_spawn(async move {
            app.library_session()
                .reorder_tracks_checked_blocking(&params)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.order_commits_in_flight.remove(&worklist_id);
                match result {
                    Ok(outcome) => {
                        if !outcome.result.repositioned_track_ids.is_empty()
                            || outcome.result.order != outcome.result.previous_order
                        {
                            state.push_playlist_undo(worklist_id, outcome.result.previous_order);
                        }
                        let switched = if state.active_worklist_id == Some(worklist_id) {
                            switch_query_to_worklist_position(state)
                        } else {
                            false
                        };
                        if let Some(key) = toast_key {
                            let locale = state.host.services().locale(cx);
                            state.host.services().push_toast(
                                t(locale, key).to_owned(),
                                ToastTone::Ok,
                                cx,
                            );
                        }
                        state.finish_background_write(outcome.revision, switched, cx);
                    }
                    Err(err) => {
                        state
                            .host
                            .services()
                            .push_toast(err.message, ToastTone::Err, cx);
                        state.reload(cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn push_playlist_undo(&mut self, worklist_id: i64, order: Vec<i64>) {
        self.playlist_undo
            .push(PlaylistUndoEntry { worklist_id, order });
        trim_history(&mut self.playlist_undo);
        self.playlist_redo.clear();
    }

    pub fn can_undo_playlist(&self) -> bool {
        self.active_worklist_id.is_some_and(|wid| {
            self.playlist_undo
                .last()
                .is_some_and(|entry| entry.worklist_id == wid)
        })
    }

    pub fn can_redo_playlist(&self) -> bool {
        self.active_worklist_id.is_some_and(|wid| {
            self.playlist_redo
                .last()
                .is_some_and(|entry| entry.worklist_id == wid)
        })
    }

    pub fn undo_playlist(&mut self, cx: &mut Context<Self>) {
        self.restore_playlist_history(true, cx);
    }

    pub fn redo_playlist(&mut self, cx: &mut Context<Self>) {
        self.restore_playlist_history(false, cx);
    }

    fn restore_playlist_history(&mut self, is_undo: bool, cx: &mut Context<Self>) {
        let Some(worklist_id) = self.active_worklist_id else {
            return;
        };
        if self.order_commits_in_flight.contains(&worklist_id) {
            return;
        }
        let source = if is_undo {
            &mut self.playlist_undo
        } else {
            &mut self.playlist_redo
        };
        let Some(entry) = source
            .last()
            .is_some_and(|e| e.worklist_id == worklist_id)
            .then(|| source.pop())
            .flatten()
        else {
            return;
        };
        self.order_commits_in_flight.insert(worklist_id);
        let snapshot = entry.order;
        let params = ReorderWorklistParams {
            worklist_id,
            reorder: WorklistReorder::Restore {
                snapshot: snapshot.clone(),
            },
        };
        let app = self.app.clone();
        let task = cx.background_spawn(async move {
            app.library_session()
                .reorder_tracks_checked_blocking(&params)
        });
        let toast_key = if is_undo {
            "library.table.undoneOrder"
        } else {
            "library.table.redoneOrder"
        };
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.order_commits_in_flight.remove(&worklist_id);
                match result {
                    Ok(outcome) => {
                        let target = if is_undo {
                            &mut state.playlist_redo
                        } else {
                            &mut state.playlist_undo
                        };
                        target.push(PlaylistUndoEntry {
                            worklist_id,
                            order: outcome.result.previous_order,
                        });
                        trim_history(target);
                        let switched = if state.active_worklist_id == Some(worklist_id) {
                            switch_query_to_worklist_position(state)
                        } else {
                            false
                        };
                        let locale = state.host.services().locale(cx);
                        state.host.services().push_toast(
                            t(locale, toast_key).to_owned(),
                            ToastTone::Ok,
                            cx,
                        );
                        state.finish_background_write(outcome.revision, switched, cx);
                    }
                    Err(err) => {
                        let source = if is_undo {
                            &mut state.playlist_undo
                        } else {
                            &mut state.playlist_redo
                        };
                        source.push(PlaylistUndoEntry {
                            worklist_id,
                            order: snapshot,
                        });
                        state
                            .host
                            .services()
                            .push_toast(err.message, ToastTone::Err, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub fn undo_last_edit_batch(&mut self, cx: &mut Context<Self>) {
        let Some(batch_id) = self.host.services().last_edit_batch_id(cx) else {
            return;
        };
        let app = self.app.clone();
        let host = self.host.clone();
        rv_plugin_api::tasks::spawn_task(
            &host,
            cx,
            async move {
                let res = app.undo_batch(&UndoBatchParams { batch_id }).await;
                let rev = app.library_session().current_write_revision();
                (res, rev)
            },
            |state, (result, write_rev), cx| {
                let locale = state.host.services().locale(cx);
                match result {
                    Ok(_) => {
                        state.host.services().set_last_edit_batch_id(None, cx);
                        state.host.services().push_toast(
                            t(locale, "library.bulk.undoDone").to_owned(),
                            ToastTone::Ok,
                            cx,
                        );
                        state.finish_background_write(write_rev, false, cx);
                    }
                    Err(_) => {
                        state.host.services().push_toast(
                            t(locale, "library.bulk.undoFailed").to_owned(),
                            ToastTone::Err,
                            cx,
                        );
                    }
                }
            },
        );
    }

    pub fn toggle_column(&mut self, col: ColumnId, cx: &mut Context<Self>) {
        let mut cols = self.effective_columns.clone();
        if let Some(pos) = cols.iter().position(|c| *c == col) {
            if cols.len() <= 1 {
                return;
            }
            cols.remove(pos);
        } else {
            cols.push(col);
        }
        let normalized = normalize_visible_columns(&cols);
        self.apply_worklist_or_library_columns(normalized, self.effective_auto_size, cx);
    }

    pub fn set_columns_order(&mut self, cols: Vec<ColumnId>, cx: &mut Context<Self>) {
        let normalized = normalize_visible_columns(&cols);
        self.apply_worklist_or_library_columns(normalized, self.effective_auto_size, cx);
    }

    pub fn reset_columns(&mut self, cx: &mut Context<Self>) {
        let library = AppSettings::default().library;
        if let Some(worklist_id) = self.active_worklist_id {
            let app = self.app.clone();
            let task = cx.background_spawn(async move {
                let _ = app.clear_worklist_columns_override_blocking(worklist_id);
                app.get_worklist_columns_blocking(worklist_id).ok()
            });
            cx.spawn(async move |this, cx| {
                let ov = task.await;
                let _ = this.update(cx, |state, cx| {
                    if state.active_worklist_id == Some(worklist_id) {
                        state.worklist_column_override = ov;
                        state.recompute_effective_columns();
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.persist_library_settings(library, cx);
    }

    pub fn set_column_width(&mut self, col: ColumnId, width: i64, cx: &mut Context<Self>) {
        let mut library = self.settings.library.clone();
        library.column_widths.insert(col.as_str().to_owned(), width);
        self.persist_library_settings(library, cx);
    }

    pub fn set_column_weights(&mut self, weights: BTreeMap<String, i64>, cx: &mut Context<Self>) {
        let mut library = self.settings.library.clone();
        library.column_weights = weights;
        self.persist_library_settings(library, cx);
    }

    pub fn set_auto_size_columns(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.apply_worklist_or_library_columns(self.effective_columns.clone(), enabled, cx);
    }

    fn apply_worklist_or_library_columns(
        &mut self,
        cols: Vec<ColumnId>,
        auto_size: bool,
        cx: &mut Context<Self>,
    ) {
        self.effective_columns = cols.clone();
        self.effective_auto_size = auto_size;
        let mut library = self.settings.library.clone();
        library.columns = cols.clone();
        library.auto_size_columns = auto_size;

        let default_preset_id = self
            .column_presets
            .iter()
            .find(|p| p.is_default)
            .or_else(|| self.column_presets.first())
            .map(|p| p.id);
        let has_explicit_worklist_override = self
            .worklist_column_override
            .as_ref()
            .is_some_and(|ov| ov.preset_id != default_preset_id);
        if let Some(worklist_id) = self.active_worklist_id
            && has_explicit_worklist_override
        {
            let width_mode = if auto_size {
                ColumnWidthMode::Adaptive
            } else {
                ColumnWidthMode::Fixed
            };
            let params = SetWorklistColumnsParams {
                worklist_id,
                preset_id: None,
                columns: cols,
                width_mode,
            };
            let app = self.app.clone();
            let task =
                cx.background_spawn(async move { app.set_worklist_columns_blocking(&params) });
            cx.spawn(async move |this, cx| {
                if let Ok(ov) = task.await {
                    let _ = this.update(cx, |state, cx| {
                        if state.active_worklist_id == Some(worklist_id) {
                            state.worklist_column_override = Some(ov);
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
        self.persist_library_settings(library, cx);
    }

    fn persist_library_settings(&mut self, library: LibrarySettings, cx: &mut Context<Self>) {
        self.settings.library = library.clone();
        self.recompute_effective_columns();
        self.settings_revision = self.settings_revision.wrapping_add(1);
        self.settings_writes.pending_library = Some(library);
        self.pump_settings_writes(cx);
        cx.notify();
    }

    fn pump_settings_writes(&mut self, cx: &mut Context<Self>) {
        if self.settings_writes.in_flight {
            return;
        }
        let Some(library) = self.settings_writes.pending_library.take() else {
            return;
        };
        self.settings_writes.in_flight = true;
        self.settings_writes.in_flight_library = Some(library.clone());
        let patch = SettingsPatch {
            library: Some(Some(library)),
            ..SettingsPatch::default()
        };
        let app = self.app.clone();
        let task = cx.background_spawn(async move { app.set_settings(patch) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.finish_settings_write(result, cx);
            });
        })
        .detach();
    }

    fn finish_settings_write(
        &mut self,
        result: Result<SettingsSnapshot, RpcErrorPayload>,
        cx: &mut Context<Self>,
    ) {
        self.settings_writes.in_flight = false;
        self.settings_writes.in_flight_library = None;
        match result {
            Ok(snapshot) => self.adopt_settings_snapshot(snapshot),
            Err(err) => {
                if self.settings_writes.pending_library.is_none()
                    && let Some(confirmed) = &self.settings_writes.confirmed_settings
                {
                    self.settings.library = confirmed.library.clone();
                    self.recompute_effective_columns();
                    self.settings_revision = self.settings_revision.wrapping_add(1);
                }
                self.host
                    .services()
                    .push_toast(err.message, ToastTone::Err, cx);
            }
        }
        self.pump_settings_writes(cx);
        cx.notify();
    }

    pub(crate) fn refresh_settings_async(&self, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let task = cx.background_spawn(async move { app.settings_snapshot() });
        cx.spawn(async move |this, cx| {
            if let Ok(snapshot) = task.await {
                let _ = this.update(cx, |state, cx| {
                    state.adopt_settings_snapshot(snapshot);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn adopt_settings_snapshot(&mut self, snapshot: SettingsSnapshot) {
        if snapshot.revision < self.settings_writes.confirmed_revision {
            return;
        }
        self.settings_writes.confirmed_revision = snapshot.revision;
        self.settings_writes.confirmed_settings = Some(snapshot.settings.clone());
        let mut next = snapshot.settings;
        if let Some(overlay) = self
            .settings_writes
            .pending_library
            .as_ref()
            .or(self.settings_writes.in_flight_library.as_ref())
        {
            next.library = overlay.clone();
        } else if next.library != self.settings.library {
            self.settings_revision = self.settings_revision.wrapping_add(1);
        }
        self.settings = next;
        self.recompute_effective_columns();
    }
}
