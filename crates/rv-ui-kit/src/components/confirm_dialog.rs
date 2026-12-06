//! Confirmation dialog built on [`ModalDialog`].
use super::button::MonoButton;

use super::modal_dialog::{ModalDialog, ModalHeader};
use super::{MonoButtonSize, MonoButtonVariant};
use crate::theme::MonoTheme;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::prelude::*;
use gpui_kit::{App, IntoElement, RenderOnce, SharedString, Window};
use std::rc::Rc;

type Callback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Domain confirmation with explicit copy, stable IDs, and cancel/confirm actions.
#[derive(IntoElement)]
pub struct ConfirmDialog {
    pub id: &'static str,
    pub cancel_id: &'static str,
    pub confirm_id: &'static str,
    pub open: bool,
    pub title: String,
    pub description: String,
    pub cancel_label: String,
    pub confirm_label: String,
    pub confirm_variant: MonoButtonVariant,
    pub theme: MonoTheme,
    pub on_cancel: Callback,
    pub on_confirm: Callback,
}

impl std::fmt::Debug for ConfirmDialog {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ConfirmDialog")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl RenderOnce for ConfirmDialog {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let cancel_focus = window
            .use_keyed_state(
                SharedString::from(format!("confirm-dialog-cancel:{}", self.id)),
                cx,
                |_, cx| cx.focus_handle(),
            )
            .read(cx)
            .clone();
        let on_cancel = self.on_cancel;
        let on_confirm = self.on_confirm;
        let theme = self.theme;

        ModalDialog::alert(self.id, theme)
            .open(self.open)
            .accessibility_label(self.title.clone())
            .close_on_backdrop_press(false)
            .initial_focus(cancel_focus.clone())
            .header(ModalHeader::new(self.title, theme).description(self.description))
            .on_close({
                let on_cancel = on_cancel.clone();
                move |window, cx| on_cancel(window, cx)
            })
            .footer(
                DialogFooter::new()
                    .child(
                        MonoButton::new(self.cancel_id, self.cancel_label)
                            .size(MonoButtonSize::Sm)
                            .build_base(&theme)
                            .track_focus(&cancel_focus)
                            .on_click(move |_, window, cx| on_cancel(window, cx)),
                    )
                    .child(
                        MonoButton::new(self.confirm_id, self.confirm_label)
                            .variant(self.confirm_variant)
                            .size(MonoButtonSize::Sm)
                            .build_base(&theme)
                            .on_click(move |_, window, cx| on_confirm(window, cx)),
                    ),
            )
    }
}
