//! A fixed hit area around GPUI Base's accessible, RTL-aware slider with precision drag,
//! `Contain` thumb alignment by default, bipolar center-out fill, `Alt+Click`/`Double-Click`
//! reset, `Escape` drag revert, `Shift+Arrow` fine stepping, and opt-in wheel control.

use gpui_kit::base::slider::SliderValue;
use gpui_kit::base::{
    ElementExt as _, LayoutDirection, LogicalStyledExt as _, POPUP_PRIORITY, Positioner, Slider,
    SliderIndicator, SliderThumb, SliderTrack, TestSupportExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, Axis, Bounds, Context, DefiniteLength, Element, ElementId, Entity,
    GlobalElementId, InspectorElementId, IntoElement, KeyDownEvent, LayoutId, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, RenderOnce, Role, SharedString, Styled,
    Window, accesskit, div, point, px, relative,
};
use rv_ui_kit::cdk::drag_drop::WindowDragCapture;
use rv_ui_kit::cdk::portal::ElementPortal;
use rv_ui_kit::elevation::elevation_shadows;
use rv_ui_kit::interaction::DragPrecisionState;
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};
use std::cell::Cell;
use std::rc::Rc;

pub use gpui_kit::base::slider::{SliderEvent, SliderState, SliderValue as TrackSliderValue};

/// Visual track fill tone for [`TrackSlider`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrackSliderTone {
    /// Vermilion playback progress (`theme.accent`, default).
    #[default]
    Playback,
    /// Graphite volume slider (`theme.fg_2`).
    Volume,
}

/// Thumb alignment at the track's `0%` and `100%` extremes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThumbAlignment {
    /// Thumb center tracks `0%..=100%` of the indicator width (`±6 px` overhang).
    Center,
    /// Thumb stays 100% inside `[0, track_width]` with zero end overhang (default).
    #[default]
    Contain,
}

const SLIDER_THUMB_BORDER_PX: Pixels = px(1.5);
const BIPOLAR_NOTCH_W_PX: Pixels = px(1.);
const THUMB_HIT_PAD_PX: Pixels = px(4.);
const WHEEL_PIXEL_STEP_PX: Pixels = px(24.);

#[derive(Default)]
struct PrecisionDragBox {
    drag: DragPrecisionState,
}

fn commit_slider_exact(
    state: &mut SliderState,
    target: f32,
    window: &mut Window,
    cx: &mut Context<SliderState>,
) {
    let orig_step = state.step_value();
    state.set_step(0.0, window, cx);
    let delta = target - state.value().end();
    state.step_thumb(false, delta, window, cx);
    state.set_step(orig_step, window, cx);
}

fn synthetic_track_point(bounds: Bounds<Pixels>, norm: f32, rtl: bool) -> gpui_kit::Point<Pixels> {
    let n = norm.clamp(0.0, 1.0);
    let x = if rtl {
        bounds.right() - bounds.size.width * n
    } else {
        bounds.left() + bounds.size.width * n
    };
    point(x, bounds.center().y)
}

/// Domain-free slider skin backed by GPUI Base Slider + [`DragPrecisionState`].
#[derive(IntoElement, Debug)]
pub struct TrackSlider {
    id: ElementId,
    slider: Entity<SliderState>,
    label: SharedString,
    theme: MonoTheme,
    tone: TrackSliderTone,
    thumb_alignment: ThumbAlignment,
    bipolar_origin: Option<f32>,
    default_value: Option<f32>,
    wheel_step: Option<f32>,
    locked_zero_dbfs: bool,
    disabled: bool,
    always_show_thumb: bool,
    width: Option<Pixels>,
    min_width: Option<Pixels>,
    flex: bool,
    hover_track_height: DefiniteLength,
    drag_badge: Option<(ElementId, SharedString, SharedString)>,
}

impl TrackSlider {
    pub fn new(
        id: impl Into<ElementId>,
        slider: &Entity<SliderState>,
        label: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        let _ = SliderValue::Single(0.0);
        Self {
            id: id.into(),
            slider: slider.clone(),
            label: label.into(),
            theme,
            tone: TrackSliderTone::Playback,
            thumb_alignment: ThumbAlignment::Contain,
            bipolar_origin: None,
            default_value: None,
            wheel_step: None,
            locked_zero_dbfs: false,
            disabled: false,
            always_show_thumb: true,
            width: None,
            min_width: None,
            flex: false,
            hover_track_height: metrics::SPACE_6.into(),
            drag_badge: None,
        }
    }

    builder_setters! {
        tone: TrackSliderTone;
        thumb_alignment: ThumbAlignment;
        bipolar_origin: Option<f32>;
        opt default_value: f32;
        opt wheel_step: f32;
        /// Locks the volume slider at `0 dBFS` for bit-perfect hardware output.
        locked_zero_dbfs: bool;
        disabled: bool;
        always_show_thumb: bool;
        opt width: Pixels;
        opt min_width: Pixels;
        into hover_track_height: DefiniteLength;
    }

    /// Selects the graphite volume bar tone (`theme.fg_2`).
    pub fn volume_style(mut self) -> Self {
        self.tone = TrackSliderTone::Volume;
        self
    }

    /// Selects the vermilion playback progress tone (`theme.accent`).
    pub fn playback_style(mut self) -> Self {
        self.tone = TrackSliderTone::Playback;
        self
    }

    pub fn flex_1(mut self) -> Self {
        self.flex = true;
        self
    }

    /// Shows `text` in a non-interactive floating readout above the thumb while
    /// the slider is being dragged or keyboard-focused.
    pub fn drag_badge(
        mut self,
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        aria_label: impl Into<SharedString>,
    ) -> Self {
        self.drag_badge = Some((id.into(), text.into(), aria_label.into()));
        self
    }
}

