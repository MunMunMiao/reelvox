//! Quit confirmation while tag edits, AI runs, or transcodes are active.

use crate::state::WorkbenchState;
use gpui_kit::base::TestSupportExt;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, FocusHandle, IntoElement, ParentElement, Render, Styled, Window, div,
};
use rv_ui_kit::components::ModalDialog;
use rv_ui_kit::components::badges::{AlertBanner, AlertTone};
use rv_ui_kit::components::{MonoButton, MonoButtonVariant};

/// Modal shown while [`WorkbenchState::quit_guard_state`] has a request id.
#[derive(Debug)]
pub struct QuitGuardDialog {
    state: Entity<WorkbenchState>,
    cancel_focus: FocusHandle,
    submitting: bool,
    error: Option<String>,
}

impl QuitGuardDialog {
    pub fn new(
        state: Entity<WorkbenchState>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            state,
            cancel_focus: cx.focus_handle(),
            submitting: false,
            error: None,
        }
    }

    fn respond(&mut self, allow: bool, cx: &mut Context<Self>) {
        if self.submitting {
            return;
        }
        let Some(request_id) = self.state.read(cx).quit_guard_state(cx).request_id else {
            return;
        };
        self.submitting = true;
        cx.notify();
        let ok = self
            .state
            .update(cx, |state, cx| state.confirm_quit(&request_id, allow, cx));
        self.submitting = false;
        if ok {
            self.error = None;
        } else {
            self.error = Some(self.state.read(cx).t("shell.quit.error"));
        }
        cx.notify();
    }
}

impl Render for QuitGuardDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let guard = self.state.read(cx).quit_guard_state(cx);
        let open = guard.request_id.is_some();
        let theme = self.state.read(cx).mono_theme();
        if !open {
            self.submitting = false;
            self.error = None;
            return div()
                .id("quit-guard-closed")
                .test_support()
                .child(ModalDialog::alert("quit-guard-card", theme).open(false));
        }
        let title = self.state.read(cx).t("shell.quit.title");
        let body = self.state.read(cx).t("shell.quit.body");
        let close_label = self.state.read(cx).t("shell.close");
        let mut blockers = Vec::new();
        if guard.properties_dirty {
            blockers.push(body.clone());
        }
        if guard.active_ai_runs > 0 {
            blockers.push(format!(
                "{} {}",
                self.state.read(cx).t("shell.ai.label"),
                guard.active_ai_runs
            ));
        }
        if guard.active_long_tasks > 0 {
            blockers.push(format!(
                "{} {}",
                self.state.read(cx).t("shell.dock.transcodeQueue"),
                guard.active_long_tasks
            ));
        }
        let blockers = blockers.join(" · ");
        let submitting = self.submitting;
        let error = self.error.clone();
        let view = cx.entity();
        let close_view = view.clone();
        let keep_view = view.clone();
        let anyway_view = view;
        let mut modal = ModalDialog::alert("quit-guard-card", theme)
            .open(true)
            .p_5()
            .gap_4()
            .accessibility_label(title.clone())
            .title(title)
            .description(body)
            .close_button("quit-guard-close", close_label, submitting)
            .initial_focus(self.cancel_focus.clone())
            .can_close(move || !submitting)
            .on_close(move |_, cx| {
                close_view.update(cx, |this, cx| this.respond(false, cx));
            });
        if !blockers.is_empty() {
            modal = modal.child(
                AlertBanner::new("quit-guard-blockers", AlertTone::Warn, "", blockers, theme)
                    .compact(),
            );
        }
        if let Some(error) = error {
            modal = modal.child(
                AlertBanner::new("quit-guard-error", AlertTone::Err, "", error, theme).compact(),
            );
        }
        modal = modal.footer(
            DialogFooter::new()
                .child(
                    MonoButton::new("quit-keep", self.state.read(cx).t("shell.quit.cancel"))
                        .build_base(&theme)
                        .track_focus(&self.cancel_focus)
                        .disabled(submitting)
                        .on_click(move |_, _, cx| {
                            keep_view.update(cx, |this, cx| this.respond(false, cx));
                        }),
                )
                .child(
                    MonoButton::new("quit-anyway", self.state.read(cx).t("shell.quit.leave"))
                        .variant(MonoButtonVariant::Danger)
                        .build_base(&theme)
                        .disabled(submitting)
                        .on_click(move |_, _, cx| {
                            anyway_view.update(cx, |this, cx| this.respond(true, cx));
                        }),
                ),
        );
        div()
            .id("quit-guard")
            .test_support()
            .absolute()
            .inset_0()
            .child(modal)
    }
}
