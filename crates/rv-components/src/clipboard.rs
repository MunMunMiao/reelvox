//! [`MonoClipboard`]: pure-GPUI copy button writing to `cx.write_to_clipboard` with
//! `1.2s` inline green `Check` feedback and zero toast.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::{
    App, ElementId, IntoElement, RenderOnce, SharedString, Transformation, Window, div, size,
};

use super::button::{MonoButton, MonoButtonVariant};
use super::control_size::ControlSize;
use rv_ui_kit::cdk::clipboard::CdkClipboard;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::motion;
use rv_ui_kit::theme::MonoTheme;

const MORPH_SCALE_MIN: f32 = 0.55;
const MORPH_SCALE_DELTA: f32 = 0.45;

type CopiedHandler = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;

/// Ghost copy button that writes `value` to the OS clipboard via `cx.write_to_clipboard`
/// and swaps its icon to a green (`theme.ok`) `Check` for `1.2s` (zero toast).
#[derive(IntoElement)]
pub struct MonoClipboard {
    id: ElementId,
    theme: MonoTheme,
    size: ControlSize,
    value: SharedString,
    label: Option<SharedString>,
    tooltip_text: Option<SharedString>,
    tooltip_show_delay: Option<Duration>,
    accessibility_label: Option<SharedString>,
    on_copied: Option<CopiedHandler>,
}

impl_debug_non_exhaustive!(MonoClipboard, id, size);

impl MonoClipboard {
    /// Creates an icon-only ghost copy button at [`ControlSize::Compact`] (`24px`).
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            theme,
            size: ControlSize::Compact,
            value: SharedString::default(),
            label: None,
            tooltip_text: None,
            tooltip_show_delay: None,
            accessibility_label: None,
            on_copied: None,
        }
    }

    builder_setters! {
        size: ControlSize;
        /// Sets visible button text beside the copy/check icon.
        opt_into label: SharedString;
        /// Sets the tooltip shown on pointer hover.
        opt_into_as tooltip -> tooltip_text: SharedString;
        /// Overrides how long the pointer must rest before the tooltip shows.
        opt tooltip_show_delay: Duration;
        /// Sets the accessible name announced by assistive technology.
        opt_into accessibility_label: SharedString;
        /// Sets the text written to the clipboard when activated.
        into value: SharedString;
        /// Registers a callback invoked immediately after writing to the clipboard.
        opt_rc on_copied: (SharedString, &mut Window, &mut App);
    }
}