impl RenderOnce for TrackSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let focus = window
            .use_keyed_state((id.clone(), "focus"), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focused = focus.is_focused(window);
        let keyboard_focused = focused && window.last_input_was_keyboard();
        let drag = window.use_keyed_state((id.clone(), "dragging"), cx, |_, _| false);
        let precision = window.use_keyed_state((id.clone(), "precision"), cx, |_, _| {
            PrecisionDragBox::default()
        });

        // A `Release` can arrive after the pointer-down that started the drag (keyboard
        // focus, a cancelled gesture, an unmounted-and-remounted slider). Clear the keyed
        // drag flag from the slider state itself so it never outlives the gesture.
        window.use_keyed_state((id.clone(), "drag-release"), cx, {
            let slider = self.slider.clone();
            let drag = drag.clone();
            let precision = precision.clone();
            move |_, cx| {
                cx.subscribe(&slider, move |_, _, event: &SliderEvent, cx| {
                    if matches!(event, SliderEvent::Release(_)) {
                        precision.update(cx, |p, _| p.drag.finish());
                        drag.update(cx, |dragging, cx| {
                            if *dragging {
                                *dragging = false;
                                cx.notify();
                            }
                        });
                    }
                })
            }
        });

        let effective_disabled = self.disabled || self.locked_zero_dbfs;
        let dragging = *drag.read(cx);
        let show_thumb = (!effective_disabled && (dragging || self.always_show_thumb))
            || (!self.locked_zero_dbfs && keyboard_focused);
        let expand_track = !effective_disabled && (dragging || keyboard_focused);
        let show_badge = !effective_disabled && (dragging || keyboard_focused);
        let (percentage, min_val, max_val) = {
            let s = self.slider.read(cx);
            let pct = if self.locked_zero_dbfs {
                1.0
            } else {
                s.percentage().end
            };
            (pct, s.min_value(), s.max_value())
        };
        let position = relative(percentage);
        let theme = self.theme;
        let fill_color = if self.locked_zero_dbfs {
            theme.fg_3
        } else {
            match self.tone {
                TrackSliderTone::Playback => theme.accent,
                TrackSliderTone::Volume => theme.fg_2,
            }
        };
        let group: SharedString = format!("track-slider-{id:?}").into();
        let hover_height = self.hover_track_height;
        let drag_badge = self.drag_badge.filter(|_| show_badge);
        let rtl = LayoutDirection::global(cx).is_rtl();
        let badge_gap = metrics::SPACE_4.to_pixels(window.rem_size());
        let thumb_size = metrics::SPACE_12;
        let thumb_px = thumb_size.to_pixels(window.rem_size());
        let track_bounds = window
            .use_keyed_state((id.clone(), "track-bounds"), cx, |_, _| {
                Rc::new(Cell::new(None::<Bounds<Pixels>>))
            })
            .read(cx)
            .clone();

        let origin_pct = self
            .bipolar_origin
            .map(|origin| DragPrecisionState::value_to_norm(origin, min_val, max_val));

        let fill_layer: Option<AnyElement> = match self.thumb_alignment {
            ThumbAlignment::Center => {
                if let Some(orig) = origin_pct {
                    let start = orig.min(percentage);
                    let width = (percentage - orig).abs();
                    Some(
                        div()
                            .absolute()
                            .inset_0()
                            .child(
                                div()
                                    .absolute()
                                    .top(relative(0.5))
                                    .mt(-metrics::SPACE_4)
                                    .inset_s(relative(orig), cx)
                                    .ms(-BIPOLAR_NOTCH_W_PX * 0.5, cx)
                                    .w(BIPOLAR_NOTCH_W_PX)
                                    .h(metrics::SPACE_8)
                                    .bg(theme.border_strong),
                            )
                            .when(width > 0.0, |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .inset_s(relative(start), cx)
                                        .w(relative(width))
                                        .h_full()
                                        .rounded_full()
                                        .bg(fill_color),
                                )
                            })
                            .into_any_element(),
                    )
                } else {
                    Some(
                        div()
                            .absolute()
                            .inset_s(px(0.), cx)
                            .w(position)
                            .h_full()
                            .rounded_full()
                            .bg(fill_color)
                            .into_any_element(),
                    )
                }
            }
            ThumbAlignment::Contain => {
                // Span `[thumb_size * 0.5, width - thumb_size * 0.5]` so percentages align
                // 1:1 with the contained thumb center at every value and in LTR/RTL.
                let half_thumb = thumb_size * 0.5;
                if let Some(orig) = origin_pct {
                    let start = orig.min(percentage);
                    let width = (percentage - orig).abs();
                    Some(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(half_thumb)
                            .right(half_thumb)
                            .child(
                                div()
                                    .absolute()
                                    .top(relative(0.5))
                                    .mt(-metrics::SPACE_4)
                                    .inset_s(relative(orig), cx)
                                    .ms(-BIPOLAR_NOTCH_W_PX * 0.5, cx)
                                    .w(BIPOLAR_NOTCH_W_PX)
                                    .h(metrics::SPACE_8)
                                    .bg(theme.border_strong),
                            )
                            .when(width > 0.0, |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .inset_s(relative(start), cx)
                                        .w(relative(width))
                                        .rounded_full()
                                        .bg(fill_color),
                                )
                            })
                            .into_any_element(),
                    )
                } else if percentage > 0.0 {
                    Some(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(half_thumb)
                            .right(half_thumb)
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .inset_s(-half_thumb, cx)
                                    .inset_e(relative((1.0 - percentage).clamp(0.0, 1.0)), cx)
                                    .rounded_full()
                                    .bg(fill_color),
                            )
                            .into_any_element(),
                    )
                } else {
                    None
                }
            }
        };

        let mut thumb_el = SliderThumb::new(&self.slider)
            .disabled(effective_disabled)
            .absolute()
            .top(relative(0.5))
            .mt(-metrics::SPACE_6)
            .inset_s(position, cx);
        thumb_el = match self.thumb_alignment {
            ThumbAlignment::Center => thumb_el.ms(-metrics::SPACE_6, cx),
            ThumbAlignment::Contain => thumb_el.ms(-thumb_size * percentage, cx),
        };
        thumb_el = thumb_el
            .size(thumb_size)
            .rounded_full()
            .bg(theme.slider_thumb)
            .border(SLIDER_THUMB_BORDER_PX)
            .border_color(if keyboard_focused {
                theme.focus
            } else {
                fill_color
            })
            .opacity(if show_thumb { 1. } else { 0. })
            .when(!effective_disabled, |this| {
                this.group_hover(group.clone(), |style| style.opacity(1.))
            });

        let thumb_alignment = self.thumb_alignment;
        let default_value = self.default_value;
        let slider_for_surface = self.slider.clone();
        let drag_surface = (!effective_disabled).then(|| {
            let bounds_down = Rc::clone(&track_bounds);
            let slider_down = slider_for_surface.clone();
            let drag_down = drag.clone();
            let prec_down = precision.clone();
            let focus_down = focus.clone();

            div()
                .id((id.clone(), "drag-surface"))
                .test_support()
                .absolute()
                .inset_0()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    focus_down.focus(window, cx);
                    if DragPrecisionState::is_reset_gesture(ev.click_count, ev.modifiers)
                        && let Some(def) = default_value
                    {
                        prec_down.update(cx, |p, _| p.drag.finish());
                        drag_down.update(cx, |d, cx| {
                            *d = false;
                            cx.notify();
                        });
                        slider_down.update(cx, |s, cx| commit_slider_exact(s, def, window, cx));
                        cx.stop_propagation();
                        return;
                    }
                    drag_down.update(cx, |d, cx| {
                        *d = true;
                        cx.notify();
                    });
                    if let Some(b) = bounds_down.get() {
                        let (usable_left, usable_w) = match thumb_alignment {
                            ThumbAlignment::Center => (b.left(), b.size.width.as_f32().max(1.0)),
                            ThumbAlignment::Contain => (
                                b.left() + thumb_px * 0.5,
                                (b.size.width - thumb_px).as_f32().max(1.0),
                            ),
                        };
                        let (cur_norm, cur_val) = {
                            let s = slider_down.read(cx);
                            (s.percentage().end, s.value().end())
                        };
                        let hit_radius = (thumb_px * 0.5 + THUMB_HIT_PAD_PX).as_f32();
                        let next_norm = prec_down.update(cx, |p, _| {
                            p.drag.begin_track_press(
                                ev.position.x,
                                usable_left,
                                usable_w,
                                cur_norm,
                                cur_val,
                                hit_radius,
                                rtl,
                            )
                        });
                        if (next_norm - cur_norm).abs() > 1.0e-6 {
                            let pt = synthetic_track_point(b, next_norm, rtl);
                            slider_down.update(cx, |s, cx| {
                                s.update_value_by_position(Axis::Horizontal, pt, false, window, cx);
                            });
                        }
                    }
                    cx.stop_propagation();
                })
        });
        let drag_capture = (!effective_disabled).then(|| {
            let bounds_move = Rc::clone(&track_bounds);
            let slider_move = slider_for_surface.clone();
            let slider_up = slider_for_surface;
            let drag_move = drag.clone();
            let drag_up = drag.clone();
            let prec_move = precision.clone();
            let prec_up = precision.clone();

            WindowDragCapture::new(
                move |ev: &MouseMoveEvent, window, cx| {
                    if !*drag_move.read(cx) {
                        return;
                    }
                    if !ev.dragging() {
                        prec_move.update(cx, |p, _| p.drag.finish());
                        slider_move.update(cx, |s, cx| s.handle_release(cx));
                        drag_move.update(cx, |d, cx| {
                            *d = false;
                            cx.notify();
                        });
                        return;
                    }
                    let Some(b) = bounds_move.get() else {
                        return;
                    };
                    let usable_w = match thumb_alignment {
                        ThumbAlignment::Center => b.size.width.as_f32().max(1.0),
                        ThumbAlignment::Contain => (b.size.width - thumb_px).as_f32().max(1.0),
                    };
                    let fine = ev.modifiers.shift;
                    let next_norm = prec_move.update(cx, |p, _| {
                        p.drag.update_drag(ev.position.x, usable_w, fine, rtl)
                    });
                    if let Some(norm) = next_norm {
                        let pt = synthetic_track_point(b, norm, rtl);
                        slider_move.update(cx, |s, cx| {
                            let orig_step = s.step_value();
                            if fine && orig_step > 0.0 {
                                s.set_step(orig_step * 0.1, window, cx);
                            }
                            s.update_value_by_position(Axis::Horizontal, pt, false, window, cx);
                            if fine && orig_step > 0.0 {
                                s.set_step(orig_step, window, cx);
                            }
                        });
                    }
                    cx.stop_propagation();
                },
                move |ev: &MouseUpEvent, _, cx| {
                    if ev.button != MouseButton::Left || !*drag_up.read(cx) {
                        return;
                    }
                    prec_up.update(cx, |p, _| p.drag.finish());
                    slider_up.update(cx, |s, cx| s.handle_release(cx));
                    drag_up.update(cx, |d, cx| {
                        if *d {
                            *d = false;
                            cx.notify();
                        }
                    });
                },
            )
        });

        let control = Slider::new(&self.slider)
            .h(metrics::CONTROL_H_SM)
            .w_full()
            .disabled(effective_disabled)
            .accessibility_label(self.label)
            .when(effective_disabled, |this| {
                this.opacity(if self.locked_zero_dbfs { 0.65 } else { 0.45 })
                    .cursor_default()
            })
            .when(!effective_disabled || focused, |this| {
                this.track_focus(&focus.clone().tab_stop(!effective_disabled))
            })
            .child(
                SliderTrack::new(&self.slider)
                    .disabled(effective_disabled)
                    .group(group.clone())
                    .h(metrics::CONTROL_H_SM)
                    .w_full()
                    .flex()
                    .items_center()
                    .child(
                        SliderIndicator::new(&self.slider)
                            .relative()
                            .w_full()
                            .h(metrics::SPACE_4)
                            .rounded_full()
                            .bg(theme.border_strong)
                            .on_prepaint({
                                let track_bounds = Rc::clone(&track_bounds);
                                let badge_visible = show_badge;
                                move |bounds, window, cx| {
                                    let previous = track_bounds.replace(Some(bounds));
                                    // The deferred readout is anchored to prepaint bounds;
                                    // when those change while it is visible (first frame or
                                    // a resize during keyboard focus) redraw once so it
                                    // immediately tracks the new position.
                                    if badge_visible && previous != Some(bounds) {
                                        window.defer(cx, |window, _| window.refresh());
                                    }
                                }
                            })
                            .when(expand_track, |this| this.h(hover_height))
                            .when(!effective_disabled, |this| {
                                this.group_hover(group, move |style| style.h(hover_height))
                            })
                            .children(fill_layer)
                            .child(thumb_el),
                    )
                    .children(drag_surface)
                    .when_some(drag_badge, |this, (badge_id, badge_text, badge_aria)| {
                        let Some(bounds) = track_bounds.get() else {
                            return this;
                        };
                        let center_offset = match thumb_alignment {
                            ThumbAlignment::Center => bounds.size.width * percentage,
                            ThumbAlignment::Contain => {
                                thumb_px * 0.5 + (bounds.size.width - thumb_px) * percentage
                            }
                        };
                        let thumb_x = if rtl {
                            bounds.right() - center_offset
                        } else {
                            bounds.left() + center_offset
                        };
                        let thumb_top = bounds.center().y - thumb_px * 0.5;
                        this.child(
                            ElementPortal::new(
                                Positioner::corner(
                                    Anchor::BottomCenter,
                                    point(thumb_x, thumb_top - badge_gap),
                                )
                                .margin(badge_gap)
                                .child(
                                    div()
                                        .id(badge_id)
                                        .test_support()
                                        .aria_label(badge_aria)
                                        .bg(theme.fg)
                                        .text_color(theme.bg)
                                        .text_size(metrics::FONT_SIZE_XS)
                                        .whitespace_nowrap()
                                        .font_features(tabular_font_features())
                                        .px(metrics::SPACE_6)
                                        .py(metrics::SPACE_2)
                                        .rounded(metrics::RADIUS_SM)
                                        .shadow(elevation_shadows(
                                            rv_core::ElevationLevel::Popover,
                                            &theme,
                                        ))
                                        .child(badge_text),
                                ),
                            )
                            .priority(POPUP_PRIORITY),
                        )
                    }),
            );

        let identified = IdentifiedSlider {
            id: id.clone(),
            element: control.render(window, cx).into_element(),
        };

        let mut shell = div()
            .h(metrics::CONTROL_H_SM)
            .when(self.flex, |this| this.flex_1().min_w_0())
            .when_some(self.width, |this, width| this.w(width))
            .when_some(self.min_width, |this, width| this.min_w(width))
            .child(identified)
            .children(drag_capture);

        if !effective_disabled {
            let slider_key = self.slider.clone();
            let prec_key = precision;
            let drag_key = drag;
            shell = shell.capture_key_down(move |ev: &KeyDownEvent, window, cx| {
                let key = ev.keystroke.key.as_str();
                let mods = ev.keystroke.modifiers;
                if key == "escape" {
                    let cancel_val = prec_key.update(cx, |p, _| p.drag.cancel());
                    if let Some(initial) = cancel_val {
                        cx.stop_active_drag(window);
                        drag_key.update(cx, |d, cx| {
                            *d = false;
                            cx.notify();
                        });
                        slider_key.update(cx, |s, cx| commit_slider_exact(s, initial, window, cx));
                        cx.stop_propagation();
                    }
                    return;
                }
                if mods.shift && !mods.control && !mods.alt && !mods.platform {
                    let sign = match key {
                        "right" => Some(if rtl { -1.0 } else { 1.0 }),
                        "left" => Some(if rtl { 1.0 } else { -1.0 }),
                        "up" => Some(1.0),
                        "down" => Some(-1.0),
                        _ => None,
                    };
                    if let Some(dir) = sign {
                        slider_key.update(cx, |s, cx| {
                            let orig_step = s.step_value();
                            let base_step = s.accessibility_step();
                            let fine = base_step * 0.1;
                            if orig_step > 0.0 {
                                s.set_step(fine, window, cx);
                            }
                            s.step_thumb(false, dir * fine, window, cx);
                            if orig_step > 0.0 {
                                s.set_step(orig_step, window, cx);
                            }
                        });
                        cx.stop_propagation();
                        return;
                    }
                }
                if !mods.modified()
                    && matches!(key, "0" | "delete")
                    && let Some(def) = default_value
                {
                    slider_key.update(cx, |s, cx| commit_slider_exact(s, def, window, cx));
                    cx.stop_propagation();
                }
            });

            if let Some(wheel) = self.wheel_step {
                let slider_wheel = self.slider;
                shell = shell.on_scroll(move |ev, window, cx| {
                    let dy = ev.delta.pixel_delta(WHEEL_PIXEL_STEP_PX).y.as_f32()
                        / WHEEL_PIXEL_STEP_PX.as_f32();
                    if dy.abs() > 0.01 && wheel > 0.0 && wheel.is_finite() {
                        let fine = ev.modifiers.shift;
                        let step = if fine { wheel * 0.1 } else { wheel };
                        let delta = if dy > 0.0 { step } else { -step };
                        slider_wheel.update(cx, |s, cx| {
                            let orig_step = s.step_value();
                            s.set_step(step, window, cx);
                            s.step_thumb(false, delta, window, cx);
                            s.set_step(orig_step, window, cx);
                        });
                        cx.stop_propagation();
                    }
                });
            }
        }

        shell.into_any_element()
    }
}

