//! Scroll-only input never starts a GPUI drag, leaving tab payloads to callers.

use super::{TabOrientation, TabsActivationMode, handle_tab_list_key_down, tab_strip};
use gpui_kit::base::LogicalStyledExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, ElementId, FocusHandle, HitboxBehavior, Hsla, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point,
    RenderOnce, ScrollEvent, ScrollHandle, SharedString, Styled, Window, canvas, div, fill,
    linear_color_stop, linear_gradient, point, px,
};
use rv_ui_kit::cdk::bidi::Direction;
use rv_ui_kit::cdk::overlay::OverlayRegistry;
use rv_ui_kit::theme::MonoTheme;
use rv_ui_kit::theme::metrics;
use std::{cell::Cell, rc::Rc};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

const EDGE_FADE_W: Pixels = px(24.);
const AUTO_SCROLL_EDGE: Pixels = px(28.);
const AUTO_SCROLL_STEP: Pixels = px(12.);
const PAN_DRAG_THRESHOLD_PX: f32 = 3.0;
const WHEEL_LINE_MULTIPLIER: f32 = 2.25;
const REORDER_HYSTERESIS_RATIO: f32 = 0.18;
const REORDER_HYSTERESIS_MAX_PX: Pixels = px(12.);

type SelectCallback = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// Caller-owned scroll, fade color, and pointer-pan state; clones share one viewport.
#[derive(Clone, Debug, Default)]
pub struct HorizontalTabStripState {
    scroll: ScrollHandle,
    pan: Rc<Cell<Option<(Pixels, Pixels, bool)>>>,
    direction: Rc<Cell<Option<bool>>>,
    fade_color: Rc<Cell<Option<Hsla>>>,
}

impl HorizontalTabStripState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll
    }

    /// Configures a backdrop fade color matching the hosting strip container surface.
    pub fn set_fade_color(&self, color: Option<Hsla>) {
        self.fade_color.set(color);
    }

    pub fn fade_color(&self) -> Option<Hsla> {
        self.fade_color.get()
    }

    fn set_x(&self, x: Pixels) {
        self.scroll
            .set_offset(point(x.clamp(-self.scroll.max_offset().x, px(0.)), px(0.)));
    }

    fn scroll_by(&self, delta: Pixels, rtl: bool) {
        self.set_x(self.scroll.offset().x + if rtl { -delta } else { delta });
    }

    /// Scrolls the minimal horizontal delta needed to keep child tab `ix` inside the viewport.
    pub fn ensure_visible(&self, ix: usize) {
        self.scroll.scroll_to_item(ix);
        let viewport = self.scroll.bounds();
        if viewport.size.width <= px(0.) {
            return;
        }
        if let Some(child) = self.scroll.bounds_for_item(ix) {
            let offset_x = self.scroll.offset().x;
            let screen_left = child.left() + offset_x;
            let screen_right = child.right() + offset_x;
            if child.size.width > viewport.size.width || screen_left < viewport.left() {
                self.set_x(viewport.left() - child.left());
            } else if screen_right > viewport.right() {
                self.set_x(viewport.right() - child.right());
            }
        }
    }

    /// Computes the target drag-reorder slot index (`0..count`) for dragging `source_ix` across
    /// neighbor tabs using screen pointer coordinate `pointer_x` with a `min(18% * width, 12 px)`
    /// midpoint hysteresis deadzone to avoid border oscillation.
    pub fn drag_reorder_target(
        &self,
        pointer_x: Pixels,
        source_ix: usize,
        current_target_ix: usize,
        count: usize,
        rtl: bool,
    ) -> Option<usize> {
        if count == 0 || source_ix >= count {
            return None;
        }
        let offset_x = self.scroll.offset().x;
        let mut target = current_target_ix.min(count - 1);

        let passed_forward = |ix: usize| -> bool {
            let Some(b) = self.scroll.bounds_for_item(ix) else {
                return false;
            };
            let mid = b.center().x + offset_x;
            let hyst = (b.size.width * REORDER_HYSTERESIS_RATIO).min(REORDER_HYSTERESIS_MAX_PX);
            if rtl {
                pointer_x <= mid - hyst
            } else {
                pointer_x >= mid + hyst
            }
        };
        let passed_backward = |ix: usize| -> bool {
            let Some(b) = self.scroll.bounds_for_item(ix) else {
                return false;
            };
            let mid = b.center().x + offset_x;
            let hyst = (b.size.width * REORDER_HYSTERESIS_RATIO).min(REORDER_HYSTERESIS_MAX_PX);
            if rtl {
                pointer_x >= mid + hyst
            } else {
                pointer_x <= mid - hyst
            }
        };

        for _ in 0..count {
            if target >= source_ix {
                if target + 1 < count && passed_forward(target + 1) {
                    target += 1;
                    continue;
                }
                if target > source_ix && passed_backward(target) {
                    target -= 1;
                    continue;
                }
            }
            if target <= source_ix {
                if target > 0 && passed_backward(target - 1) {
                    target -= 1;
                    continue;
                }
                if target < source_ix && passed_forward(target) {
                    target += 1;
                    continue;
                }
            }
            break;
        }

        Some(target)
    }

    /// Call on tab-drag moves; speed increases toward the physical viewport edge.
    pub fn edge_auto_scroll(&self, pointer_x: Pixels, viewport: Bounds<Pixels>, rtl: bool) {
        if pointer_x < viewport.left() || pointer_x > viewport.right() {
            return;
        }
        let (leading, trailing) = if rtl {
            (viewport.right() - pointer_x, pointer_x - viewport.left())
        } else {
            (pointer_x - viewport.left(), viewport.right() - pointer_x)
        };
        let delta = if leading < AUTO_SCROLL_EDGE && leading <= trailing {
            AUTO_SCROLL_STEP * (1. - leading / AUTO_SCROLL_EDGE)
        } else if trailing < AUTO_SCROLL_EDGE {
            -AUTO_SCROLL_STEP * (1. - trailing / AUTO_SCROLL_EDGE)
        } else {
            return;
        };
        self.scroll_by(delta, rtl);
    }

    fn over_child(&self, position: Point<Pixels>, count: usize) -> bool {
        let unscrolled = position - self.scroll.offset();
        (0..count).any(|i| {
            self.scroll
                .bounds_for_item(i)
                .is_some_and(|b| b.contains(&unscrolled))
        })
    }

    fn edge_visible(&self, left: bool, rtl: bool) -> bool {
        let max = self.scroll.max_offset().x;
        let logical = if rtl {
            max + self.scroll.offset().x
        } else {
            -self.scroll.offset().x
        };
        max > px(1.)
            && if left != rtl {
                logical > px(1.)
            } else {
                logical < max - px(1.)
            }
    }
}

