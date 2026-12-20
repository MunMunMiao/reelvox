//! [`MonoSwitch`]: pure `GPUI + gpui_kit::base::Switch` toggle switch.
//!
//! Zero `gpui-component` dependency: owns rem-scaled track/thumb geometry, spring thumb
//! travel (`motion::spring_snap`), RTL mirroring, keyboard-only `1.5px` zero-blur focus ring,
//! disabled dimming, tooltip, and pointer cursor semantics.

use std::rc::Rc;

use gpui_kit::base::animation::Lerp as _;
use gpui_kit::base::{
    LayoutDirection, LogicalStyledExt as _, StyledExt as _, Switch, SwitchThumb, SwitchTrack,
    TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ElementId, FocusHandle, IntoElement, MouseButton, Pixels, Rems, RenderOnce, SharedString,
    StyleRefinement, Styled, Window, div, px, rems,
};

use crate::tooltip::build_shell_tooltip;
use rv_ui_kit::elevation::focus_ring_on_surface;
use rv_ui_kit::interaction::{MonoPressState, PressActivation};
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics};

const TRACK_BORDER_PX: Pixels = px(1.0);
const SQUISH_SMALL_PX: Pixels = px(2.0);
const SQUISH_MEDIUM_PX: Pixels = px(3.0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SwitchSize {
    Small,
    #[default]
    Medium,
}

impl SwitchSize {
    const fn dimensions(self) -> (Rems, Rems, Rems) {
        match self {
            Self::Small => (
                rems(28.0 / rv_core::REM_BASE_PX),
                rems(16.0 / rv_core::REM_BASE_PX),
                rems(12.0 / rv_core::REM_BASE_PX),
            ),
            Self::Medium => (
                rems(36.0 / rv_core::REM_BASE_PX),
                rems(20.0 / rv_core::REM_BASE_PX),
                rems(16.0 / rv_core::REM_BASE_PX),
            ),
        }
    }
}

type SwitchChangeHandler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// Pure-GPUI archival matte toggle switch backed by [`gpui_kit::base::Switch`].
#[derive(IntoElement)]
pub struct MonoSwitch {
    id: ElementId,
    theme: MonoTheme,
    checked: bool,
    disabled: bool,
    size: SwitchSize,
    label: Option<SharedString>,
    accessibility_label: Option<SharedString>,
    tooltip_text: Option<SharedString>,
    focus_handle: Option<FocusHandle>,
    on_change: Option<SwitchChangeHandler>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoSwitch, id, checked, disabled);

impl MonoSwitch {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            theme,
            checked: false,
            disabled: false,
            size: SwitchSize::Medium,
            label: None,
            accessibility_label: None,
            tooltip_text: None,
            focus_handle: None,
            on_change: None,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        checked: bool;
        disabled: bool;
        opt_into label: SharedString;
        opt_into accessibility_label: SharedString;
        opt_into_as tooltip -> tooltip_text: SharedString;
        opt_ref_clone track_focus -> focus_handle: FocusHandle;
        opt_rc on_change: (&bool, &mut Window, &mut App);
    }

    pub fn small(mut self) -> Self {
        self.size = SwitchSize::Small;
        self
    }

    pub fn medium(mut self) -> Self {
        self.size = SwitchSize::Medium;
        self
    }

    pub fn on_click(self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change(handler)
    }
}

impl_styled!(MonoSwitch);

