//! [`InlineConfirm`]: a two-step destructive control that arms in place.
//!
//! At rest it is one danger-ghost trigger ("Remove"). Activating the trigger arms it: the
//! row becomes a `Role::Group` named by the prompt ("Remove this folder?") with Confirm and
//! Cancel buttons, and keyboard focus moves to Cancel, the safe default.
//!
//! - **Enter / Space** activate the focused button (native `gpui-component` behaviour), so
//!   Enter on Cancel cancels and Enter on Confirm confirms.
//! - **Escape** inside the armed group cancels.
//! - **Focus restore**: one caller-owned [`FocusHandle`] is tracked by the trigger at rest
//!   and by Cancel while armed, so arming, cancelling and Escape keep keyboard focus on the
//!   same logical control without bookkeeping. [`InlineConfirm::restore_focus`] redirects
//!   cancel/Escape focus for an armed row whose trigger lives elsewhere (a menu row).
//! - Without [`InlineConfirm::trigger`] the component renders nothing until armed, for
//!   flows that arm it from another control.

use super::{MonoButton, MonoButtonSize, MonoButtonVariant};
use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, FocusHandle, IntoElement, ParentElement, RenderOnce,
    Role, SharedString, Styled, Window, div,
};
use std::rc::Rc;

type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Visible label and optional fuller accessible name of one of the three buttons.
struct ButtonCopy {
    id: ElementId,
    label: SharedString,
    a11y_label: Option<SharedString>,
}

impl ButtonCopy {
    fn button(self, variant: MonoButtonVariant, size: MonoButtonSize) -> MonoButton {
        let button = MonoButton::new(self.id, self.label)
            .variant(variant)
            .size(size);
        match self.a11y_label {
            Some(label) => button.a11y_label(label),
            None => button,
        }
    }
}

/// Inline "Are you sure? Confirm / Cancel" control. See the [module docs](self).
///
/// `gpui-kit 0.11.0` exposes no in-place arming control: `Dialog`/`AlertDialog` are modal
/// overlays, so this two-step trigger, armed `Role::Group`, Cancel-first focus and
/// caller-owned focus restore are composed from `MonoButton` plus the shell tokens.
#[derive(IntoElement)]
pub struct InlineConfirm {
    id: SharedString,
    prompt: SharedString,
    label: Option<SharedString>,
    focus: FocusHandle,
    restore_focus: Option<FocusHandle>,
    armed: bool,
    disabled: bool,
    compact: bool,
    trigger: Option<ButtonCopy>,
    confirm: ButtonCopy,
    cancel: ButtonCopy,
    on_arm: Option<Handler>,
    on_confirm: Option<Handler>,
    on_cancel: Option<Handler>,
    theme: MonoTheme,
}

impl std::fmt::Debug for InlineConfirm {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InlineConfirm")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl InlineConfirm {
    /// `id` names the trigger; the armed group is `{id}-confirmation` and the default button
    /// ids are `{id}-confirm` / `{id}-cancel`. `focus` is tracked by the trigger at rest and by
    /// Cancel while armed.
    pub fn new(
        id: impl Into<SharedString>,
        prompt: impl Into<SharedString>,
        focus: &FocusHandle,
        theme: MonoTheme,
    ) -> Self {
        let id = id.into();
        Self {
            confirm: ButtonCopy {
                id: SharedString::from(format!("{id}-confirm")).into(),
                label: SharedString::default(),
                a11y_label: None,
            },
            cancel: ButtonCopy {
                id: SharedString::from(format!("{id}-cancel")).into(),
                label: SharedString::default(),
                a11y_label: None,
            },
            id,
            prompt: prompt.into(),
            label: None,
            focus: focus.clone(),
            restore_focus: None,
            armed: false,
            disabled: false,
            compact: false,
            trigger: None,
            on_arm: None,
            on_confirm: None,
            on_cancel: None,
            theme,
        }
    }

    /// Accessible name of the armed group when it should differ from the painted prompt
    /// (for example a short title above a longer explanation).
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn armed(mut self, armed: bool) -> Self {
        self.armed = armed;
        self
    }

    /// Disable every button, for example while the destructive request is in flight.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Extra-small buttons and inset padding for dense surfaces such as menus.
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    /// Built-in trigger shown at rest. `a11y_label` can name the target ("Remove /Music").
    pub fn trigger(
        mut self,
        label: impl Into<SharedString>,
        a11y_label: Option<SharedString>,
    ) -> Self {
        self.trigger = Some(ButtonCopy {
            id: self.id.clone().into(),
            label: label.into(),
            a11y_label,
        });
        self
    }

