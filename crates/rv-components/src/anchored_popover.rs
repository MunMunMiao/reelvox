//! Anchored popover host built on `gpui_kit::base::Positioner`
//! and `POPUP_PRIORITY`.
//!
//! Renders synchronously on frame 1 (no missing-first-frame flicker), resolves
//! `offset -> flip -> shift -> availableWidth/availableHeight` sizing, mirrors
//! `Start`/`End` alignment in RTL, occludes underlying hitboxes, honors
//! `OverlayStack` branch containment, and supports `OverlayMotion` presets +
//! opt-in non-blocking `100 ms` animated exits.

use gpui_kit::base::actions::Cancel;
use gpui_kit::base::input::Escape as InputEscape;
use gpui_kit::base::{
    Align, DeferredPopover, ElementExt as _, GlobalState, LogicalStyledExt, POPUP_PRIORITY,
    Placement, Positioner, StyledExt as _, TestSupportExt,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AbsoluteLength, AnimationExt, AnyElement, App, AvailableSpace, Bounds, BoxShadow, ElementId,
    Empty, FocusHandle, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, RenderOnce,
    Role, ScrollHandle, SharedString, StyleRefinement, Styled, WeakFocusHandle, Window, canvas,
    div, point, px, size,
};
use rv_core::ElevationLevel;
use rv_ui_kit::cdk::a11y::{FocusTrap, FocusTrapToken};
pub use rv_ui_kit::cdk::overlay::OverlayMotion;
use rv_ui_kit::cdk::overlay::{
    ActivePopupToken, BackgroundOverlayToken, OverlayBackdrop, OverlayBackdropMode, OverlayId,
    OverlayKind, OverlayOutsideClickDispatcher, OverlayRegistry, OverlayScopeElement, OverlayToken,
    ScrollStrategy, beyond_window_area,
};
use rv_ui_kit::cdk::portal::ElementPortal;
use rv_ui_kit::theme::MonoTheme;
use rv_ui_kit::theme::metrics;
use std::cell::Cell;
use std::rc::Rc;

/// Backdrop hit-shield policy for [`AnchoredPopover`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopoverBackdrop {
    /// Mounts a full-viewport `.occlude()` transparent hit shield + `ScrollStrategy::Block`
    /// beneath the floating popup (default; closes on outside click and swallows pointer/scroll).
    #[default]
    Transparent,
    /// Mounts no `.occlude()` hit shield (relying on [`OverlayOutsideClickDispatcher`] when
    /// `close_on_outside_press` is enabled). Use only for inline popups where clicking sibling UI
    /// must remain live (e.g. composer mention popup).
    None,
}

/// Shared lifecycle state for floating popovers and context menus backed by [`OverlayRegistry`]
/// and [`FocusTrap`].
pub(crate) struct PopupOverlayState {
    pub(crate) overlay_id: OverlayId,
    pub(crate) scope: FocusTrap,
    pub(crate) origin: Option<WeakFocusHandle>,
    pub(crate) was_open: bool,
    deferred_token: Option<DeferredPopover>,
    overlay_token: Option<OverlayToken>,
    popup_token: Option<ActivePopupToken>,
    focus_token: Option<FocusTrapToken>,
    pub(crate) bg_token: Option<BackgroundOverlayToken>,
}

