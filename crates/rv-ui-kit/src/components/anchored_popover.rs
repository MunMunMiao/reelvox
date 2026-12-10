//! Anchored popover host built on `gpui_kit::base::Positioner`
//! and `POPUP_PRIORITY`.
//!
//! Renders synchronously on frame 1 (no missing-first-frame flicker), clamps
//! height against available above/below viewport room, mirrors `Start`/`End`
//! alignment in RTL, occludes underlying hitboxes, and supports both trigger-
//! relative and custom-anchor-bounds overlay positioning.

use super::focus_scope::FocusScope;
use super::overlay_layer::{
    BackgroundPopoverToken, ExtendBeyondWindow as _, OverlayLayerRegistry, beyond_window_area,
};
use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::base::actions::Cancel;
use gpui_kit::base::input::Escape as InputEscape;
use gpui_kit::base::{
    Align, DeferredPopover, GlobalState, LogicalStyledExt, POPUP_PRIORITY, Placement, Positioner,
    StyledExt as _, TestSupportExt,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AbsoluteLength, AnimationExt, AnyElement, App, AvailableSpace, Bounds, ElementId, Empty,
    FocusHandle, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, RenderOnce, Role,
    ScrollHandle, SharedString, StyleRefinement, Styled, WeakFocusHandle, Window, canvas, deferred,
    div, point, px, size,
};
use rv_core::ElevationLevel;
use std::cell::Cell;
use std::rc::Rc;

/// Logical horizontal alignment of an [`AnchoredPopover`] relative to its anchor.
///
/// Mirrors automatically in RTL layouts (`Start` attaches to the right edge of
/// the anchor in RTL; `End` attaches to the left edge).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopoverAlign {
    #[default]
    Start,
    Center,
    End,
}

impl From<PopoverAlign> for Align {
    fn from(value: PopoverAlign) -> Self {
        match value {
            PopoverAlign::Start => Self::Start,
            PopoverAlign::Center => Self::Center,
            PopoverAlign::End => Self::End,
        }
    }
}

type AnchorResolver = Box<dyn FnOnce(Bounds<Pixels>) -> Bounds<Pixels>>;
type OpenChangeCallback = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type CloseCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type KeyCallback = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;

struct AnchoredPopoverState {
    uncontrolled_open: bool,
    scope: FocusScope,
    origin: Option<WeakFocusHandle>,
    was_open: bool,
    deferred_token: Option<DeferredPopover>,
    bg_token: Option<BackgroundPopoverToken>,
}

/// Shell popover positioned relative to a trigger element, an
/// explicit `Bounds<Pixels>`, or its enclosing container.
#[derive(IntoElement)]
pub struct AnchoredPopover {
    id: ElementId,
    theme: MonoTheme,
    open: Option<bool>,
    default_open: bool,
    trigger: Option<AnyElement>,
    trigger_style: StyleRefinement,
    toggle_on_trigger: Option<bool>,
    anchor_bounds: Option<Bounds<Pixels>>,
    resolve_anchor: Option<AnchorResolver>,
    placement: Option<Placement>,
    prefer_above: bool,
    align: PopoverAlign,
    offset: AbsoluteLength,
    margin: AbsoluteLength,
    max_height: Option<Pixels>,
    match_trigger_width: bool,
    scrollable: bool,
    scroll_handle: Option<ScrollHandle>,
    surface: bool,
    role: Option<Role>,
    accessibility_label: Option<SharedString>,
    focus_handle: Option<FocusHandle>,
    initial_focus: Option<FocusHandle>,
    auto_focus: bool,
    trap_tab: Option<bool>,
    restore_focus_on_close: bool,
    close_on_escape: bool,
    close_on_outside_press: bool,
    ignore_anchor_outside_press: bool,
    style: StyleRefinement,
    children: Vec<AnyElement>,
    on_open_change: Option<OpenChangeCallback>,
    on_close: Option<CloseCallback>,
    on_key_down: Option<KeyCallback>,
}