    pub fn confirm_button(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        a11y_label: Option<SharedString>,
    ) -> Self {
        self.confirm = ButtonCopy {
            id: id.into(),
            label: label.into(),
            a11y_label,
        };
        self
    }

    pub fn cancel_button(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        self.cancel = ButtonCopy {
            id: id.into(),
            label: label.into(),
            a11y_label: None,
        };
        self
    }

    /// Where Cancel and Escape send keyboard focus. Defaults to `focus`, which the trigger
    /// holds again once the row disarms.
    pub fn restore_focus(mut self, focus: &FocusHandle) -> Self {
        self.restore_focus = Some(focus.clone());
        self
    }

    pub fn on_arm(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_arm = Some(Rc::new(handler));
        self
    }

    pub fn on_confirm(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_confirm = Some(Rc::new(handler));
        self
    }

    pub fn on_cancel(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_cancel = Some(Rc::new(handler));
        self
    }

    fn render_armed(self, cx: &App) -> AnyElement {
        let theme = self.theme;
        let size = if self.compact {
            MonoButtonSize::Xs
        } else {
            MonoButtonSize::Sm
        };
        let restore = self.restore_focus.unwrap_or_else(|| self.focus.clone());
        let cancel: Handler = Rc::new({
            let on_cancel = self.on_cancel.clone();
            let restore = restore.clone();
            move |event, window, cx| {
                restore.focus(window, cx);
                if let Some(on_cancel) = &on_cancel {
                    on_cancel(event, window, cx);
                }
            }
        });
        let on_confirm = self.on_confirm.clone();
        let escape = Rc::clone(&cancel);
        let disabled = self.disabled;
        div()
            .id(SharedString::from(format!("{}-confirmation", self.id)))
            .test_support()
            .role(Role::Group)
            .aria_label(self.label.unwrap_or_else(|| self.prompt.clone()))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(if self.compact {
                metrics::SPACE_4
            } else {
                metrics::SPACE_8
            })
            .when(self.compact, |this| this.p_2())
            .text_start(cx)
            .on_key_down(move |event, window, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    // Escape is a keyboard activation of Cancel.
                    escape(&ClickEvent::default(), window, cx);
                    cx.stop_propagation();
                }
            })
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.err)
                    .child(self.prompt.clone().test_text(self.prompt)),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .flex_wrap()
                    .gap_1()
                    .child(
                        self.confirm
                            .button(MonoButtonVariant::Danger, size)
                            .build_base(&theme)
                            .disabled(disabled)
                            .on_click(move |event, window, cx| {
                                if let Some(on_confirm) = &on_confirm {
                                    on_confirm(event, window, cx);
                                }
                            }),
                    )
                    .child(
                        self.cancel
                            .button(MonoButtonVariant::Ghost, size)
                            .build_base(&theme)
                            .disabled(disabled)
                            .track_focus(&self.focus)
                            .on_click(move |event, window, cx| cancel(event, window, cx)),
                    ),
            )
            .into_any_element()
    }
}

impl RenderOnce for InlineConfirm {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.armed {
            return self.render_armed(cx);
        }
        let Some(trigger) = self.trigger else {
            return div().into_any_element();
        };
        let size = if self.compact {
            MonoButtonSize::Xs
        } else {
            MonoButtonSize::Sm
        };
        let focus = self.focus.clone();
        let on_arm = self.on_arm;
        div()
            .child(
                trigger
                    .button(MonoButtonVariant::DangerGhost, size)
                    .build_base(&self.theme)
                    .disabled(self.disabled)
                    .track_focus(&self.focus)
                    .on_click(move |event, window, cx| {
                        focus.focus(window, cx);
                        if let Some(on_arm) = &on_arm {
                            on_arm(event, window, cx);
                        }
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::Cell;

    #[derive(Default)]
    struct Counts {
        armed: Cell<usize>,
        confirmed: Cell<usize>,
        cancelled: Cell<usize>,
    }

    struct ConfirmHarness {
        armed: bool,
        focus: FocusHandle,
        counts: Rc<Counts>,
        theme: MonoTheme,
    }

    impl Render for ConfirmHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity();
            let counts = Rc::clone(&self.counts);
            let set = move |armed: bool, bump: fn(&Counts)| {
                let view = view.clone();
                let counts = Rc::clone(&counts);
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    bump(&counts);
                    view.update(cx, |this, cx| {
                        this.armed = armed;
                        cx.notify();
                    });
                }
            };
            div().id("confirm-root").size_full().p_4().child(
                InlineConfirm::new(
                    "remove-root",
                    "Remove this folder?",
                    &self.focus,
                    self.theme,
                )
                .armed(self.armed)
                .trigger("Remove", Some("Remove /Music".into()))
                .confirm_button(
                    "remove-root-yes",
                    "Confirm",
                    Some("Confirm remove /Music".into()),
                )
                .cancel_button("remove-root-no", "Cancel")
                .on_arm(set(true, |c| c.armed.set(c.armed.get() + 1)))
                .on_confirm(set(false, |c| c.confirmed.set(c.confirmed.get() + 1)))
                .on_cancel(set(false, |c| c.cancelled.set(c.cancelled.get() + 1))),
            )
        }
    }

