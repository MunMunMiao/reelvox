//! A controlled switch using Base's pointer, keyboard and accessibility behavior.

use crate::theme::{MonoTheme, metrics};
use gpui_kit::base::{
    LogicalStyledExt as _, StyledExt as _, Switch, SwitchThumb, SwitchTrack, TestTextExt as _,
};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ElementId, IntoElement, Pixels, RenderOnce, SharedString, StyleRefinement, Styled, Window,
    div, px,
};

const SMALL_TRACK_W: Pixels = px(28.);
const MEDIUM_TRACK_W: Pixels = px(32.);

/// An explicitly sized switch with a neutral unchecked track and keyboard-only focus.
#[derive(IntoElement)]
pub struct MonoSwitch {
    id: ElementId,
    base: Switch,
    theme: MonoTheme,
    checked: bool,
    disabled: bool,
    small: bool,
    label: Option<SharedString>,
    accessibility_label: Option<SharedString>,
    style: StyleRefinement,
}

impl std::fmt::Debug for MonoSwitch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonoSwitch")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl MonoSwitch {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        let id = id.into();
        Self {
            base: Switch::new(id.clone()),
            id,
            theme,
            checked: false,
            disabled: false,
            small: false,
            label: None,
            accessibility_label: None,
            style: StyleRefinement::default(),
        }
    }
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }
    pub fn tooltip(mut self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        self.base = self
            .base
            .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx));
        self
    }
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }
    pub fn medium(mut self) -> Self {
        self.small = false;
        self
    }
    pub fn on_click(self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change(handler)
    }
    pub fn on_change(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.base = self
            .base
            .on_change(move |checked, _, window, cx| handler(&checked, window, cx));
        self
    }
}

impl Styled for MonoSwitch {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for MonoSwitch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let focus = window
            .use_keyed_state((self.id.clone(), "mono-switch-focus"), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let keyboard_focused =
            !self.disabled && focus.is_focused(window) && window.last_input_was_keyboard();
        let (width, height, thumb) = if self.small {
            (SMALL_TRACK_W, metrics::SPACE_16, metrics::SPACE_12)
        } else {
            (MEDIUM_TRACK_W, metrics::SPACE_20, metrics::SPACE_16)
        };
        let track = SwitchTrack::new((self.id, "track"))
            .checked(self.checked)
            .disabled(self.disabled)
            .w(width)
            .h(height)
            .flex_shrink_0()
            .flex_row_dir(cx)
            .items_center()
            .when(self.checked, |this| this.justify_end())
            .p(metrics::SPACE_1)
            .rounded_full()
            .border_1()
            .border_color(if keyboard_focused {
                theme.focus
            } else {
                gpui_kit::transparent_black()
            })
            .bg(if self.checked {
                theme.accent_fill
            } else {
                theme.switch_track
            })
            .when(!self.disabled && !self.checked, |this| {
                this.group_hover("mono-switch", move |style| {
                    style.bg(theme.switch_track.opacity(0.85))
                })
            })
            .child(
                SwitchThumb::new(self.checked)
                    .disabled(self.disabled)
                    .size(thumb)
                    .rounded_full()
                    .bg(theme.accent_fill_fg),
            );
        self.base
            .checked(self.checked)
            .disabled(self.disabled)
            .track_focus(&focus)
            .group("mono-switch")
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(theme.fg)
            .when(!self.disabled, |this| this.cursor_pointer())
            .when(self.disabled, |this| this.cursor_default().opacity(0.5))
            .when_some(
                self.accessibility_label.or_else(|| self.label.clone()),
                |this, label| this.accessibility_label(label),
            )
            .child(track)
            .when_some(self.label, |this, label| {
                this.child(div().child(label.clone().test_text(label)))
            })
            .refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, Role, TestAppContext, size};
    use rv_core::{Locale, ThemePreference};

    struct Switches {
        checked: bool,
        disabled: bool,
        changes: usize,
        theme: MonoTheme,
    }
    impl Render for Switches {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .p_4()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(
                    MonoSwitch::new("toggle", self.theme)
                        .small()
                        .checked(self.checked)
                        .disabled(self.disabled)
                        .label("Enabled")
                        .accessibility_label("Enable feature")
                        .tooltip("Feature")
                        .on_change(cx.listener(|view, checked, _, cx| {
                            view.checked = *checked;
                            view.changes += 1;
                            cx.notify();
                        })),
                )
                .child(MonoSwitch::new("next", self.theme).medium().label("Next"))
        }
    }

    #[gpui_kit::test]
    fn switch_toggles_with_pointer_and_keyboard_and_only_keyboard_paints_focus(
        cx: &mut TestAppContext,
    ) {
        for preference in [ThemePreference::Light, ThemePreference::Dark] {
            for locale in [Locale::EnUs, Locale::Ar] {
                cx.update(|cx| {
                    gpui_kit::init(cx);
                    apply_theme_to_gpui(preference, locale, false, cx);
                });
                let theme = MonoTheme::resolve(preference, false);
                let window = cx.open_window(size(px(320.), px(120.)), |_, _| Switches {
                    checked: false,
                    disabled: false,
                    changes: 0,
                    theme,
                });
                cx.update_window(window.into(), |_, window, cx| {
                    window.render_frame(cx);
                    let switch = window.find("toggle");
                    assert_eq!(switch.role(), Some(Role::Switch));
                    assert_eq!(switch.checked(), Some(false));
                    assert_eq!(switch.label(), Some("Enable feature"));
                    window.click("toggle", cx);
                    window.render_frame(cx);
                    assert_eq!(window.find("toggle").checked(), Some(true));
                    assert!(
                        !window
                            .painted_quads()
                            .iter()
                            .any(|quad| quad.border_color == theme.focus)
                    );
                    window.press("tab", cx);
                    window.press("shift-tab", cx);
                    window.render_frame(cx);
                    assert_eq!(window.find("toggle").focused(), Some(true));
                    assert!(
                        window
                            .painted_quads()
                            .iter()
                            .any(|quad| quad.border_color == theme.focus)
                    );
                    window.press("space", cx);
                    assert_eq!(window.find("toggle").checked(), Some(false));
                })
                .unwrap();
                window
                    .update(cx, |view, _, cx| {
                        assert_eq!(view.changes, 2);
                        view.disabled = true;
                        cx.notify();
                    })
                    .unwrap();
                cx.update_window(window.into(), |_, window, cx| {
                    window.render_frame(cx);
                    assert_eq!(window.find("toggle").disabled(), Some(true));
                    window.click("toggle", cx);
                    window.press("space", cx);
                    window.render_frame(cx);
                    assert_eq!(window.find("toggle").checked(), Some(false));
                    assert!(
                        !window
                            .painted_quads()
                            .iter()
                            .any(|quad| quad.border_color == theme.focus)
                    );
                })
                .unwrap();
                window
                    .update(cx, |view, _, _| assert_eq!(view.changes, 2))
                    .unwrap();
            }
        }
    }
}
