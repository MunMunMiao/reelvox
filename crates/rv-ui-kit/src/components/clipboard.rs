//! [`MonoClipboard`]: thin Layer-2 wrapper around `gpui_kit::component::clipboard::Clipboard`.
//!
//! Aligns icon-only and labelled copy buttons on the `MonoButtonSize` scale while
//! delegating clipboard writes, the 2-second copied checkmark state, and timer
//! lifecycle directly to upstream `gpui-component`.

use super::MonoButtonSize;
use crate::theme::{MonoTheme, metrics};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{Sizable as _, Size};
use gpui_kit::{App, ElementId, IntoElement, RenderOnce, SharedString, Window};
use std::rc::Rc;
use std::time::Duration;

type CopiedHandler = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;

/// Ghost copy button that writes a string to the system clipboard and flips its icon to a
/// checkmark for two seconds via upstream `gpui_kit::component::clipboard::Clipboard`.
#[derive(IntoElement)]
pub struct MonoClipboard {
    id: ElementId,
    _theme: MonoTheme,
    size: MonoButtonSize,
    value: SharedString,
    label: Option<SharedString>,
    tooltip_text: Option<SharedString>,
    tooltip_show_delay: Option<Duration>,
    accessibility_label: Option<SharedString>,
    on_copied: Option<CopiedHandler>,
}

impl std::fmt::Debug for MonoClipboard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MonoClipboard")
            .field("id", &self.id)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl MonoClipboard {
    /// Creates an icon-only ghost copy button at [`MonoButtonSize::Xs`] (24 px).
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            _theme: theme,
            size: MonoButtonSize::Xs,
            value: SharedString::default(),
            label: None,
            tooltip_text: None,
            tooltip_show_delay: None,
            accessibility_label: None,
            on_copied: None,
        }
    }

    pub fn size(mut self, size: MonoButtonSize) -> Self {
        self.size = size;
        self
    }

    /// Sets visible button text beside the copy/check icon.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets the tooltip shown on pointer hover.
    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip_text = Some(tooltip.into());
        self
    }

    /// Overrides how long the pointer must rest before the tooltip shows.
    pub fn tooltip_show_delay(mut self, delay: Duration) -> Self {
        self.tooltip_show_delay = Some(delay);
        self
    }

    /// Sets the accessible name announced by assistive technology.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the text written to the clipboard when activated.
    pub fn value(mut self, value: impl Into<SharedString>) -> Self {
        self.value = value.into();
        self
    }

    /// Registers a callback invoked immediately after writing to the clipboard.
    pub fn on_copied(
        mut self,
        handler: impl Fn(SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_copied = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for MonoClipboard {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let rem_size = window.rem_size();
        let size = if self.label.is_some() {
            match self.size {
                MonoButtonSize::Xs | MonoButtonSize::Sm => Size::Small,
                MonoButtonSize::Md => Size::Medium,
            }
        } else {
            Size::Size(match self.size {
                MonoButtonSize::Xs => metrics::CONTROL_H_SM.to_pixels(rem_size),
                MonoButtonSize::Sm => metrics::CONTROL_H_MD.to_pixels(rem_size),
                MonoButtonSize::Md => metrics::CONTROL_H_LG.to_pixels(rem_size),
            })
        };
        let mut clipboard = Clipboard::new(self.id).value(self.value).with_size(size);
        if let Some(label) = self.label {
            clipboard = clipboard.label(label);
        }
        if let Some(tooltip) = self.tooltip_text {
            clipboard = clipboard.tooltip(tooltip);
        }
        if let Some(delay) = self.tooltip_show_delay {
            clipboard = clipboard.tooltip_show_delay(delay);
        }
        if let Some(a11y) = self.accessibility_label {
            clipboard = clipboard.accessibility_label(a11y);
        }
        if let Some(on_copied) = self.on_copied {
            clipboard = clipboard.on_copied(move |value, window, cx| on_copied(value, window, cx));
        }
        clipboard
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext as _, Context, ParentElement, Render, Styled as _, TestAppContext, div,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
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
    fn mono_clipboard_writes_clipboard_fires_callback_and_resets_after_cooldown(
        cx: &mut TestAppContext,
    ) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        let copied_values = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let copied_for_window = copied_values.clone();
        let (window, _) = crate::test_support::open_test_window(cx, None, |_, cx| {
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
                metrics::CONTROL_H_SM.to_pixels(window.rem_size())
            );
            window.click("clip-icon", cx);
            window.render_frame(cx);
        })
        .expect("click icon clipboard");

        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("icon payload")
        );
        assert_eq!(copied_values.borrow().as_slice(), ["icon payload"]);

        // Clicking again during the 2-second copied cooldown is a no-op.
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

        // After the upstream 2-second timer expires, the icon button copies again.
        cx.executor().advance_clock(Duration::from_millis(2100));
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
