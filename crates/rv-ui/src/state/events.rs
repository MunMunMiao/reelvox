//! Backend-event and audio-watch bridges into GPUI, plus the revisions they bump.

use super::*;
use gpui_kit::App;
use rv_plugin_api::HostEvent;

/// Library effects of one drained batch of backend events, applied once at the end.
#[derive(Default)]
pub(super) struct LibraryEventBatch {
    pub(super) changed: bool,
    pub(super) refresh_queue: bool,
    pub(super) check_queue_worklist: bool,
}

impl WorkbenchState {
    /// Subscribe to backend events and the audio watch channel.
    pub fn start_bridges(&mut self, cx: &mut Context<Self>) {
        if self.bridges_started {
            return;
        }
        self.bridges_started = true;
        self.spawn_event_bridge(cx);
        self.spawn_player_bridge(cx);
        Self::start_tab_maintenance(cx);
        self.drain_events(cx);
        self.refresh_playback_snapshot(cx);
        self.sync_quit_guard(cx);
    }

    fn spawn_event_bridge(&self, cx: &mut Context<Self>) {
        let mut events = self.app.subscribe_events();
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        self.tokio.spawn(async move {
            while let Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) = events.recv().await {
                if tx.unbounded_send(()).is_err() {
                    break;
                }
            }
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            while rx.next().await.is_some() {
                // The second subscription wakes GPUI. Both paths consume the same event stream.
                let _ = this.update(cx, |state, cx| state.drain_events(cx));
            }
        })
        .detach();
    }

    fn spawn_player_bridge(&self, cx: &mut Context<Self>) {
        let mut watch = self.app.playback().subscribe();
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        self.tokio.spawn(async move {
            loop {
                if watch.changed().await.is_err() {
                    break;
                }
                if tx.unbounded_send(()).is_err() {
                    break;
                }
            }
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            while rx.next().await.is_some() {
                let _ = this.update(cx, |state, cx| {
                    state.refresh_playback_snapshot(cx);
                });
            }
        })
        .detach();
    }

    /// Run `future` on the Tokio runtime and deliver `T` back on the GPUI thread.
    pub fn spawn_app_task<T, F, C>(&self, cx: &mut Context<Self>, future: F, then: C)
    where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
        C: FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    {
        let (tx, rx) = futures::channel::oneshot::channel();
        self.tokio.spawn(async move {
            let value = future.await;
            let _ = tx.send(value);
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            if let Ok(value) = rx.await {
                let _ = this.update(cx, |state, cx| then(state, value, cx));
            }
        })
        .detach();
    }

    pub(crate) fn drain_pending_events(&mut self, cx: &mut Context<Self>) {
        self.drain_events(cx);
    }

    /// Handles every queued backend event. Library changes in the batch are coalesced into
    /// one playback-queue refresh and one reload. Returns whether a reload was issued.
    pub(super) fn drain_events(&mut self, cx: &mut Context<Self>) -> bool {
        if self.draining_events {
            return false;
        }
        self.draining_events = true;
        let mut batch = LibraryEventBatch::default();
        loop {
            match self.sync_events.try_recv() {
                Ok(event) => self.handle_backend_event(event, &mut batch, cx),
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    // Missed events may have been library changes.
                    batch.changed = true;
                    batch.refresh_queue = true;
                }
                Err(_) => break,
            }
        }
        self.draining_events = false;
        self.finish_library_events(batch, cx)
    }

    fn finish_library_events(&mut self, batch: LibraryEventBatch, cx: &mut Context<Self>) -> bool {
        if batch.check_queue_worklist {
            self.queue_worklist_check = true;
        }
        if batch.changed {
            self.reload_library(cx);
        }
        batch.changed
    }

    /// Runs a library write on the background executor and applies `then` on the GPUI thread.
    ///
    /// The write's own `LibraryChanged` is queued on `sync_events` before `op` returns, so
    /// the drain after `then` consumes that echo and issues the single reload for the change;
    /// the bridge wake that follows finds the queue empty (and if the bridge drained first, the
    /// drain here finds nothing and issues none). `then` must not reload: it returns whether it
    /// changed the query, which forces a reload only when the drain issued none.
    pub(super) fn spawn_library_write<T: Send + 'static>(
        &mut self,
        op: impl FnOnce(&AppService) -> Result<T, rv_core::RpcErrorPayload> + Send + 'static,
        then: impl FnOnce(&mut Self, Result<T, rv_core::RpcErrorPayload>, &mut Context<Self>) -> bool
        + 'static,
        cx: &mut Context<Self>,
    ) {
        let app = Arc::clone(&self.app);
        self.library_writes_in_flight += 1;
        let task = cx.background_spawn(async move { op(&app) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let result = task.await;
            let _ = this.update(cx, |state, cx| {
                state.library_writes_in_flight -= 1;
                state.complete_library_write(result, then, cx);
            });
        })
        .detach();
    }

    fn complete_library_write<T>(
        &mut self,
        result: Result<T, rv_core::RpcErrorPayload>,
        then: impl FnOnce(&mut Self, Result<T, rv_core::RpcErrorPayload>, &mut Context<Self>) -> bool,
        cx: &mut Context<Self>,
    ) {
        // `then` may itself drain (publishing the workspace does), consuming the echo; the
        // reload that drain issued is the write's one reload.
        let revision = self.library_revision;
        let query_changed = then(self, result, cx);
        if !self.drain_events(cx) && query_changed && self.library_revision == revision {
            self.reload_tracks(cx);
        }
        cx.notify();
    }

    /// Test fixtures: runs `op` and its completion exactly as [`Self::spawn_library_write`]
    /// does, but on the calling thread, and returns a copy of the write's result.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn run_library_write_now<T: Clone>(
        &mut self,
        op: impl FnOnce(&AppService) -> Result<T, rv_core::RpcErrorPayload>,
        then: impl FnOnce(&mut Self, Result<T, rv_core::RpcErrorPayload>, &mut Context<Self>) -> bool,
        cx: &mut Context<Self>,
    ) -> Result<T, rv_core::RpcErrorPayload> {
        let result = op(&self.app);
        let copy = result.clone();
        self.complete_library_write(result, then, cx);
        copy
    }

    /// Call once a library write that emits `LibraryChanged` has completed. Its event is
    /// already queued, so draining handles it and issues the single reload for the change. If
    /// the bridge drained it first, that reload was already issued and nothing more happens.
    pub fn reload_after_write(&mut self, cx: &mut Context<Self>) {
        self.drain_events(cx);
    }

    /// Library writes started by this window that have not completed yet.
    pub fn library_writes_in_flight(&self) -> usize {
        self.library_writes_in_flight
    }

    fn handle_backend_event(
        &mut self,
        event: BackendEvent,
        batch: &mut LibraryEventBatch,
        cx: &mut Context<Self>,
    ) {
        self.backend_event_revision = self.backend_event_revision.wrapping_add(1);
        match &event {
            BackendEvent::LibraryChanged(payload) => {
                // Worklist membership/ordering mutations never alter embedded artwork; keeping the
                // cover cache warm avoids full-table thumbnail re-decodes when managing worklists.
                if payload.reason != rv_core::LibraryChangeReason::Worklists {
                    if payload.track_ids.is_empty() {
                        self.covers.clear();
                    } else {
                        self.covers.retain_not_in(&payload.track_ids);
                    }
                    if self.image_viewer.open {
                        self.viewer_decode_requested = false;
                    }
                }
                if !matches!(
                    payload.reason,
                    rv_core::LibraryChangeReason::Worklists | rv_core::LibraryChangeReason::Remove
                ) {
                    self.library_content_revision = self.library_content_revision.wrapping_add(1);
                }
                let _ = batch;
                batch.changed = true;
            }
            BackendEvent::TranscodeQueueChanged(_) => {
                self.transcode_jobs = self.app.transcode_jobs_snapshot();
                self.sync_quit_guard(cx);
                self.plugin_services
                    .emit(HostEvent::TranscodeQueueChanged, cx);
            }
            BackendEvent::ForensicsQueueChanged(_) => {
                self.sync_quit_guard(cx);
                self.plugin_services
                    .emit(HostEvent::ForensicsQueueChanged, cx);
            }
            BackendEvent::SettingsChanged(payload) => {
                if payload.keys.contains(&rv_core::SettingsKey::Playback) {
                    self.plugin_services.emit(HostEvent::DspSettingsChanged, cx);
                }
                self.on_settings_changed(payload, cx);
            }
            BackendEvent::WorkspaceChanged(payload) => {
                self.apply_remote_workspace(
                    payload.workspace.clone(),
                    &payload.sender_window_id,
                    cx,
                );
            }
            BackendEvent::QuitRequested(payload) => {
                self.handle_quit_requested_from_shell(payload.request_id.clone(), cx);
            }
            BackendEvent::AgentStatus(payload) => {
                self.active_ai_runs = payload.active_streams;
                self.sync_quit_guard(cx);
                self.plugin_services.emit(
                    HostEvent::AgentStatus {
                        running_conversation_ids: payload.running_conversation_ids.clone(),
                    },
                    cx,
                );
            }
            BackendEvent::MenuAction(payload) => {
                let action = payload.action;
                #[cfg(any(test, feature = "test-support"))]
                {
                    self.last_backend_event = Some(event);
                }
                self.apply_menu_action(action, cx);
                return;
            }
            BackendEvent::ImageViewerShow(payload) => {
                self.show_image_viewer(
                    OpenImageViewerInput {
                        src: payload.src.clone(),
                        title: payload.title.clone(),
                        subtitle: payload.subtitle.clone(),
                        locale: payload.locale,
                    },
                    None,
                    cx,
                );
            }
            BackendEvent::ImageViewerHide(_) => {
                self.hide_image_viewer(cx);
            }
            BackendEvent::WindowsLocateTrack(payload) => {
                self.locate_track(payload.track_id, payload.worklist_id, cx);
            }
            BackendEvent::McpStatus(_) => {
                self.plugin_services.emit(HostEvent::AiCatalogChanged, cx);
                self.plugin_services.emit(HostEvent::McpStatusChanged, cx);
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            self.last_backend_event = Some(event);
        }
        cx.notify();
    }

    pub(super) fn apply_remote_workspace(
        &mut self,
        workspace: WorkspaceState,
        sender: &str,
        cx: &mut Context<Self>,
    ) {
        if sender == MAIN_SENDER {
            return;
        }
        let workspace = sanitize_workspace(workspace, PluginRegistry::global(cx));
        if let Err(error) = workspace.validate() {
            tracing::warn!(%error, "ignoring invalid synced workspace");
            return;
        }
        self.adopt_workspace(workspace, cx);
        cx.notify();
    }

    /// Replace the workspace with a peer's or the stored snapshot, keeping local drafts.
    pub(super) fn adopt_workspace(&mut self, workspace: WorkspaceState, cx: &mut Context<Self>) {
        self.workspace_published = self.has_persisted_workspace;
        let (workspace, kept) = self.keep_local_drafts(workspace, cx);
        self.replace_workspace(workspace, cx);
        if kept {
            self.schedule_workspace_persist(cx);
        }
    }

    pub(super) fn replace_workspace(&mut self, workspace: WorkspaceState, cx: &mut Context<Self>) {
        let registry = PluginRegistry::global(cx);
        let workspace = sanitize_workspace(workspace, registry);
        let mut subject_changed_tabs = Vec::new();
        let mut state_changed_tabs = Vec::new();
        for (tab_id, old_tab) in &self.workspace.tabs {
            if let Some(new_tab) = workspace.tabs.get(tab_id) {
                let subject_changed = old_tab.plugin != new_tab.plugin
                    || registry
                        .entry(&new_tab.plugin)
                        .is_none_or(|entry| entry.tab_subject_changed(old_tab, new_tab));
                if subject_changed {
                    subject_changed_tabs.push(tab_id.clone());
                } else if old_tab != new_tab {
                    state_changed_tabs.push(tab_id.clone());
                }
            }
        }
        self.retire_removed_canvas_tabs(&workspace.tabs, cx);
        for tab_id in subject_changed_tabs {
            self.retire_tab_runtime(&tab_id, cx);
            self.plugin_services.emit(
                HostEvent::TabClosed {
                    tab_id: tab_id.into(),
                },
                cx,
            );
        }
        self.workspace = workspace;
        self.sync_host_tabs(cx);
        self.sync_plugin_worklists(cx);
        if self.workspace_published {
            self.settings.workspace = self.workspace.clone();
        }
        self.sync_quit_guard(cx);
        if self.query.worklist_id != self.active_worklist_id() {
            self.reset_track_selection();
            self.sync_selection_slice(cx);
            self.query.offset = Some(0);
            self.reload_tracks(cx);
        }
        self.reconcile_tab_visibility(Instant::now(), cx);
        self.sync_canvas_layout_slice(cx);
        for tab_id in state_changed_tabs {
            self.plugin_services.emit(
                HostEvent::TabStateChanged {
                    tab_id: tab_id.into(),
                },
                cx,
            );
        }
    }

    /// Pushes theme and menu inputs into GPUI, each only when it changed: `Theme::change`
    /// invalidates every themed view and `sync_app_menus` rebuilds the native menu bar.
    pub(super) fn reapply_appearance(&mut self, cx: &mut Context<Self>) {
        self.mono = MonoTheme::resolve(
            self.settings.color_theme,
            self.settings.theme,
            self.system_dark,
        );
        let plugin_appearance = (self.settings.locale, self.mono);
        if *self.plugin_services.appearance.read(cx) != plugin_appearance {
            self.plugin_services
                .appearance
                .update(cx, |appearance, cx| {
                    *appearance = plugin_appearance;
                    cx.notify();
                });
        }
        if cx.has_global::<rv_ui_kit::theme::ShellTheme>() {
            let appearance = (
                self.settings.color_theme,
                self.settings.theme,
                self.settings.locale,
                self.system_dark,
                self.settings.ui_font_size,
            );
            if self.applied_appearance != Some(appearance) {
                theme::apply_theme_to_gpui(
                    appearance.0,
                    appearance.1,
                    appearance.2,
                    appearance.3,
                    appearance.4,
                    cx,
                );
                self.applied_appearance = Some(appearance);
                #[cfg(test)]
                {
                    self.appearance_applies.0 += 1;
                }
            }
            let ms = self.menu_state();
            let menu_inputs = (
                ms.locale,
                ms.theme,
                ms.playback_mode,
                ms.dsp_enabled,
                ms.platform,
                ms.editing_layout,
                ms.library_mounted,
                ms.active_worklist_is_watched,
                ms.welcome_active,
            );
            if self.applied_menu.as_ref() != Some(&menu_inputs) {
                menu::sync_app_menus(self, cx);
                self.applied_menu = Some(menu_inputs);
                #[cfg(test)]
                {
                    self.appearance_applies.1 += 1;
                }
            }
        }
        self.sync_canvas_layout_slice(cx);
        cx.notify();
    }

    pub(crate) fn sync_quit_guard(&self, cx: &App) {
        let active_forensics = self.app.forensics_jobs_snapshot().iter().any(|job| {
            matches!(
                job.phase,
                rv_app::ForensicsJobPhase::Queued | rv_app::ForensicsJobPhase::Running { .. }
            )
        });
        let active = self.has_dirty_tabs(cx)
            || self.active_ai_runs > 0
            || self.tab_runtime.quit_guard_job_count(Instant::now()) > 0
            || self.active_transcode_summary().is_some()
            || active_forensics;
        let _ = self.app.set_quit_guard(active);
    }

    #[cfg(test)]
    pub(crate) fn appearance_applies_for_test(&self) -> (usize, usize) {
        self.appearance_applies
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn backend_event_revision(&self) -> u64 {
        self.backend_event_revision
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn last_backend_event(&self) -> Option<&BackendEvent> {
        self.last_backend_event.as_ref()
    }

    /// Bumped by library changes that can alter track content (tags, files, scans, imports),
    /// not by worklist membership or order changes.
    pub fn library_content_revision(&self) -> u64 {
        self.library_content_revision
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn apply_backend_event_for_test(&mut self, event: BackendEvent, cx: &mut Context<Self>) {
        let mut batch = LibraryEventBatch::default();
        self.handle_backend_event(event, &mut batch, cx);
        self.finish_library_events(batch, cx);
    }

    pub(crate) fn notify_ai_catalog_changed(&self, cx: &mut Context<Self>) {
        self.plugin_services.emit(HostEvent::AiCatalogChanged, cx);
        cx.notify();
    }
}
