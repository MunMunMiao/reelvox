//! Worklist selection, CRUD, track membership, and the worklist actions menu.
//!
//! Every worklist write runs off the GPUI thread through [`WorkbenchState::spawn_library_write`]
//! (decision 21): it reloads once, and its own `LibraryChanged` is drained afterwards. Writes
//! that change the worklist list read it back in the same background call. Test fixtures use
//! the `_now` variants, which run the same write and completion on the calling thread.

use super::*;

/// A worklist write's result with the worklist list read back after it (`None` if that read
/// failed; the completion re-reads it then).
type WorklistWrite<T> = Result<(T, Option<Vec<WorklistSummary>>), rv_core::RpcErrorPayload>;

fn with_worklists<T>(
    app: &AppService,
    write: Result<T, rv_core::RpcErrorPayload>,
) -> WorklistWrite<T> {
    let value = write?;
    Ok((value, app.list_worklists().ok()))
}

impl WorkbenchState {
    pub fn worklists(&self) -> &[WorklistSummary] {
        &self.worklists
    }

    pub fn active_worklist_id(&self) -> Option<i64> {
        self.workspace
            .active_worklist_id
            .or_else(|| self.worklists.first().map(|worklist| worklist.id))
    }

    pub(super) fn sync_plugin_worklists(&self, cx: &mut Context<Self>) {
        let snapshot = &self.plugin_services.worklists;
        let active = self.active_worklist_id();
        let (previous_active, previous_lists) = snapshot.read(cx);
        if *previous_active != active || *previous_lists != self.worklists {
            snapshot.update(cx, |snapshot, cx| {
                snapshot.0 = active;
                snapshot.1.clone_from(&self.worklists);
                cx.notify();
            });
        }
    }

    pub fn active_worklist(&self) -> Option<&WorklistSummary> {
        let id = self.active_worklist_id()?;
        self.worklists.iter().find(|worklist| worklist.id == id)
    }

    #[cfg(test)]
    pub(crate) fn request_worklist_rename(&mut self, worklist_id: i64, cx: &mut Context<Self>) {
        self.select_worklist(worklist_id, cx);
        self.plugin_services.emit(
            rv_plugin_api::HostEvent::MenuAction(rv_core::MenuAction::WorklistRename),
            cx,
        );
        cx.notify();
    }

    pub fn last_edit_batch_id(&self) -> Option<i64> {
        self.last_edit_batch_id
    }

    pub fn set_last_edit_batch_id(&mut self, batch_id: Option<i64>, cx: &mut Context<Self>) {
        if self.last_edit_batch_id == batch_id {
            return;
        }
        self.last_edit_batch_id = batch_id;
        self.plugin_services.snapshot.update(cx, |snapshot, _| {
            snapshot.last_edit_batch_id = batch_id;
        });
        cx.notify();
    }

    pub fn select_worklist(&mut self, worklist_id: i64, cx: &mut Context<Self>) {
        if self.switch_worklist(worklist_id, cx) {
            self.reload_tracks(cx);
        }
    }

    fn switch_worklist(&mut self, worklist_id: i64, cx: &mut Context<Self>) -> bool {
        let was_watched = self
            .active_worklist()
            .is_some_and(WorklistSummary::is_watched_folder);
        let previous = self.active_worklist_id();
        if !self.worklists.iter().any(|list| list.id == worklist_id) {
            self.reload_worklists(cx);
        }
        if previous == Some(worklist_id)
            || !self.worklists.iter().any(|list| list.id == worklist_id)
        {
            return false;
        }
        self.workspace.active_worklist_id = Some(worklist_id);
        self.query.worklist_id = Some(worklist_id);
        self.query.offset = Some(0);
        let pending_locate = self.pending_locate_track_id;
        self.reset_track_selection();
        self.sync_selection_slice(cx);
        self.pending_locate_track_id = pending_locate;
        self.publish_workspace(cx);
        let now_watched = self
            .active_worklist()
            .is_some_and(WorklistSummary::is_watched_folder);
        if was_watched != now_watched {
            self.reapply_appearance(cx);
        }
        true
    }

    /// Creates a worklist off the GPUI thread and switches to it once it exists.
    pub fn create_worklist(
        &mut self,
        name: Option<String>,
        insert_at: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let op = self.create_worklist_op(name, insert_at);
        self.spawn_library_write(op, Self::finish_create_worklist, cx);
    }