type BackgroundClick = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// Scrollbar-free viewport for drag-reorderable tabs. Put trailing actions next to it
/// in [`super::tab_strip_bar`], outside its scrolling and panning area.
#[derive(IntoElement)]
pub struct HorizontalTabStrip {
    id: ElementId,
    label: Option<SharedString>,
    state: HorizontalTabStripState,
    theme: MonoTheme,
    fade_color: Option<Hsla>,
    tab_focuses: Vec<FocusHandle>,
    selected_index: Option<usize>,
    activation_mode: TabsActivationMode,
    on_select: Option<SelectCallback>,
    children: Vec<AnyElement>,
    background_right_click: Option<BackgroundClick>,
}

impl_debug_non_exhaustive!(HorizontalTabStrip, id);

impl HorizontalTabStrip {
    pub fn new(
        id: impl Into<ElementId>,
        label: Option<SharedString>,
        state: HorizontalTabStripState,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            label,
            state,
            theme,
            fade_color: None,
            tab_focuses: Vec::new(),
            selected_index: None,
            activation_mode: TabsActivationMode::Automatic,
            on_select: None,
            children: Vec::new(),
            background_right_click: None,
        }
    }

    builder_setters! {
        fade_color: Option<Hsla>;
        into_vec tab_focuses: FocusHandle;
        opt selected_index: usize;
        activation_mode: TabsActivationMode;
        opt_rc on_select: (usize, &mut Window, &mut App);
    }

    pub fn on_background_right_click(
        mut self,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.background_right_click = Some(Box::new(handler));
        self
    }
}

impl_parent_element!(HorizontalTabStrip);

impl RenderOnce for HorizontalTabStrip {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let rtl = Direction::global(cx).is_rtl();
        let count = self.children.len();
        let state = self.state;
        let initialize = state.clone();
        let input = state.clone();
        let key_state = state.clone();
        let background_right_click = self.background_right_click;
        let tab_focuses = self.tab_focuses;
        let activation_mode = self.activation_mode;
        let on_select = self.on_select;
        let resolved_fade_bg = self
            .fade_color
            .or_else(|| state.fade_color())
            .unwrap_or(self.theme.bg_chrome);

        let mut strip = tab_strip(self.id, self.label)
            .w_full()
            .h_full()
            .flex_row_dir(cx)
            // Keep overflow in GPUI's negative-offset coordinate range in RTL too;
            // the trailing flex spacer pushes non-overflowing RTL tabs flush right
            // and cancels its own flex gap so tight strips never get phantom scroll.
            .justify_start()
            .items_center()
            .gap_1()
            .overflow_x_scroll()
            .track_scroll(state.scroll_handle());

