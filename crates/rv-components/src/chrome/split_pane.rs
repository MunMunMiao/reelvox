//! Interactive RTL-aware two-pane split container ([`SplitPane`]) with [`SplitPaneHandle`],
//! `9px` straddle drag handle, `100ms` accent hover reveal, double-click default reset,
//! `Role::Splitter` keyboard resize, `Enter`/`Space` collapse, and `Escape` drag revert.

use gpui_kit::base::animation::Lerp as _;
use gpui_kit::base::{
    ElementExt as _, LayoutDirection, LogicalStyledExt as _, TestSupportExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, ElementId, Entity, IntoElement, MouseButton, MouseMoveEvent,
    MouseUpEvent, Pixels, RenderOnce, Role, SharedString, Styled, Window, accesskit, div, px,
    relative,
};

use rv_ui_kit::cdk::drag_drop::WindowDragCapture;
use rv_ui_kit::motion;
use rv_ui_kit::theme::MonoTheme;

const HAIRLINE_PX: Pixels = px(1.);
const ACCENT_HANDLE_PX: Pixels = px(2.);
const HANDLE_HITBOX_PX: Pixels = px(9.);
const DEFAULT_MIN_PANE_PX: Pixels = px(120.);
const STEP_NORMAL_PX: f32 = 16.0;
const STEP_SHIFT_PX: f32 = 64.0;
const STEP_ALT_PX: f32 = 4.0;

/// Persistent state handle type for an interactive [`SplitPane`].
pub type SplitPaneHandle = Entity<SplitPaneState>;

/// Persistent split ratio, constraints, collapse state, and drag snapshot for [`SplitPane`].
#[derive(Debug, Clone)]
pub struct SplitPaneState {
    ratio: f32,
    default_ratio: f32,
    min_primary_px: Pixels,
    max_primary_px: Option<Pixels>,
    min_secondary_px: Pixels,
    collapsed: bool,
    pre_collapse_ratio: f32,
    container_extent_px: f32,
    dragging: bool,
    drag_start_pos: Pixels,
    drag_start_ratio: f32,
}

impl Default for SplitPaneState {
    fn default() -> Self {
        Self::new(0.35)
    }
}

impl SplitPaneState {
    /// Creates a new split state centered at `default_ratio` (clamped `0.0..=1.0`).
    pub fn new(default_ratio: f32) -> Self {
        let ratio = default_ratio.clamp(0.0, 1.0);
        Self {
            ratio,
            default_ratio: ratio,
            min_primary_px: DEFAULT_MIN_PANE_PX,
            max_primary_px: None,
            min_secondary_px: DEFAULT_MIN_PANE_PX,
            collapsed: false,
            pre_collapse_ratio: ratio,
            container_extent_px: 0.0,
            dragging: false,
            drag_start_pos: px(0.),
            drag_start_ratio: ratio,
        }
    }

    pub fn min_primary(mut self, size: Pixels) -> Self {
        self.min_primary_px = size.max(px(0.));
        self
    }

    pub fn max_primary(mut self, size: Pixels) -> Self {
        self.max_primary_px = Some(size.max(px(0.)));
        self
    }

    pub fn min_secondary(mut self, size: Pixels) -> Self {
        self.min_secondary_px = size.max(px(0.));
        self
    }

    /// Current primary pane fraction in `0.0..=1.0` (`0.0` while collapsed).
    pub fn ratio(&self) -> f32 {
        if self.collapsed { 0.0 } else { self.ratio }
    }

    pub fn is_collapsed(&self) -> bool {
        self.collapsed
    }

    pub fn set_ratio(&mut self, ratio: f32) {
        self.collapsed = false;
        self.ratio = ratio.clamp(0.0, 1.0);
    }

    pub fn reset(&mut self) {
        self.collapsed = false;
        self.dragging = false;
        self.ratio = self.default_ratio;
    }

    pub fn toggle_collapse(&mut self) {
        if self.collapsed {
            self.collapsed = false;
            self.ratio = self.pre_collapse_ratio.clamp(0.05, 0.95);
        } else {
            self.pre_collapse_ratio = self.ratio;
            self.collapsed = true;
        }
    }

    fn bounds_px(&self, extent: f32) -> (f32, f32) {
        let total = extent.max(1.0);
        let min_p = self.min_primary_px.as_f32().min(total);
        let max_by_sec = (total - self.min_secondary_px.as_f32()).max(min_p);
        let max_p = self
            .max_primary_px
            .map_or(max_by_sec, |m| m.as_f32().min(max_by_sec))
            .max(min_p);
        (min_p, max_p)
    }

