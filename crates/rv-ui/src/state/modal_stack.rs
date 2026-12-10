//! Modal priority stack and the modal models it orders: settings, quit guard, and command center.

use super::*;
use gpui_kit::App;

/// Quiet period after the last search keystroke before the table re-queries.
pub(crate) const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Modal {
    CommandCenter,
    WorklistMenu,
    ClearWorklist,
    Import,
    Settings,
    ImageViewer,
    CloseDirtyTab,
    QuitGuard,
}

impl WorkbenchState {
    pub fn modal_open(&self) -> bool {
        self.dialog_open()
    }

    pub(crate) fn dialog_open(&self) -> bool {
        self.top_modal().is_some()
    }

    pub(crate) fn allows_modal(&self, modal: Modal) -> bool {
        self.top_modal() <= Some(modal)
    }

    fn top_modal(&self) -> Option<Modal> {
        [
            (Modal::QuitGuard, self.quit_guard_request_id.is_some()),
            (Modal::CloseDirtyTab, self.pending_tab_close.is_some()),
            (
                Modal::ImageViewer,
                self.image_viewer.open && self.image_viewer.use_fallback,
            ),
            (Modal::Settings, self.settings_open),
            (Modal::Import, self.import_dialog.open),
            (
                Modal::ClearWorklist,
                self.clear_confirm_worklist_id.is_some(),
            ),
            (Modal::WorklistMenu, self.worklist_menu_open()),
            (Modal::CommandCenter, self.command_center_open),
        ]
        .into_iter()
        .find_map(|(modal, open)| open.then_some(modal))
    }

    /// Close the topmost in-window modal. Returns whether one was open.
    pub fn close_top_modal(&mut self, cx: &mut Context<Self>) -> bool {
        match self.top_modal() {
            Some(Modal::QuitGuard) => {
                if let Some(request_id) = self.quit_guard_request_id.clone() {
                    self.confirm_quit(&request_id, false, cx);
                }
            }
            Some(Modal::CloseDirtyTab) => self.respond_tab_close(false, cx),
            Some(Modal::ImageViewer) => self.close_image_viewer(cx),
            Some(Modal::Settings) => self.close_settings(cx),
            Some(Modal::Import) => self.close_import_dialog(cx),
            Some(Modal::ClearWorklist) => self.cancel_clear_worklist(cx),
            Some(Modal::WorklistMenu) => self.set_worklist_actions_for(None, cx),
            Some(Modal::CommandCenter) => self.close_command_center(cx),
            None if self.block_palette_open || self.presets_popover_open => {
                self.block_palette_open = false;
                self.presets_popover_open = false;
                cx.notify();
            }
            None => return false,
        }
        true
    }

    fn with_close_latch(
        &mut self,
        cx: &mut Context<Self>,
        action: impl FnOnce(&mut Self, &mut Context<Self>) -> bool,
    ) -> bool {
        if self.close_latch {
            return false;
        }
        self.close_latch = true;
        let allow = if self.close_top_modal(cx) {
            false
        } else {
            action(self, cx)
        };
        let this = cx.entity();
        cx.defer(move |cx| {
            this.update(cx, |state, _cx| state.close_latch = false);
        });
        allow
    }

    /// Close a modal, or ask to quit when the main window is clear.
    ///
    /// A latch collapses a second handler in the same turn so the global
    /// `CloseWindow` action and the root view cannot both quit.
    pub fn handle_close_window(&mut self, cx: &mut Context<Self>) -> bool {
        self.with_close_latch(cx, Self::request_quit)
    }

    /// Close a modal, or allow closing the main window while keeping the process alive.
    pub fn handle_close_window_keep_alive(&mut self, cx: &mut Context<Self>) -> bool {
        self.with_close_latch(cx, |_, _| true)
    }

    pub fn open_settings(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if !self.allows_modal(Modal::Settings) {
            return;
        }
        if let SettingsTab::Plugin { plugin, page } = tab
            && !crate::plugins::PluginRegistry::global(cx)
                .module(plugin)
                .is_some_and(|module| module.settings_pages().iter().any(|entry| entry.id == page))
        {
            return;
        }
        if self.settings_open && self.settings_tab == tab {
            return;
        }
        self.settings_tab = tab;
        self.settings_open = true;
        cx.notify();
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.notify_ai_catalog_changed(cx);
    }

    pub fn settings_open(&self) -> bool {
        self.settings_open
    }

    pub fn settings_tab(&self) -> SettingsTab {
        self.settings_tab
    }

    /// Running AI turns and plugin jobs, without asking plugins about unsaved data.
    pub(crate) fn running_jobs(&self) -> (i64, usize) {
        let count_active = |jobs: &[rv_app::TranscodeJobRecord]| {
            jobs.iter()
                .filter(|job| {
                    matches!(
                        job.phase,
                        rv_app::TranscodeJobPhase::Queued
                            | rv_app::TranscodeJobPhase::Running { .. }
                    )
                })
                .count()
        };
        let live = self.app.transcode_jobs_snapshot();
        let active_transcodes = if live.is_empty() {
            count_active(&self.transcode_jobs)
        } else {
            count_active(&live)
        };
        (
            self.active_ai_runs,
            self.tab_runtime
                .quit_guard_job_count(Instant::now())
                .saturating_add(active_transcodes),
        )
    }

