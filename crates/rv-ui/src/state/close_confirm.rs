//! Tab close confirmations retain an exact snapshot of their targets.

use super::*;
use gpui_kit::App;
use rv_ui_kit::components::{ConfirmDialog, MonoButtonVariant};
use std::rc::Rc;

pub(super) struct PendingTabClose {
    targets: Vec<String>,
    has_dirty: bool,
    has_critical_job: bool,
}

impl WorkbenchState {
    pub fn request_close_canvas_tab(&mut self, tab_id: String, cx: &mut Context<Self>) {
        self.request_close_tab_anywhere(tab_id, cx);
    }

    pub fn request_close_tab_anywhere(&mut self, tab_id: String, cx: &mut Context<Self>) {
        if let Some(window_id) = self.tool_window_id_for_tab(&tab_id) {
            self.request_close_tool_window(&window_id, false, cx);
            return;
        }
        self.request_close_tabs(vec![tab_id], cx);
    }

    pub fn request_close_canvas_group(&mut self, group_id: &str, cx: &mut Context<Self>) {
        let targets = self
            .workspace
            .items
            .iter()
            .find(|item| item.id() == group_id)
            .map(|item| item.tab_ids().to_vec())
            .unwrap_or_default();
        if !targets.is_empty() {
            self.request_close_tabs(targets, cx);
        }
    }

    pub(super) fn request_close_tabs(&mut self, targets: Vec<String>, cx: &mut Context<Self>) {
        if self.pending_tab_close.is_some() || !self.allows_modal(Modal::CloseDirtyTab) {
            return;
        }
        let has_dirty = targets.iter().any(|id| self.tab_dirty(id, cx));
        let has_critical_job = targets.iter().any(|id| self.tab_has_critical_job(id));
        if has_dirty || has_critical_job {
            self.pending_tab_close = Some(PendingTabClose {
                targets,
                has_dirty,
                has_critical_job,
            });
            cx.notify();
        } else {
            self.close_canvas_tabs_by_id(&targets, cx);
        }
    }

    pub(crate) fn pending_tab_close_key(&self) -> Option<(usize, bool, bool)> {
        self.pending_tab_close
            .as_ref()
            .map(|p| (p.targets.len(), p.has_dirty, p.has_critical_job))
    }

    pub(crate) fn respond_tab_close(&mut self, confirm: bool, cx: &mut Context<Self>) {
        if let Some(pending) = self.pending_tab_close.take()
            && confirm
        {
            self.close_canvas_tabs_by_id(&pending.targets, cx);
        }
        cx.notify();
    }
}

pub(crate) fn dirty_tab_close_dialog(state: Entity<WorkbenchState>, cx: &App) -> ConfirmDialog {
    let snapshot = state.read(cx);
    let cancel_state = state.clone();
    let keys = match snapshot.pending_tab_close.as_ref() {
        Some(pending) if pending.has_dirty && pending.has_critical_job => [
            "shell.dock.discardAndCancelJobTitle",
            "shell.dock.discardAndCancelJobBody",
            "shell.dock.discardAndCancelJobConfirm",
        ],
        Some(pending) if pending.has_critical_job => [
            "shell.dock.cancelJobTitle",
            "shell.dock.cancelJobBody",
            "shell.dock.cancelJobConfirm",
        ],
        _ => [
            "shell.dock.discardTitle",
            "shell.dock.discardBody",
            "shell.dock.discardConfirm",
        ],
    };
    ConfirmDialog {
        id: "dirty-tab-close-dialog",
        cancel_id: "dirty-tab-close-cancel",
        confirm_id: "dirty-tab-close-confirm",
        open: snapshot.pending_tab_close.is_some() && snapshot.allows_modal(Modal::CloseDirtyTab),
        title: snapshot.t(keys[0]),
        description: snapshot.t(keys[1]),
        cancel_label: snapshot.t("shell.quit.cancel"),
        confirm_label: snapshot.t(keys[2]),
        confirm_variant: MonoButtonVariant::Danger,
        theme: snapshot.mono_theme(),
        on_cancel: Rc::new(move |_, cx| {
            cancel_state.update(cx, |state, cx| state.respond_tab_close(false, cx))
        }),
        on_confirm: Rc::new(move |_, cx| {
            state.update(cx, |state, cx| state.respond_tab_close(true, cx))
        }),
    }
}