impl PopupOverlayState {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self {
            overlay_id: OverlayRegistry::next_overlay_id(cx),
            scope: FocusTrap::new(cx),
            origin: None,
            was_open: false,
            deferred_token: None,
            overlay_token: None,
            popup_token: None,
            focus_token: None,
            bg_token: None,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "popup lifecycle synchronization forwards explicit focus and overlay flags"
    )]
    pub(crate) fn sync_kind(
        &mut self,
        kind: OverlayKind,
        open: bool,
        occluded: bool,
        custom_focus: Option<&FocusHandle>,
        initial_focus: Option<&FocusHandle>,
        auto_focus: bool,
        restore_focus_on_close: bool,
        bump_close_epoch: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> FocusTrap {
        let scope = custom_focus
            .cloned()
            .map(FocusTrap::with_root)
            .unwrap_or_else(|| self.scope.clone());
        if occluded {
            self.origin = None;
        }
        if open && !occluded {
            if self.deferred_token.is_none() && cx.has_global::<GlobalState>() {
                self.deferred_token = Some(GlobalState::register_deferred_popover(cx));
            }
            if self.overlay_token.is_none() {
                self.overlay_token = Some(OverlayRegistry::push_overlay(
                    window,
                    self.overlay_id,
                    kind,
                    None,
                    None,
                    None,
                    Some(scope.root.downgrade()),
                    cx,
                ));
            }
            if self.popup_token.is_none() {
                self.popup_token = Some(OverlayRegistry::register_popup(window, cx));
            }
            if auto_focus && self.focus_token.is_none() {
                self.focus_token = Some(scope.push_active(window, cx));
            }
        } else {
            self.release_active(window, cx);
        }

        if open && !occluded && !self.was_open && auto_focus {
            self.origin = window.focused(cx).map(|h| h.downgrade());
            let target = initial_focus.unwrap_or(&scope.root);
            target.focus(window, cx);
        } else if !open && self.was_open {
            if bump_close_epoch {
                OverlayRegistry::bump_menu_close_epoch(window, cx);
            }
            if auto_focus && restore_focus_on_close {
                scope.restore_focus_once(&mut self.origin, window, cx);
            }
        }
        self.was_open = open && !occluded;
        scope
    }

    pub(crate) fn release_active(&mut self, window: &Window, cx: &mut App) {
        self.deferred_token = None;
        self.bg_token = None;
        self.focus_token = None;
        self.popup_token = None;
        OverlayRegistry::set_overlay_exiting(window, self.overlay_id, true, cx);
        self.overlay_token = None;
        OverlayRegistry::remove_overlay(window, self.overlay_id, cx);
    }

    pub(crate) fn reset_closed(&mut self) -> Option<WeakFocusHandle> {
        self.deferred_token = None;
        self.bg_token = None;
        self.focus_token = None;
        self.popup_token = None;
        self.overlay_token = None;
        self.was_open = false;
        self.origin.take()
    }
}

/// Applies elevated archival popover chrome (`SPACE_6` padding, `bg_elev`, `border_strong`, `RADIUS_LG`, `Popover` shadow).
pub(crate) fn apply_popup_surface_chrome<E: Styled>(el: E, theme: &MonoTheme) -> E {
    el.py(metrics::SPACE_6)
        .px(metrics::SPACE_6)
        .bg(theme.bg_elev)
        .border_1()
        .border_color(theme.border_strong)
        .rounded(metrics::RADIUS_LG)
        .shadow(rv_ui_kit::elevation::elevation_shadows(
            ElevationLevel::Popover,
            theme,
        ))
}

