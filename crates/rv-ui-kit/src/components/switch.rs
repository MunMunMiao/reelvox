//! [`MonoSwitch`]: switch wrapper over `gpui_kit::component::switch::Switch`.
//!
//! Delegates track geometry, spring thumb animation, RTL mirroring, keyboard-only focus ring,
//! disabled dimming, tooltip, and accessibility semantics to upstream `gpui-component`, while
//! guaranteeing the shell's interactive pointer cursor contract (`PointingHand` when enabled)
//! and preserving the `MonoTheme` checked fill.

use crate::theme::MonoTheme;
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, FocusableExt as _, Sizable as _, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ElementId, IntoElement, RenderOnce, SharedString, StyleRefinement, Styled, Window,
};
use std::fmt;

/// Themed switch backed by `gpui_kit::component::switch::Switch`.
#[derive(IntoElement)]
pub struct MonoSwitch {
    id: ElementId,
    inner: Switch,
    theme: MonoTheme,
    disabled: bool,
    style: StyleRefinement,
}

impl fmt::Debug for MonoSwitch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonoSwitch")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl MonoSwitch {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        let id = id.into();
        Self {
            inner: Switch::new(id.clone()),
            id,
            theme,
            disabled: false,
            style: StyleRefinement::default(),
        }
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.inner = self.inner.checked(checked);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self.inner = self.inner.disabled(disabled);
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.inner = self.inner.label(label.into());
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.inner = self.inner.accessibility_label(label);
        self
    }

    pub fn tooltip(mut self, label: impl Into<SharedString>) -> Self {
        self.inner = self.inner.tooltip(label);
        self
    }

    pub fn small(mut self) -> Self {
        self.inner = self.inner.small();
        self
    }

    pub fn medium(mut self) -> Self {
        self.inner = self.inner.with_size(Size::Medium);
        self
    }

    pub fn on_click(self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change(handler)
    }

    pub fn on_change(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.inner = self.inner.on_change(handler);
        self
    }
}

impl Styled for MonoSwitch {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for MonoSwitch {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        self.inner
            .color(self.theme.accent_fill)
            .focus_ring(!self.disabled)
            .when(!self.disabled, |this| this.cursor_pointer())
            .when(self.disabled, |this| this.cursor_default())
            .refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Bounds, Context, Render, Role, ScaledPixels, TestAppContext, div, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::time::Duration;

    fn sp(v: f32) -> ScaledPixels {
        ScaledPixels::from(v)
    }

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

    fn thumb_quad(
        window: &Window,
        switch_id: &'static str,
        theme: &MonoTheme,
    ) -> Option<Bounds<ScaledPixels>> {
        let scale = window.scale_factor();
        let switch_bounds = window.find(switch_id).bounds().scale(scale);
        let expected = gpui_kit::Rgba::from(theme.accent_fill_fg);
        window
            .painted_quads()
            .iter()
            .find(|quad| {
                quad.bounds.origin.y >= switch_bounds.top() - px(1.).scale(scale)
                    && quad.bounds.bottom() <= switch_bounds.bottom() + px(1.).scale(scale)
                    && quad.bounds.size.width == quad.bounds.size.height
                    && quad.bounds.size.width >= px(10.).scale(scale)
                    && quad.bounds.size.width <= px(22.).scale(scale)
                    && quad.background.as_solid().is_some_and(|bg| {
                        let actual = gpui_kit::Rgba::from(bg);
                        (actual.r - expected.r).abs() < 0.02
                            && (actual.g - expected.g).abs() < 0.02
                            && (actual.b - expected.b).abs() < 0.02
                    })
            })
            .map(|quad| quad.bounds)
    }

    fn track_quad(window: &Window, switch_id: &'static str) -> Option<Bounds<ScaledPixels>> {
        let scale = window.scale_factor();
        let switch_bounds = window.find(switch_id).bounds().scale(scale);
        window
            .painted_quads()
            .iter()
            .find(|quad| {
                quad.bounds.origin.y >= switch_bounds.top() - px(1.).scale(scale)
                    && quad.bounds.bottom() <= switch_bounds.bottom() + px(1.).scale(scale)
                    && quad.bounds.size.width > quad.bounds.size.height
                    && quad.bounds.size.height >= px(14.).scale(scale)
                    && quad.bounds.size.height <= px(26.).scale(scale)
            })
            .map(|quad| quad.bounds)
    }

    fn has_focus_ring_quad(window: &Window, theme: &MonoTheme) -> bool {
        let expected = gpui_kit::Rgba::from(theme.focus);
        window.painted_quads().iter().any(|quad| {
            let actual = gpui_kit::Rgba::from(quad.border_color);
            quad.border_widths.top > sp(0.)
                && (actual.r - expected.r).abs() < 0.02
                && (actual.g - expected.g).abs() < 0.02
                && (actual.b - expected.b).abs() < 0.02
        })
    }

