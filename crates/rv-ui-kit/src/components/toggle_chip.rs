//! Controlled toggle chips keep their geometry and disabled semantics in both states.

use super::{MonoButton, MonoButtonSize, MonoButtonVariant};
use crate::theme::MonoTheme;
use gpui_kit::assets::IconName;
use gpui_kit::base::Button;
use gpui_kit::prelude::*;
use gpui_kit::{App, ElementId, SharedString, Styled, Window};

#[derive(Debug)]
pub struct MonoToggleChip {
    button: MonoButton,
    active: bool,
    outlined: bool,
}

impl MonoToggleChip {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            button: MonoButton::new(id, label),
            active: false,
            outlined: true,
        }
    }
    pub(super) fn from_button(button: MonoButton, active: bool) -> Self {
        Self {
            button,
            active,
            outlined: false,
        }
    }
    pub fn selected(mut self, selected: bool) -> Self {
        self.active = selected;
        self
    }
    pub fn size(mut self, size: MonoButtonSize) -> Self {
        self.button = self.button.size(size);
        self
    }
    pub fn icon(mut self, icon: IconName) -> Self {
        self.button = self.button.icon(icon);
        self
    }
    pub fn a11y_label(mut self, label: impl Into<SharedString>) -> Self {
        self.button = self.button.a11y_label(label);
        self
    }
    pub fn on_press(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.button = self.button.on_press(handler);
        self
    }
    pub fn build_base(self, theme: &MonoTheme) -> Button {
        let active = self.active;
        let transparent = gpui_kit::transparent_black();
        let (bg, fg, border, hover) = if active {
            (
                theme.accent_soft,
                theme.accent,
                theme.accent.opacity(0.32),
                theme
                    .accent
                    .opacity(if theme.is_dark { 0.22 } else { 0.15 }),
            )
        } else if self.outlined {
            (
                transparent,
                theme.fg_2,
                theme.border,
                theme.surface_menu_hover,
            )
        } else {
            (
                transparent,
                theme.fg_2,
                transparent,
                theme.surface_menu_hover,
            )
        };
        let focus = theme.focus;
        let disabled_fg = theme.fg_3;
        self.button
            .variant(MonoButtonVariant::Ghost)
            .build_base(theme)
            .aria_toggled(gpui_kit::Toggled::from(active))
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_color(fg)
            .hover(move |style| style.bg(hover).text_color(fg))
            .active(move |style| style.bg(hover))
            .focus_visible(move |style| style.border_color(focus))
            .styles(move |styles| {
                styles.disabled(move |style| {
                    style
                        .bg(bg)
                        .border_color(border)
                        .text_color(disabled_fg)
                        .opacity(0.5)
                        .cursor_default()
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, IntoElement, Render, Role, TestAppContext, div, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};

    struct Chips {
        selected: bool,
        disabled: bool,
        theme: MonoTheme,
    }
    impl Render for Chips {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().p_4().flex().child(
                MonoButton::new("chip", "Filter")
                    .active_toggle(self.selected)
                    .size(MonoButtonSize::Xs)
                    .icon(IconName::Funnel)
                    .build_base(&self.theme)
                    .disabled(self.disabled)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.selected = !view.selected;
                        cx.notify();
                    })),
            )
        }
    }

    #[gpui_kit::test]
    fn toggle_chip_reserves_its_border_and_preserves_disabled_and_keyboard_behavior(
        cx: &mut TestAppContext,
    ) {
        for preference in [ThemePreference::Light, ThemePreference::Dark] {
            cx.update(|cx| {
                gpui_kit::init(cx);
                apply_theme_to_gpui(
                    ColorThemeId::StudioStone,
                    preference,
                    Locale::EnUs,
                    false,
                    UiFontSize::Default,
                    cx,
                );
            });
            let theme = MonoTheme::resolve(ColorThemeId::StudioStone, preference, false);
            let window = cx.open_window(size(px(240.), px(100.)), |_, _| Chips {
                selected: false,
                disabled: false,
                theme,
            });
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                let bounds = window.find("chip").bounds();
                assert_eq!(window.find("chip").role(), Some(Role::Button));
                assert_eq!(window.find("chip").checked(), Some(false));
                window.click("chip", cx);
                window.render_frame(cx);
                assert_eq!(window.find("chip").checked(), Some(true));
                assert_eq!(window.find("chip").bounds(), bounds);
                assert!(
                    window
                        .painted_quads()
                        .iter()
                        .any(|quad| quad.border_color == theme.accent.opacity(0.32))
                );
                assert!(
                    !window
                        .painted_quads()
                        .iter()
                        .any(|quad| quad.border_color == theme.focus)
                );
                window.press("tab", cx);
                window.press("space", cx);
                window.render_frame(cx);
                assert_eq!(window.find("chip").checked(), Some(false));
                assert!(
                    window
                        .painted_quads()
                        .iter()
                        .any(|quad| quad.border_color == theme.focus)
                );
            })
            .unwrap();
            window
                .update(cx, |view, _, cx| {
                    view.disabled = true;
                    cx.notify();
                })
                .unwrap();
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("chip").disabled(), Some(true));
                window.click("chip", cx);
                window.press("space", cx);
                assert_eq!(window.find("chip").checked(), Some(false));
            })
            .unwrap();
        }
    }
}