impl std::fmt::Debug for AnchoredPopover {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AnchoredPopover")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl AnchoredPopover {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            theme,
            open: None,
            default_open: false,
            trigger: None,
            trigger_style: StyleRefinement::default(),
            toggle_on_trigger: None,
            anchor_bounds: None,
            resolve_anchor: None,
            placement: None,
            prefer_above: false,
            align: PopoverAlign::Start,
            offset: metrics::SPACE_4.into(),
            margin: metrics::SPACE_8.into(),
            max_height: None,
            match_trigger_width: false,
            scrollable: true,
            scroll_handle: None,
            surface: true,
            role: Some(Role::Dialog),
            accessibility_label: None,
            focus_handle: None,
            initial_focus: None,
            auto_focus: true,
            trap_tab: None,
            restore_focus_on_close: true,
            close_on_escape: true,
            close_on_outside_press: true,
            ignore_anchor_outside_press: false,
            style: StyleRefinement::default(),
            children: Vec::new(),
            on_open_change: None,
            on_close: None,
            on_key_down: None,
        }
    }

    /// Creates an unchromed popover host around `trigger` for a `gpui_kit::component::menu::PopupMenu`.
    ///
    /// Mirrors [`ContextPopup::popup_menu`](super::ContextPopup::popup_menu) by disabling the outer
    /// shell surface, duplicate `Role::Menu`, overflow clipping, auto-focus, and outer
    /// outside-press dismissal so `PopupMenu` preserves its outer ring/shadow, role, scroll
    /// container, and `DismissEvent` handling.
    pub fn popup_menu(
        id: impl Into<ElementId>,
        trigger: impl IntoElement,
        theme: MonoTheme,
    ) -> Self {
        Self::new(id, theme)
            .trigger(trigger)
            .surface(false)
            .role(None)
            .scrollable(false)
            .auto_focus(false)
            .close_on_outside_press(false)
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = Some(open);
        self
    }

    pub fn default_open(mut self, open: bool) -> Self {
        self.default_open = open;
        self
    }

    pub fn trigger(mut self, trigger: impl IntoElement) -> Self {
        self.trigger = Some(trigger.into_any_element());
        self
    }

    pub fn trigger_style(mut self, style: StyleRefinement) -> Self {
        self.trigger_style = style;
        self
    }

    /// Overrides whether pressing the trigger wrapper toggles open state.
    /// Defaults to `true` when uncontrolled and `false` when controlled via `.open(...)`.
    pub fn toggle_on_trigger(mut self, toggle: bool) -> Self {
        self.toggle_on_trigger = Some(toggle);
        self
    }

    /// Anchors against an explicit rectangle in window coordinates.
    pub fn anchor_bounds(mut self, bounds: Bounds<Pixels>) -> Self {
        self.anchor_bounds = Some(bounds);
        self
    }

    /// Refines the measured trigger (or container) bounds before positioning.
    pub fn resolve_anchor(
        mut self,
        resolve: impl FnOnce(Bounds<Pixels>) -> Bounds<Pixels> + 'static,
    ) -> Self {
        self.resolve_anchor = Some(Box::new(resolve));
        self
    }

    pub fn placement(mut self, placement: Placement) -> Self {
        self.placement = Some(placement);
        self
    }

    pub fn prefer_above(mut self, prefer_above: bool) -> Self {
        self.prefer_above = prefer_above;
        self
    }

    pub fn align(mut self, align: PopoverAlign) -> Self {
        self.align = align;
        self
    }

    /// Convenience for `.align(PopoverAlign::End)` vs `.align(PopoverAlign::Start)`.
    pub fn align_end(mut self, align_end: bool) -> Self {
        self.align = if align_end {
            PopoverAlign::End
        } else {
            PopoverAlign::Start
        };
        self
    }

    pub fn offset(mut self, offset: impl Into<AbsoluteLength>) -> Self {
        self.offset = offset.into();
        self
    }

    pub fn margin(mut self, margin: impl Into<AbsoluteLength>) -> Self {
        self.margin = margin.into();
        self
    }

    pub fn max_height(mut self, max_height: Pixels) -> Self {
        self.max_height = Some(max_height);
        self
    }

    pub fn match_trigger_width(mut self, match_width: bool) -> Self {
        self.match_trigger_width = match_width;
        self
    }

    pub fn scrollable(mut self, scrollable: bool) -> Self {
        self.scrollable = scrollable;
        self
    }

    pub fn scroll_handle(mut self, handle: ScrollHandle) -> Self {
        self.scroll_handle = Some(handle);
        self
    }

    /// Alias for [`Self::scroll_handle`] matching GPUI scrollable builder naming.
    pub fn track_scroll(mut self, handle: &ScrollHandle) -> Self {
        self.scroll_handle = Some(handle.clone());
        self
    }

    /// Paints the elevated popover surface (`bg_elev`, `border_strong`, `RADIUS_XL`, popover
    /// elevation).
    /// Set `false` when passing an already-styled surface such as `mono_menu_surface`.
    pub fn surface(mut self, surface: bool) -> Self {
        self.surface = surface;
        self
    }

    pub fn role(mut self, role: impl Into<Option<Role>>) -> Self {
        self.role = role.into();
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    pub fn focus_handle(mut self, handle: FocusHandle) -> Self {
        self.focus_handle = Some(handle);
        self
    }

    pub fn initial_focus(mut self, handle: FocusHandle) -> Self {
        self.initial_focus = Some(handle);
        self
    }

    /// Controls whether opening grabs focus (set `false` for inline editor autocomplete popovers).
    pub fn auto_focus(mut self, auto_focus: bool) -> Self {
        self.auto_focus = auto_focus;
        self
    }

    pub fn trap_tab(mut self, trap_tab: bool) -> Self {
        self.trap_tab = Some(trap_tab);
        self
    }

    pub fn restore_focus_on_close(mut self, restore: bool) -> Self {
        self.restore_focus_on_close = restore;
        self
    }

    pub fn close_on_escape(mut self, allow: bool) -> Self {
        self.close_on_escape = allow;
        self
    }

    pub fn close_on_outside_press(mut self, allow: bool) -> Self {
        self.close_on_outside_press = allow;
        self
    }

    pub fn ignore_anchor_outside_press(mut self, ignore: bool) -> Self {
        self.ignore_anchor_outside_press = ignore;
        self
    }

    pub fn on_open_change(
        mut self,
        handler: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open_change = Some(Rc::new(handler));
        self
    }

    pub fn on_close(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    pub fn on_key_down(
        mut self,
        handler: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_key_down = Some(Rc::new(handler));
        self
    }
}

impl Styled for AnchoredPopover {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for AnchoredPopover {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for AnchoredPopover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let in_modal = OverlayLayerRegistry::is_inside_modal_scope(cx);
        let occluded = !in_modal && OverlayLayerRegistry::has_active_modal(window, cx);
        let default_open = self.default_open;
        let controlled_open = self.open;
        let auto_focus = self.auto_focus;
        let manage_focus = auto_focus || self.focus_handle.is_some();
        let restore_focus_on_close = self.restore_focus_on_close;
        let custom_focus = self.focus_handle.clone();
        let initial_focus = self.initial_focus.clone();

        let state = window.use_keyed_state(
            SharedString::from(format!("anchored-popover:{:?}", self.id)),
            cx,
            |_, cx| AnchoredPopoverState {
                uncontrolled_open: default_open,
                scope: FocusScope::new(cx),
                origin: None,
                was_open: false,
                deferred_token: None,
                bg_token: None,
            },
        );

        let (open, scope) = state.update(cx, |state, cx| {
            let open = controlled_open.unwrap_or(state.uncontrolled_open);
            let scope = custom_focus
                .clone()
                .map(|root| FocusScope { root })
                .unwrap_or_else(|| state.scope.clone());

            if open && occluded {
                state.deferred_token = None;
                state.bg_token = None;
                if controlled_open.is_none() {
                    state.uncontrolled_open = false;
                }
                state.origin = None;
                state.was_open = false;
                return (false, scope);
            }
            if open {
                if state.deferred_token.is_none() && cx.has_global::<GlobalState>() {
                    state.deferred_token = Some(GlobalState::register_deferred_popover(cx));
                }
            } else {
                state.deferred_token = None;
                state.bg_token = None;
            }

            if open && !state.was_open && auto_focus {
                state.origin = window.focused(cx).map(|h| h.downgrade());
                let target = initial_focus.as_ref().unwrap_or(&scope.root);
                target.focus(window, cx);
            } else if !open && state.was_open && auto_focus && restore_focus_on_close {
                scope.restore_focus(state.origin.take(), window, cx);
            }
            state.was_open = open;
            (open, scope)
        });

        let trigger_bounds_cell: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
        let toggle_on_trigger = self.toggle_on_trigger.unwrap_or(controlled_open.is_none());
        let parent_view_id = window.current_view();
        let on_open_change = self.on_open_change;
        let on_close = self.on_close;

        let trigger_id = SharedString::from(format!("{:?}:trigger", self.id));
        let trigger_host = self.trigger.map(|trigger| {
            let measure_cell = Rc::clone(&trigger_bounds_cell);
            let state = state.clone();
            let on_open_change = on_open_change.clone();
            div()
                .id(trigger_id)
                .test_support()
                .relative()
                .refine_style(&self.trigger_style)
                .when(toggle_on_trigger, |this| {
                    this.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let next = !open;
                        if controlled_open.is_none() {
                            state.update(cx, |state, _| state.uncontrolled_open = next);
                        }
                        if let Some(cb) = &on_open_change {
                            cb(next, window, cx);
                        }
                        cx.notify(parent_view_id);
                    })
                })
                .child(trigger)
                .child(
                    canvas(
                        move |bounds, _, _| {
                            measure_cell.set(Some(bounds));
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
        });

        if !open {
            return match trigger_host {
                Some(host) => host.into_any_element(),
                None => Empty.into_any_element(),
            };
        }

        let dismiss = {
            let state = state.downgrade();
            let scope = scope.clone();
            let on_open_change = on_open_change.clone();
            let on_close = on_close.clone();
            Rc::new(move |restore: bool, window: &mut Window, cx: &mut App| {
                let origin = state
                    .update(cx, |state, _| {
                        if controlled_open.is_none() {
                            state.uncontrolled_open = false;
                        }
                        state.deferred_token = None;
                        state.bg_token = None;
                        state.was_open = false;
                        state.origin.take()
                    })
                    .ok()
                    .flatten();
                if restore
                    && auto_focus
                    && restore_focus_on_close
                    && (window.focused(cx).is_none() || scope.root.contains_focused(window, cx))
                    && let Some(handle) = origin.and_then(|weak| weak.upgrade())
                {
                    handle.focus(window, cx);
                }
                if let Some(cb) = &on_open_change {
                    cb(false, window, cx);
                }
                if let Some(cb) = &on_close {
                    cb(window, cx);
                }
                cx.notify(parent_view_id);
            })
        };

        if !in_modal {
            let dismiss = dismiss.clone();
            let weak_state = state.downgrade();
            let token = OverlayLayerRegistry::register_background_dismisser(
                window,
                Rc::new(move |window, cx| {
                    let _ = weak_state.update(cx, |state, _| {
                        state.deferred_token = None;
                        state.bg_token = None;
                    });
                    dismiss(false, window, cx);
                }),
                cx,
            );
            state.update(cx, |state, _| state.bg_token = Some(token));
        }

        let ignore_anchor_outside_press = self.ignore_anchor_outside_press;
        let theme = self.theme;
        let trap_tab = self.trap_tab.unwrap_or(auto_focus);
        let close_on_escape = self.close_on_escape;
        let close_on_outside = self.close_on_outside_press;
        let on_key_down = self.on_key_down;
        let align = Align::from(self.align);
        let explicit_placement = self.placement;
        let prefer_above = self.prefer_above;
        let offset = self.offset;
        let margin = self.margin;
        let max_height = self.max_height;
        let match_trigger_width = self.match_trigger_width;
        let scrollable = self.scrollable;
        let scroll_handle = self.scroll_handle;
        let surface_chrome = self.surface;
        let role = self.role;
        let aria_label = self.accessibility_label;
        let surface_style = self.style;
        let children = self.children;
        let id = self.id;
        let explicit_anchor = self.anchor_bounds;
        let resolve_anchor = self.resolve_anchor;
        let popup_trigger_cell = Rc::clone(&trigger_bounds_cell);
        let outside_trigger_cell = Rc::clone(&trigger_bounds_cell);

        let overlay = deferred(
            canvas(
                move |container_bounds, window, cx| {
                    let rem_size = window.rem_size();
                    let offset = offset.to_pixels(rem_size);
                    let margin = margin.to_pixels(rem_size);
                    if !in_modal && OverlayLayerRegistry::has_active_modal(window, cx) {
                        return None;
                    }
                    let base_anchor = explicit_anchor
                        .or_else(|| popup_trigger_cell.get())
                        .unwrap_or(container_bounds);
                    let anchor = match resolve_anchor {
                        Some(resolve) => resolve(base_anchor),
                        None => base_anchor,
                    };

                    let (area_top, area_bottom, area_width, area_height) =
                        match beyond_window_area(window) {
                            Some(area) => {
                                (area.top(), area.bottom(), area.size.width, area.size.height)
                            }
                            None => {
                                let viewport = window.viewport_size();
                                (px(0.), viewport.height, viewport.width, viewport.height)
                            }
                        };
                    let above = (anchor.top() - area_top - offset - margin).max(px(0.));
                    let below = (area_bottom - anchor.bottom() - offset - margin).max(px(0.));
                    let limit = max_height.unwrap_or_else(|| area_height.max(px(0.)));

                    let effective_placement = match explicit_placement {
                        Some(p @ (Placement::Left | Placement::Right)) => p,
                        Some(Placement::Top) => {
                            if above >= limit || above >= below {
                                Placement::Top
                            } else {
                                Placement::Bottom
                            }
                        }
                        Some(Placement::Bottom) => {
                            if below >= limit || below >= above {
                                Placement::Bottom
                            } else {
                                Placement::Top
                            }
                        }
                        None => {
                            let opens_above = if prefer_above {
                                above >= limit || above >= below
                            } else {
                                below < limit && above > below
                            };
                            if opens_above {
                                Placement::Top
                            } else {
                                Placement::Bottom
                            }
                        }
                    };

                    let room = match effective_placement {
                        Placement::Top => above,
                        Placement::Bottom => below,
                        Placement::Left | Placement::Right => {
                            (area_height - margin * 2.0).max(px(0.))
                        }
                    };
                    let resolved_max_h = match max_height {
                        Some(limit) => room.min(limit),
                        None => room,
                    };
                    let max_viewport_w = (area_width - margin * 2.0).max(px(0.));

                    let key_scope = scope.clone();
                    let escape_dismiss = Rc::clone(&dismiss);
                    let action_dismiss = Rc::clone(&dismiss);
                    let cancel_dismiss = Rc::clone(&dismiss);
                    let outside_dismiss = Rc::clone(&dismiss);

                    let panel_id = id.clone();
                    let mut panel = div()
                        .id(id)
                        .test_support()
                        .when_some(role, |this, role| this.role(role))
                        .when_some(aria_label, |this, label| this.aria_label(label))
                        .when(manage_focus, |this| this.track_focus(&scope.root))
                        .when(trap_tab, |this| this.tab_group().key_context("FocusTrap"))
                        .occlude()
                        .text_start(cx)
                        .flex()
                        .flex_col()
                        .max_w(max_viewport_w)
                        .max_h(resolved_max_h)
                        .when(match_trigger_width, |this| this.min_w(anchor.size.width))
                        .when(scrollable, |this| {
                            this.overflow_y_scroll()
                                .when_some(scroll_handle, |this, handle| this.track_scroll(&handle))
                        })
                        .when(surface_chrome, |this| {
                            this.gap(metrics::SPACE_2)
                                .p(metrics::SPACE_4)
                                .bg(theme.bg_elev)
                                .border_1()
                                .border_color(theme.border_strong)
                                .rounded(metrics::RADIUS_XL)
                                .shadow(crate::elevation::elevation_shadows(
                                    ElevationLevel::Popover,
                                    &theme,
                                ))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .capture_key_down(move |event, window, cx| {
                            if trap_tab {
                                key_scope.trap_tab(&event.keystroke, window, cx);
                            }
                            if let Some(extra) = &on_key_down {
                                extra(event, window, cx);
                            }
                            if close_on_escape
                                && event.keystroke.key == "escape"
                                && !OverlayLayerRegistry::has_open_dropdown_menu(window, cx)
                            {
                                escape_dismiss(true, window, cx);
                                cx.stop_propagation();
                            }
                        })
                        .on_action(move |_: &InputEscape, window, cx| {
                            if close_on_escape {
                                action_dismiss(true, window, cx);
                                cx.stop_propagation();
                            }
                        })
                        .on_action(move |_: &Cancel, window, cx| {
                            if close_on_escape {
                                cancel_dismiss(true, window, cx);
                                cx.stop_propagation();
                            }
                        })
                        .when(close_on_outside, |this| {
                            let outside_trigger_cell = Rc::clone(&outside_trigger_cell);
                            this.on_mouse_down_out(move |event, window, cx| {
                                if OverlayLayerRegistry::has_open_dropdown_menu(window, cx)
                                    || (ignore_anchor_outside_press
                                        && anchor.contains(&event.position))
                                    || outside_trigger_cell
                                        .get()
                                        .is_some_and(|bounds| bounds.contains(&event.position))
                                {
                                    return;
                                }
                                outside_dismiss(false, window, cx);
                            })
                        })
                        .children(children)
                        .refine_style(&surface_style);

                    if surface_chrome && max_height.is_some() && !scrollable {
                        panel = panel.overflow_hidden();
                    }

                    let panel = if crate::motion::should_animate(cx) {
                        let placement = effective_placement;
                        panel
                            .with_animation(
                                (panel_id, "popover-enter"),
                                crate::motion::enter_animation(
                                    crate::motion::dur_snap(),
                                    rv_core::EASE_SNAP,
                                ),
                                move |panel, delta| {
                                    let offset = metrics::MOTION_SLIDE_SM * (1.0 - delta);
                                    let panel = panel.opacity(delta);
                                    match placement {
                                        Placement::Bottom => panel.mt(-offset),
                                        Placement::Top => panel.mt(offset),
                                        Placement::Left => panel.ml(offset),
                                        Placement::Right => panel.ml(-offset),
                                    }
                                },
                            )
                            .into_any_element()
                    } else {
                        panel.into_any_element()
                    };

                    let mut positioned = Positioner::side(anchor)
                        .placement(effective_placement)
                        .align(align)
                        .offset(offset)
                        .margin(margin)
                        .occlude()
                        .child(panel)
                        .into_any_element();
                    positioned.layout_as_root(
                        size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                        window,
                        cx,
                    );
                    positioned.prepaint_at(point(px(0.), px(0.)), window, cx);
                    Some(positioned)
                },
                |_, positioned, window, cx| {
                    if let Some(mut positioned) = positioned {
                        OverlayLayerRegistry::mark_popup_painted(window, cx);
                        positioned.paint(window, cx);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .with_priority(POPUP_PRIORITY)
        .extend_beyond_window()
        .into_any_element();

        match trigger_host {
            Some(host) => host.child(overlay).into_any_element(),
            None => overlay,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{MonoButton, MonoButtonVariant};
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::Cell;

    struct TriggerPopoverHarness {
        underlying_clicks: Rc<Cell<usize>>,
        prefer_above: bool,
        align_end: bool,
        trigger_top: Pixels,
        trigger_left: Pixels,
        trigger_focus: FocusHandle,
        theme: MonoTheme,
    }

    impl Render for TriggerPopoverHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let underlying_clicks = Rc::clone(&self.underlying_clicks);
            let theme = self.theme;
            div()
                .id("popover-harness-root")
                .test_support()
                .size_full()
                .relative()
                .child(
                    div()
                        .absolute()
                        .top(self.trigger_top)
                        .left(self.trigger_left)
                        .child(
                            AnchoredPopover::new("pop-test", theme)
                                .prefer_above(self.prefer_above)
                                .align_end(self.align_end)
                                .max_height(px(160.))
                                .w(px(200.))
                                .trigger(
                                    MonoButton::new("pop-trigger", "Trigger")
                                        .build(&theme, cx)
                                        .track_focus(&self.trigger_focus),
                                )
                                .child(div().id("pop-item").h(px(120.)).child("Item")),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .top(self.trigger_top + px(36.))
                        .left(self.trigger_left)
                        .child(
                            MonoButton::new("underlying-btn", "Under")
                                .variant(MonoButtonVariant::Ghost)
                                .build(&theme, cx)
                                .on_click(move |_, _, _| {
                                    underlying_clicks.set(underlying_clicks.get() + 1);
                                }),
                        ),
                )
        }
    }

    struct OverlayAnchorHarness {
        open: bool,
        theme: MonoTheme,
    }

    impl Render for OverlayAnchorHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = self.theme;
            let view = cx.entity();
            div()
                .id("overlay-root")
                .test_support()
                .size_full()
                .p_4()
                .child(
                    div()
                        .id("composer-box")
                        .test_support()
                        .relative()
                        .w(px(300.))
                        .h(px(100.))
                        .mt(px(320.))
                        .child("Composer")
                        .child(
                            AnchoredPopover::new("inline-pop", theme)
                                .open(self.open)
                                .ignore_anchor_outside_press(true)
                                .on_close(move |_, cx| {
                                    view.update(cx, |h, cx| {
                                        h.open = false;
                                        cx.notify();
                                    })
                                })
                                .auto_focus(false)
                                .prefer_above(true)
                                .max_height(px(140.))
                                .w(px(180.))
                                .resolve_anchor(|container| Bounds {
                                    origin: point(container.origin.x + px(24.), container.origin.y),
                                    size: size(px(120.), container.size.height),
                                })
                                .child(div().id("inline-pop-body").h(px(240.)).child("Matches")),
                        ),
                )
        }
    }

    fn setup_popover_window(
        cx: &mut TestAppContext,
        rtl: bool,
        trigger_top: Pixels,
        trigger_left: Pixels,
        prefer_above: bool,
        align_end: bool,
    ) -> (
        Rc<Cell<usize>>,
        gpui_kit::Entity<TriggerPopoverHarness>,
        gpui_kit::AnyWindowHandle,
    ) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        let underlying_clicks = Rc::new(Cell::new(0));
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let locale = if rtl { Locale::Ar } else { Locale::EnUs };
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(500.), px(400.))), |_, cx| {
                cx.new(|cx| TriggerPopoverHarness {
                    underlying_clicks: Rc::clone(&underlying_clicks),
                    prefer_above,
                    align_end,
                    trigger_top,
                    trigger_left,
                    trigger_focus: cx.focus_handle(),
                    theme,
                })
            });
        (underlying_clicks, entity, window)
    }

    #[gpui_kit::test]
    fn anchored_popover_occludes_underlying_and_restores_focus(cx: &mut TestAppContext) {
        let (underlying_clicks, entity, window) =
            setup_popover_window(cx, false, px(40.), px(40.), false, false);
        let trigger_focus = cx.update(|cx| entity.read(cx).trigger_focus.clone());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            trigger_focus.focus(window, cx);
            window.render_frame(cx);
            window.click("pop-trigger", cx);
            window.render_frame(cx);

            let surface = window.find("pop-test");
            assert!(surface.visible());
            let bounds = surface.bounds();
            let trigger_bounds = window.find("pop-trigger").bounds();
            assert!(bounds.top() >= trigger_bounds.bottom());

            // Clicking inside the popover bounds does not bleed through to underlying button.
            window.click_at(
                "popover-harness-root",
                point(bounds.center().x, bounds.center().y),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(underlying_clicks.get(), 0);
            assert!(window.find("pop-test").visible());

            // Escape closes and returns focus to trigger.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.try_find("pop-test").is_none());
            assert_eq!(window.find("pop-trigger").focused(), Some(true));

            // Re-open and click outside to dismiss.
            window.click("pop-trigger", cx);
            window.render_frame(cx);
            assert!(window.find("pop-test").visible());
            window.click_at("popover-harness-root", point(px(480.), px(380.)), cx);
            window.render_frame(cx);
            assert!(window.try_find("pop-test").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn anchored_popover_enter_animates_and_closes_synchronously(cx: &mut TestAppContext) {
        let (_, _, window) = setup_popover_window(cx, false, px(40.), px(40.), false, false);
        cx.update(|cx| cx.set_reduce_motion(false));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("pop-trigger", cx);
            window.render_frame(cx);
            assert!(
                window.try_find("pop-test").is_some(),
                "the popover mounts on the first frame"
            );
            assert!(
                window.simulate_next_frame(cx) > 0,
                "the popover enter animation must schedule frames"
            );

            window.press("escape", cx);
            window.render_frame(cx);
            assert!(
                window.try_find("pop-test").is_none(),
                "closing unmounts synchronously instead of animating out"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn anchored_popover_flips_above_near_bottom_and_mirrors_rtl(cx: &mut TestAppContext) {
        // Near bottom edge in LTR: must flip above the trigger despite prefer_above=false.
        let (_, _, ltr_window) = setup_popover_window(cx, false, px(340.), px(420.), false, false);
        cx.update_window(ltr_window, |_, window, cx| {
            window.render_frame(cx);
            window.click("pop-trigger", cx);
            window.render_frame(cx);

            let surface_bounds = window.find("pop-test").bounds();
            let trigger_bounds = window.find("pop-trigger").bounds();
            assert!(surface_bounds.bottom() <= trigger_bounds.top());
            // Clamped inside right margin (500 - 8).
            assert!(surface_bounds.right() <= px(492.5));
        })
        .unwrap();

        // RTL alignment: `align_end(false)` -> `Align::Start` -> aligns right edge to trigger right edge.
        let (_, _, rtl_window) = setup_popover_window(cx, true, px(40.), px(220.), false, false);
        cx.update_window(rtl_window, |_, window, cx| {
            window.render_frame(cx);
            window.click("pop-trigger", cx);
            window.render_frame(cx);

            let surface_bounds = window.find("pop-test").bounds();
            let trigger_bounds = window.find("pop-trigger").bounds();
            assert!((surface_bounds.right() - trigger_bounds.right()).abs() <= px(2.));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn anchored_popover_supports_custom_resolve_anchor_and_scroll_clamping(
        cx: &mut TestAppContext,
    ) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) =
            crate::test_support::open_test_window(cx, Some(size(px(500.), px(500.))), |_, cx| {
                cx.new(|_| OverlayAnchorHarness { open: true, theme })
            });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let surface_bounds = window.find("inline-pop").bounds();
            let composer_bounds = window.find("composer-box").bounds();
            // Positioned above composer and shifted by +24px x resolve_anchor offset.
            assert!(surface_bounds.bottom() <= composer_bounds.top());
            assert!((surface_bounds.left() - (composer_bounds.left() + px(24.))).abs() <= px(2.));
            // Clamped to max_height(140.) even though inner child is 240px tall.
            assert!(surface_bounds.size.height <= px(141.));
            window.click_at("composer-box", point(px(30.), px(20.)), cx);
            assert!(window.find("inline-pop").visible());
            window.click_at("overlay-root", point(px(460.), px(20.)), cx);
            assert!(window.try_find("inline-pop").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn anchored_popover_popup_menu_hosts_popup_menu_without_duplicate_role_or_clipping(
        cx: &mut TestAppContext,
    ) {
        use crate::components::menu_row::{MonoPopupMenuItem, mono_popup_menu_header};
        use gpui_kit::component::menu::PopupMenu;
        use gpui_kit::{DismissEvent, Entity, Subscription};

        struct PopupMenuPopoverHarness {
            open: bool,
            menu: Entity<PopupMenu>,
            _sub: Subscription,
            theme: MonoTheme,
        }

        impl Render for PopupMenuPopoverHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = self.theme;
                let view = cx.entity();
                let trigger = MonoButton::new("pop-menu-trigger", "Menu").build(&theme, cx);
                let mut host = AnchoredPopover::popup_menu("pop-menu-host", trigger, theme)
                    .open(self.open)
                    .max_height(px(220.))
                    .on_close(move |_, cx| {
                        view.update(cx, |this, cx| {
                            this.open = false;
                            cx.notify();
                        });
                    });
                if self.open {
                    host = host.child(self.menu.clone());
                }
                div()
                    .id("pop-menu-root")
                    .test_support()
                    .size_full()
                    .p_4()
                    .child(host)
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        let picked = Rc::new(Cell::new(0));
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) = crate::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(320.))),
            |window, cx| {
                let picked_click = Rc::clone(&picked);
                let menu = PopupMenu::build(window, cx, |menu, _, _| {
                    menu.item(mono_popup_menu_header("pop-hdr", "Section", theme))
                        .item(
                            MonoPopupMenuItem::new("pop-row-one", "First", theme)
                                .mono(true)
                                .checked(true)
                                .on_click(move |_, _, _| {
                                    picked_click.set(picked_click.get() + 1);
                                }),
                        )
                });
                cx.new(|cx| {
                    let sub = cx.subscribe(
                        &menu,
                        |this: &mut PopupMenuPopoverHarness, _, _: &DismissEvent, cx| {
                            this.open = false;
                            cx.notify();
                        },
                    );
                    PopupMenuPopoverHarness {
                        open: true,
                        menu,
                        _sub: sub,
                        theme,
                    }
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let host = window.find("pop-menu-host");
            assert!(host.visible());
            assert_eq!(host.role(), None);
            assert_eq!(window.find("popup-menu").role(), Some(Role::Menu));
            assert_eq!(window.find("pop-row-one").checked(), Some(true));

            window.click("pop-row-one", cx);
            window.render_frame(cx);
            assert_eq!(picked.get(), 1);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(!entity.read(cx).open);
            assert!(window.try_find("pop-menu-host").is_none());
        })
        .unwrap();
    }
}