    fn resolved_primary_px(&self) -> Option<Pixels> {
        if self.collapsed {
            return Some(px(0.));
        }
        if self.container_extent_px <= 1.0 {
            return None;
        }
        let (min_p, max_p) = self.bounds_px(self.container_extent_px);
        Some(px(
            (self.ratio * self.container_extent_px).clamp(min_p, max_p)
        ))
    }

    fn step_px(&mut self, delta_px: f32) {
        let extent = self.container_extent_px.max(1.0);
        let (min_p, max_p) = self.bounds_px(extent);
        let base_px = if self.collapsed {
            min_p
        } else {
            (self.ratio * extent).clamp(min_p, max_p)
        };
        let next_px = (base_px + delta_px).clamp(min_p, max_p);
        self.collapsed = false;
        self.ratio = (next_px / extent).clamp(0.0, 1.0);
    }

    fn jump_edge(&mut self, max_edge: bool) {
        let extent = self.container_extent_px.max(1.0);
        let (min_p, max_p) = self.bounds_px(extent);
        let target = if max_edge { max_p } else { min_p };
        self.collapsed = false;
        self.ratio = (target / extent).clamp(0.0, 1.0);
    }
}

/// RTL-aware two-pane split container with a crisp `1px` divider or interactive draggable
/// splitter handle.
///
/// When `stacked == true` (e.g. narrow dock fallback), switches cleanly to a vertical split
/// with a horizontal divider between the primary and secondary panes.
#[derive(IntoElement)]
pub struct SplitPane {
    id: ElementId,
    stacked: bool,
    primary_size: Option<Pixels>,
    secondary_size: Option<Pixels>,
    state: Option<SplitPaneHandle>,
    default_ratio: Option<f32>,
    min_primary: Option<Pixels>,
    max_primary: Option<Pixels>,
    min_secondary: Option<Pixels>,
    collapsible: bool,
    resizable: Option<bool>,
    accessibility_label: Option<SharedString>,
    primary: Option<AnyElement>,
    secondary: Option<AnyElement>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(SplitPane, id, stacked);

impl SplitPane {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            stacked: false,
            primary_size: None,
            secondary_size: None,
            state: None,
            default_ratio: None,
            min_primary: None,
            max_primary: None,
            min_secondary: None,
            collapsible: true,
            resizable: None,
            accessibility_label: None,
            primary: None,
            secondary: None,
            theme,
        }
    }

    builder_setters! {
        stacked: bool;
        opt primary_size: Pixels;
        opt secondary_size: Pixels;
        opt state: SplitPaneHandle;
        opt default_ratio: f32;
        opt min_primary: Pixels;
        opt max_primary: Pixels;
        opt min_secondary: Pixels;
        collapsible: bool;
        opt resizable: bool;
        opt_into accessibility_label: SharedString;
        opt_el primary;
        opt_el secondary;
    }
}

impl RenderOnce for SplitPane {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let rtl = LayoutDirection::global(cx).is_rtl();
        let has_fixed_size = self.primary_size.is_some() || self.secondary_size.is_some();
        let is_resizable = self
            .resizable
            .unwrap_or_else(|| self.state.is_some() || !has_fixed_size);

        if !is_resizable {
            return render_static_split(self, rtl, cx).into_any_element();
        }

        let default_ratio = self.default_ratio.unwrap_or(0.35);
        let state = self.state.unwrap_or_else(|| {
            window.use_keyed_state((self.id.clone(), "split-state"), cx, |_, _| {
                SplitPaneState::new(default_ratio)
            })
        });
        let init_guard = window.use_keyed_state((self.id.clone(), "split-cfg"), cx, |_, _| false);
        if !*init_guard.read(cx) {
            init_guard.update(cx, |done, _| *done = true);
            let min_p = self.min_primary;
            let max_p = self.max_primary;
            let min_s = self.min_secondary;
            let def_r = self.default_ratio;
            state.update(cx, |s, _| {
                if let Some(r) = def_r {
                    let r = r.clamp(0.0, 1.0);
                    s.default_ratio = r;
                    s.ratio = r;
                    s.pre_collapse_ratio = r;
                }
                if let Some(m) = min_p {
                    s.min_primary_px = m.max(px(0.));
                }
                if let Some(m) = max_p {
                    s.max_primary_px = Some(m.max(px(0.)));
                }
                if let Some(m) = min_s {
                    s.min_secondary_px = m.max(px(0.));
                }
            });
        }

        let (resolved_primary_px, ratio_value, is_dragging, _is_collapsed) = {
            let s = state.read(cx);
            (s.resolved_primary_px(), s.ratio(), s.dragging, s.collapsed)
        };

