//! Scroll-only input never starts a GPUI drag, leaving tab payloads to callers.

use super::{MonoTheme, tab_strip};
use crate::components::overlay_layer::OverlayLayerRegistry;
use crate::theme::metrics;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, ElementId, HitboxBehavior, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, RenderOnce, ScrollEvent,
    ScrollHandle, SharedString, Styled, Window, canvas, div, fill, linear_color_stop,
    linear_gradient, point, px,
};
use std::{cell::Cell, rc::Rc};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

const EDGE_FADE_W: Pixels = px(20.);
const AUTO_SCROLL_EDGE: Pixels = px(28.);
const AUTO_SCROLL_STEP: Pixels = px(12.);
const PAN_DRAG_THRESHOLD_PX: f32 = 3.0;

/// Caller-owned scroll and pointer-pan state; clones share one viewport.
#[derive(Clone, Debug, Default)]
pub struct HorizontalTabStripState {
    scroll: ScrollHandle,
    pan: Rc<Cell<Option<(Pixels, Pixels, bool)>>>,
    direction: Rc<Cell<Option<bool>>>,
}

impl HorizontalTabStripState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll
    }

    fn set_x(&self, x: Pixels) {
        self.scroll
            .set_offset(point(x.clamp(-self.scroll.max_offset().x, px(0.)), px(0.)));
    }

    fn scroll_by(&self, delta: Pixels, rtl: bool) {
        self.set_x(self.scroll.offset().x + if rtl { -delta } else { delta });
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
    children: Vec<AnyElement>,
    background_right_click: Option<BackgroundClick>,
}

impl std::fmt::Debug for HorizontalTabStrip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HorizontalTabStrip")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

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
            children: Vec::new(),
            background_right_click: None,
        }
    }

    pub fn on_background_right_click(
        mut self,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.background_right_click = Some(Box::new(handler));
        self
    }
}

impl ParentElement for HorizontalTabStrip {
    fn extend(&mut self, children: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(children);
    }
}

impl RenderOnce for HorizontalTabStrip {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let rtl = LayoutDirection::global(cx).is_rtl();
        let count = self.children.len();
        let state = self.state;
        let initialize = state.clone();
        let input = state.clone();
        let background_right_click = self.background_right_click;
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .child(
                tab_strip(self.id, self.label)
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
                    .track_scroll(state.scroll_handle())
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
                            let delta = event.delta.pixel_delta(window.line_height());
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
                                || OverlayLayerRegistry::has_active_popup(window, cx)
                            {
                                return;
                            }
                            state.pan.set(None);
                            let background = !state.over_child(event.position, count);
                            if event.button == MouseButton::Middle
                                || (event.button == MouseButton::Left
                                    && (event.modifiers.shift || background))
                            {
                                let immediate =
                                    event.button == MouseButton::Middle || event.modifiers.shift;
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
                let bg = self.theme.bg_chrome;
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
