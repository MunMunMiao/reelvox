use std::collections::HashSet;

use gpui_kit::{App, AppContext as _, Context, Pixels, Point};
use rv_components::ToastTone;
use rv_core::{
    ColumnWidthMode, CreateWorklistParams, DuplicateWorklistParams, MoveTracksParams,
    RenameWorklistParams, ReorderWorklistsParams, RpcErrorCode, RpcErrorPayload,
    SetWorklistColumnsParams, WorklistIdOnlyParams, WorklistSummary, WorklistTracksParams,
    normalize_visible_columns,
};
use rv_i18n::{t, t_args};

use super::LibraryState;

type WorklistWrite<T> = Result<(T, Option<Vec<WorklistSummary>>, u64), RpcErrorPayload>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorklistDraft {
    Rename { id: i64, name: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorklistActionsMenuState {
    pub worklist_id: Option<i64>,
    pub empty: bool,
    pub anchor: Option<Point<Pixels>>,
    pub focus_first: bool,
    pub session: u64,
}

fn with_worklists<T>(
    app: &rv_app::AppService,
    write: Result<T, RpcErrorPayload>,
) -> WorklistWrite<T> {
    let value = write?;
    let rev = app.library_session().current_write_revision();
    Ok((value, app.list_worklists().ok(), rev))
}

impl LibraryState {
    pub fn worklist_draft(&self) -> Option<&WorklistDraft> {
        self.worklist_draft.as_ref()
    }

    pub fn worklist_actions_menu(&self) -> Option<&WorklistActionsMenuState> {
        self.worklist_actions_menu.as_ref()
    }

    pub fn clear_confirm_worklist_id(&self) -> Option<i64> {
        self.clear_confirm_worklist_id
    }

    pub fn column_settings_worklist_id(&self) -> Option<i64> {
        self.column_settings_worklist_id
    }

    pub fn open_column_settings_dialog(&mut self, worklist_id: i64, cx: &mut Context<Self>) {
        if !self.is_valid_worklist_id(worklist_id) {
            return;
        }
        self.worklist_actions_menu = None;
        if self.active_worklist_id != Some(worklist_id) {
            self.select_worklist(worklist_id, cx);
        }
        self.column_settings_worklist_id = Some(worklist_id);
        cx.notify();
    }

    pub fn close_column_settings_dialog(&mut self, cx: &mut Context<Self>) {
        if self.column_settings_worklist_id.take().is_some() {
            cx.notify();
        }
    }

    pub fn worklist_error(&self) -> Option<&str> {
        self.worklist_error.as_deref()
    }

    pub fn clear_worklist_error(&mut self, cx: &mut Context<Self>) {
        if self.worklist_error.take().is_some() {
            cx.notify();
        }
    }

    pub fn drop_target_worklist_id(&self) -> Option<i64> {
        self.drop_target_worklist_id
    }

    pub fn set_drop_target_worklist(&mut self, id: Option<i64>, cx: &mut Context<Self>) {
        let allowed = id.filter(|&target_id| !self.is_worklist_watched(target_id));
        if self.drop_target_worklist_id != allowed {
            self.drop_target_worklist_id = allowed;
            cx.notify();
        }
    }

    pub(crate) fn push_watched_locked_toast(&self, cx: &mut Context<Self>) {
        let locale = self.host.services().locale(cx);
        self.host.services().push_toast(
            t(locale, "library.watched.lockedToast").to_owned(),
            ToastTone::Warn,
            cx,
        );
    }

    pub fn refresh_column_presets_and_override_async(&self, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let active_id = self.active_worklist_id;
        let task = cx.background_spawn(async move {
            let presets = app.list_column_presets_blocking().unwrap_or_default();
            let ov = active_id.and_then(|wid| app.get_worklist_columns_blocking(wid).ok());
            (active_id, presets, ov)
        });
        cx.spawn(async move |this, cx| {
            let (queried_id, presets, ov) = task.await;
            let _ = this.update(cx, |state, cx| {
                state.column_presets = presets;
                if state.active_worklist_id == queried_id {
                    state.worklist_column_override = ov;
                }
                state.recompute_effective_columns();
                cx.notify();
            });
        })
        .detach();
    }

    pub fn select_worklist_column_preset(&mut self, preset_id: i64, cx: &mut Context<Self>) {
        let Some(worklist_id) = self.column_settings_worklist_id.or(self.active_worklist_id) else {
            return;
        };
        let Some(preset) = self
            .column_presets
            .iter()
            .find(|p| p.id == preset_id)
            .cloned()
        else {
            return;
        };
        let cols = normalize_visible_columns(&preset.columns);
        let width_mode = preset.width_mode;
        if Some(worklist_id) == self.active_worklist_id {
            self.effective_columns = cols.clone();
            self.effective_auto_size = width_mode == ColumnWidthMode::Adaptive;
            self.settings_revision = self.settings_revision.wrapping_add(1);
            cx.notify();
        }
        let params = SetWorklistColumnsParams {
            worklist_id,
            preset_id: Some(preset_id),
            columns: cols,
            width_mode,
        };
        let app = self.app.clone();
        let task = cx.background_spawn(async move { app.set_worklist_columns_blocking(&params) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| match result {
                Ok(ov) => {
                    if state.active_worklist_id == Some(worklist_id) {
                        state.worklist_column_override = Some(ov);
                        state.recompute_effective_columns();
                    }
                    cx.notify();
                }
                Err(err) => state.push_err_toast(err, cx),
            });
        })
        .detach();
    }

    pub fn refresh_watched_folder(&mut self, worklist_id: i64, cx: &mut Context<Self>) {
        self.worklist_actions_menu = None;
        if !self.is_worklist_watched(worklist_id) {
            return;
        }
        let locale = self.host.services().locale(cx);
        self.spawn_worklist_write(
            cx,
            move |app| app.refresh_watched_folder_blocking(worklist_id),
            move |state, _, rev, cx| {
                state.host.services().push_toast(
                    t(locale, "library.watched.refreshedToast").to_owned(),
                    ToastTone::Ok,
                    cx,
                );
                let force = state.active_worklist_id == Some(worklist_id);
                state.finish_background_write(rev, force, cx);
            },
            Self::push_err_toast,
        );
    }

    pub fn refresh_active_watched_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active_worklist_id {
            self.refresh_watched_folder(id, cx);
        }
    }

    pub fn refresh_worklists(&mut self, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let task = cx.background_spawn(async move { app.list_worklists() });
        self._worklists_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            if let Ok(worklists) = result {
                let _ = this.update(cx, |state, cx| {
                    state.worklists = worklists;
                    if state.reconcile_active_worklist(cx) {
                        state.clear_tracks_cache();
                        state.reload(cx);
                    } else {
                        cx.notify();
                    }
                });
            }
        }));
    }

    pub(crate) fn reconcile_active_worklist(&mut self, cx: &mut Context<Self>) -> bool {
        let saved_worklist_id = self.settings.workspace.active_worklist_id;
        let next = super::resolve_active_worklist_id(
            &self.worklists,
            self.active_worklist_id,
            saved_worklist_id,
        );
        if next != self.active_worklist_id {
            self.active_worklist_id = next;
            self.query.worklist_id = next;
            self.query.offset = None;
            if next.is_some() && self.query.sort.is_none() {
                self.query.sort = Some(rv_core::SortSpec {
                    field: rv_core::SortField::WorklistPosition,
                    dir: rv_core::SortDir::Asc,
                });
            }
            self.clear_selection_internal(cx);
            self.sync_tab_state(cx);
            self.refresh_column_presets_and_override_async(cx);
            true
        } else {
            false
        }
    }

    pub fn select_worklist(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.is_valid_worklist_id(id) {
            return;
        }
        let changed = self.active_worklist_id != Some(id) || self.query.worklist_id != Some(id);
        self.worklist_actions_menu = None;
        self.worklist_error = None;
        self.active_worklist_id = Some(id);
        self.query.worklist_id = Some(id);
        self.query.offset = None;

        if changed {
            self.clear_selection_internal(cx);
            self.clear_tracks_cache();
            self.tracks_loading = true;
            self.sync_tab_state(cx);
            self.refresh_column_presets_and_override_async(cx);
            self.reload(cx);
        } else {
            cx.notify();
        }
    }

    fn next_worklist_name(&self, cx: &App) -> String {
        let locale = self.host.services().locale(cx);
        let existing = self
            .worklists
            .iter()
            .map(|worklist| worklist.name.trim())
            .collect::<HashSet<_>>();
        let base = t(locale, "shell.worklists.defaultName");
        if !existing.contains(base.trim()) {
            return base.to_owned();
        }
        let mut counter = 2u32;
        loop {
            let count = counter.to_string();
            let candidate = t_args(
                locale,
                "shell.worklists.defaultNameNumbered",
                &[("count", count.as_str())],
            );
            if !existing.contains(candidate.trim()) || counter == u32::MAX {
                return candidate;
            }
            counter += 1;
        }
    }

    fn clear_tracks_cache(&mut self) {
        self.tracks_page = None;
        self.track_row_ids.clear();
        self.track_row_index.clear();
    }

    fn push_err_toast(&mut self, err: RpcErrorPayload, cx: &mut Context<Self>) {
        self.host
            .services()
            .push_toast(err.message, ToastTone::Err, cx);
    }

    fn reset_active_worklist_view(&mut self, next: Option<i64>, cx: &mut Context<Self>) {
        self.active_worklist_id = next;
        self.query.worklist_id = next;
        self.query.offset = None;
        self.clear_selection_internal(cx);
        self.clear_tracks_cache();
        self.sync_tab_state(cx);
        self.refresh_column_presets_and_override_async(cx);
    }

    fn spawn_worklist_write<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce(&rv_app::AppService) -> Result<T, RpcErrorPayload> + Send + 'static,
        on_ok: impl FnOnce(&mut Self, T, u64, &mut Context<Self>) + 'static,
        on_err: impl FnOnce(&mut Self, RpcErrorPayload, &mut Context<Self>) + 'static,
    ) {
        let app = self.app.clone();
        let task = cx.background_spawn(async move { with_worklists(&app, work(&app)) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| match result {
                Ok((value, worklists, rev)) => {
                    if let Some(worklists) = worklists {
                        state.worklists = worklists;
                    }
                    on_ok(state, value, rev, cx);
                }
                Err(err) => on_err(state, err, cx),
            });
        })
        .detach();
    }

    pub fn create_worklist(
        &mut self,
        name: Option<String>,
        insert_at: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        self.worklist_actions_menu = None;
        self.worklist_error = None;
        let resolved_name = name.unwrap_or_else(|| self.next_worklist_name(cx));
        let params = CreateWorklistParams {
            name: resolved_name,
            insert_at,
            watched_root_path: None,
            column_preset_id: None,
        };
        self.spawn_worklist_write(
            cx,
            move |app| app.create_worklist(&params),
            |state, created, rev, cx| {
                state.worklist_error = None;
                state.reset_active_worklist_view(Some(created.id), cx);
                state.finish_background_write(rev, true, cx);
            },
            |state, err, cx| state.show_worklist_error(err.code, cx),
        );
    }

    pub fn start_rename_worklist(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(existing) = self.worklists.iter().find(|w| w.id == id) else {
            return;
        };
        self.worklist_actions_menu = None;
        self.worklist_error = None;
        self.worklist_draft = Some(WorklistDraft::Rename {
            id,
            name: existing.name.clone(),
        });
        self.host.services().note_text_editing(true, cx);
        cx.notify();
    }

    pub fn update_worklist_draft_name(&mut self, name: String, cx: &mut Context<Self>) {
        if let Some(WorklistDraft::Rename { name: existing, .. }) = &mut self.worklist_draft {
            *existing = name;
            cx.notify();
        }
    }

    pub fn cancel_worklist_draft(&mut self, cx: &mut Context<Self>) {
        if self.worklist_draft.take().is_some() {
            self.host.services().note_text_editing(false, cx);
            cx.notify();
        }
    }

    pub fn commit_worklist_draft(&mut self, cx: &mut Context<Self>) {
        let Some(WorklistDraft::Rename { id, name }) = self.worklist_draft.take() else {
            return;
        };
        self.host.services().note_text_editing(false, cx);
        self.rename_worklist(id, name, cx);
    }

    pub fn rename_worklist(&mut self, worklist_id: i64, name: String, cx: &mut Context<Self>) {
        let trimmed = name.trim().to_owned();
        if trimmed.is_empty() {
            cx.notify();
            return;
        }
        self.worklist_error = None;
        self.worklist_draft = None;
        let params = RenameWorklistParams {
            worklist_id,
            name: trimmed,
        };
        self.spawn_worklist_write(
            cx,
            move |app| app.rename_worklist(&params),
            |state, _, rev, cx| {
                state.worklist_error = None;
                state.finish_background_write(rev, false, cx);
            },
            |state, err, cx| state.show_worklist_error(err.code, cx),
        );
    }

    pub fn open_worklist_actions_menu(
        &mut self,
        worklist_id: Option<i64>,
        anchor: Option<Point<Pixels>>,
        focus_first: bool,
        cx: &mut Context<Self>,
    ) {
        let empty = worklist_id.is_none();
        if let Some(id) = worklist_id
            && !self.is_valid_worklist_id(id)
        {
            return;
        }
        self.worklist_menu_seq = self.worklist_menu_seq.wrapping_add(1);
        self.worklist_actions_menu = Some(WorklistActionsMenuState {
            worklist_id,
            empty,
            anchor,
            focus_first,
            session: self.worklist_menu_seq,
        });
        cx.notify();
    }

    pub fn close_worklist_actions_menu(&mut self, cx: &mut Context<Self>) {
        if self.worklist_actions_menu.take().is_some() {
            cx.notify();
        }
    }

    pub fn duplicate_worklist(&mut self, id: i64, cx: &mut Context<Self>) {
        self.worklist_actions_menu = None;
        self.worklist_error = None;
        let locale = self.host.services().locale(cx);
        let source_name = self
            .worklists
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.name.as_str())
            .unwrap_or("");
        let name = if source_name.trim().is_empty() {
            t(locale, "shell.worklists.duplicateFallback").to_owned()
        } else {
            t_args(
                locale,
                "shell.worklists.duplicateName",
                &[("name", source_name)],
            )
        };
        let params = DuplicateWorklistParams {
            worklist_id: id,
            name,
        };
        self.spawn_worklist_write(
            cx,
            move |app| app.duplicate_worklist(&params),
            |state, created, rev, cx| {
                state.worklist_error = None;
                state.reset_active_worklist_view(Some(created.id), cx);
                state.finish_background_write(rev, true, cx);
            },
            |state, err, cx| state.show_worklist_error(err.code, cx),
        );
    }

    pub fn request_clear_worklist(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.is_valid_worklist_id(id) {
            return;
        }
        if self.is_worklist_watched(id) {
            self.push_watched_locked_toast(cx);
            return;
        }
        self.worklist_actions_menu = None;
        self.worklist_error = None;
        self.clear_confirm_worklist_id = Some(id);
        cx.notify();
    }

    pub fn confirm_clear_worklist(&mut self, id: i64, cx: &mut Context<Self>) {
        self.clear_confirm_worklist_id = None;
        if self.is_worklist_watched(id) {
            self.push_watched_locked_toast(cx);
            return;
        }
        self.worklist_error = None;
        let params = WorklistIdOnlyParams { worklist_id: id };
        self.spawn_worklist_write(
            cx,
            move |app| app.clear_worklist(&params),
            move |state, _, rev, cx| {
                state.worklist_error = None;
                let cleared_active = state.active_worklist_id == Some(id);
                if cleared_active {
                    state.clear_selection_internal(cx);
                    state.clear_tracks_cache();
                }
                state.finish_background_write(rev, cleared_active, cx);
            },
            |state, err, cx| state.show_worklist_error(err.code, cx),
        );
        cx.notify();
    }

    pub fn cancel_clear_worklist(&mut self, cx: &mut Context<Self>) {
        if self.clear_confirm_worklist_id.take().is_some() {
            cx.notify();
        }
    }

    pub fn delete_worklist(&mut self, id: i64, cx: &mut Context<Self>) {
        self.worklist_actions_menu = None;
        if self.column_settings_worklist_id == Some(id) {
            self.column_settings_worklist_id = None;
        }
        if self.worklists.len() <= 1 {
            let locale = self.host.services().locale(cx);
            self.host.services().push_toast(
                t(locale, "shell.worklists.lastListDisabled").to_owned(),
                ToastTone::Warn,
                cx,
            );
            return;
        }
        let fallback_id = self
            .worklists
            .iter()
            .position(|w| w.id == id)
            .and_then(|idx| {
                idx.checked_sub(1)
                    .and_then(|prev| self.worklists.get(prev))
                    .or_else(|| self.worklists.get(idx + 1))
                    .filter(|w| w.id != id)
                    .map(|w| w.id)
            })
            .or_else(|| self.worklists.iter().find(|w| w.id != id).map(|w| w.id));

        self.worklist_error = None;
        let params = WorklistIdOnlyParams { worklist_id: id };
        self.spawn_worklist_write(
            cx,
            move |app| app.delete_worklist(&params),
            move |state, _, rev, cx| {
                state.worklist_error = None;
                let was_active = state.active_worklist_id == Some(id);
                if was_active {
                    let next = fallback_id
                        .filter(|fid| state.is_valid_worklist_id(*fid))
                        .or_else(|| state.worklists.first().map(|w| w.id));
                    state.reset_active_worklist_view(next, cx);
                }
                state.finish_background_write(rev, was_active, cx);
            },
            |state, err, cx| state.show_worklist_error(err.code, cx),
        );
    }

    pub fn reorder_worklists(&mut self, ordered_ids: Vec<i64>, cx: &mut Context<Self>) {
        let previous = self.worklists.clone();
        let rank = |id: i64| {
            ordered_ids
                .iter()
                .position(|ordered| *ordered == id)
                .unwrap_or(ordered_ids.len())
        };
        self.worklists.sort_by_key(|worklist| rank(worklist.id));
        cx.notify();

        let params = ReorderWorklistsParams { ordered_ids };
        let app = self.app.clone();
        let task = cx.background_spawn(async move {
            let worklists = app.reorder_worklists(&params)?;
            let rev = app.library_session().current_write_revision();
            Ok::<_, RpcErrorPayload>((worklists, rev))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| match result {
                Ok((worklists, rev)) => {
                    state.worklist_error = None;
                    state.worklists = worklists;
                    state.finish_background_write(rev, false, cx);
                }
                Err(err) => {
                    state.worklists = previous;
                    state
                        .host
                        .services()
                        .push_toast(err.message, ToastTone::Err, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn add_tracks_to_worklist_with_toast(
        &mut self,
        worklist_id: i64,
        track_ids: Vec<i64>,
        toast: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if track_ids.is_empty() {
            return;
        }
        if self.is_worklist_watched(worklist_id) {
            self.push_watched_locked_toast(cx);
            return;
        }
        let params = WorklistTracksParams {
            worklist_id,
            track_ids,
        };
        self.spawn_worklist_write(
            cx,
            move |app| app.add_tracks(&params),
            move |state, _, rev, cx| {
                if let Some(msg) = toast {
                    state.host.services().push_toast(msg, ToastTone::Ok, cx);
                }
                let force = state.active_worklist_id == Some(worklist_id);
                state.finish_background_write(rev, force, cx);
            },
            Self::push_err_toast,
        );
    }

    pub fn add_tracks_to_new_worklist(
        &mut self,
        track_ids: Vec<i64>,
        switch_to: bool,
        cx: &mut Context<Self>,
    ) {
        let name = self.next_worklist_name(cx);
        self.spawn_worklist_write(
            cx,
            move |app| {
                let created = app.create_worklist(&CreateWorklistParams {
                    name,
                    insert_at: None,
                    watched_root_path: None,
                    column_preset_id: None,
                })?;
                if !track_ids.is_empty() {
                    app.add_tracks(&WorklistTracksParams {
                        worklist_id: created.id,
                        track_ids,
                    })?;
                }
                Ok(created)
            },
            move |state, created, rev, cx| {
                state.worklist_error = None;
                if switch_to {
                    state.reset_active_worklist_view(Some(created.id), cx);
                }
                state.finish_background_write(rev, switch_to, cx);
            },
            Self::push_err_toast,
        );
    }

    pub fn move_tracks_between_worklists_with_toast(
        &mut self,
        from_worklist_id: i64,
        to_worklist_id: i64,
        track_ids: Vec<i64>,
        toast: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if track_ids.is_empty() || from_worklist_id == to_worklist_id {
            return;
        }
        if self.is_worklist_watched(from_worklist_id) || self.is_worklist_watched(to_worklist_id) {
            self.push_watched_locked_toast(cx);
            return;
        }
        let params = MoveTracksParams {
            from_worklist_id,
            to_worklist_id,
            track_ids,
        };
        self.spawn_worklist_write(
            cx,
            move |app| app.move_tracks(&params),
            move |state, _, rev, cx| {
                if let Some(msg) = toast {
                    state.host.services().push_toast(msg, ToastTone::Ok, cx);
                }
                let force = matches!(
                    state.active_worklist_id,
                    Some(active) if active == from_worklist_id || active == to_worklist_id
                );
                state.finish_background_write(rev, force, cx);
            },
            Self::push_err_toast,
        );
    }

    pub fn remove_tracks_from_active_worklist(
        &mut self,
        track_ids: Vec<i64>,
        cx: &mut Context<Self>,
    ) {
        let Some(worklist_id) = self.active_worklist_id else {
            return;
        };
        if track_ids.is_empty() {
            return;
        }
        if self.is_worklist_watched(worklist_id) {
            self.push_watched_locked_toast(cx);
            return;
        }
        self.clear_selection_internal(cx);
        let params = WorklistTracksParams {
            worklist_id,
            track_ids,
        };
        let locale = self.host.services().locale(cx);
        self.spawn_worklist_write(
            cx,
            move |app| app.remove_tracks(&params),
            move |state, _, rev, cx| {
                state.host.services().push_toast(
                    t(locale, "library.bulk.removedFromList").to_owned(),
                    ToastTone::Ok,
                    cx,
                );
                let force = state.active_worklist_id == Some(worklist_id);
                state.finish_background_write(rev, force, cx);
            },
            move |state, _, cx| {
                state.host.services().push_toast(
                    t(locale, "shell.worklists.error.generic").to_owned(),
                    ToastTone::Err,
                    cx,
                );
            },
        );
    }

    fn show_worklist_error(&mut self, code: RpcErrorCode, cx: &mut Context<Self>) {
        let locale = self.host.services().locale(cx);
        let key = match code {
            RpcErrorCode::Busy | RpcErrorCode::Conflict => "shell.worklists.error.busy",
            RpcErrorCode::InvalidArgument => "shell.worklists.error.invalid",
            RpcErrorCode::NotFound => "shell.worklists.error.notFound",
            _ => "shell.worklists.error.generic",
        };
        let message = t(locale, key).to_owned();
        self.worklist_error = Some(message.clone());
        self.host.services().push_toast(message, ToastTone::Err, cx);
        cx.notify();
    }
}