impl RenderOnce for MonoClipboard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(
            SharedString::from(format!("mono-clipboard:{:?}", self.id)),
            cx,
            |_, _| CdkClipboard::new(),
        );
        let copied = state.read(cx).is_copied();
        let parent_view = window.current_view();
        let theme = self.theme;
        let icon_rems = self.size.icon_rems();
        let pop_t = if motion::should_animate(cx) {
            motion::sample_spring(
                SharedString::from(format!("mono-clipboard:{:?}:morph", self.id)),
                if copied { 1.0 } else { 0.0 },
                motion::spring_micro_pop(),
                window,
                cx,
            )
        } else if copied {
            1.0
        } else {
            0.0
        };
        let check_t = pop_t.clamp(0.0, 1.0);
        let copy_t = (1.0 - check_t).clamp(0.0, 1.0);
        let copy_scale = MORPH_SCALE_MIN + MORPH_SCALE_DELTA * copy_t;
        let check_scale = MORPH_SCALE_MIN + MORPH_SCALE_DELTA * check_t;

        let morph_slot = div()
            .relative()
            .flex_shrink_0()
            .size(icon_rems)
            .when(copy_t > 0.01, |slot| {
                slot.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Copy)
                                .with_size(icon_rems)
                                .text_color(theme.fg_2.opacity(copy_t))
                                .transform(Transformation::scale(size(copy_scale, copy_scale))),
                        ),
                )
            })
            .when(check_t > 0.01, |slot| {
                slot.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Check)
                                .with_size(icon_rems)
                                .text_color(theme.ok.opacity(check_t))
                                .transform(Transformation::scale(size(check_scale, check_scale))),
                        ),
                )
            });

        let fallback_a11y = self
            .accessibility_label
            .clone()
            .or_else(|| self.label.clone())
            .or_else(|| self.tooltip_text.clone())
            .unwrap_or_else(|| SharedString::from("Copy"));

        let builder = match &self.label {
            Some(label) => MonoButton::new(self.id, label.clone())
                .variant(MonoButtonVariant::Ghost)
                .size(self.size)
                .a11y_label(fallback_a11y),
            None => MonoButton::icon_only(self.id, IconName::Copy, fallback_a11y)
                .variant(MonoButtonVariant::Ghost)
                .size(self.size)
                .tooltip(self.tooltip_text.is_some()),
        };

        let mut built = builder.build(&theme, cx).leading_element(morph_slot);
        if let Some(tip) = self.tooltip_text {
            built = built.tooltip(tip);
        }
        if let Some(delay) = self.tooltip_show_delay {
            built = built.tooltip_show_delay(delay);
        }

        let value = self.value;
        let on_copied = self.on_copied;
        built.on_click(move |_, window, cx| {
            let copied_now = state.update(cx, |s, cx| {
                s.copy_with_reset(value.clone(), Some(parent_view), cx)
            });
            if copied_now {
                if let Some(cb) = &on_copied {
                    cb(value.clone(), window, cx);
                }
                cx.notify(parent_view);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, ParentElement, Render, TestAppContext, div};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::{apply_theme_to_gpui, metrics};
    use std::cell::RefCell;

    struct ClipboardHarness {
        theme: MonoTheme,
        copied_values: Rc<RefCell<Vec<String>>>,
    }

    impl Render for ClipboardHarness {
        fn render(&mut self, _: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let copied_icon = self.copied_values.clone();
            let copied_label = self.copied_values.clone();
            div()
                .flex()
                .flex_row()
                .gap_4()
                .p_4()
                .child(
                    MonoClipboard::new("clip-icon", self.theme)
                        .value("icon payload")
                        .accessibility_label("Copy icon payload")
                        .tooltip("Copy icon payload")
                        .on_copied(move |value, _, _| {
                            copied_icon.borrow_mut().push(value.to_string());
                        }),
                )
                .child(
                    MonoClipboard::new("clip-label", self.theme)
                        .value("label payload")
                        .label("Copy error")
                        .on_copied(move |value, _, _| {
                            copied_label.borrow_mut().push(value.to_string());
                        }),
                )
        }
    }

    #[gpui_kit::test]
    fn mono_clipboard_writes_clipboard_fires_callback_and_resets_after_1200ms_cooldown(
        cx: &mut TestAppContext,
    ) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let copied_values = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let copied_for_window = copied_values.clone();
        let (window, _) = rv_ui_kit::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| ClipboardHarness {
                theme,
                copied_values: copied_for_window,
            })
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let icon = window.find("clip-icon");
            assert_eq!(icon.label(), Some("Copy icon payload"));
            assert_eq!(
                icon.bounds().size.height,
                metrics::BUTTON_H_XS.to_pixels(window.rem_size())
            );
            let initial_label_w = window.find("clip-label").bounds().size.width;
            window.click("clip-icon", cx);
            window.render_frame(cx);
            assert_eq!(
                window.find("clip-label").bounds().size.width,
                initial_label_w,
                "label clipboard width must stay invariant during Check cross-morph"
            );
            assert_eq!(
                window.find("clip-icon").bounds().size.width,
                metrics::BUTTON_H_XS.to_pixels(window.rem_size())
            );
        })
        .expect("click icon clipboard");

        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("icon payload")
        );
        assert_eq!(copied_values.borrow().as_slice(), ["icon payload"]);

        // Clicking again during the 1.2-second copied cooldown is a no-op.
        cx.update_window(window, |_, window, cx| {
            window.click("clip-icon", cx);
            window.render_frame(cx);
        })
        .expect("click during cooldown");
        assert_eq!(copied_values.borrow().as_slice(), ["icon payload"]);

        cx.update_window(window, |_, window, cx| {
            window.click("clip-label", cx);
            window.render_frame(cx);
        })
        .expect("click labelled clipboard");

        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("label payload")
        );
        assert_eq!(
            copied_values.borrow().as_slice(),
            ["icon payload", "label payload"]
        );

        // After the 1.2-second timer expires, the icon button copies again.
        cx.executor().advance_clock(Duration::from_millis(1250));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("clip-icon", cx);
            window.render_frame(cx);
        })
        .expect("click icon clipboard after reset");
        assert_eq!(
            copied_values.borrow().as_slice(),
            ["icon payload", "label payload", "icon payload"]
        );
    }
}