        if !tab_focuses.is_empty() {
            let disabled = vec![false; tab_focuses.len()];
            let labels = vec![SharedString::default(); tab_focuses.len()];
            strip = strip.on_key_down(move |event, window, cx| {
                let ensure = |ix: usize, window: &mut Window, _cx: &mut App| {
                    key_state.ensure_visible(ix);
                    window.refresh();
                };
                handle_tab_list_key_down(
                    event,
                    TabOrientation::Horizontal,
                    activation_mode,
                    &tab_focuses,
                    &disabled,
                    &labels,
                    None,
                    on_select.as_ref(),
                    Some(&ensure),
                    window,
                    cx,
                );
            });
        }

        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .child(
                strip
                    .children(self.children)
                    .when(rtl && count > 0, |this| {
                        this.child(div().flex_1().min_w_0().mr(-metrics::SPACE_4))
                    }),
            )
            // Register capture listeners ahead of native wheel scrolling and tab drag initiation.
            .child(
                canvas(
                    move |bounds, window, _| {
                        if initialize.direction.replace(Some(rtl)) != Some(rtl) {
                            initialize.set_x(if rtl {
                                -initialize.scroll.max_offset().x
                            } else {
                                px(0.)
                            });
                            window.refresh();
                        }
                        window.insert_hitbox(bounds, HitboxBehavior::Normal)
                    },
                    move |_, hitbox, window, _| {
                        let state = input.clone();
                        let wheel_hitbox = hitbox.clone();
                        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                            if !phase.capture() || !wheel_hitbox.should_handle_scroll(window) {
                                return;
                            }
                            let delta = event
                                .delta
                                .pixel_delta(window.line_height() * WHEEL_LINE_MULTIPLIER);
                            if delta.y.abs() > delta.x.abs() {
                                state.scroll_by(delta.y, rtl);
                                window.refresh();
                                cx.stop_propagation();
                            }
                        });
                        let state = input.clone();
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                            if !phase.capture()
                                || !hitbox.is_hovered(window)
                                || OverlayRegistry::has_active_popup(window, cx)
                            {
                                return;
                            }
                            state.pan.set(None);
                            let background = !state.over_child(event.position, count);
                            if event.button == MouseButton::Middle
                                || (event.button == MouseButton::Left
                                    && (event.modifiers.shift || background))
                            {
                                // Only hijack immediately on empty background or Shift+Left;
                                // middle-clicks on child tabs wait for >=3px drag so stationary
                                // middle-click close handlers receive MouseDown/MouseUp cleanly.
                                let immediate = (event.button == MouseButton::Middle && background)
                                    || (event.button == MouseButton::Left && event.modifiers.shift);
                                state.pan.set(Some((
                                    event.position.x,
                                    state.scroll.offset().x,
                                    immediate,
                                )));
                                if immediate {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                }
                            } else if event.button == MouseButton::Right
                                && background
                                && let Some(handler) = &background_right_click
                            {
                                handler(event, window, cx);
                            }
                        });
                        let state = input.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if !phase.capture() {
                                return;
                            }
                            if let Some((pointer, offset, started)) = state.pan.get() {
                                if matches!(
                                    event.pressed_button,
                                    Some(MouseButton::Left | MouseButton::Middle)
                                ) {
                                    let delta = event.position.x - pointer;
                                    let active =
                                        started || delta.abs() >= px(PAN_DRAG_THRESHOLD_PX);
                                    if active {
                                        if !started {
                                            state.pan.set(Some((pointer, offset, true)));
                                        }
                                        state.set_x(offset + delta);
                                        window.refresh();
                                        cx.stop_propagation();
                                    }
                                } else {
                                    state.pan.set(None);
                                }
                            }
                        });
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase.capture()
                                && let Some((_, _, started)) = input.pan.take()
                                && started
                            {
                                cx.stop_propagation();
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .children([true, false].map(|left| {
                let state = state.clone();
                let bg = resolved_fade_bg;
                // Paint after the row has clamped its offset, including the first frame.
                // No hitbox: fades cannot intercept tab clicks or drops.
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if state.edge_visible(left, rtl) {
                            window.paint_quad(fill(
                                bounds,
                                linear_gradient(
                                    if left { 90. } else { 270. },
                                    linear_color_stop(bg, 0.),
                                    linear_color_stop(bg.opacity(0.), 1.),
                                ),
                            ));
                        }
                    },
                )
                .absolute()
                .top_0()
                .bottom_0()
                .w(EDGE_FADE_W)
                .when(left, |this| this.left_0())
                .when(!left, |this| this.right_0())
            }))
    }
}
