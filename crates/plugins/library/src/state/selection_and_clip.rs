use std::collections::BTreeMap;
use std::sync::Arc;

use gpui_kit::{AppContext as _, Context};
use rv_core::{
    AppSettings, ColumnId, EditSource, FieldAction, LibrarySettings, PasteMode, PasteTracksParams,
    ReorderWorklistParams, RpcErrorPayload, SelectionOutput, SettingsPatch, SettingsSnapshot,
    SortDir, SortField, SortSpec, TagValuePolicy, TrackClipboard, TrackClipboardMode,
    TrackEditPlan, UndoBatchParams, UpdateTagsInput, WorklistReorder, normalize_visible_columns,
    validate_tag_value,
};
use rv_i18n::{t, t_args};
use rv_ui_kit::components::ToastTone;

use super::{LibraryState, PLAYLIST_HISTORY_LIMIT, PlaylistUndoEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineTagField {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Genre,
    Year,
    TrackNo,
    DiscNo,
}

impl InlineTagField {
    pub(crate) fn tag_key(self) -> &'static str {
        match self {
            Self::Title => "TITLE",
            Self::Artist => "ARTIST",
            Self::Album => "ALBUM",
            Self::AlbumArtist => "ALBUMARTIST",
            Self::Genre => "GENRE",
            Self::Year => "DATE",
            Self::TrackNo => "TRACKNUMBER",
            Self::DiscNo => "DISCNUMBER",
        }
    }

    pub(crate) fn validation_key(self) -> &'static str {
        match self {
            Self::Year => "YEAR",
            _ => self.tag_key(),
        }
    }
}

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
        let Some(worklist_id) = self.active_worklist_id else {
            return;
        };
        if self.order_commits_in_flight.contains(&worklist_id) {
            return;
        }
        let Some(entry) = self
            .playlist_undo
            .last()
            .is_some_and(|e| e.worklist_id == worklist_id)
            .then(|| self.playlist_undo.pop())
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
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.order_commits_in_flight.remove(&worklist_id);
                match result {
                    Ok(outcome) => {
                        state.playlist_redo.push(PlaylistUndoEntry {
                            worklist_id,
                            order: outcome.result.previous_order,
                        });
                        trim_history(&mut state.playlist_redo);
                        let switched = if state.active_worklist_id == Some(worklist_id) {
                            switch_query_to_worklist_position(state)
                        } else {
                            false
                        };
                        let locale = state.host.services().locale(cx);
                        state.host.services().push_toast(
                            t(locale, "library.table.undoneOrder").to_owned(),
                            ToastTone::Ok,
                            cx,
                        );
                        state.finish_background_write(outcome.revision, switched, cx);
                    }
                    Err(err) => {
                        state.playlist_undo.push(PlaylistUndoEntry {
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

    pub fn redo_playlist(&mut self, cx: &mut Context<Self>) {
        let Some(worklist_id) = self.active_worklist_id else {
            return;
        };
        if self.order_commits_in_flight.contains(&worklist_id) {
            return;
        }
        let Some(entry) = self
            .playlist_redo
            .last()
            .is_some_and(|e| e.worklist_id == worklist_id)
            .then(|| self.playlist_redo.pop())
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
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.order_commits_in_flight.remove(&worklist_id);
                match result {
                    Ok(outcome) => {
                        state.playlist_undo.push(PlaylistUndoEntry {
                            worklist_id,
                            order: outcome.result.previous_order,
                        });
                        trim_history(&mut state.playlist_undo);
                        let switched = if state.active_worklist_id == Some(worklist_id) {
                            switch_query_to_worklist_position(state)
                        } else {
                            false
                        };
                        let locale = state.host.services().locale(cx);
                        state.host.services().push_toast(
                            t(locale, "library.table.redoneOrder").to_owned(),
                            ToastTone::Ok,
                            cx,
                        );
                        state.finish_background_write(outcome.revision, switched, cx);
                    }
                    Err(err) => {
                        state.playlist_redo.push(PlaylistUndoEntry {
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

    pub fn update_inline_tag(
        &mut self,
        track_id: i64,
        field: InlineTagField,
        raw_value: String,
        cx: &mut Context<Self>,
    ) {
        self.update_inline_tag_with_callback(track_id, field, raw_value, cx, |_, _, _| {});
    }

    pub(crate) fn update_inline_tag_with_callback(
        &mut self,
        track_id: i64,
        field: InlineTagField,
        raw_value: String,
        cx: &mut Context<Self>,
        on_done: impl FnOnce(&mut Self, Result<(), String>, &mut Context<Self>) + 'static,
    ) {
        let validation_key = field.validation_key();
        let tag_key = field.tag_key();
        let policy = match field {
            InlineTagField::Year | InlineTagField::TrackNo | InlineTagField::DiscNo => {
                TagValuePolicy::Structured
            }
            _ => TagValuePolicy::Raw,
        };
        if let Err(err) = validate_tag_value(validation_key, &raw_value, policy) {
            let message = err.to_string();
            self.host
                .services()
                .push_toast(message.clone(), ToastTone::Err, cx);
            on_done(self, Err(message), cx);
            return;
        }

        let trimmed = raw_value.trim();
        let action = if trimmed.is_empty() {
            FieldAction::Clear
        } else {
            FieldAction::Set {
                values: vec![trimmed.to_owned()],
            }
        };
        let mut fields = BTreeMap::new();
        fields.insert(tag_key.to_owned(), action);

        let input = UpdateTagsInput {
            source: Some(EditSource::UiSingle),
            summary: String::new(),
            edits: vec![TrackEditPlan {
                track_id,
                fields,
                cover: None,
            }],
        };

        let app = self.app.clone();
        let host = self.host.clone();
        rv_plugin_api::tasks::spawn_task(
            &host,
            cx,
            async move {
                let res = app.update_tags(input).await;
                let rev = app.library_session().current_write_revision();
                (res, rev)
            },
            move |state, (result, write_rev), cx| match result {
                Ok(res) => {
                    let locale = state.host.services().locale(cx);
                    state
                        .host
                        .services()
                        .set_last_edit_batch_id(Some(res.batch_id), cx);
                    if res.unsaved_warnings.is_empty() {
                        state.host.services().push_toast(
                            t(locale, "library.inlineEdit.toast.saved").to_owned(),
                            ToastTone::Ok,
                            cx,
                        );
                        state.finish_background_write(write_rev, false, cx);
                        on_done(state, Ok(()), cx);
                    } else {
                        let msg =
                            t(locale, "library.inlineEdit.unsaved.readBackMismatch").to_owned();
                        state
                            .host
                            .services()
                            .push_toast(msg.clone(), ToastTone::Err, cx);
                        state.finish_background_write(write_rev, false, cx);
                        on_done(state, Err(msg), cx);
                    }
                }
                Err(err) => {
                    let msg = err.message;
                    state
                        .host
                        .services()
                        .push_toast(msg.clone(), ToastTone::Err, cx);
                    on_done(state, Err(msg), cx);
                }
            },
        );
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
        let mut library = self.settings.library.clone();
        if let Some(pos) = library.columns.iter().position(|c| *c == col) {
            if library.columns.len() <= 1 {
                return;
            }
            library.columns.remove(pos);
        } else {
            library.columns.push(col);
        }
        library.columns = normalize_visible_columns(&library.columns);
        self.persist_library_settings(library, cx);
    }

    pub fn set_columns_order(&mut self, cols: Vec<ColumnId>, cx: &mut Context<Self>) {
        let mut library = self.settings.library.clone();
        library.columns = normalize_visible_columns(&cols);
        self.persist_library_settings(library, cx);
    }

    pub fn reset_columns(&mut self, cx: &mut Context<Self>) {
        let library = AppSettings::default().library;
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
        let mut library = self.settings.library.clone();
        library.auto_size_columns = enabled;
        self.persist_library_settings(library, cx);
    }

    fn persist_library_settings(&mut self, library: LibrarySettings, cx: &mut Context<Self>) {
        self.settings.library = library.clone();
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
    }
}
