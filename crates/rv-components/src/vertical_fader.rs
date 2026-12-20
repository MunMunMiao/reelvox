//! Accessible vertical audio fader ([`VerticalFader`]) and fader bank ([`VerticalFaderBank`]).
//!
//! Replaces hand-rolled `PlotCanvas` EQ sliders with a proper `Role::Slider` Layer-2 control
//! supporting `DragPrecisionState` thumb-grab preservation, `Shift` `0.1×` fine tuning, window
//! drag capture, `Alt+Click`/`Double-Click` & `0`/`Delete` reset, `Escape` drag cancel, floating
//! drag readout pill, live mouse wheel, and AccessKit numeric/vertical-orientation semantics.

use std::rc::Rc;

use gpui_kit::base::slider::{SliderEvent, SliderState};
use gpui_kit::base::{
    ElementExt as _, LogicalStyledExt as _, POPUP_PRIORITY, Positioner, Slider,
    TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, App, Bounds, ElementId, Entity, FocusHandle, IntoElement, KeyDownEvent, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Rems, RenderOnce, SharedString, Styled,
    Subscription, Window, div, point, px, rems,
};
use rv_core::ElevationLevel;

use super::slider::IdentifiedSlider;
use super::surface_card::SurfaceCard;
use rv_ui_kit::cdk::drag_drop::WindowDragCapture;
use rv_ui_kit::cdk::portal::ElementPortal;
use rv_ui_kit::elevation::{FOCUS_VISIBLE_RING_PX, elevation_shadows};
use rv_ui_kit::interaction::DragPrecisionState;
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

const DEFAULT_TRACK_H: Pixels = px(136.);
const FADER_TRACK_W: Pixels = px(4.);
const FADER_THUMB_W: Pixels = px(18.);
const FADER_THUMB_H: Pixels = px(10.);
const FADER_THUMB_BORDER: Pixels = px(1.5);
const FADER_COL_MIN_W: Rems = rems(36.0 / rv_core::REM_BASE_PX);
const ZERO_LINE_H: Pixels = px(1.);
const THUMB_HIT_PAD_PX: Pixels = px(4.);
const WHEEL_PIXEL_STEP_PX: Pixels = px(24.);

type ValueChangeCallback = Rc<dyn Fn(f32, &mut Window, &mut App)>;

struct FaderRuntimeState {
    drag: DragPrecisionState,
    live_value: f32,
    synced_prop_value: f32,
    track_bounds: Option<Bounds<Pixels>>,
    slider: Entity<SliderState>,
    on_change: Option<ValueChangeCallback>,
    min: f32,
    max: f32,
    step: f32,
    _sub: Subscription,
}

/// Single accessible vertical bipolar/unipolar audio fader (e.g. `±12 dB` graphic EQ band).
#[derive(IntoElement)]
pub struct VerticalFader {
    id: ElementId,
    label: SharedString,
    value_label: SharedString,
    value: f32,
    min: f32,
    max: f32,
    default_value: f32,
    bipolar_origin: Option<f32>,
    step: f32,
    track_height: Pixels,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    on_change: Option<ValueChangeCallback>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(
    VerticalFader,
    id,
    label,
    value,
    min,
    max,
    bipolar_origin,
    disabled
);

impl VerticalFader {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: f32,
        min: f32,
        max: f32,
        theme: MonoTheme,
    ) -> Self {
        let bipolar_origin = (min < 0.0 && max > 0.0).then_some(0.0);
        Self {
            id: id.into(),
            label: label.into(),
            value_label: SharedString::from(format!("{value:+.1}")),
            value,
            min,
            max,
            default_value: 0.0_f32.clamp(min, max),
            bipolar_origin,
            step: 0.5,
            track_height: DEFAULT_TRACK_H,
            disabled: false,
            focus_handle: None,
            on_change: None,
            theme,
        }
    }

    builder_setters! {
        into value_label: SharedString;
        default_value: f32;
        bipolar_origin: Option<f32>;
        step: f32;
        track_height: Pixels;
        disabled: bool;
        opt_ref_clone track_focus -> focus_handle: FocusHandle;
        opt_rc on_change: (f32, &mut Window, &mut App);
    }
}

