//! Supplies the window's toast content and actions from the workbench.

use crate::state::{Modal, WorkbenchState};
use gpui_kit::{Context, Entity, IntoElement, Render, Window};
use rv_ui_kit::components::{ToastAction, ToastItem, ToastStack};
use std::rc::Rc;

#[derive(Debug)]
pub(crate) struct ToastOverlay {
    state: Entity<WorkbenchState>,
}

impl ToastOverlay {
    pub(crate) fn new(state: Entity<WorkbenchState>) -> Self {
        Self { state }
    }
}

impl Render for ToastOverlay {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = self.state.read(cx);
        let retry_disabled =
            snapshot.import_dialog().scanning || !snapshot.allows_modal(Modal::Import);
        let items = snapshot
            .toast_entries()
            .map(|(toast, status)| {
                let id = toast.id;
                ToastItem {
                    id,
                    message: toast.message.clone().into(),
                    tone: toast.tone,
                    status,
                    action: toast.action.as_ref().map(|(label, retry)| {
                        let retry = retry.clone();
                        let state = self.state.clone();
                        ToastAction {
                            label: label.clone().into(),
                            disabled: retry_disabled,
                            on_press: Rc::new(move |_, cx| {
                                state.update(cx, |state, cx| {
                                    if state.retry_import(&retry, cx) {
                                        state.dismiss_toast(id, cx);
                                    }
                                });
                            }),
                        }
                    }),
                }
            })
            .collect();
        let state = self.state.clone();
        ToastStack::new(
            items,
            snapshot.t("shell.close").into(),
            snapshot.mono_theme(),
            move |id, _, cx| {
                state.update(cx, |state, cx| state.dismiss_toast(id, cx));
            },
        )
    }
}