    #[gpui_kit::test]
    fn switch_toggles_with_pointer_and_keyboard_and_only_keyboard_paints_focus(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        for preference in [ThemePreference::Light, ThemePreference::Dark] {
            for locale in [Locale::EnUs, Locale::Ar] {
                cx.update(|cx| {
                    apply_theme_to_gpui(
                        ColorThemeId::StudioStone,
                        preference,
                        locale,
                        false,
                        UiFontSize::Default,
                        cx,
                    );
                });
                let theme = MonoTheme::resolve(ColorThemeId::StudioStone, preference, false);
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
                    assert!(!has_focus_ring_quad(window, &theme));
                    window.press("tab", cx);
                    window.press("shift-tab", cx);
                    window.render_frame(cx);
                    assert_eq!(window.find("toggle").focused(), Some(true));
                    assert!(
                        has_focus_ring_quad(window, &theme),
                        "expected focus ring quad for {preference:?}/{locale:?}; last_input_was_keyboard={}, theme.focus={:?}, quads={:?}",
                        window.last_input_was_keyboard(),
                        theme.focus,
                        window
                            .painted_quads()
                            .iter()
                            .map(|q| (q.bounds, q.border_widths, q.border_color, q.background))
                            .collect::<Vec<_>>(),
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
                    assert!(!has_focus_ring_quad(window, &theme));
                })
                .unwrap();
                window
                    .update(cx, |view, _, _| assert_eq!(view.changes, 2))
                    .unwrap();
            }
        }
    }

    #[gpui_kit::test]
    fn switch_thumb_springs_between_states_and_stays_inside_track(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, false);
        let window = cx.open_window(size(px(320.), px(120.)), |_, _| Switches {
            checked: false,
            disabled: false,
            changes: 0,
            theme,
        });
        let sample = |cx: &mut TestAppContext| -> (Bounds<ScaledPixels>, Bounds<ScaledPixels>) {
            let mut out = (Bounds::default(), Bounds::default());
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                let track = track_quad(window, "toggle").expect("switch track quad");
                let thumb = thumb_quad(window, "toggle", &theme).expect("switch thumb quad");
                out = (track, thumb);
            })
            .unwrap();
            out
        };

        let (track, start) = sample(cx);
        assert!(
            start.left() >= track.left() && start.right() <= track.right(),
            "unchecked thumb {start:?} must stay inside track {track:?}"
        );
        cx.update_window(window.into(), |_, window, cx| window.click("toggle", cx))
            .unwrap();
        let (_, sprung) = sample(cx);
        assert_eq!(
            sprung.origin.x, start.origin.x,
            "the spring starts from the resting position"
        );

        cx.executor().advance_clock(Duration::from_millis(80));
        let (_, mid) = sample(cx);
        assert!(
            mid.origin.x > start.origin.x,
            "the thumb travels once the clock advances"
        );
        assert!(
            mid.left() >= track.left() && mid.right() <= track.right(),
            "mid-flight thumb {mid:?} must stay inside track {track:?}"
        );

        cx.executor().advance_clock(Duration::from_millis(2_000));
        let (_, end) = sample(cx);
        assert!(
            end.origin.x > mid.origin.x,
            "the thumb settles at the checked end"
        );
        assert!(
            end.left() >= track.left() && end.right() <= track.right(),
            "settled checked thumb {end:?} must stay inside track {track:?}"
        );
        let scale = cx
            .update_window(window.into(), |_, window, _| window.scale_factor())
            .unwrap();
        let expected_travel = track.size.width - start.size.width - px(4.).scale(scale);
        assert!(
            (end.origin.x - start.origin.x - expected_travel).0.abs() <= 0.5 * scale,
            "checked thumb travel {:?} should match track inner travel {:?}",
            end.origin.x - start.origin.x,
            expected_travel
        );

        cx.update(|cx| cx.set_reduce_motion(true));
        cx.update_window(window.into(), |_, window, cx| window.click("toggle", cx))
            .unwrap();
        assert_eq!(
            sample(cx).1.origin.x,
            start.origin.x,
            "reduced motion snaps the thumb instead of springing"
        );
    }

    #[gpui_kit::test]
    fn checked_medium_and_small_switches_keep_thumb_inside_track_in_ltr_and_rtl(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        for (locale, font_size) in [
            (Locale::EnUs, UiFontSize::Compact),
            (Locale::EnUs, UiFontSize::Default),
            (Locale::EnUs, UiFontSize::ExtraLarge),
            (Locale::Ar, UiFontSize::Default),
            (Locale::Ar, UiFontSize::ExtraLarge),
        ] {
            let theme =
                MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Light, false);
            cx.update(|cx| {
                apply_theme_to_gpui(
                    ColorThemeId::StudioStone,
                    ThemePreference::Light,
                    locale,
                    false,
                    font_size,
                    cx,
                );
            });
            let window = cx.open_window(size(px(320.), px(120.)), |_, _| {
                struct CheckedPair(MonoTheme);
                impl Render for CheckedPair {
                    fn render(
                        &mut self,
                        _: &mut Window,
                        _: &mut Context<Self>,
                    ) -> impl IntoElement {
                        div()
                            .p_4()
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap_2()
                            .child(MonoSwitch::new("toggle", self.0).small().checked(true))
                            .child(MonoSwitch::new("next", self.0).medium().checked(true))
                    }
                }
                CheckedPair(theme)
            });
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                for id in ["toggle", "next"] {
                    let track = track_quad(window, id).expect("track quad");
                    let thumb = thumb_quad(window, id, &theme).expect("thumb quad");
                    assert!(
                        thumb.left() >= track.left() && thumb.right() <= track.right(),
                        "{locale:?}/{font_size:?} {id}: thumb {thumb:?} escaped track {track:?}"
                    );
                    assert!(
                        thumb.top() >= track.top() && thumb.bottom() <= track.bottom(),
                        "{locale:?}/{font_size:?} {id}: thumb {thumb:?} escaped track {track:?} vertically"
                    );
                }
            })
            .unwrap();
        }
    }
}