    /// Opens a native folder chooser (or the headless chooser dialog in tests) to create a
    /// watched-folder playlist mirrored to a directory on disk.
    pub fn open_watched_folder_dialog(&mut self, cx: &mut Context<Self>) {
        if self.is_welcome_active() {
            return;
        }
        if !self.native_dialogs {
            self.open_import_dialog(ImportDialogMode::WatchedFolder, cx);
            return;
        }
        self.spawn_app_task(
            cx,
            async move {
                tokio::task::spawn_blocking(|| {
                    rfd::FileDialog::new()
                        .pick_folder()
                        .map(|path| path.to_string_lossy().into_owned())
                })
                .await
                .ok()
                .flatten()
            },
            |state, chosen, cx| {
                if let Some(root_path) = chosen {
                    state.create_watched_worklist_from_path(root_path, cx);
                }
            },
        );
    }

    /// Creates a watched-folder playlist bound to `root_path` and switches to it.
    pub fn create_watched_worklist_from_path(&mut self, root_path: String, cx: &mut Context<Self>) {
        let trimmed = root_path.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        let derived_name = std::path::Path::new(&trimmed)
            .file_name()
            .and_then(|os| os.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.next_worklist_name());
        let app = Arc::clone(&self.app);
        self.spawn_app_task(
            cx,
            async move {
                let created = app
                    .create_watched_worklist(derived_name, trimmed, None)
                    .await?;
                Ok::<_, rv_core::RpcErrorPayload>((created, app.list_worklists().ok()))
            },
            |state, result, cx| {
                if state.finish_create_worklist(result, cx) {
                    state.reload_after_write(cx);
                }
            },
        );
    }

    /// Test fixtures: [`Self::create_worklist`] completed on the calling thread.
    #[cfg(any(test, feature = "test-support"))]
    pub fn create_worklist_now(
        &mut self,
        name: Option<String>,
        insert_at: Option<i64>,
        cx: &mut Context<Self>,
    ) -> Option<WorklistSummary> {
        let op = self.create_worklist_op(name, insert_at);
        self.run_library_write_now(op, Self::finish_create_worklist, cx)
            .ok()
            .map(|(created, _)| created)
    }