        let handle_id: ElementId = (self.id.clone(), "handle").into();
        let handle_focus = window
            .use_keyed_state((self.id.clone(), "handle-focus"), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let handle_focused = handle_focus.is_focused(window);
        let hovered_state =
            window.use_keyed_state((self.id.clone(), "handle-hover"), cx, |_, _| false);
        let is_hovered = *hovered_state.read(cx);

        let accent_t = if is_dragging || handle_focused {
            1.0
        } else if motion::should_animate(cx) {
            motion::sample_hover_reveal(
                (self.id.clone(), "handle-accent"),
                is_hovered,
                false,
                window,
                cx,
            )
        } else if is_hovered {
            1.0
        } else {
            0.0
        };

        let bar_thickness = if accent_t > 0.05 {
            ACCENT_HANDLE_PX
        } else {
            HAIRLINE_PX
        };
        let bar_color = if accent_t > 0.0 {
            self.theme.divider_subtle.lerp(&self.theme.accent, accent_t)
        } else {
            self.theme.divider_subtle
        };

        let stacked = self.stacked;
        let primary_el = {
            let d = div().min_w_0().min_h_0().overflow_hidden();
            let d = match (stacked, resolved_primary_px, self.primary_size) {
                (false, Some(w), _) => d.w(w).h_full().flex_shrink_0(),
                (true, Some(h), _) => d.h(h).w_full().flex_shrink_0(),
                (false, None, Some(w)) => d.w(w).h_full().flex_shrink_0(),
                (true, None, Some(h)) => d.h(h).w_full().flex_shrink_0(),
                (false, None, None) => d.w(relative(ratio_value)).h_full().flex_shrink_0(),
                (true, None, None) => d.h(relative(ratio_value)).w_full().flex_shrink_0(),
            };
            d.children(self.primary)
        };
        let secondary_el = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .children(self.secondary);

        let st_hover = hovered_state.clone();
        let st_down = state.clone();
        let st_keys = state.clone();
        let hf_down = handle_focus.clone();
        let collapsible = self.collapsible;

        let grab_strip = div()
            .id(handle_id)
            .test_support()
            .track_focus(&handle_focus)
            .role(Role::Splitter)
            .when_some(self.accessibility_label, |el, label| el.aria_label(label))
            .aria_orientation(if stacked {
                accesskit::Orientation::Horizontal
            } else {
                accesskit::Orientation::Vertical
            })
            .aria_numeric_value(f64::from((ratio_value * 100.0).round()))
            .absolute()
            .when(stacked, |el| {
                el.left_0()
                    .right_0()
                    .top(-(HANDLE_HITBOX_PX - bar_thickness) / 2.0)
                    .h(HANDLE_HITBOX_PX)
                    .cursor_row_resize()
            })
            .when(!stacked, |el| {
                el.top_0()
                    .bottom_0()
                    .left(-(HANDLE_HITBOX_PX - bar_thickness) / 2.0)
                    .w(HANDLE_HITBOX_PX)
                    .cursor_col_resize()
            })
            .on_hover(move |hovered, window, cx| {
                st_hover.update(cx, |h, _| *h = *hovered);
                window.refresh();
            })
            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
                window.focus(&hf_down, cx);
                if ev.click_count >= 2 {
                    st_down.update(cx, |s, _| s.reset());
                } else {
                    st_down.update(cx, |s, _| {
                        s.dragging = true;
                        s.drag_start_pos = if stacked {
                            ev.position.y
                        } else {
                            ev.position.x
                        };
                        s.drag_start_ratio = s.ratio();
                    });
                }
                window.refresh();
            })
            .on_key_down(move |ev, window, cx| {
                let key = ev.keystroke.key.as_str();
                if key == "escape" && st_keys.read(cx).dragging {
                    st_keys.update(cx, |s, _| {
                        s.dragging = false;
                        s.ratio = s.drag_start_ratio;
                    });
                    window.prevent_default();
                    cx.stop_propagation();
                    window.refresh();
                    return;
                }
                let step = if ev.keystroke.modifiers.shift {
                    STEP_SHIFT_PX
                } else if ev.keystroke.modifiers.alt {
                    STEP_ALT_PX
                } else {
                    STEP_NORMAL_PX
                };
                let mut handled = true;
                st_keys.update(cx, |s, _| match (stacked, rtl, key) {
                    (false, false, "right" | "arrowright") => s.step_px(step),
                    (false, false, "left" | "arrowleft") => s.step_px(-step),
                    (false, true, "left" | "arrowleft") => s.step_px(step),
                    (false, true, "right" | "arrowright") => s.step_px(-step),
                    (true, _, "down" | "arrowdown") => s.step_px(step),
                    (true, _, "up" | "arrowup") => s.step_px(-step),
                    (_, _, "home") if !ev.keystroke.modifiers.modified() => s.jump_edge(false),
                    (_, _, "end") if !ev.keystroke.modifiers.modified() => s.jump_edge(true),
                    (_, _, "enter" | "space" | " ")
                        if collapsible && !ev.keystroke.modifiers.modified() =>
                    {
                        s.toggle_collapse();
                    }
                    _ => handled = false,
                });
                if handled {
                    window.prevent_default();
                    cx.stop_propagation();
                    window.refresh();
                }
            });

        let splitter = div()
            .relative()
            .flex_shrink_0()
            .when(stacked, |el| el.w_full().h(bar_thickness))
            .when(!stacked, |el| el.h_full().w(bar_thickness))
            .bg(bar_color)
            .child(grab_strip);

        let st_prepaint = state.clone();
        let st_move = state.clone();
        let st_up = state;

        let root = div()
            .id(self.id)
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(WindowDragCapture::new(
                move |ev: &MouseMoveEvent, window, cx| {
                    if !st_move.read(cx).dragging {
                        return;
                    }
                    if !ev.dragging() {
                        st_move.update(cx, |s, _| s.dragging = false);
                        window.refresh();
                        return;
                    }
                    st_move.update(cx, |s, _| {
                        let cur = if stacked {
                            ev.position.y
                        } else {
                            ev.position.x
                        };
                        let raw_delta = (cur - s.drag_start_pos).as_f32();
                        let signed_delta = if !stacked && rtl {
                            -raw_delta
                        } else {
                            raw_delta
                        };
                        let extent = s.container_extent_px.max(1.0);
                        let (min_p, max_p) = s.bounds_px(extent);
                        let target_px =
                            (s.drag_start_ratio * extent + signed_delta).clamp(min_p, max_p);
                        s.collapsed = false;
                        s.ratio = (target_px / extent).clamp(0.0, 1.0);
                    });
                    window.refresh();
                    cx.stop_propagation();
                },
                move |ev: &MouseUpEvent, window, cx| {
                    if ev.button == MouseButton::Left && st_up.read(cx).dragging {
                        st_up.update(cx, |s, _| s.dragging = false);
                        window.refresh();
                    }
                },
            ))
            .on_prepaint(move |bounds: Bounds<Pixels>, window, cx| {
                let extent = if stacked {
                    bounds.size.height.as_f32()
                } else {
                    bounds.size.width.as_f32()
                };
                if (st_prepaint.read(cx).container_extent_px - extent).abs() > 0.5 {
                    let prev_view = window.current_view();
                    st_prepaint.update(cx, |s, _| s.container_extent_px = extent);
                    window.on_next_frame(move |_, cx| {
                        cx.notify(prev_view);
                    });
                }
            });

        let root = if stacked {
            root.flex().flex_col()
        } else {
            root.flex_row_dir(cx)
        };
        root.child(primary_el)
            .child(splitter)
            .child(secondary_el)
            .into_any_element()
    }
}