/// Attaches pointer occlusion/focus, Tab trapping, Escape capture, `InputEscape`, `Cancel`,
/// and caller `on_key_down` handlers on floating popup containers.
#[expect(
    clippy::too_many_arguments,
    reason = "popup keyboard wiring separates focus-trap, Escape consumption, and caller hook"
)]
pub(crate) fn attach_popup_key_handlers<E: InteractiveElement>(
    panel: E,
    key_scope: FocusTrap,
    focus_on_click: bool,
    trap_tab: bool,
    close_on_escape: bool,
    capture_escape: bool,
    skip_escape_if_dropdown_open: bool,
    on_key_down: Option<KeyCallback>,
    on_escape_close: Rc<dyn Fn(&mut Window, &mut App) -> bool>,
) -> E {
    let click_scope = key_scope.clone();
    let action_close = Rc::clone(&on_escape_close);
    let cancel_close = Rc::clone(&on_escape_close);
    panel
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            if focus_on_click {
                if !click_scope.root.contains_focused(window, cx) {
                    click_scope.root.focus(window, cx);
                }
            } else {
                window.prevent_default();
            }
            cx.stop_propagation();
        })
        .capture_key_down(move |event, window, cx| {
            if trap_tab {
                key_scope.trap_tab(&event.keystroke, window, cx);
            }
            if let Some(extra) = &on_key_down {
                extra(event, window, cx);
            }
            if capture_escape && close_on_escape && event.keystroke.key == "escape" {
                if OverlayRegistry::dismiss_active_tooltip_if_visible(window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if (!skip_escape_if_dropdown_open
                    || !OverlayRegistry::has_open_dropdown_menu(window, cx))
                    && on_escape_close(window, cx)
                {
                    cx.stop_propagation();
                }
            }
        })
        .on_action(move |_: &InputEscape, window, cx| {
            if close_on_escape {
                if OverlayRegistry::dismiss_active_tooltip_if_visible(window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if action_close(window, cx) {
                    cx.stop_propagation();
                }
            }
        })
        .on_action(move |_: &Cancel, window, cx| {
            if close_on_escape {
                if OverlayRegistry::dismiss_active_tooltip_if_visible(window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if cancel_close(window, cx) {
                    cx.stop_propagation();
                }
            }
        })
}

const POPOVER_SHADOW_MIN_ALPHA: f32 = 0.65;
const POPOVER_SHADOW_RANGE_ALPHA: f32 = 0.35;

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
    overlay: PopupOverlayState,
    last_anchor: Option<Bounds<Pixels>>,
    last_side: Option<Placement>,
}

fn scaled_popover_shadows(theme: &MonoTheme, progress: f32) -> Vec<BoxShadow> {
    let alpha_scale =
        POPOVER_SHADOW_MIN_ALPHA + POPOVER_SHADOW_RANGE_ALPHA * progress.clamp(0.0, 1.0);
    rv_ui_kit::elevation::elevation_shadows(ElevationLevel::Popover, theme)
        .into_iter()
        .map(|mut shadow| {
            shadow.color = shadow.color.opacity(alpha_scale);
            shadow
        })
        .collect()
}

fn resolve_floating_geometry(
    anchor: Bounds<Pixels>,
    explicit_placement: Option<Placement>,
    prefer_above: bool,
    max_height: Option<Pixels>,
    offset: Pixels,
    margin: Pixels,
    area: Bounds<Pixels>,
) -> (Placement, Pixels, Pixels) {
    let above = (anchor.top() - area.top() - offset - margin).max(px(0.));
    let below = (area.bottom() - anchor.bottom() - offset - margin).max(px(0.));
    let left_room = (anchor.left() - area.left() - offset - margin).max(px(0.));
    let right_room = (area.right() - anchor.right() - offset - margin).max(px(0.));
    let max_viewport_w = (area.size.width - margin * 2.0).max(px(0.));
    let max_viewport_h = (area.size.height - margin * 2.0).max(px(0.));
    let limit = max_height.unwrap_or(max_viewport_h);

    let effective_placement = match explicit_placement {
        Some(Placement::Right) => {
            if right_room >= max_viewport_w * 0.45 || right_room >= left_room {
                Placement::Right
            } else {
                Placement::Left
            }
        }
        Some(Placement::Left) => {
            if left_room >= max_viewport_w * 0.45 || left_room >= right_room {
                Placement::Left
            } else {
                Placement::Right
            }
        }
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

    let avail_w = match effective_placement {
        Placement::Left => left_room.min(max_viewport_w),
        Placement::Right => right_room.min(max_viewport_w),
        Placement::Top | Placement::Bottom => max_viewport_w,
    };
    let room_h = match effective_placement {
        Placement::Top => above,
        Placement::Bottom => below,
        Placement::Left | Placement::Right => max_viewport_h,
    };
    let avail_h = match max_height {
        Some(limit) => room_h.min(limit),
        None => room_h,
    };
    (effective_placement, avail_w, avail_h)
}

/// Shell popover positioned relative to a trigger element, an
/// explicit `Bounds<Pixels>`, or its enclosing container.
#[derive(IntoElement)]
pub struct AnchoredPopover {
    id: ElementId,
    theme: MonoTheme,
    open: Option<bool>,
    default_open: bool,
    motion: OverlayMotion,
    animated_exit: bool,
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
    backdrop: PopoverBackdrop,
    backdrop_top_inset: Pixels,
    style: StyleRefinement,
    children: Vec<AnyElement>,
    on_open_change: Option<OpenChangeCallback>,
    on_close: Option<CloseCallback>,
    on_key_down: Option<KeyCallback>,
}

impl_debug_non_exhaustive!(AnchoredPopover, id);

impl AnchoredPopover {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            theme,
            open: None,
            default_open: false,
            motion: OverlayMotion::Crisp,
            animated_exit: false,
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
            backdrop: PopoverBackdrop::Transparent,
            backdrop_top_inset: px(0.),
            style: StyleRefinement::default(),
            children: Vec::new(),
            on_open_change: None,
            on_close: None,
            on_key_down: None,
        }
    }

    /// Creates an unchromed popover host around `trigger` for a [`super::menu::MonoPopupMenu`].
    ///
    /// Uses [`OverlayMotion::FadeOnly`] (`60 ms` pure opacity, zero spatial slide) and
    /// disables outer surface chrome, duplicate `Role::Menu`, overflow clipping, auto-focus,
    /// and outer outside-press dismissal.
    pub fn popup_menu(
        id: impl Into<ElementId>,
        trigger: impl IntoElement,
        theme: MonoTheme,
    ) -> Self {
        Self::new(id, theme)
            .trigger(trigger)
            .motion(OverlayMotion::FadeOnly)
            .surface(false)
            .role(None)
            .scrollable(false)
            .auto_focus(false)
            .backdrop(PopoverBackdrop::Transparent)
            .close_on_outside_press(true)
    }

    builder_setters! {
        opt open: bool;
        default_open: bool;
        motion: OverlayMotion;
        /// Enables non-blocking `100 ms` `EASE_EXIT` exit transition when `open` becomes `false`.
        animated_exit: bool;
        opt_el trigger;
        trigger_style: StyleRefinement;
        /// Overrides whether pressing the trigger wrapper toggles open state.
        /// Defaults to `true` when uncontrolled and `false` when controlled via `.open(...)`.
        opt toggle_on_trigger: bool;
        /// Anchors against an explicit rectangle in window coordinates.
        opt anchor_bounds: Bounds<Pixels>;
        opt placement: Placement;
        prefer_above: bool;
        align: PopoverAlign;
        into offset: AbsoluteLength;
        into margin: AbsoluteLength;
        opt max_height: Pixels;
        match_trigger_width: bool;
        scrollable: bool;
        opt scroll_handle: ScrollHandle;
        /// Paints the elevated popover surface (`bg_elev`, `border_strong`, `RADIUS_LG`, popover
        /// elevation). Set `false` when passing an already-styled surface such as `mono_menu_surface`.
        surface: bool;
        into role: Option<Role>;
        opt_into accessibility_label: SharedString;
        opt focus_handle: FocusHandle;
        opt initial_focus: FocusHandle;
        /// Controls whether opening grabs focus (set `false` for inline editor autocomplete popovers).
        auto_focus: bool;
        opt trap_tab: bool;
        restore_focus_on_close: bool;
        close_on_escape: bool;
        close_on_outside_press: bool;
        ignore_anchor_outside_press: bool;
        /// Sets the hit-shield mode (`Transparent` full-viewport occluding mask by default, or `None`).
        backdrop: PopoverBackdrop;
        /// Leaves the top `backdrop_top_inset` pixels unoccluded (e.g. for `MonoAppMenuBar` switching).
        backdrop_top_inset: Pixels;
        opt_rc on_open_change: (bool, &mut Window, &mut App);
        opt_rc on_close: (&mut Window, &mut App);
        opt_rc on_key_down: (&KeyDownEvent, &mut Window, &mut App);
    }

    /// Refines the measured trigger (or container) bounds before positioning.
    pub fn resolve_anchor(
        mut self,
        resolve: impl FnOnce(Bounds<Pixels>) -> Bounds<Pixels> + 'static,
    ) -> Self {
        self.resolve_anchor = Some(Box::new(resolve));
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

    /// Alias for [`Self::scroll_handle`] matching GPUI scrollable builder naming.
    pub fn track_scroll(mut self, handle: &ScrollHandle) -> Self {
        self.scroll_handle = Some(handle.clone());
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
        let in_modal = OverlayRegistry::is_inside_modal_scope(cx);
        let occluded = !in_modal && OverlayRegistry::has_active_modal(window, cx);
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
                overlay: PopupOverlayState::new(cx),
                last_anchor: None,
                last_side: None,
            },
        );

        let needs_sync = {
            let s = state.read(cx);
            let open_now = controlled_open.unwrap_or(s.uncontrolled_open);
            open_now || s.overlay.was_open
        };
        let (open, scope, overlay_id, last_anchor, last_side) = if needs_sync {
            state.update(cx, |state, cx| {
                let open = controlled_open.unwrap_or(state.uncontrolled_open);
                if open && occluded && controlled_open.is_none() {
                    state.uncontrolled_open = false;
                }
                let scope = state.overlay.sync_kind(
                    OverlayKind::Popover,
                    open,
                    occluded,
                    custom_focus.as_ref(),
                    initial_focus.as_ref(),
                    auto_focus,
                    restore_focus_on_close,
                    false,
                    window,
                    cx,
                );
                (
                    open && !occluded,
                    scope,
                    state.overlay.overlay_id,
                    state.last_anchor,
                    state.last_side,
                )
            })
        } else {
            let s = state.read(cx);
            let scope = custom_focus
                .clone()
                .map(FocusTrap::with_root)
                .unwrap_or_else(|| s.overlay.scope.clone());
            (
                false,
                scope,
                s.overlay.overlay_id,
                s.last_anchor,
                s.last_side,
            )
        };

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
                .on_prepaint(move |bounds, _, _| {
                    measure_cell.set(Some(bounds));
                })
        });

        let use_presence = self.animated_exit && self.motion != OverlayMotion::Instant && !occluded;
        let presence = if use_presence {
            let enter = match self.motion {
                OverlayMotion::Crisp => rv_ui_kit::motion::transition_micro(),
                OverlayMotion::FadeOnly | OverlayMotion::Instant => {
                    rv_ui_kit::motion::transition_fast()
                }
            };
            Some(rv_ui_kit::motion::sample_presence(
                (self.id.clone(), "popover-presence"),
                open,
                enter,
                rv_ui_kit::motion::transition_exit(),
                window,
                cx,
            ))
        } else {
            None
        };

        if !open {
            let Some(sample) = presence.filter(|sample| sample.should_render()) else {
                return match trigger_host {
                    Some(host) => host.into_any_element(),
                    None => Empty.into_any_element(),
                };
            };
            // Non-blocking exiting visual shell: no OverlayStack entry, no focus lock, no occlude.
            let Some(anchor) = last_anchor.or(self.anchor_bounds) else {
                return match trigger_host {
                    Some(host) => host.into_any_element(),
                    None => Empty.into_any_element(),
                };
            };
            let theme = self.theme;
            let align = Align::from(self.align);
            let offset = self.offset.to_pixels(window.rem_size());
            let margin = self.margin.to_pixels(window.rem_size());
            let side = last_side.unwrap_or(Placement::Bottom);
            let progress = sample.progress.clamp(0.0, 1.0);
            let exit_slide = if self.motion == OverlayMotion::Crisp {
                metrics::MOTION_SLIDE_SM * (1.0 - progress)
            } else {
                px(0.)
            };
            let panel = div()
                .id(self.id)
                .test_support()
                .text_start(cx)
                .flex()
                .flex_col()
                .when(self.match_trigger_width, |this| {
                    this.min_w(anchor.size.width)
                })
                .when_some(self.max_height, |this, max_h| this.max_h(max_h))
                .when(self.surface, |this| {
                    apply_popup_surface_chrome(this, &theme)
                        .shadow(scaled_popover_shadows(&theme, progress))
                })
                .opacity(progress)
                .map(|p| match side {
                    Placement::Bottom => p.mt(-exit_slide),
                    Placement::Top => p.mt(exit_slide),
                    Placement::Left => p.ml(exit_slide),
                    Placement::Right => p.ml(-exit_slide),
                })
                .children(self.children)
                .refine_style(&self.style);
            let exit_content = Positioner::side(anchor)
                .placement(side)
                .align(align)
                .offset(offset)
                .margin(margin)
                .child(panel);
            let exit_layer = ElementPortal::new(exit_content)
                .priority(POPUP_PRIORITY)
                .extend_beyond_window(true)
                .build(window);
            return match trigger_host {
                Some(host) => host.child(exit_layer).into_any_element(),
                None => exit_layer,
            };
        }

        let dismiss = {
            let state = state.downgrade();
            let scope = scope.clone();
            let on_open_change = on_open_change.clone();
            let on_close = on_close.clone();
            Rc::new(move |restore: bool, window: &mut Window, cx: &mut App| {
                let origin = state
                    .update(cx, |state, cx| {
                        if controlled_open.is_none() {
                            state.uncontrolled_open = false;
                        }
                        state.overlay.release_active(window, cx);
                        state.overlay.reset_closed()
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
            let token = OverlayRegistry::register_background_dismisser(
                window,
                Rc::new(move |window, cx| {
                    dismiss(false, window, cx);
                }),
                cx,
            );
            state.update(cx, |state, _| state.overlay.bg_token = Some(token));
        }

        let ignore_anchor_outside_press = self.ignore_anchor_outside_press;
        let backdrop = self.backdrop;
        let backdrop_top_inset = self.backdrop_top_inset;
        let backdrop_id = SharedString::from(format!("{:?}:backdrop", self.id));
        let theme = self.theme;
        let motion = self.motion;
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
        let state_weak = state.downgrade();

        let backdrop_portal =
            (backdrop == PopoverBackdrop::Transparent && close_on_outside).then(|| {
                let backdrop_dismiss = Rc::clone(&dismiss);
                let backdrop_view = OverlayBackdrop::new()
                    .id(backdrop_id)
                    .mode(OverlayBackdropMode::Transparent)
                    .top_inset(backdrop_top_inset)
                    .scroll_strategy(ScrollStrategy::Block)
                    .dismiss_on_press(true)
                    .dismiss_on_any_button(true)
                    .can_dismiss(move |window, cx| {
                        !OverlayRegistry::has_descendant_overlay(window, overlay_id, cx)
                    })
                    .on_dismiss(move |window, cx| {
                        backdrop_dismiss(false, window, cx);
                    });
                ElementPortal::new(backdrop_view)
                    .priority(POPUP_PRIORITY)
                    .full_viewport(true)
                    .background_gate(in_modal)
                    .build(window)
            });

        let panel_portal = ElementPortal::new(
            canvas(
                move |container_bounds, window, cx| {
                    let rem_size = window.rem_size();
                    let offset = offset.to_pixels(rem_size);
                    let margin = margin.to_pixels(rem_size);
                    if !in_modal && OverlayRegistry::has_active_modal(window, cx) {
                        return None;
                    }
                    let base_anchor = explicit_anchor
                        .or_else(|| popup_trigger_cell.get())
                        .unwrap_or(container_bounds);
                    let anchor = match resolve_anchor {
                        Some(resolve) => resolve(base_anchor),
                        None => base_anchor,
                    };

                    let area = match beyond_window_area(window) {
                        Some(area) => area,
                        None => {
                            let viewport = window.viewport_size();
                            Bounds::new(point(px(0.), px(0.)), viewport)
                        }
                    };
                    let (effective_placement, avail_w, resolved_max_h) = resolve_floating_geometry(
                        anchor,
                        explicit_placement,
                        prefer_above,
                        max_height,
                        offset,
                        margin,
                        area,
                    );
                    let resolved_side_cell = Rc::new(Cell::new(effective_placement));
                    let _ = state_weak.update(cx, |s, _| {
                        s.last_anchor = Some(anchor);
                        s.last_side = Some(effective_placement);
                    });

                    let escape_dismiss = Rc::clone(&dismiss);
                    let outside_dismiss = Rc::clone(&dismiss);

                    let panel_id = id.clone();
                    let panel = div()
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
                        .max_w(avail_w)
                        .max_h(resolved_max_h)
                        .when(match_trigger_width, |this| this.min_w(anchor.size.width))
                        .when(scrollable, |this| {
                            this.overflow_y_scroll()
                                .when_some(scroll_handle, |this, handle| this.track_scroll(&handle))
                        })
                        .when(surface_chrome, |this| {
                            apply_popup_surface_chrome(this, &theme)
                        });
                    let mut panel = attach_popup_key_handlers(
                        panel,
                        scope,
                        manage_focus,
                        trap_tab,
                        close_on_escape,
                        true,
                        true,
                        on_key_down,
                        Rc::new(move |window, cx| {
                            if !OverlayRegistry::has_descendant_overlay(window, overlay_id, cx) {
                                escape_dismiss(true, window, cx);
                                true
                            } else {
                                false
                            }
                        }),
                    );
                    if backdrop == PopoverBackdrop::None && close_on_outside {
                        let outside_trigger_cell = Rc::clone(&outside_trigger_cell);
                        panel = OverlayOutsideClickDispatcher::new()
                            .backdrop_mode(OverlayBackdropMode::None)
                            .overlay_id(overlay_id)
                            .trigger_bounds_fn(move || outside_trigger_cell.get())
                            .should_ignore(move |event, _, _| {
                                ignore_anchor_outside_press && anchor.contains(&event.position)
                            })
                            .on_dismiss(move |window, cx| {
                                outside_dismiss(false, window, cx);
                            })
                            .attach(panel);
                    }
                    panel = panel.children(children).refine_style(&surface_style);

                    if surface_chrome && max_height.is_some() && !scrollable {
                        panel = panel.overflow_hidden();
                    }

                    let animate = rv_ui_kit::motion::should_animate(cx);
                    let panel = match (animate, motion) {
                        (true, OverlayMotion::Crisp) => {
                            let placement = resolved_side_cell.get();
                            panel
                                .with_animation(
                                    (panel_id, "popover-enter"),
                                    rv_ui_kit::motion::enter_animation(
                                        rv_ui_kit::motion::dur_micro(),
                                        rv_core::EASE_CRISP,
                                    ),
                                    move |panel, delta| {
                                        let offset = metrics::MOTION_SLIDE_SM * (1.0 - delta);
                                        let panel =
                                            panel.opacity(delta).when(surface_chrome, |this| {
                                                this.shadow(scaled_popover_shadows(&theme, delta))
                                            });
                                        match placement {
                                            Placement::Bottom => panel.mt(-offset),
                                            Placement::Top => panel.mt(offset),
                                            Placement::Left => panel.ml(offset),
                                            Placement::Right => panel.ml(-offset),
                                        }
                                    },
                                )
                                .into_any_element()
                        }
                        (true, OverlayMotion::FadeOnly) => panel
                            .with_animation(
                                (panel_id, "popover-fade"),
                                rv_ui_kit::motion::enter_animation(
                                    rv_ui_kit::motion::dur_fast(),
                                    rv_core::EASE_OUT,
                                ),
                                |panel, delta| panel.opacity(delta),
                            )
                            .into_any_element(),
                        (false, _) | (true, OverlayMotion::Instant) => panel.into_any_element(),
                    };

                    let scoped_panel = OverlayScopeElement::new(Some(overlay_id), in_modal, panel)
                        .into_any_element();
                    let side_observer = Rc::clone(&resolved_side_cell);
                    let mut positioned = Positioner::side(anchor)
                        .placement(effective_placement)
                        .align(align)
                        .offset(offset)
                        .margin(margin)
                        .occlude()
                        .on_position(move |resolved| {
                            if let Some(side) = resolved.placement {
                                side_observer.set(side);
                            }
                        })
                        .child(scoped_panel)
                        .into_any_element();
                    positioned.layout_as_root(
                        size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                        window,
                        cx,
                    );
                    positioned.prepaint_at(point(px(0.), px(0.)), window, cx);
                    let final_side = resolved_side_cell.get();
                    let _ = state_weak.update(cx, |s, _| {
                        s.last_side = Some(final_side);
                    });
                    Some(positioned)
                },
                |_, positioned, window, cx| {
                    if let Some(mut positioned) = positioned {
                        OverlayRegistry::mark_popup_painted(window, cx);
                        positioned.paint(window, cx);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .priority(POPUP_PRIORITY)
        .extend_beyond_window(true)
        .background_gate(in_modal)
        .build(window);

        match trigger_host {
            Some(host) => host
                .when_some(backdrop_portal, |this, backdrop| this.child(backdrop))
                .child(panel_portal)
                .into_any_element(),
            None => match backdrop_portal {
                Some(backdrop) => div()
                    .absolute()
                    .inset_0()
                    .child(backdrop)
                    .child(panel_portal)
                    .into_any_element(),
                None => panel_portal,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MonoButton, MonoButtonVariant};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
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
                                .backdrop(PopoverBackdrop::None)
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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let underlying_clicks = Rc::new(Cell::new(0));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            let locale = if rtl { Locale::Ar } else { Locale::EnUs };
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(500.), px(400.))),
            |_, cx| {
                cx.new(|cx| TriggerPopoverHarness {
                    underlying_clicks: Rc::clone(&underlying_clicks),
                    prefer_above,
                    align_end,
                    trigger_top,
                    trigger_left,
                    trigger_focus: cx.focus_handle(),
                    theme,
                })
            },
        );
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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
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
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(500.), px(500.))),
            |_, cx| cx.new(|_| OverlayAnchorHarness { open: true, theme }),
        );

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
        use crate::MonoPopupMenu;
        use crate::menu_row::{MonoPopupMenuItem, mono_popup_menu_header};
        use gpui_kit::{DismissEvent, Entity, Subscription};

        struct PopupMenuPopoverHarness {
            open: bool,
            menu: Entity<MonoPopupMenu>,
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

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let picked = Rc::new(Cell::new(0));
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
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(320.))),
            |window, cx| {
                let picked_click = Rc::clone(&picked);
                let menu = MonoPopupMenu::build(theme, window, cx, |menu, _, _| {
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

    #[gpui_kit::test]
    fn anchored_popover_supports_nested_branch_containment_and_animated_exit(
        cx: &mut TestAppContext,
    ) {
        struct BranchHarness {
            parent_open: bool,
            child_open: bool,
            theme: MonoTheme,
        }
        impl Render for BranchHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let view = cx.entity();
                div().id("branch-root").test_support().size_full().child(
                    AnchoredPopover::new("parent-pop", self.theme)
                        .open(self.parent_open)
                        .animated_exit(true)
                        .anchor_bounds(Bounds::new(point(px(20.), px(20.)), size(px(80.), px(24.))))
                        .on_close({
                            let view = view.clone();
                            move |_, cx| {
                                view.update(cx, |h, cx| {
                                    h.parent_open = false;
                                    cx.notify();
                                })
                            }
                        })
                        .child(div().w(px(140.)).h(px(60.)).child("Parent"))
                        .child(
                            AnchoredPopover::new("child-pop", self.theme)
                                .open(self.child_open)
                                .placement(Placement::Right)
                                .anchor_bounds(Bounds::new(
                                    point(px(20.), px(50.)),
                                    size(px(120.), px(24.)),
                                ))
                                .on_close(move |_, cx| {
                                    view.update(cx, |h, cx| {
                                        h.child_open = false;
                                        cx.notify();
                                    })
                                })
                                .child(div().w(px(100.)).h(px(50.)).child("Child")),
                        ),
                )
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(false);
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(480.), px(320.))),
            |_, cx| {
                cx.new(|_| BranchHarness {
                    parent_open: true,
                    child_open: true,
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();
        cx.executor()
            .advance_clock(rv_ui_kit::motion::dur_micro() + std::time::Duration::from_millis(20));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("parent-pop").visible());
            assert!(window.find("child-pop").visible());

            // Clicking inside child-pop does not dismiss parent-pop.
            let child_center = window.find("child-pop").bounds().center();
            window.click_at("branch-root", child_center, cx);
            window.render_frame(cx);
            assert!(entity.read(cx).parent_open);

            // First Escape closes child-pop only; second Escape begins animated exit on parent-pop.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(!entity.read(cx).child_open);
            assert!(entity.read(cx).parent_open);

            window.press("escape", cx);
            window.render_frame(cx);
            assert!(!entity.read(cx).parent_open);
            assert!(!rv_ui_kit::cdk::overlay::has_active_popup(window, cx));
            assert!(window.try_find("parent-pop").is_some());
        })
        .unwrap();

        cx.executor()
            .advance_clock(rv_ui_kit::motion::dur_exit() + std::time::Duration::from_millis(20));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("parent-pop").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn anchored_popover_transparent_backdrop_closes_and_swallows_outside_click_unlike_none(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::ScrollDelta;

        struct BackdropModeHarness {
            open: bool,
            backdrop: PopoverBackdrop,
            under_clicks: Rc<Cell<usize>>,
            under_scrolls: Rc<Cell<usize>>,
            theme: MonoTheme,
        }

        impl Render for BackdropModeHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = self.theme;
                let view = cx.entity();
                let under_clicks = Rc::clone(&self.under_clicks);
                let under_scrolls = Rc::clone(&self.under_scrolls);
                div()
                    .id("backdrop-mode-root")
                    .test_support()
                    .size_full()
                    .relative()
                    .on_scroll(move |_, _, _| {
                        under_scrolls.set(under_scrolls.get() + 1);
                    })
                    .child(
                        div().absolute().top(px(20.)).left(px(20.)).child(
                            AnchoredPopover::new("backdrop-pop", theme)
                                .open(self.open)
                                .backdrop(self.backdrop)
                                .on_close(move |_, cx| {
                                    view.update(cx, |this, cx| {
                                        this.open = false;
                                        cx.notify();
                                    });
                                })
                                .trigger(
                                    MonoButton::new("backdrop-pop-trigger", "Open")
                                        .build(&theme, cx),
                                )
                                .child(div().w(px(120.)).h(px(60.)).child("Body")),
                        ),
                    )
                    .child(
                        div().absolute().top(px(220.)).left(px(240.)).child(
                            MonoButton::new("outside-under-btn", "Behind")
                                .build(&theme, cx)
                                .on_click(move |_, _, _| {
                                    under_clicks.set(under_clicks.get() + 1);
                                }),
                        ),
                    )
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let under_clicks = Rc::new(Cell::new(0));
        let under_scrolls = Rc::new(Cell::new(0));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(480.), px(360.))),
            |_, cx| {
                let under_clicks = Rc::clone(&under_clicks);
                let under_scrolls = Rc::clone(&under_scrolls);
                cx.new(|_| BackdropModeHarness {
                    open: true,
                    backdrop: PopoverBackdrop::Transparent,
                    under_clicks,
                    under_scrolls,
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("backdrop-pop").visible());

            // Scroll on backdrop is swallowed by ScrollStrategy::Block.
            let outside_pos = window.find("outside-under-btn").bounds().center();
            window.scroll(
                "outside-under-btn",
                ScrollDelta::Lines(point(0.0, -3.0)),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(under_scrolls.get(), 0);
            assert!(entity.read(cx).open);

            // Default PopoverBackdrop::Transparent closes popover AND swallows outside click.
            window.click_at("backdrop-mode-root", outside_pos, cx);
            window.render_frame(cx);
            assert!(!entity.read(cx).open);
            assert!(window.try_find("backdrop-pop").is_none());
            assert_eq!(
                under_clicks.get(),
                0,
                "default Transparent backdrop must prevent click-through to underlying button"
            );

            // Opting into PopoverBackdrop::None closes popover AND lets outside click reach underlying UI.
            entity.update(cx, |this, cx| {
                this.open = true;
                this.backdrop = PopoverBackdrop::None;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.find("backdrop-pop").visible());

            window.click_at("backdrop-mode-root", outside_pos, cx);
            window.render_frame(cx);
            assert!(!entity.read(cx).open);
            assert_eq!(under_clicks.get(), 1);
        })
        .unwrap();
    }
}