    fn open(cx: &mut TestAppContext, locale: Locale) -> (gpui_kit::AnyWindowHandle, Rc<Counts>) {
        let counts = Rc::new(Counts::default());
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) =
            crate::test_support::open_test_window(cx, Some(size(px(420.), px(200.))), |_, cx| {
                cx.new(|cx| ConfirmHarness {
                    armed: false,
                    focus: cx.focus_handle(),
                    counts: Rc::clone(&counts),
                    theme,
                })
            });
        (window, counts)
    }

    fn render(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle) {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    #[gpui_kit::test]
    fn keyboard_arms_cancels_with_escape_and_restores_trigger_focus(cx: &mut TestAppContext) {
        let (window, counts) = open(cx, Locale::EnUs);
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            let trigger = window.find("remove-root");
            assert_eq!(trigger.role(), Some(Role::Button));
            assert_eq!(trigger.label(), Some("Remove /Music"));
            assert!(window.try_find("remove-root-confirmation").is_none());
            window.press("tab", cx);
            assert_eq!(window.find("remove-root").focused(), Some(true));
            window.press("enter", cx);
        })
        .unwrap();
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            assert_eq!(counts.armed.get(), 1);
            let group = window.find("remove-root-confirmation");
            assert_eq!(group.role(), Some(Role::Group));
            assert_eq!(group.label(), Some("Remove this folder?"));
            assert!(
                texts(window)
                    .iter()
                    .any(|t| t.text() == "Remove this folder?")
            );
            assert!(window.try_find("remove-root").is_none());
            assert_eq!(
                window.find("remove-root-no").focused(),
                Some(true),
                "Cancel takes focus"
            );
            assert_eq!(
                window.find("remove-root-yes").label(),
                Some("Confirm remove /Music")
            );
            window.press("escape", cx);
        })
        .unwrap();
        render(cx, window);
        cx.update_window(window, |_, window, _| {
            assert_eq!(counts.cancelled.get(), 1);
            assert_eq!(counts.confirmed.get(), 0);
            assert!(window.try_find("remove-root-confirmation").is_none());
            assert_eq!(
                window.find("remove-root").focused(),
                Some(true),
                "focus restored"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn enter_activates_the_focused_confirm_or_cancel_button(cx: &mut TestAppContext) {
        let (window, counts) = open(cx, Locale::EnUs);
        render(cx, window);
        cx.update_window(window, |_, window, cx| window.click("remove-root", cx))
            .unwrap();
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            assert_eq!(window.find("remove-root-no").focused(), Some(true));
            window.press("enter", cx);
        })
        .unwrap();
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            assert_eq!(counts.cancelled.get(), 1);
            assert_eq!(window.find("remove-root").focused(), Some(true));
            window.press("enter", cx);
        })
        .unwrap();
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            assert_eq!(counts.armed.get(), 2);
            window.press("shift-tab", cx);
            assert_eq!(window.find("remove-root-yes").focused(), Some(true));
            window.press("enter", cx);
        })
        .unwrap();
        render(cx, window);
        cx.update_window(window, |_, window, _| {
            assert_eq!(counts.confirmed.get(), 1);
            assert_eq!(counts.cancelled.get(), 1);
            assert!(window.try_find("remove-root-confirmation").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn armed_row_mirrors_its_buttons_in_rtl(cx: &mut TestAppContext) {
        let (window, _) = open(cx, Locale::Ar);
        render(cx, window);
        cx.update_window(window, |_, window, cx| window.click("remove-root", cx))
            .unwrap();
        render(cx, window);
        cx.update_window(window, |_, window, _| {
            let confirm = window.find("remove-root-yes").bounds();
            let cancel = window.find("remove-root-no").bounds();
            assert!(
                cancel.right() <= confirm.left(),
                "RTL: Confirm leads from the right ({confirm:?} vs {cancel:?})"
            );
            let prompt = texts(window)
                .into_iter()
                .find(|t| t.text() == "Remove this folder?")
                .expect("painted prompt");
            let group = window.find("remove-root-confirmation").bounds();
            assert!(
                (prompt.bounds().right() - group.right()).abs() < px(1.),
                "RTL prompt aligns to the start (right) edge"
            );
        })
        .unwrap();
    }
}