fn render_static_split(split: SplitPane, rtl: bool, cx: &mut App) -> impl IntoElement {
    let primary_el = {
        let d = div().min_w_0().min_h_0().overflow_hidden();
        let d = match (split.stacked, split.primary_size) {
            (false, Some(w)) => d.w(w).h_full().flex_shrink_0(),
            (true, Some(h)) => d.h(h).w_full().flex_shrink_0(),
            _ => d.flex_1(),
        };
        d.children(split.primary)
    };
    let secondary_el = {
        let d = div().min_w_0().min_h_0().overflow_hidden();
        let d = match (split.stacked, split.secondary_size) {
            (false, Some(w)) => d.w(w).h_full().flex_shrink_0(),
            (true, Some(h)) => d.h(h).w_full().flex_shrink_0(),
            _ => d.flex_1(),
        };
        let d = if split.stacked {
            d.border_t(HAIRLINE_PX)
        } else if rtl {
            d.border_r(HAIRLINE_PX)
        } else {
            d.border_l(HAIRLINE_PX)
        };
        d.border_color(split.theme.divider_subtle)
            .children(split.secondary)
    };

    let root = div()
        .id(split.id)
        .test_support()
        .size_full()
        .min_w_0()
        .min_h_0()
        .overflow_hidden();
    let root = if split.stacked {
        root.flex().flex_col()
    } else {
        root.flex_row_dir(cx)
    };
    root.child(primary_el).child(secondary_el)
}