fn clamp_and_quantize(v: f32, min: f32, max: f32, step: f32) -> f32 {
    let clamped = v.clamp(min, max);
    if step > 0.0 && step.is_finite() {
        ((clamped / step).round() * step).clamp(min, max)
    } else {
        clamped
    }
}

impl RenderOnce for VerticalFader {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let min = self.min;
        let max = self.max;
        let default_value = self.default_value;
        let step = self.step;
        let current = self.value;
        let disabled = self.disabled;
        let id = self.id;
        let parent_view = window.current_view();

        let norm = DragPrecisionState::value_to_norm(current, min, max);
        let track_h = self.track_height;
        let half_thumb = FADER_THUMB_H * 0.5;
        let usable_h = (track_h - FADER_THUMB_H).max(px(1.));
        let y_of = |n: f32| half_thumb + usable_h * (1.0 - n.clamp(0.0, 1.0));
        let thumb_top = usable_h * (1.0 - norm);

        let origin_tick = self.bipolar_origin.map(|origin| {
            let origin_norm = DragPrecisionState::value_to_norm(origin, min, max);
            (origin_norm, y_of(origin_norm))
        });

        let (fill_top, fill_h) = if let Some((origin_norm, origin_y)) = origin_tick {
            if norm >= origin_norm {
                (y_of(norm), usable_h * (norm - origin_norm))
            } else {
                (origin_y, usable_h * (origin_norm - norm))
            }
        } else if norm <= 0.0 {
            (track_h, px(0.))
        } else {
            let top = y_of(norm);
            (top, (track_h - top).max(px(0.)))
        };