    pub fn quit_guard_state(&self, cx: &App) -> QuitGuardUi {
        let properties_dirty = self.has_dirty_tabs(cx);
        let (active_ai_runs, active_long_tasks) = self.running_jobs();
        QuitGuardUi {
            request_id: self.quit_guard_request_id.clone(),
            properties_dirty,
            active_ai_runs,
            active_long_tasks,
            active: properties_dirty || active_ai_runs > 0 || active_long_tasks > 0,
        }
    }

    pub fn handle_quit_requested_from_shell(&mut self, id: String, cx: &mut Context<Self>) {
        if self.quit_guard_request_id.as_deref() != Some(&id) && self.app.quit_ack(&id) {
            self.quit_guard_request_id = Some(id);
            cx.defer(crate::app::focus_main_window);
            cx.notify();
        }
    }

    pub fn handle_confirm_quit_from_shell(
        &mut self,
        id: &str,
        allow: bool,
        cx: &mut Context<Self>,
    ) {
        if self.quit_guard_request_id.as_deref() == Some(id) {
            self.quit_guard_request_id = None;
            self.quit_confirmed = allow;
            if !allow && self.image_viewer.open {
                self.schedule_window_reconcile(cx);
            }
            cx.notify();
        }
    }

    /// Returns `true` when the window may close immediately.
    pub fn request_quit(&mut self, cx: &mut Context<Self>) -> bool {
        self.sync_quit_guard(cx);
        let prompted = self.app.request_quit();
        self.drain_events(cx);
        if prompted || self.quit_guard_request_id.is_some() {
            cx.notify();
            return false;
        }
        self.quit_confirmed = true;
        cx.notify();
        true
    }

    pub fn ack_quit(&mut self, request_id: &str, cx: &mut Context<Self>) -> bool {
        let acked = self.app.quit_ack(request_id);
        cx.notify();
        acked
    }

    pub fn confirm_quit(&mut self, request_id: &str, allow: bool, cx: &mut Context<Self>) -> bool {
        let confirmed = self.app.confirm_quit(request_id, allow);
        if confirmed {
            if self.quit_guard_request_id.as_deref() == Some(request_id) {
                self.quit_guard_request_id = None;
            }
            self.quit_confirmed = allow;
            if !allow && self.image_viewer.open {
                self.schedule_window_reconcile(cx);
            }
            cx.notify();
        }
        confirmed
    }

    pub fn quit_confirmed(&self) -> bool {
        self.quit_confirmed
    }

    pub fn command_center_open(&self) -> bool {
        self.command_center_open
    }

    pub fn command_center_mode(&self) -> CommandCenterMode {
        self.command_center_mode
    }

    pub fn command_center_query(&self) -> &str {
        &self.command_center_query
    }

    pub fn open_command_center(&mut self, mode: CommandCenterMode, cx: &mut Context<Self>) {
        if !self.allows_modal(Modal::CommandCenter) {
            return;
        }
        let query = match mode {
            CommandCenterMode::Search => self
                .command_center_suspended_search
                .as_deref()
                .or_else(|| self.search_text())
                .unwrap_or_default()
                .to_owned(),
            CommandCenterMode::Command => ">".to_owned(),
        };
        self.set_command_center_query(query, cx);
        cx.notify();
    }

    /// Re-queries the table once typing pauses for [`SEARCH_DEBOUNCE`]. Each keystroke replaces
    /// (and so cancels) the pending timer; any other reload clears it, since that reload
    /// already uses the latest text.
    fn schedule_search_reload(&mut self, cx: &mut Context<Self>) {
        self.search_debounce = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let _ = this.update(cx, |state, cx| state.reload_tracks_async(cx));
        }));
    }

    /// Whether a debounced search reload is waiting for typing to pause.
    pub fn search_reload_pending(&self) -> bool {
        self.search_debounce.is_some()
    }

    pub fn close_command_center(&mut self, cx: &mut Context<Self>) {
        if !self.command_center_open && self.command_center_suspended_search.is_none() {
            return;
        }
        self.command_center_open = false;
        self.command_center_suspended_search = None;
        cx.notify();
    }

    pub fn set_command_center_query(&mut self, mut query: String, cx: &mut Context<Self>) {
        if !self.allows_modal(Modal::CommandCenter) {
            return;
        }
        if query.trim().starts_with('>') {
            if self.command_center_mode == CommandCenterMode::Search {
                self.command_center_suspended_search = self.query.text.take();
                if self.command_center_suspended_search.is_some() {
                    self.query.offset = Some(0);
                    self.reload_tracks_async(cx);
                }
            }
            self.command_center_mode = CommandCenterMode::Command;
        } else {
            if self.command_center_mode == CommandCenterMode::Command {
                let suspended = self.command_center_suspended_search.take();
                if query.trim().is_empty() {
                    query = suspended.unwrap_or_default();
                }
            }
            self.command_center_mode = CommandCenterMode::Search;
            let trimmed = query.trim();
            let text = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            if self.query.text != text {
                self.query.text = text;
                self.query.offset = Some(0);
                self.schedule_search_reload(cx);
            }
        }
        self.command_center_query = query;
        self.command_center_open = true;
        cx.notify();
    }
}