impl RenderOnce for MonoSwitch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (track_w, track_h, thumb_side) = self.size.dimensions();
        let rem = window.rem_size();
        let track_w_px = track_w.to_pixels(rem);
        let track_h_px = track_h.to_pixels(rem);
        let thumb_px = thumb_side.to_pixels(rem);
        let inner_w = (track_w_px - TRACK_BORDER_PX * 2.0).max(px(0.0));
        let inner_h = (track_h_px - TRACK_BORDER_PX * 2.0).max(px(0.0));
        // Absolute children position against the padding box (inside `SwitchTrack`'s 1px border).
        let inner_inset = ((inner_h - thumb_px) * 0.5).max(px(0.0));
        let travel = (inner_w - thumb_px - inner_inset * 2.0).max(px(0.0));
        let target = if self.checked { 1.0 } else { 0.0 };
        let spring_key = SharedString::from(format!("mono-switch:{:?}:thumb", self.id));
        let t = if motion::should_animate(cx) {
            motion::sample_spring(spring_key, target, motion::spring_indicator(), window, cx)
                .clamp(0.0, 1.0)
        } else {
            target
        };

        let focus_handle = self.focus_handle.unwrap_or_else(|| {
            window
                .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone()
        });
        let press_state = window.use_keyed_state((self.id.clone(), "press"), cx, |_, _| {
            MonoPressState::enter_and_space()
        });
        let focused = !self.disabled && focus_handle.is_focused(window);
        if !focused && press_state.read(cx).is_active() {
            press_state.update(cx, |s, _| {
                s.sync_focused(false);
            });
        }
        let is_pressed = !self.disabled && press_state.read(cx).is_active();
        let press_t = if !self.disabled && motion::should_animate(cx) {
            motion::sample_bool(
                (self.id.clone(), "press-t"),
                is_pressed,
                motion::transition_fast(),
                window,
                cx,
            )
        } else {
            0.0
        };

        let max_extra = match self.size {
            SwitchSize::Small => SQUISH_SMALL_PX,
            SwitchSize::Medium => SQUISH_MEDIUM_PX,
        }
        .min(travel);
        let extra_w = max_extra * press_t;
        let thumb_w = thumb_px + extra_w;

        let rtl = LayoutDirection::global(cx).is_rtl();
        let frac = if rtl { 1.0 - t } else { t };
        let thumb_x = inner_inset + (travel - extra_w) * frac;
        let thumb_y = inner_inset;

        let theme = self.theme;
        let off_bg = if theme.is_dark {
            theme.surface_field
        } else {
            theme.bg_subtle
        };
        let track_bg = off_bg.lerp(&theme.accent_fill, t);
        let track_border = theme.switch_track.lerp(&theme.accent_fill, t);
        let thumb_bg = if theme.is_dark {
            theme.fg
        } else {
            theme.bg_elev
        };
        let thumb_border = theme.card_border.lerp(&gpui_kit::transparent_black(), t);
        let ring = focus_ring_on_surface(&theme);
        let focus_border = theme.focus;
        let track_id = ElementId::Name(SharedString::from(format!("{:?}:track", self.id)));

        let track = SwitchTrack::new(track_id)
            .checked(self.checked)
            .disabled(self.disabled)
            .relative()
            .w(track_w_px)
            .h(track_h_px)
            .flex_shrink_0()
            .rounded_full()
            .bg(track_bg)
            .border_1()
            .border_color(track_border)
            .child(
                SwitchThumb::new(self.checked)
                    .disabled(self.disabled)
                    .absolute()
                    .left(thumb_x)
                    .top(thumb_y)
                    .w(thumb_w)
                    .h(thumb_px)
                    .rounded_full()
                    .bg(thumb_bg)
                    .border_1()
                    .border_color(thumb_border),
            );

        let effective_a11y = self.accessibility_label.or_else(|| self.label.clone());
        let checked_now = self.checked;
        let disabled_now = self.disabled;
        let on_change = self.on_change;

        let mut root = Switch::new(self.id)
            .checked(checked_now)
            .disabled(disabled_now)
            .tab_stop(!disabled_now)
            .track_focus(&focus_handle)
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .rounded_full()
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .when(!disabled_now, move |el| {
                el.cursor_pointer()
                    .focus_visible(move |s| s.border_color(focus_border).shadow(ring))
            })
            .when(disabled_now, |el| el.cursor_default().opacity(0.5))
            .when_some(effective_a11y, |el, label| el.accessibility_label(label))
            .child(track);

        if let Some(label) = self.label {
            root = root.child(
                div()
                    .text_size(metrics::FONT_SIZE_SM)
                    .text_color(if disabled_now { theme.fg_3 } else { theme.fg })
                    .child(label.clone().test_text(label)),
            );
        }

        if let Some(tip) = self.tooltip_text
            && !disabled_now
        {
            root = root.tooltip(move |_, cx| build_shell_tooltip(tip.clone(), cx));
        }

        if let Some(ref on_change) = on_change {
            let cb = Rc::clone(on_change);
            root = root.on_change(move |next, ev, window, cx| {
                // MonoPressState owns Enter KeyDown, Space KeyUp, and Escape cancel without double firing.
                if !matches!(ev, gpui_kit::ClickEvent::Keyboard(_)) {
                    cb(&next, window, cx);
                }
            });
        }

        if !disabled_now {
            let ps_down = press_state.clone();
            let ps_hover = press_state.clone();
            let ps_up = press_state.clone();
            let ps_up_out = press_state.clone();
            let ps_kd = press_state.clone();
            let ps_ku = press_state;
            let cb_kd = on_change.clone();
            let cb_ku = on_change;
            let fh_ku = focus_handle;
            let next_val = !checked_now;

            root = root
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    ps_down.update(cx, |s, _| {
                        s.on_pointer_down();
                    });
                    window.refresh();
                })
                .on_hover(move |hovered, window, cx| {
                    let changed = ps_hover.update(cx, |s, _| {
                        matches!(
                            s.on_pointer_move(*hovered),
                            PressActivation::StateChanged { .. }
                        )
                    });
                    if changed {
                        window.refresh();
                    }
                })
                .on_mouse_up(MouseButton::Left, move |_, window, cx| {
                    ps_up.update(cx, |s, _| {
                        s.on_pointer_up(true);
                    });
                    window.refresh();
                })
                .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
                    ps_up_out.update(cx, |s, _| {
                        s.on_pointer_up(false);
                    });
                    window.refresh();
                })
                .on_key_down(move |ev, window, cx| {
                    let key = ev.keystroke.key.as_str();
                    let unmod_key = !ev.keystroke.modifiers.modified()
                        && (key == "enter" || key == "space" || key == " ");
                    let res = ps_kd.update(cx, |s, _| s.on_key_down(ev));
                    match res {
                        PressActivation::Activate => {
                            window.prevent_default();
                            if let Some(ref cb) = cb_kd {
                                cb(&next_val, window, cx);
                            }
                            window.refresh();
                        }
                        PressActivation::StateChanged { .. } => {
                            window.prevent_default();
                            window.refresh();
                        }
                        PressActivation::Cancelled => {
                            window.prevent_default();
                            cx.stop_propagation();
                            window.refresh();
                        }
                        PressActivation::Ignored => {
                            if unmod_key {
                                window.prevent_default();
                            }
                        }
                    }
                })
                .on_key_up(move |ev, window, cx| {
                    let key = ev.keystroke.key.as_str();
                    let cur_focused = fh_ku.is_focused(window);
                    let res = ps_ku.update(cx, |s, _| s.on_key_up(ev, cur_focused));
                    match res {
                        PressActivation::Activate => {
                            window.prevent_default();
                            if let Some(ref cb) = cb_ku {
                                cb(&next_val, window, cx);
                            }
                            window.refresh();
                        }
                        PressActivation::Cancelled => {
                            window.prevent_default();
                            window.refresh();
                        }
                        _ => {
                            if !ev.keystroke.modifiers.modified() && (key == "space" || key == " ")
                            {
                                window.prevent_default();
                            }
                        }
                    }
                });
        }

        root.refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Bounds, Context, Render, Role, ScaledPixels, TestAppContext, div, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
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
        let expected = gpui_kit::Rgba::from(if theme.is_dark {
            theme.fg
        } else {
            theme.bg_elev
        });
        window
            .painted_quads()
            .iter()
            .find(|quad| {
                quad.bounds.origin.y >= switch_bounds.top() - px(1.).scale(scale)
                    && quad.bounds.bottom() <= switch_bounds.bottom() + px(1.).scale(scale)
                    && (quad.bounds.size.width - quad.bounds.size.height).0.abs() < 0.5
                    && quad.bounds.size.width >= px(10.).scale(scale)
                    && quad.bounds.size.width <= px(24.).scale(scale)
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
                    && quad.bounds.size.height >= px(12.).scale(scale)
                    && quad.bounds.size.height <= px(28.).scale(scale)
                    && quad.background.as_solid().is_some_and(|bg| bg.a > 0.0)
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
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
        });
        for preference in [ThemePreference::Light, ThemePreference::Dark] {
            for locale in [Locale::EnUs, Locale::Ar] {
                cx.update(|cx| {
                    apply_theme_to_gpui(
                        ColorThemeId::ArchivalStone,
                        preference,
                        locale,
                        false,
                        UiFontSize::Default,
                        cx,
                    );
                });
                let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, preference, false);
                let (window, entity) = rv_ui_kit::test_support::open_test_window(
                    cx,
                    Some(size(px(320.), px(120.))),
                    |_, cx| {
                        cx.new(|_| Switches {
                            checked: false,
                            disabled: false,
                            changes: 0,
                            theme,
                        })
                    },
                );
                cx.update_window(window, |_, window, cx| {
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
                    assert!(has_focus_ring_quad(window, &theme));
                    window.press("space", cx);
                    assert_eq!(window.find("toggle").checked(), Some(false));
                })
                .expect("verify switch pointer and keyboard focus");

                cx.update(|cx| {
                    entity.update(cx, |view, cx| {
                        assert_eq!(view.changes, 2);
                        view.disabled = true;
                        cx.notify();
                    });
                });
                cx.update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    assert_eq!(window.find("toggle").disabled(), Some(true));
                    window.click("toggle", cx);
                    window.press("space", cx);
                    window.render_frame(cx);
                    assert_eq!(window.find("toggle").checked(), Some(false));
                    assert!(!has_focus_ring_quad(window, &theme));
                })
                .expect("verify disabled switch");
            }
        }
    }

    #[gpui_kit::test]
    fn switch_thumb_springs_between_states_and_stays_inside_track(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, false);
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(320.), px(120.))),
            |_, cx| {
                cx.new(|_| Switches {
                    checked: false,
                    disabled: false,
                    changes: 0,
                    theme,
                })
            },
        );
        let sample = |cx: &mut TestAppContext| -> (Bounds<ScaledPixels>, Bounds<ScaledPixels>) {
            let mut out = (Bounds::default(), Bounds::default());
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let track = track_quad(window, "toggle").expect("switch track quad");
                let thumb = thumb_quad(window, "toggle", &theme).expect("switch thumb quad");
                out = (track, thumb);
            })
            .expect("sample switch quads");
            out
        };

        let (track, start) = sample(cx);
        assert!(start.left() >= track.left() && start.right() <= track.right());
        cx.update_window(window, |_, window, cx| window.click("toggle", cx))
            .expect("click toggle");
        let (_, sprung) = sample(cx);
        assert_eq!(sprung.origin.x, start.origin.x);

        cx.executor().advance_clock(Duration::from_millis(80));
        let (_, mid) = sample(cx);
        assert!(mid.origin.x > start.origin.x);
        assert!(mid.left() >= track.left() && mid.right() <= track.right());

        cx.executor().advance_clock(Duration::from_millis(2_000));
        let (_, end) = sample(cx);
        assert!(end.origin.x >= mid.origin.x);
        assert!(end.left() >= track.left() && end.right() <= track.right());
        let scale = cx
            .update_window(window, |_, window, _| window.scale_factor())
            .expect("scale factor");
        let expected_travel = track.size.width - start.size.width - px(4.).scale(scale);
        assert!(
            (end.origin.x - start.origin.x - expected_travel).0.abs() <= 0.5 * scale,
            "checked thumb travel {:?} should match track inner travel {:?}",
            end.origin.x - start.origin.x,
            expected_travel
        );

        cx.update(|cx| cx.set_reduce_motion(true));
        cx.update_window(window, |_, window, cx| window.click("toggle", cx))
            .expect("click under reduce_motion");
        assert_eq!(sample(cx).1.origin.x, start.origin.x);
    }

    #[gpui_kit::test]
    fn checked_medium_and_small_switches_keep_thumb_inside_track_in_ltr_and_rtl(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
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
                MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false);
            cx.update(|cx| {
                apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    ThemePreference::Light,
                    locale,
                    false,
                    font_size,
                    cx,
                );
            });
            let (window, _) = rv_ui_kit::test_support::open_test_window(
                cx,
                Some(size(px(320.), px(120.))),
                |_, cx| {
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
                    cx.new(|_| CheckedPair(theme))
                },
            );
            cx.update_window(window, |_, window, cx| {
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
            .expect("verify RTL and rem-scaled switches");
        }
    }

    #[gpui_kit::test]
    fn switch_thumb_squishes_inward_on_hold_and_zeros_under_reduce_motion(cx: &mut TestAppContext) {
        use gpui_kit::{InputEvent as _, MouseDownEvent, MouseUpEvent};
        for reduce_motion in [false, true] {
            for locale in [Locale::EnUs, Locale::Ar] {
                cx.update(|cx| {
                    rv_ui_kit::theme::init(cx);
                    cx.set_reduce_motion(reduce_motion);
                    apply_theme_to_gpui(
                        ColorThemeId::ArchivalStone,
                        ThemePreference::Dark,
                        locale,
                        false,
                        UiFontSize::ExtraLarge,
                        cx,
                    );
                });
                let theme =
                    MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, false);
                let (window, _) = rv_ui_kit::test_support::open_test_window(
                    cx,
                    Some(size(px(320.), px(120.))),
                    |_, cx| {
                        cx.new(|_| Switches {
                            checked: true,
                            disabled: false,
                            changes: 0,
                            theme,
                        })
                    },
                );
                let mut rest_w = sp(0.);
                let mut track = Bounds::default();
                cx.update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    track = track_quad(window, "toggle").expect("track quad");
                    let thumb = thumb_quad(window, "toggle", &theme).expect("thumb quad");
                    rest_w = thumb.size.width;
                    let center = window.find("toggle").bounds().center();
                    window.dispatch_event(
                        MouseDownEvent {
                            button: MouseButton::Left,
                            position: center,
                            modifiers: gpui_kit::Modifiers::default(),
                            click_count: 1,
                            first_mouse: false,
                        }
                        .to_platform_input(),
                        cx,
                    );
                    window.render_frame(cx);
                })
                .unwrap();

                cx.executor().advance_clock(Duration::from_millis(65));
                cx.update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    let scale = window.scale_factor();
                    let switch_bounds = window.find("toggle").bounds().scale(scale);
                    let expected = gpui_kit::Rgba::from(theme.fg);
                    let held = window
                        .painted_quads()
                        .into_iter()
                        .find(|q| {
                            q.bounds.origin.y >= switch_bounds.top() - px(1.).scale(scale)
                                && q.bounds.bottom() <= switch_bounds.bottom() + px(1.).scale(scale)
                                && q.bounds.size.width >= px(10.).scale(scale)
                                && q.bounds.size.height >= px(10.).scale(scale)
                                && q.bounds.size.height <= px(24.).scale(scale)
                                && q.background.as_solid().is_some_and(|bg| {
                                    let actual = gpui_kit::Rgba::from(bg);
                                    (actual.r - expected.r).abs() < 0.02
                                        && (actual.g - expected.g).abs() < 0.02
                                        && (actual.b - expected.b).abs() < 0.02
                                })
                        })
                        .expect("held thumb quad")
                        .bounds;
                    if reduce_motion {
                        assert_eq!(held.size.width, rest_w);
                    } else {
                        assert!(
                            held.size.width > rest_w,
                            "{locale:?}: expected inward squish > {rest_w:?}, got {:?}",
                            held.size.width
                        );
                    }
                    assert!(
                        held.left() >= track.left() && held.right() <= track.right(),
                        "{locale:?}: squished thumb {held:?} must stay inside track {track:?}"
                    );

                    let center = window.find("toggle").bounds().center();
                    window.dispatch_event(
                        MouseUpEvent {
                            button: MouseButton::Left,
                            position: center,
                            modifiers: gpui_kit::Modifiers::default(),
                            click_count: 1,
                        }
                        .to_platform_input(),
                        cx,
                    );
                })
                .unwrap();
            }
        }
    }

    #[gpui_kit::test]
    fn switch_thumb_is_vertically_centered_and_horizontally_symmetric_inside_bordered_track(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
        });
        for locale in [Locale::EnUs, Locale::Ar] {
            for font_size in [
                UiFontSize::Compact,
                UiFontSize::Default,
                UiFontSize::ExtraLarge,
            ] {
                let theme =
                    MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false);
                cx.update(|cx| {
                    apply_theme_to_gpui(
                        ColorThemeId::ArchivalStone,
                        ThemePreference::Light,
                        locale,
                        false,
                        font_size,
                        cx,
                    );
                });
                let (window, _) = rv_ui_kit::test_support::open_test_window(
                    cx,
                    Some(size(px(320.), px(200.))),
                    |_, cx| {
                        struct SwitchSymmetryHarness(MonoTheme);
                        impl Render for SwitchSymmetryHarness {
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
                                    .child(
                                        MonoSwitch::new("off-small", self.0).small().checked(false),
                                    )
                                    .child(
                                        MonoSwitch::new("on-small", self.0).small().checked(true),
                                    )
                                    .child(
                                        MonoSwitch::new("off-medium", self.0)
                                            .medium()
                                            .checked(false),
                                    )
                                    .child(
                                        MonoSwitch::new("on-medium", self.0).medium().checked(true),
                                    )
                            }
                        }
                        cx.new(|_| SwitchSymmetryHarness(theme))
                    },
                );
                cx.update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    let scale = window.scale_factor();
                    let tol = 0.5 * scale;
                    for (off_id, on_id) in [("off-small", "on-small"), ("off-medium", "on-medium")]
                    {
                        let track_off = track_quad(window, off_id).expect("off track quad");
                        let thumb_off = thumb_quad(window, off_id, &theme).expect("off thumb quad");
                        let track_on = track_quad(window, on_id).expect("on track quad");
                        let thumb_on = thumb_quad(window, on_id, &theme).expect("on thumb quad");

                        for (id, track, thumb) in
                            [(off_id, track_off, thumb_off), (on_id, track_on, thumb_on)]
                        {
                            let top_gap = (thumb.top() - track.top()).0;
                            let bottom_gap = (track.bottom() - thumb.bottom()).0;
                            assert!(
                                (top_gap - bottom_gap).abs() <= tol,
                                "{locale:?}/{font_size:?} {id}: vertical thumb gaps misaligned \
                                 (top={top_gap:.2}, bottom={bottom_gap:.2})"
                            );
                        }

                        let (off_lead, on_trail) = if locale == Locale::Ar {
                            (
                                (track_off.right() - thumb_off.right()).0,
                                (thumb_on.left() - track_on.left()).0,
                            )
                        } else {
                            (
                                (thumb_off.left() - track_off.left()).0,
                                (track_on.right() - thumb_on.right()).0,
                            )
                        };
                        let vert_gap = (thumb_off.top() - track_off.top()).0;
                        assert!(
                            (off_lead - on_trail).abs() <= tol,
                            "{locale:?}/{font_size:?} {off_id}/{on_id}: horizontal thumb gaps \
                             asymmetric (off_lead={off_lead:.2}, on_trail={on_trail:.2})"
                        );
                        assert!(
                            (off_lead - vert_gap).abs() <= tol,
                            "{locale:?}/{font_size:?} {off_id}: horizontal inset ({off_lead:.2}) \
                             must match vertical inset ({vert_gap:.2})"
                        );
                    }
                })
                .expect("verify switch thumb centering and symmetry");
            }
        }
    }
}