        let a11y_step = if step > 0.0 && step.is_finite() {
            step
        } else {
            (max - min).abs() / 100.0
        };
        let focus = self.focus_handle.unwrap_or_else(|| {
            window
                .use_keyed_state((id.clone(), "focus"), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone()
        });
        let runtime = window.use_keyed_state((id.clone(), "runtime"), cx, |window, cx| {
            let slider = cx.new(|_| {
                SliderState::new()
                    .max(max)
                    .min(min)
                    .step(a11y_step)
                    .default_value(current)
            });
            let sub = cx.subscribe_in(
                &slider,
                window,
                |this: &mut FaderRuntimeState, _, ev: &SliderEvent, window, _cx| {
                    if let SliderEvent::Change(val) = ev {
                        let q = clamp_and_quantize(val.end(), this.min, this.max, this.step);
                        this.live_value = q;
                        if let Some(cb) = this.on_change.clone() {
                            cb(q, window, _cx);
                        }
                    }
                },
            );
            FaderRuntimeState {
                drag: DragPrecisionState::default(),
                live_value: current,
                synced_prop_value: current,
                track_bounds: None,
                slider,
                on_change: None,
                min,
                max,
                step,
                _sub: sub,
            }
        });
        let on_change = self.on_change;
        let slider_entity = runtime.update(cx, |state, cx| {
            state.min = min;
            state.max = max;
            state.step = step;
            state.on_change = if disabled { None } else { on_change.clone() };
            let prop_changed = (state.synced_prop_value - current).abs() > 1e-6;
            if prop_changed {
                state.live_value = current;
                state.synced_prop_value = current;
            }
            state.slider.update(cx, |s, cx| {
                if max < s.min_value() {
                    if (s.min_value() - min).abs() > 1e-6 {
                        s.set_min(min, window, cx);
                    }
                    if (s.max_value() - max).abs() > 1e-6 {
                        s.set_max(max, window, cx);
                    }
                } else {
                    if (s.max_value() - max).abs() > 1e-6 {
                        s.set_max(max, window, cx);
                    }
                    if (s.min_value() - min).abs() > 1e-6 {
                        s.set_min(min, window, cx);
                    }
                }
                if (s.step_value() - a11y_step).abs() > 1e-6 {
                    s.set_step(a11y_step, window, cx);
                }
                if prop_changed && (s.value().end() - current).abs() > 1e-6 {
                    s.set_value(current, window, cx);
                }
            });
            state.slider.clone()
        });

        let (is_dragging, tracked_bounds) = {
            let r = runtime.read(cx);
            (r.drag.active && !disabled, r.track_bounds)
        };

        let label = self.label;
        let value_label = self.value_label;
        let aria = SharedString::from(format!("{label}: {value_label}"));
        let badge_gap = metrics::SPACE_4.to_pixels(window.rem_size());

        let track_visual = div()
            .relative()
            .w(FADER_THUMB_W)
            .h(track_h)
            .flex()
            .items_center()
            .justify_center()
            .on_prepaint({
                let runtime = runtime.clone();
                move |bounds, _, cx| {
                    if runtime.read(cx).track_bounds != Some(bounds) {
                        runtime.update(cx, |s, _| s.track_bounds = Some(bounds));
                    }
                }
            })
            .child(
                div()
                    .w(FADER_TRACK_W)
                    .h_full()
                    .rounded_full()
                    .bg(theme.border_strong),
            )
            .when_some(origin_tick, |el, (_, origin_y)| {
                el.child(
                    div()
                        .absolute()
                        .top(origin_y - ZERO_LINE_H * 0.5)
                        .w(FADER_THUMB_W)
                        .h(ZERO_LINE_H)
                        .bg(theme.border),
                )
            })
            .child(
                div()
                    .absolute()
                    .top(fill_top)
                    .w(FADER_TRACK_W)
                    .h(fill_h.max(px(0.)))
                    .rounded_full()
                    .bg(if disabled { theme.fg_3 } else { theme.accent }),
            )
            .child(
                div()
                    .id((id.clone(), "thumb"))
                    .test_support()
                    .absolute()
                    .top(thumb_top)
                    .w(FADER_THUMB_W)
                    .h(FADER_THUMB_H)
                    .rounded(metrics::RADIUS_XS)
                    .bg(theme.slider_thumb)
                    .border(FADER_THUMB_BORDER)
                    .border_color(if disabled {
                        theme.border_strong
                    } else {
                        theme.accent
                    }),
            );

        let readout_overlay = (is_dragging).then_some(tracked_bounds).flatten().map(|b| {
            let thumb_screen_top = b.top() + thumb_top;
            let readout_id: ElementId = (id.clone(), "readout").into();
            ElementPortal::new(
                Positioner::corner(
                    Anchor::BottomCenter,
                    point(b.center().x, thumb_screen_top - badge_gap),
                )
                .margin(badge_gap)
                .child(
                    div()
                        .id(readout_id)
                        .test_support()
                        .aria_label(value_label.clone())
                        .bg(theme.fg)
                        .text_color(theme.bg)
                        .text_size(metrics::FONT_SIZE_XS)
                        .whitespace_nowrap()
                        .font_features(tabular_font_features())
                        .px(metrics::SPACE_6)
                        .py(metrics::SPACE_2)
                        .rounded(metrics::RADIUS_SM)
                        .shadow(elevation_shadows(ElevationLevel::Popover, &theme))
                        .child(value_label.clone()),
                ),
            )
            .priority(POPUP_PRIORITY)
        });

        let keyboard_focused =
            !disabled && focus.is_focused(window) && window.last_input_was_keyboard();

        let slider_el = Slider::new(&slider_entity)
            .vertical()
            .disabled(disabled)
            .accessibility_label(aria)
            .track_focus(&focus.clone().tab_stop(!disabled))
            .min_w(FADER_COL_MIN_W)
            .flex()
            .flex_col()
            .items_center()
            .gap(metrics::SPACE_4)
            .py(metrics::SPACE_4)
            .rounded(metrics::RADIUS_SM)
            .border(FOCUS_VISIBLE_RING_PX)
            .border_color(if keyboard_focused {
                theme.focus
            } else {
                gpui_kit::transparent_black()
            })
            .when(!disabled, |el| el.cursor_pointer())
            .when(disabled, |el| el.opacity(0.5).cursor_default())
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_2XS)
                    .font_features(tabular_font_features())
                    .text_color(if (current - default_value).abs() > 0.05 {
                        theme.accent
                    } else {
                        theme.fg_3
                    })
                    .child(value_label.clone().test_text(value_label)),
            )
            .child(track_visual)
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_2XS)
                    .font_features(tabular_font_features())
                    .text_color(theme.fg_2)
                    .child(label.clone().test_text(label)),
            )
            .children(readout_overlay);

        let mut shell = div().child(IdentifiedSlider {
            id,
            element: slider_el.render(window, cx).into_element(),
        });

        if !disabled && let Some(on_change) = on_change {
            let hit_radius = (half_thumb + THUMB_HIT_PAD_PX).as_f32();
            shell = shell
                .on_mouse_down(MouseButton::Left, {
                    let runtime = runtime.clone();
                    let slider = slider_entity.clone();
                    let on_down = Rc::clone(&on_change);
                    let focus_down = focus.clone();
                    move |ev, window, cx| {
                        focus_down.focus(window, cx);
                        if DragPrecisionState::is_reset_gesture(ev.click_count, ev.modifiers) {
                            runtime.update(cx, |s, _| {
                                s.drag.finish();
                                s.live_value = default_value;
                            });
                            slider.update(cx, |s, cx| s.set_value(default_value, window, cx));
                            on_down(default_value, window, cx);
                            cx.notify(parent_view);
                        } else {
                            let next_val = runtime.update(cx, |s, _| {
                                let b = s.track_bounds?;
                                let usable = (b.size.height - FADER_THUMB_H).as_f32().max(1.0);
                                let start_y = b.top() + half_thumb;
                                let cur = s.live_value;
                                let cur_norm = DragPrecisionState::value_to_norm(cur, min, max);
                                let next_norm = s.drag.begin_track_press(
                                    ev.position.y,
                                    start_y,
                                    usable,
                                    cur_norm,
                                    cur,
                                    hit_radius,
                                    true,
                                );
                                if (next_norm - cur_norm).abs() > 1.0e-6 {
                                    let q = DragPrecisionState::quantize_value(
                                        next_norm, min, max, step,
                                    );
                                    s.live_value = q;
                                    Some(q)
                                } else {
                                    None
                                }
                            });
                            if let Some(val) = next_val {
                                slider.update(cx, |s, cx| s.set_value(val, window, cx));
                                on_down(val, window, cx);
                            }
                            cx.notify(parent_view);
                        }
                        cx.stop_propagation();
                    }
                })
                .child(WindowDragCapture::new(
                    {
                        let runtime = runtime.clone();
                        let slider = slider_entity.clone();
                        let on_move = Rc::clone(&on_change);
                        move |ev: &MouseMoveEvent, window, cx| {
                            if !runtime.read(cx).drag.active {
                                return;
                            }
                            if !ev.dragging() {
                                runtime.update(cx, |s, _| s.drag.finish());
                                cx.notify(parent_view);
                                return;
                            }
                            let fine = ev.modifiers.shift;
                            let next_val = runtime.update(cx, |s, _| {
                                let b = s.track_bounds?;
                                let usable = (b.size.height - FADER_THUMB_H).as_f32().max(1.0);
                                let norm = s.drag.update_drag(ev.position.y, usable, fine, true)?;
                                let eff_step = if fine && step > 0.0 { step * 0.1 } else { step };
                                let val =
                                    DragPrecisionState::quantize_value(norm, min, max, eff_step);
                                s.live_value = val;
                                Some(val)
                            });
                            if let Some(val) = next_val {
                                slider.update(cx, |s, cx| s.set_value(val, window, cx));
                                on_move(val, window, cx);
                                cx.notify(parent_view);
                            }
                            cx.stop_propagation();
                        }
                    },
                    {
                        let runtime = runtime.clone();
                        move |ev: &MouseUpEvent, _, cx| {
                            if ev.button != MouseButton::Left || !runtime.read(cx).drag.active {
                                return;
                            }
                            runtime.update(cx, |s, _| s.drag.finish());
                            cx.notify(parent_view);
                        }
                    },
                ))
                .on_scroll({
                    let runtime = runtime.clone();
                    let slider = slider_entity.clone();
                    let on_wheel = Rc::clone(&on_change);
                    move |ev, window, cx| {
                        let dy = ev.delta.pixel_delta(WHEEL_PIXEL_STEP_PX).y.as_f32()
                            / WHEEL_PIXEL_STEP_PX.as_f32();
                        if dy.abs() > 0.01 {
                            let fine = ev.modifiers.shift;
                            let eff_step = if fine && step > 0.0 { step * 0.1 } else { step };
                            let delta = if dy > 0.0 { eff_step } else { -eff_step };
                            let next = runtime.update(cx, |s, _| {
                                let next =
                                    clamp_and_quantize(s.live_value + delta, min, max, eff_step);
                                s.live_value = next;
                                next
                            });
                            slider.update(cx, |s, cx| s.set_value(next, window, cx));
                            on_wheel(next, window, cx);
                            cx.stop_propagation();
                        }
                    }
                })
                .capture_key_down({
                    let runtime = runtime.clone();
                    let slider = slider_entity;
                    let on_key = Rc::clone(&on_change);
                    move |ev: &KeyDownEvent, window, cx| {
                        let key = ev.keystroke.key.as_str();
                        let fine = ev.keystroke.modifiers.shift;
                        if key == "escape" {
                            let restored = runtime.update(cx, |s, _| {
                                let orig = s.drag.cancel()?;
                                s.live_value = orig;
                                Some(orig)
                            });
                            if let Some(orig) = restored {
                                cx.stop_active_drag(window);
                                slider.update(cx, |s, cx| s.set_value(orig, window, cx));
                                on_key(orig, window, cx);
                                cx.notify(parent_view);
                                cx.stop_propagation();
                            }
                            return;
                        }
                        if ev.keystroke.modifiers.control
                            || ev.keystroke.modifiers.alt
                            || ev.keystroke.modifiers.platform
                        {
                            return;
                        }
                        let eff_step = if fine && step > 0.0 { step * 0.1 } else { step };
                        let cur = runtime.read(cx).live_value;
                        let next = match key {
                            "up" | "right" => {
                                Some(clamp_and_quantize(cur + eff_step, min, max, eff_step))
                            }
                            "down" | "left" => {
                                Some(clamp_and_quantize(cur - eff_step, min, max, eff_step))
                            }
                            "pageup" => Some(clamp_and_quantize(cur + step * 10.0, min, max, step)),
                            "pagedown" => {
                                Some(clamp_and_quantize(cur - step * 10.0, min, max, step))
                            }
                            "home" => Some(max),
                            "end" => Some(min),
                            "0" | "delete" => Some(default_value),
                            _ => None,
                        };
                        if let Some(val) = next {
                            runtime.update(cx, |s, _| s.live_value = val);
                            slider.update(cx, |s, cx| s.set_value(val, window, cx));
                            on_key(val, window, cx);
                            cx.stop_propagation();
                        }
                    }
                });
        }

        shell
    }
}