// GPUI Kit generates the slider ID. Supply the caller selector on that same element.
pub(crate) struct IdentifiedSlider<E> {
    pub(crate) id: ElementId,
    pub(crate) element: E,
}

impl<E: Element> Element for IdentifiedSlider<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.element.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.element.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.element
            .prepaint(id, inspector, bounds, layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element
            .paint(id, inspector, bounds, layout, prepaint, window, cx);
    }

    fn a11y_role(&self) -> Option<Role> {
        self.element.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.element.write_a11y_info(node);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        Context, InputEvent as _, Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render,
        TestAppContext, div, size,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    struct SliderHarness {
        slider: Entity<SliderState>,
        disabled: bool,
        theme: MonoTheme,
        always: bool,
    }

    impl Render for SliderHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .child(
                    TrackSlider::new("test-seek", &self.slider, "Seek", self.theme)
                        .always_show_thumb(self.always)
                        .width(px(200.))
                        .min_width(px(100.))
                        .hover_track_height(px(8.))
                        .disabled(self.disabled),
                )
                .child(div().id("outside-slider").test_support().size(px(40.)))
        }
    }

    struct DragBadgeHarness {
        slider: Entity<SliderState>,
        theme: MonoTheme,
    }

    impl Render for DragBadgeHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .p(px(40.))
                .child(
                    TrackSlider::new("test-vol", &self.slider, "Volume", self.theme)
                        .width(px(120.))
                        .drag_badge("test-vol-badge", "75%", "Volume: 75%"),
                )
                .child(div().id("outside-slider").test_support().size(px(40.)))
        }
    }

    struct NarrowDragBadgeHarness {
        slider: Entity<SliderState>,
        theme: MonoTheme,
        label: SharedString,
        disabled: bool,
    }

    impl Render for NarrowDragBadgeHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().p(px(40.)).child(
                TrackSlider::new("test-narrow", &self.slider, "Volume", self.theme)
                    .width(px(56.))
                    .disabled(self.disabled)
                    .drag_badge("test-narrow-badge", self.label.clone(), self.label.clone()),
            )
        }
    }

    #[gpui_kit::test]
    fn narrow_drag_badge_keeps_multi_word_muted_labels_on_one_line_and_disabled_suppresses_it(
        cx: &mut TestAppContext,
    ) {
        for label in ["Son coupé", "Без звука"] {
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
            let label: SharedString = label.into();
            let (window, _) = rv_ui_kit::test_support::open_test_window(
                cx,
                Some(size(px(260.), px(140.))),
                |_, cx| {
                    cx.new(|cx| NarrowDragBadgeHarness {
                        slider: cx.new(|_| SliderState::new().default_value(75.)),
                        theme: MonoTheme::resolve(
                            ColorThemeId::ArchivalStone,
                            ThemePreference::Dark,
                            true,
                        ),
                        label: label.clone(),
                        disabled: false,
                    })
                },
            );
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.press("tab", cx);
                let badge = window.find("test-narrow-badge");
                assert!(badge.visible(), "{label} must surface while focused");
                let expected: &str = &label;
                assert_eq!(badge.label(), Some(expected));
                // The readout is content-sized: two wrapped lines would double this.
                assert!(
                    badge.bounds().size.height <= px(22.),
                    "{label} badge wrapped onto {}px",
                    f32::from(badge.bounds().size.height)
                );
            })
            .unwrap();
        }

        // A disabled slider never arms the badge, even under a press.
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
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(260.), px(140.))),
            |_, cx| {
                cx.new(|cx| NarrowDragBadgeHarness {
                    slider: cx.new(|_| SliderState::new().default_value(75.)),
                    theme: MonoTheme::resolve(
                        ColorThemeId::ArchivalStone,
                        ThemePreference::Dark,
                        true,
                    ),
                    label: SharedString::from("Son coupé"),
                    disabled: true,
                })
            },
        );
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let center = window.find("test-narrow").bounds().center();
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: center,
                    modifiers: window.modifiers(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert!(
                window.try_find("test-narrow-badge").is_none(),
                "a disabled slider must not paint its drag badge"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn track_slider_drag_badge_shows_only_on_drag_or_keyboard_focus_and_preserves_24px_bounds(
        cx: &mut TestAppContext,
    ) {
        for locale in [Locale::EnUs, Locale::Ar] {
            cx.update(|cx| {
                rv_ui_kit::theme::init(cx);
                apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    ThemePreference::Dark,
                    locale,
                    true,
                    UiFontSize::Default,
                    cx,
                );
            });
            let (window, _) = rv_ui_kit::test_support::open_test_window(
                cx,
                Some(size(px(320.), px(160.))),
                |_, cx| {
                    cx.new(|cx| DragBadgeHarness {
                        slider: cx.new(|_| SliderState::new().default_value(75.)),
                        theme: MonoTheme::resolve(
                            ColorThemeId::ArchivalStone,
                            ThemePreference::Dark,
                            true,
                        ),
                    })
                },
            );
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let rest = window.find("test-vol").bounds();
                assert_eq!(rest.size, size(px(120.), px(24.)));
                assert!(window.try_find("test-vol-badge").is_none());

                // Passive hover never reveals the readout.
                window.hover("test-vol", cx);
                assert!(window.try_find("test-vol-badge").is_none());

                // Keyboard focus reveals it without changing the fixed control bounds.
                window.press("tab", cx);
                let badge = window.find("test-vol-badge");
                assert!(badge.visible());
                assert_eq!(badge.label(), Some("Volume: 75%"));
                assert_eq!(window.find("test-vol").bounds(), rest);

                // Blurring (pointer interaction elsewhere) hides it again.
                window.click("outside-slider", cx);
                assert!(window.try_find("test-vol-badge").is_none());

                // Pressing on the thumb shows it while the pointer stays down.
                let thumb = window
                    .within("test-vol")
                    .find(("slider-thumb", 0_u32))
                    .bounds()
                    .center();
                window.dispatch_event(
                    MouseDownEvent {
                        button: MouseButton::Left,
                        position: thumb,
                        modifiers: window.modifiers(),
                        click_count: 1,
                        first_mouse: false,
                    }
                    .to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
                let badge = window.find("test-vol-badge");
                assert!(badge.visible());
                assert!(badge.bounds().bottom() <= window.find("test-vol").bounds().center().y);

                // Release ends the drag and hides it.
                window.dispatch_event(
                    MouseUpEvent {
                        button: MouseButton::Left,
                        position: thumb,
                        modifiers: window.modifiers(),
                        click_count: 1,
                    }
                    .to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
                assert!(window.try_find("test-vol-badge").is_none());
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn track_slider_keeps_fixed_24px_bounds_across_rest_hover_and_focus(cx: &mut TestAppContext) {
        for locale in [Locale::EnUs, Locale::Ar] {
            cx.update(|cx| {
                rv_ui_kit::theme::init(cx);
                apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    ThemePreference::Dark,
                    locale,
                    true,
                    UiFontSize::Default,
                    cx,
                );
            });
            let (window, view) = rv_ui_kit::test_support::open_test_window(
                cx,
                Some(size(px(300.), px(80.))),
                |_, cx| {
                    cx.new(|cx| SliderHarness {
                        slider: cx.new(|_| SliderState::new().default_value(50.)),
                        disabled: false,
                        theme: MonoTheme::resolve(
                            ColorThemeId::ArchivalStone,
                            ThemePreference::Dark,
                            true,
                        ),
                        always: false,
                    })
                },
            );
            cx.run_until_parked();
            let slider = cx.update(|cx| view.read(cx).slider.clone());
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let rest = window.find("test-seek");
                assert_eq!(rest.role(), Some(Role::Slider));
                assert_eq!(rest.label(), Some("Seek"));
                assert_eq!(rest.bounds().size, size(px(200.), px(24.)));
                assert_eq!(
                    window
                        .within("test-seek")
                        .find("slider-bar-container")
                        .bounds()
                        .size
                        .height,
                    px(24.)
                );
                assert_eq!(window.find("test-seek").focused(), Some(false));
                let thumb = window
                    .within("test-seek")
                    .find(("slider-thumb", 0_u32))
                    .bounds();
                assert_eq!(thumb.size, size(px(12.), px(12.)));
                assert_eq!(thumb.center().y, rest.bounds().center().y);
                window.hover("test-seek", cx);
                assert_eq!(window.find("test-seek").bounds(), rest.bounds());
                assert_eq!(
                    window
                        .within("test-seek")
                        .find(("slider-thumb", 0_u32))
                        .bounds()
                        .center()
                        .y,
                    thumb.center().y
                );
                window.press("tab", cx);
                assert_eq!(window.find("test-seek").focused(), Some(true));
                assert_eq!(window.find("test-seek").bounds(), rest.bounds());
                window.press("right", cx);
                assert_eq!(
                    slider.read(cx).value().end(),
                    if locale == Locale::Ar { 49. } else { 51. }
                );
            })
            .unwrap();
            view.update(cx, |view, cx| {
                view.disabled = true;
                cx.notify();
            });
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("test-seek").disabled(), Some(true));
                let before = slider.read(cx).value();
                window.press("right", cx);
                assert_eq!(slider.read(cx).value(), before);
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn light_thumb_is_white_and_pointer_release_never_sticks_keyboard_focus(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false);
        assert_ne!(theme.slider_thumb, theme.fg);
        let thumb_rgb = gpui_kit::Rgba::from(theme.slider_thumb);
        assert_eq!((thumb_rgb.r, thumb_rgb.g, thumb_rgb.b), (1., 1., 1.));
        let window = cx.open_window(size(px(320.), px(100.)), |_, cx| SliderHarness {
            slider: cx.new(|_| SliderState::new().default_value(50.)),
            disabled: false,
            theme,
            always: false,
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("test-seek", cx);
            window.hover("outside-slider", cx);
            window.render_frame(cx);
            assert!(!window.last_input_was_keyboard());
            assert!(
                !window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background.as_solid() == Some(theme.slider_thumb))
            );
            assert!(
                !window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == theme.focus)
            );
            let thumb = window
                .within("test-seek")
                .find(("slider-thumb", 0_u32))
                .bounds()
                .center();
            let outside = window.find("outside-slider").bounds().center();
            window.drag(thumb, outside, cx);
            window.render_frame(cx);
            assert!(
                !window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background.as_solid() == Some(theme.slider_thumb))
            );
            window.press("tab", cx);
            window.render_frame(cx);
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background.as_solid() == Some(theme.slider_thumb))
            );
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
                view.always = true;
                cx.notify();
            })
            .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.hover("outside-slider", cx);
            window.render_frame(cx);
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background.as_solid() == Some(theme.slider_thumb))
            );
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == theme.accent)
            );
            assert_eq!(window.find("test-seek").bounds().size.height, px(24.));
        })
        .unwrap();
    }

    struct BipolarContainHarness {
        slider: Entity<SliderState>,
        theme: MonoTheme,
    }

    impl Render for BipolarContainHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().p(px(20.)).child(
                TrackSlider::new(("pan", 1_usize), &self.slider, "Pan", self.theme)
                    .width(px(120.))
                    .thumb_alignment(ThumbAlignment::Contain)
                    .bipolar_origin(Some(0.0))
                    .default_value(0.0)
                    .wheel_step(1.0),
            )
        }
    }

    #[gpui_kit::test]
    fn track_slider_contain_bipolar_shift_fine_drag_and_reset(cx: &mut TestAppContext) {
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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let (window, view) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(220.), px(100.))),
            |_, cx| {
                let slider = cx.new(|_| {
                    SliderState::new()
                        .min(-50.0)
                        .max(50.0)
                        .step(1.0)
                        .default_value(50.0)
                });
                cx.new(|_| BipolarContainHarness { slider, theme })
            },
        );
        let slider = cx.update(|cx| view.read(cx).slider.clone());

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let root_bounds = window.find(("pan", 1_usize)).bounds();
            let thumb_max = window
                .within(("pan", 1_usize))
                .find(("slider-thumb", 0_u32))
                .bounds();
            // ThumbAlignment::Contain keeps thumb 100% inside track at max (100%).
            assert!(thumb_max.right() <= root_bounds.right() + px(0.5));
            assert!(thumb_max.left() >= root_bounds.left() - px(0.5));

            // Alt+Click resets to default_value (0.0).
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: thumb_max.center(),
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
            assert_eq!(slider.read(cx).value().end(), 0.0);

            // Shift+Right steps finely by 0.1x.
            window.press("shift-right", cx);
            window.render_frame(cx);
            assert!((slider.read(cx).value().end() - 0.1).abs() < 1e-4);

            // Shift+Drag moves incrementally without jumping.
            let thumb = window
                .within(("pan", 1_usize))
                .find(("slider-thumb", 0_u32))
                .bounds()
                .center();
            let grab = point(thumb.x + px(2.), thumb.y);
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
            let before_drag = slider.read(cx).value().end();
            window.dispatch_event(
                MouseMoveEvent {
                    position: point(grab.x + px(20.), grab.y),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers {
                        shift: true,
                        ..Modifiers::default()
                    },
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            let after_shift_drag = slider.read(cx).value().end();
            assert!(
                after_shift_drag > before_drag && after_shift_drag < before_drag + 5.0,
                "expected 0.1x fine drag from {before_drag}, got {after_shift_drag}"
            );

            // Escape cancels drag back to initial value before drag started.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!((slider.read(cx).value().end() - before_drag).abs() < 1e-4);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn track_slider_continues_dragging_outside_vertical_and_horizontal_bounds(
        cx: &mut TestAppContext,
    ) {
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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let (window, view) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(320.), px(160.))),
            |_, cx| {
                let slider = cx.new(|_| SliderState::new().default_value(50.));
                cx.new(|_| SliderHarness {
                    slider,
                    disabled: false,
                    theme,
                    always: true,
                })
            },
        );
        let slider = cx.update(|cx| view.read(cx).slider.clone());
        let releases = Rc::new(Cell::new(0usize));
        {
            let releases = Rc::clone(&releases);
            cx.update(|cx| {
                cx.subscribe(&slider, move |_, ev: &SliderEvent, _| {
                    if matches!(ev, SliderEvent::Release(_)) {
                        releases.set(releases.get() + 1);
                    }
                })
                .detach();
            });
        }

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let track_bounds = window
                .within("test-seek")
                .find("slider-bar-container")
                .bounds();
            let thumb = window
                .within("test-seek")
                .find(("slider-thumb", 0_u32))
                .bounds()
                .center();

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

            // Drag +40px rightward while 60px below the 24px strip (outside hitbox).
            window.dispatch_event(
                MouseMoveEvent {
                    position: point(thumb.x + px(40.), track_bounds.bottom() + px(60.)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            let mid_val = slider.read(cx).value().end();
            assert!(
                mid_val > 60.0,
                "expected drag outside vertical strip bounds to keep tracking (>60), got {mid_val}"
            );

            // Continue dragging past the right track edge while still below the strip.
            let outside_end = point(
                track_bounds.right() + px(50.),
                track_bounds.bottom() + px(60.),
            );
            window.dispatch_event(
                MouseMoveEvent {
                    position: outside_end,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert!(
                (slider.read(cx).value().end() - 100.0).abs() <= 0.5,
                "expected drag past right edge to clamp cleanly at 100.0, got {}",
                slider.read(cx).value().end()
            );

            // Releasing outside the strip must finish the drag and emit Release.
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position: outside_end,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        })
        .expect("verify track slider drags outside bounds");
        cx.run_until_parked();
        assert!(
            releases.get() >= 1,
            "releasing outside slider bounds must emit SliderEvent::Release"
        );
    }

    #[gpui_kit::test]
    fn track_slider_contain_fill_and_bipolar_notch_align_with_thumb_center(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{Bounds, ScaledPixels};

        struct ContainAlignHarness {
            slider: Entity<SliderState>,
            theme: MonoTheme,
            bipolar_origin: Option<f32>,
        }

        impl Render for ContainAlignHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().p(px(24.)).child(
                    TrackSlider::new("align-slider", &self.slider, "Align", self.theme)
                        .width(px(120.))
                        .thumb_alignment(ThumbAlignment::Contain)
                        .bipolar_origin(self.bipolar_origin)
                        .always_show_thumb(true),
                )
            }
        }

        let colors_match = |actual: gpui_kit::Rgba, expected: gpui_kit::Rgba| -> bool {
            (actual.r - expected.r).abs() < 0.02
                && (actual.g - expected.g).abs() < 0.02
                && (actual.b - expected.b).abs() < 0.02
        };

        let find_track_quad = |window: &Window, theme: &MonoTheme| -> Bounds<ScaledPixels> {
            let scale = window.scale_factor();
            let root = window.find("align-slider").bounds().scale(scale);
            let expected = gpui_kit::Rgba::from(theme.border_strong);
            window
                .painted_quads()
                .into_iter()
                .find(|q| {
                    q.bounds.top() >= root.top()
                        && q.bounds.bottom() <= root.bottom()
                        && q.bounds.size.width > px(60.).scale(scale)
                        && q.background
                            .as_solid()
                            .is_some_and(|bg| colors_match(gpui_kit::Rgba::from(bg), expected))
                })
                .expect("track quad")
                .bounds
        };

        let find_fill_quad = |window: &Window, theme: &MonoTheme| -> Bounds<ScaledPixels> {
            let scale = window.scale_factor();
            let root = window.find("align-slider").bounds().scale(scale);
            let expected = gpui_kit::Rgba::from(theme.accent);
            window
                .painted_quads()
                .into_iter()
                .find(|q| {
                    q.bounds.top() >= root.top()
                        && q.bounds.bottom() <= root.bottom()
                        && q.bounds.size.height <= px(10.).scale(scale)
                        && q.bounds.size.width > ScaledPixels::from(0.5)
                        && q.background
                            .as_solid()
                            .is_some_and(|bg| colors_match(gpui_kit::Rgba::from(bg), expected))
                })
                .expect("fill quad")
                .bounds
        };

        let find_notch_quad = |window: &Window, theme: &MonoTheme| -> Bounds<ScaledPixels> {
            let scale = window.scale_factor();
            let root = window.find("align-slider").bounds().scale(scale);
            let expected = gpui_kit::Rgba::from(theme.border_strong);
            window
                .painted_quads()
                .into_iter()
                .find(|q| {
                    q.bounds.top() >= root.top()
                        && q.bounds.bottom() <= root.bottom()
                        && q.bounds.size.width <= px(2.).scale(scale)
                        && q.bounds.size.height >= px(6.).scale(scale)
                        && q.background
                            .as_solid()
                            .is_some_and(|bg| colors_match(gpui_kit::Rgba::from(bg), expected))
                })
                .expect("bipolar notch quad")
                .bounds
        };

        for locale in [Locale::EnUs, Locale::Ar] {
            cx.update(|cx| {
                rv_ui_kit::theme::init(cx);
                apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    ThemePreference::Dark,
                    locale,
                    true,
                    UiFontSize::Default,
                    cx,
                );
            });
            let theme =
                MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);

            // 1) Unipolar Contain fill must meet thumb center cleanly at 5%, 50%, 95%.
            let (window, view) = rv_ui_kit::test_support::open_test_window(
                cx,
                Some(size(px(220.), px(100.))),
                |_, cx| {
                    let slider = cx.new(|_| SliderState::new().min(0.).max(100.).default_value(5.));
                    cx.new(|_| ContainAlignHarness {
                        slider,
                        theme,
                        bipolar_origin: None,
                    })
                },
            );
            let slider = cx.update(|cx| view.read(cx).slider.clone());
            for val in [5.0, 50.0, 95.0] {
                cx.update_window(window, |_, window, cx| {
                    slider.update(cx, |s, cx| s.set_value(val, window, cx));
                    window.render_frame(cx);
                    let scale = window.scale_factor();
                    let tol = 0.75 * scale;
                    let track = find_track_quad(window, &theme);
                    let fill = find_fill_quad(window, &theme);
                    let thumb = window
                        .within("align-slider")
                        .find(("slider-thumb", 0_u32))
                        .bounds()
                        .scale(scale);
                    if locale == Locale::Ar {
                        assert!(
                            (fill.right() - track.right()).0.abs() <= tol,
                            "{locale:?} val={val}: RTL fill start {:?} != track right {:?}",
                            fill.right(),
                            track.right()
                        );
                        assert!(
                            (fill.left() - thumb.center().x).0.abs() <= tol,
                            "{locale:?} val={val}: RTL fill left {:?} != thumb center x {:?}",
                            fill.left(),
                            thumb.center().x
                        );
                    } else {
                        assert!(
                            (fill.left() - track.left()).0.abs() <= tol,
                            "{locale:?} val={val}: LTR fill start {:?} != track left {:?}",
                            fill.left(),
                            track.left()
                        );
                        assert!(
                            (fill.right() - thumb.center().x).0.abs() <= tol,
                            "{locale:?} val={val}: LTR fill right {:?} != thumb center x {:?}",
                            fill.right(),
                            thumb.center().x
                        );
                    }
                })
                .expect("verify unipolar contain fill alignment");
            }

            // 2) Asymmetric bipolar Contain notch & fill must align with thumb center.
            let (window, view) = rv_ui_kit::test_support::open_test_window(
                cx,
                Some(size(px(220.), px(100.))),
                |_, cx| {
                    let slider = cx.new(|_| {
                        SliderState::new()
                            .min(-6.0)
                            .max(12.0)
                            .step(0.5)
                            .default_value(0.0)
                    });
                    cx.new(|_| ContainAlignHarness {
                        slider,
                        theme,
                        bipolar_origin: Some(0.0),
                    })
                },
            );
            let slider = cx.update(|cx| view.read(cx).slider.clone());
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let scale = window.scale_factor();
                let tol = 0.75 * scale;
                let notch = find_notch_quad(window, &theme);
                let thumb = window
                    .within("align-slider")
                    .find(("slider-thumb", 0_u32))
                    .bounds()
                    .scale(scale);
                assert!(
                    (notch.center().x - thumb.center().x).0.abs() <= tol,
                    "{locale:?} at origin 0.0: notch center x {:?} != thumb center x {:?}",
                    notch.center().x,
                    thumb.center().x
                );

                // Move to min (-6.0 => 0%): fill must span strictly between thumb center and notch.
                slider.update(cx, |s, cx| s.set_value(-6.0, window, cx));
                window.render_frame(cx);
                let notch = find_notch_quad(window, &theme);
                let fill = find_fill_quad(window, &theme);
                let thumb = window
                    .within("align-slider")
                    .find(("slider-thumb", 0_u32))
                    .bounds()
                    .scale(scale);
                if locale == Locale::Ar {
                    assert!(
                        (fill.right() - thumb.center().x).0.abs() <= tol,
                        "{locale:?} bipolar min: RTL fill right {:?} != thumb center x {:?}",
                        fill.right(),
                        thumb.center().x
                    );
                    assert!(
                        (fill.left() - notch.center().x).0.abs() <= tol,
                        "{locale:?} bipolar min: RTL fill left {:?} != notch center x {:?}",
                        fill.left(),
                        notch.center().x
                    );
                } else {
                    assert!(
                        (fill.left() - thumb.center().x).0.abs() <= tol,
                        "{locale:?} bipolar min: LTR fill left {:?} != thumb center x {:?}",
                        fill.left(),
                        thumb.center().x
                    );
                    assert!(
                        (fill.right() - notch.center().x).0.abs() <= tol,
                        "{locale:?} bipolar min: LTR fill right {:?} != notch center x {:?}",
                        fill.right(),
                        notch.center().x
                    );
                }
            })
            .expect("verify asymmetric bipolar contain alignment");
        }
    }
}