    fn create_worklist_op(
        &self,
        name: Option<String>,
        insert_at: Option<i64>,
    ) -> impl FnOnce(&AppService) -> WorklistWrite<WorklistSummary> + Send + 'static {
        let params = rv_core::CreateWorklistParams {
            name: name.unwrap_or_else(|| self.next_worklist_name()),
            insert_at,
            watched_root_path: None,
            column_preset_id: None,
        };
        move |app| with_worklists(app, app.create_worklist(&params))
    }

    fn finish_create_worklist(
        &mut self,
        result: WorklistWrite<WorklistSummary>,
        cx: &mut Context<Self>,
    ) -> bool {
        match result {
            Ok((created, worklists)) => {
                self.install_written_worklists(worklists, cx);
                self.switch_worklist(created.id, cx)
            }
            Err(error) => {
                self.show_worklist_error(error.code, cx);
                false
            }
        }
    }

    /// Installs the worklist list a write read back with itself (or re-reads it if that failed).
    fn install_written_worklists(
        &mut self,
        worklists: Option<Vec<WorklistSummary>>,
        cx: &mut Context<Self>,
    ) {
        match worklists {
            Some(worklists) => self.install_worklists(worklists, cx),
            None => self.reload_worklists(cx),
        }
    }

    fn next_worklist_name(&self) -> String {
        let existing = self
            .worklists
            .iter()
            .map(|worklist| worklist.name.trim())
            .collect::<HashSet<_>>();
        let base = self.t("shell.worklists.defaultName");
        if !existing.contains(base.trim()) {
            return base;
        }
        let mut counter = 2u32;
        loop {
            let count = counter.to_string();
            let candidate = rv_i18n::t_args(
                self.locale(),
                "shell.worklists.defaultNameNumbered",
                &[("count", count.as_str())],
            );
            if !existing.contains(candidate.trim()) || counter == u32::MAX {
                return candidate;
            }
            counter += 1;
        }
    }

    /// Renames a worklist off the GPUI thread.
    pub fn rename_worklist(&mut self, worklist_id: i64, name: String, cx: &mut Context<Self>) {
        if let Some(op) = self.rename_worklist_op(worklist_id, name) {
            self.spawn_library_write(op, Self::finish_rename_worklist(worklist_id), cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn rename_worklist_now(
        &mut self,
        worklist_id: i64,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(op) = self.rename_worklist_op(worklist_id, name) {
            let _ = self.run_library_write_now(op, Self::finish_rename_worklist(worklist_id), cx);
        }
    }

    fn rename_worklist_op(
        &mut self,
        worklist_id: i64,
        name: String,
    ) -> Option<impl FnOnce(&AppService) -> WorklistWrite<()> + Send + 'static> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return None;
        }
        let params = rv_core::RenameWorklistParams { worklist_id, name };
        Some(move |app: &AppService| with_worklists(app, app.rename_worklist(&params).map(drop)))
    }

    fn finish_rename_worklist(
        worklist_id: i64,
    ) -> impl FnOnce(&mut Self, WorklistWrite<()>, &mut Context<Self>) -> bool + 'static {
        move |state, result, cx| match result {
            Ok(((), worklists)) => {
                state.install_written_worklists(worklists, cx);
                state.switch_worklist(worklist_id, cx)
            }
            Err(error) => {
                state.show_worklist_error(error.code, cx);
                false
            }
        }
    }

    /// Duplicates a worklist off the GPUI thread and switches to the copy.
    pub fn duplicate_worklist(&mut self, worklist_id: i64, name: String, cx: &mut Context<Self>) {
        let params = rv_core::DuplicateWorklistParams { worklist_id, name };
        self.spawn_library_write(
            move |app| with_worklists(app, app.duplicate_worklist(&params)),
            Self::finish_create_worklist,
            cx,
        );
    }

    /// Deletes a worklist off the GPUI thread; the last one cannot be deleted. Deleting the
    /// active worklist shows the first remaining one (before the default list).
    pub fn delete_worklist(&mut self, worklist_id: i64, cx: &mut Context<Self>) {
        if self.prepare_worklist_delete(worklist_id, cx) {
            self.spawn_library_write(
                Self::delete_worklist_op(worklist_id),
                Self::finish_delete_worklist(worklist_id),
                cx,
            );
        }
    }

    #[cfg(test)]
    pub(crate) fn delete_worklist_now(&mut self, worklist_id: i64, cx: &mut Context<Self>) {
        if self.prepare_worklist_delete(worklist_id, cx) {
            let _ = self.run_library_write_now(
                Self::delete_worklist_op(worklist_id),
                Self::finish_delete_worklist(worklist_id),
                cx,
            );
        }
    }

    /// Whether `worklist_id` may be deleted; records the fallback if it is the active one.
    fn prepare_worklist_delete(&mut self, worklist_id: i64, cx: &mut Context<Self>) -> bool {
        if self.worklists.len() <= 1 {
            self.push_toast(
                self.t("shell.worklists.lastListDisabled").to_owned(),
                ToastTone::Warn,
                cx,
            );
            return false;
        }
        self.delete_fallback = (self.active_worklist_id() == Some(worklist_id))
            .then(|| {
                self.worklists
                    .iter()
                    .find(|item| item.id != worklist_id)
                    .map(|item| (worklist_id, item.id))
            })
            .flatten();
        true
    }

    fn delete_worklist_op(
        worklist_id: i64,
    ) -> impl FnOnce(&AppService) -> WorklistWrite<()> + Send + 'static {
        let params = rv_core::WorklistIdOnlyParams { worklist_id };
        move |app| with_worklists(app, app.delete_worklist(&params).map(drop))
    }

    fn finish_delete_worklist(
        worklist_id: i64,
    ) -> impl FnOnce(&mut Self, WorklistWrite<()>, &mut Context<Self>) -> bool + 'static {
        move |state, result, cx| {
            let fallback = state
                .delete_fallback
                .take_if(|(deleted, _)| *deleted == worklist_id)
                .map(|(_, fallback)| fallback);
            match result {
                Ok(((), worklists)) => {
                    let query = state.query.worklist_id;
                    // Still on the deleted list, or already handed over by a drained change.
                    let hand_over = fallback.filter(|fallback| {
                        matches!(state.active_worklist_id(), Some(id) if id == worklist_id || id == *fallback)
                    });
                    if let Some(fallback) = hand_over {
                        state.workspace.active_worklist_id = Some(fallback);
                    }
                    state.install_written_worklists(worklists, cx);
                    if hand_over.is_some() {
                        state.publish_workspace(cx);
                    }
                    state.query.worklist_id != query
                }
                Err(error) => {
                    state.push_toast(error.to_string(), ToastTone::Err, cx);
                    false
                }
            }
        }
    }

    /// Removes every track from a worklist off the GPUI thread. The table empties at once;
    /// the write's own change reloads it.
    pub fn clear_worklist(&mut self, worklist_id: i64, cx: &mut Context<Self>) {
        let params = rv_core::WorklistIdOnlyParams { worklist_id };
        self.spawn_library_write(
            move |app| app.clear_worklist(&params),
            Self::finish_clear_worklist(worklist_id),
            cx,
        );
        cx.notify();
    }

    fn finish_clear_worklist<T>(
        worklist_id: i64,
    ) -> impl FnOnce(&mut Self, Result<T, rv_core::RpcErrorPayload>, &mut Context<Self>) -> bool + 'static
    {
        move |state, result, cx| match result {
            Ok(_) => {
                state.reset_track_selection();
                if let Some(locate) = state.locate_request.take() {
                    state.plugin_services.emit(
                        rv_plugin_api::HostEvent::LocateFailed {
                            track_id: locate.id,
                        },
                        cx,
                    );
                }
                state.clear_tracks_page_state(cx);
                state.tracks_worklist_id = Some(worklist_id);
                state.switch_worklist(worklist_id, cx);
                true
            }
            Err(error) => {
                state.show_worklist_error(error.code, cx);
                false
            }
        }
    }

    fn show_worklist_error(&mut self, code: rv_core::RpcErrorCode, cx: &mut Context<Self>) {
        let key = match code {
            rv_core::RpcErrorCode::Busy | rv_core::RpcErrorCode::Conflict => {
                "shell.worklists.error.busy"
            }
            rv_core::RpcErrorCode::InvalidArgument => "shell.worklists.error.invalid",
            rv_core::RpcErrorCode::NotFound => "shell.worklists.error.notFound",
            _ => "shell.worklists.error.generic",
        };
        self.push_toast(self.t(key), ToastTone::Err, cx);
    }

    /// Reorders the worklist tabs: shown at once, written off the GPUI thread, and put back
    /// if the write fails.
    pub fn reorder_worklists(&mut self, ordered_ids: Vec<i64>, cx: &mut Context<Self>) {
        let previous = self.show_worklist_order(&ordered_ids, cx);
        let params = rv_core::ReorderWorklistsParams { ordered_ids };
        self.spawn_library_write(
            move |app| app.reorder_worklists(&params),
            Self::finish_reorder_worklists(previous),
            cx,
        );
    }

    #[cfg(test)]
    pub(crate) fn reorder_worklists_now(&mut self, ordered_ids: Vec<i64>, cx: &mut Context<Self>) {
        let previous = self.show_worklist_order(&ordered_ids, cx);
        let params = rv_core::ReorderWorklistsParams { ordered_ids };
        let _ = self.run_library_write_now(
            move |app| app.reorder_worklists(&params),
            Self::finish_reorder_worklists(previous),
            cx,
        );
    }

    /// Orders the local list by `ordered_ids` (unlisted worklists keep their relative order
    /// after them) and returns the previous list.
    fn show_worklist_order(
        &mut self,
        ordered_ids: &[i64],
        cx: &mut Context<Self>,
    ) -> Vec<WorklistSummary> {
        let previous = self.worklists.clone();
        let rank = |id: i64| {
            ordered_ids
                .iter()
                .position(|ordered| *ordered == id)
                .unwrap_or(ordered_ids.len())
        };
        self.worklists.sort_by_key(|worklist| rank(worklist.id));
        self.sync_plugin_worklists(cx);
        cx.notify();
        previous
    }

    fn finish_reorder_worklists(
        previous: Vec<WorklistSummary>,
    ) -> impl FnOnce(
        &mut Self,
        Result<Vec<WorklistSummary>, rv_core::RpcErrorPayload>,
        &mut Context<Self>,
    ) -> bool
    + 'static {
        move |state, result, cx| {
            match result {
                Ok(worklists) => state.worklists = worklists,
                Err(error) => {
                    state.worklists = previous;
                    state.push_toast(error.to_string(), ToastTone::Err, cx);
                }
            }
            state.sync_plugin_worklists(cx);
            false
        }
    }

    /// Removes a library root off the GPUI thread; its change reloads the library once.
    pub fn remove_root(&mut self, path: String, cx: &mut Context<Self>) {
        self.spawn_library_write(
            move |app| app.remove_root(&rv_core::PathParams { path }),
            |state, result, cx| {
                if let Err(error) = result {
                    state.push_toast(error.to_string(), ToastTone::Err, cx);
                }
                false
            },
            cx,
        );
    }

    /// Adds `track_ids` to `worklist_id` off the GPUI thread. Returns whether a write started.
    pub fn add_tracks_to_worklist(
        &mut self,
        worklist_id: i64,
        track_ids: Vec<i64>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.add_tracks_to_worklist_with_toast(worklist_id, track_ids, None, cx)
    }

    /// Test seeding: adds synchronously and handles the change event before returning.
    #[cfg(any(test, feature = "test-support"))]
    pub fn add_tracks_to_worklist_now(
        &mut self,
        worklist_id: i64,
        track_ids: Vec<i64>,
        cx: &mut Context<Self>,
    ) -> bool {
        if track_ids.is_empty() {
            return false;
        }
        match self.app.add_tracks(&WorklistTracksParams {
            worklist_id,
            track_ids,
        }) {
            Ok(_) => {
                self.drain_events(cx);
                true
            }
            Err(error) => {
                self.push_toast(error.to_string(), ToastTone::Err, cx);
                false
            }
        }
    }

    fn toast_write_completion<T: Send + 'static, E: std::fmt::Display + Send + 'static>(
        success: Option<String>,
    ) -> impl FnOnce(&mut Self, Result<T, E>, &mut Context<Self>) -> bool + 'static {
        move |state, result, cx| {
            match result {
                Ok(_) => {
                    if let Some(message) = success {
                        state.push_toast(message, ToastTone::Ok, cx);
                    }
                }
                Err(error) => state.push_toast(error.to_string(), ToastTone::Err, cx),
            }
            false
        }
    }

    /// [`Self::add_tracks_to_worklist`], showing `success` once the write lands.
    pub fn add_tracks_to_worklist_with_toast(
        &mut self,
        worklist_id: i64,
        track_ids: Vec<i64>,
        success: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if track_ids.is_empty() {
            return false;
        }
        let params = WorklistTracksParams {
            worklist_id,
            track_ids,
        };
        self.spawn_library_write(
            move |app| app.add_tracks(&params),
            Self::toast_write_completion(success),
            cx,
        );
        true
    }

    /// Moves `track_ids` between worklists off the GPUI thread. Returns whether a write started.
    pub fn move_tracks_between_worklists(
        &mut self,
        from_worklist_id: i64,
        to_worklist_id: i64,
        track_ids: Vec<i64>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.move_tracks_between_worklists_with_toast(
            from_worklist_id,
            to_worklist_id,
            track_ids,
            None,
            cx,
        )
    }

    /// [`Self::move_tracks_between_worklists`], showing `success` once the write lands.
    pub fn move_tracks_between_worklists_with_toast(
        &mut self,
        from_worklist_id: i64,
        to_worklist_id: i64,
        track_ids: Vec<i64>,
        success: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if from_worklist_id == to_worklist_id || track_ids.is_empty() {
            return false;
        }
        let params = rv_core::MoveTracksParams {
            from_worklist_id,
            to_worklist_id,
            track_ids,
        };
        self.spawn_library_write(
            move |app| app.move_tracks(&params),
            Self::toast_write_completion(success),
            cx,
        );
        true
    }

    /// Removes `track_ids` from `worklist_id`. The selection clears immediately; the write and
    /// the single reload it triggers run off the GPUI thread.
    pub fn remove_tracks_from_worklist(
        &mut self,
        worklist_id: i64,
        track_ids: Vec<i64>,
        cx: &mut Context<Self>,
    ) {
        if track_ids.is_empty() {
            return;
        }
        let pending_locate = self.pending_locate_track_id;
        self.reset_track_selection();
        self.pending_locate_track_id = pending_locate;
        self.sync_selection_slice(cx);
        let params = WorklistTracksParams {
            worklist_id,
            track_ids,
        };
        self.spawn_library_write(
            move |app| app.remove_tracks(&params),
            |state, result, cx| {
                match result {
                    Ok(_) => {
                        state.push_toast(state.t("library.bulk.removedFromList"), ToastTone::Ok, cx)
                    }
                    Err(_) => state.push_toast(
                        state.t("shell.worklists.error.generic"),
                        ToastTone::Err,
                        cx,
                    ),
                }
                false
            },
            cx,
        );
    }

    /// Replaces the manual order of `worklist_id` with `ordered_track_ids`, which must list
    /// every current member exactly once (`Conflict` otherwise, and nothing is written).
    pub fn reorder_worklist_tracks(
        &mut self,
        worklist_id: i64,
        ordered_track_ids: Vec<i64>,
        cx: &mut Context<Self>,
    ) {
        let params = rv_core::ReorderWorklistParams {
            worklist_id,
            reorder: rv_core::WorklistReorder::Exact { ordered_track_ids },
        };
        self.spawn_library_write(
            move |app| app.reorder_worklist_blocking(&params),
            |state, result, cx| {
                if let Err(error) = result {
                    state.push_toast(error.to_string(), ToastTone::Err, cx);
                }
                false
            },
            cx,
        );
    }
}