/// Framed horizontal bank of [`VerticalFader`] bands (e.g. 10-band Graphic EQ).
#[derive(IntoElement)]
pub struct VerticalFaderBank {
    id: ElementId,
    faders: Vec<VerticalFader>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(VerticalFaderBank, id);

impl VerticalFaderBank {
    pub fn new(id: impl Into<ElementId>, faders: Vec<VerticalFader>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            faders,
            theme,
        }
    }
}

impl RenderOnce for VerticalFaderBank {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        SurfaceCard::recessed(self.theme)
            .id(self.id)
            .w_full()
            .px(metrics::SPACE_10)
            .py(metrics::SPACE_10)
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_4)
            .children(self.faders)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        Context, InputEvent as _, Modifiers, MouseDownEvent, MouseMoveEvent, Render, Role,
        TestAppContext, size,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;

    struct FaderHarness {
        theme: MonoTheme,
        gain: Rc<Cell<f32>>,
    }

    impl Render for FaderHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let gain_cell = self.gain.clone();
            div()
                .size_full()
                .p(metrics::SPACE_12)
                .child(VerticalFaderBank::new(
                    "eq-bank",
                    vec![
                        VerticalFader::new(
                            "band-1k",
                            "1k",
                            self.gain.get(),
                            -12.0,
                            12.0,
                            self.theme,
                        )
                        .step(1.0)
                        .on_change(move |v, _, _| gain_cell.set(v)),
                    ],
                    self.theme,
                ))
        }
    }

    #[gpui_kit::test]
    fn vertical_fader_exposes_slider_role_and_keyboard_stepping(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let gain = Rc::new(Cell::new(0.0));
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(240.), px(240.))),
            |_, cx| {
                cx.new(|_| FaderHarness {
                    theme,
                    gain: gain.clone(),
                })
            },
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let fader = window.find("band-1k");
            assert_eq!(fader.role(), Some(Role::Slider));
            window.press("tab", cx);
            window.press("up", cx);
            window.render_frame(cx);
            assert_eq!(gain.get(), 1.0);

            // Shift+Up steps finely by 0.1x.
            window.press("shift-up", cx);
            window.render_frame(cx);
            assert!((gain.get() - 1.1).abs() < 1e-4, "got {}", gain.get());

            // 0 / Delete resets to default_value (0.0).
            window.press("delete", cx);
            window.render_frame(cx);
            assert_eq!(gain.get(), 0.0);
        })
        .expect("verify vertical fader");
    }

    #[gpui_kit::test]
    fn vertical_fader_bipolar_fill_shift_drag_readout_and_escape_cancel(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let gain = Rc::new(Cell::new(6.0));
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(260.), px(260.))),
            |_, cx| {
                cx.new(|_| FaderHarness {
                    theme,
                    gain: gain.clone(),
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let fader_id = ElementId::from("band-1k");
            let thumb = window.find((fader_id.clone(), "thumb")).bounds().center();

            // Thumb grab (with 2px offset) must not jump AND reveals floating readout pill.
            let grab = point(thumb.x, thumb.y + px(2.));
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: grab,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(gain.get(), 6.0, "thumb grab must not jump");
            assert!(
                window.find((fader_id.clone(), "readout")).visible(),
                "floating readout pill must show during active drag"
            );

            // Drag upward by 42px normally -> increases gain toward +12 dB, then Escape cancels back to 6.0.
            window.dispatch_event(
                MouseMoveEvent {
                    position: point(grab.x, grab.y - px(42.)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert!(
                gain.get() > 6.0,
                "upward drag increases value, got {}",
                gain.get()
            );

            window.press("escape", cx);
            window.render_frame(cx);
            assert_eq!(gain.get(), 6.0, "Escape must restore initial_value");
            assert!(window.try_find((fader_id, "readout")).is_none());

            // Alt+Click resets to 0.0 dB default.
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: thumb,
                    modifiers: Modifiers {
                        alt: true,
                        ..Modifiers::default()
                    },
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(gain.get(), 0.0, "Alt+Click must reset to default_value");
        })
        .expect("verify vertical fader drag and reset");
    }

    #[gpui_kit::test]
    fn vertical_fader_continues_dragging_when_pointer_leaves_column_horizontally(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let gain = Rc::new(Cell::new(0.0));
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(260.), px(260.))),
            |_, cx| {
                cx.new(|_| FaderHarness {
                    theme,
                    gain: gain.clone(),
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let fader_id = ElementId::from("band-1k");
            let fader_bounds = window.find(fader_id.clone()).bounds();
            let thumb = window.find((fader_id.clone(), "thumb")).bounds().center();

            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: thumb,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);

            // Drag upward while moving 80px horizontally outside the narrow fader column.
            let outside_pos = point(fader_bounds.right() + px(80.), thumb.y - px(30.));
            window.dispatch_event(
                MouseMoveEvent {
                    position: outside_pos,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert!(
                gain.get() > 2.0,
                "expected vertical drag outside fader column horizontally to increase > +2.0 dB, got {}",
                gain.get()
            );

            // Releasing outside the column must terminate the active drag and hide the readout.
            window.dispatch_event(
                gpui_kit::MouseUpEvent {
                    button: MouseButton::Left,
                    position: outside_pos,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert!(
                window.try_find((fader_id, "readout")).is_none(),
                "outside mouse-up must end fader drag and hide readout"
            );
        })
        .expect("verify vertical fader drags cleanly outside column");
    }
}
