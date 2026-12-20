//! Outside-click dispatcher for non-occluding (`OverlayBackdropMode::None`) overlays.
//!
//! When an overlay renders without a hit-blocking backdrop, [`OverlayOutsideClickDispatcher`]
//! attaches a capture-phase `on_mouse_down_out` observer that ignores clicks inside the
//! overlay's own descendant branches in [`OverlayRegistry`], its trigger bounds, open nested
//! dropdown menus, and higher-priority modals.

use std::rc::Rc;

use gpui_kit::{App, Bounds, InteractiveElement, MouseDownEvent, Pixels, Point, Window};

use super::backdrop::OverlayBackdropMode;
use super::stack::{DismissHandler, OverlayId, OverlayRegistry};

/// Callback invoked when [`OverlayOutsideClickDispatcher`] observes an eligible outside click.
pub type OutsideClickHandler = Rc<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// Dynamic trigger bounds provider evaluated at pointer-down time.
pub type TriggerBoundsFn = Rc<dyn Fn() -> Option<Bounds<Pixels>>>;

/// Predicate returning `true` when an outside-click event should be ignored.
pub type OutsideClickIgnorePredicate = Rc<dyn Fn(&MouseDownEvent, &Window, &App) -> bool>;

/// Attaches capture-phase outside-click dismissal to non-backdrop floating overlays.
///
/// Active **only** when `backdrop_mode == OverlayBackdropMode::None`. When an active
/// [`OverlayBackdropMode::DarkScrim`] or [`OverlayBackdropMode::Transparent`] shield is
/// mounted instead, [`OverlayBackdrop`](super::backdrop::OverlayBackdrop) handles outside
/// clicks directly so capture-phase listeners never race or double-dismiss.
#[derive(Clone)]
pub struct OverlayOutsideClickDispatcher {
    backdrop_mode: OverlayBackdropMode,
    overlay_id: Option<OverlayId>,
    trigger_bounds: Option<TriggerBoundsFn>,
    dismiss_on_trigger_click: bool,
    respect_open_dropdowns: bool,
    respect_modal_occlusion: bool,
    exclude_bounds: Vec<Bounds<Pixels>>,
    should_ignore: Option<OutsideClickIgnorePredicate>,
    on_outside_click: Option<OutsideClickHandler>,
}

impl std::fmt::Debug for OverlayOutsideClickDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlayOutsideClickDispatcher")
            .field("backdrop_mode", &self.backdrop_mode)
            .field("overlay_id", &self.overlay_id)
            .field("dismiss_on_trigger_click", &self.dismiss_on_trigger_click)
            .field("respect_open_dropdowns", &self.respect_open_dropdowns)
            .field("respect_modal_occlusion", &self.respect_modal_occlusion)
            .field("exclude_bounds_len", &self.exclude_bounds.len())
            .field("has_on_outside_click", &self.on_outside_click.is_some())
            .finish()
    }
}

impl Default for OverlayOutsideClickDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl OverlayOutsideClickDispatcher {
    /// Creates an outside-click dispatcher enabled for [`OverlayBackdropMode::None`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            backdrop_mode: OverlayBackdropMode::None,
            overlay_id: None,
            trigger_bounds: None,
            dismiss_on_trigger_click: false,
            respect_open_dropdowns: true,
            respect_modal_occlusion: true,
            exclude_bounds: Vec::new(),
            should_ignore: None,
            on_outside_click: None,
        }
    }

    /// Binds the active [`OverlayBackdropMode`]. When `mode.is_active()`, `.attach(...)` is a no-op.
    #[must_use]
    pub fn backdrop_mode(mut self, mode: OverlayBackdropMode) -> Self {
        self.backdrop_mode = mode;
        self
    }

    /// Identifies this overlay in [`OverlayRegistry`] so descendant branches and child modals
    /// are honored on outside-click evaluation.
    #[must_use]
    pub fn overlay_id(mut self, id: OverlayId) -> Self {
        self.overlay_id = Some(id);
        self
    }

    /// Sets an optional [`OverlayId`] identifying this overlay in [`OverlayRegistry`].
    #[must_use]
    pub fn maybe_overlay_id(mut self, id: Option<OverlayId>) -> Self {
        self.overlay_id = id;
        self
    }

    /// Ignores clicks inside `bounds` (the anchor trigger) unless `dismiss_on_trigger_click` is set.
    #[must_use]
    pub fn trigger_bounds(mut self, bounds: Bounds<Pixels>) -> Self {
        self.trigger_bounds = Some(Rc::new(move || Some(bounds)));
        self
    }

    /// Sets a dynamic callback returning the current trigger bounds at pointer-down time.
    #[must_use]
    pub fn trigger_bounds_fn(
        mut self,
        provider: impl Fn() -> Option<Bounds<Pixels>> + 'static,
    ) -> Self {
        self.trigger_bounds = Some(Rc::new(provider));
        self
    }

    /// Controls whether pressing the anchor trigger also dispatches outside-click dismissal.
    #[must_use]
    pub fn dismiss_on_trigger_click(mut self, dismiss: bool) -> Self {
        self.dismiss_on_trigger_click = dismiss;
        self
    }

    /// Ignores outside clicks while a nested dropdown menu is open in `window` (default `true`).
    #[must_use]
    pub fn respect_open_dropdowns(mut self, respect: bool) -> Self {
        self.respect_open_dropdowns = respect;
        self
    }

    /// Ignores outside clicks when an active modal sits above this overlay (default `true`).
    #[must_use]
    pub fn respect_modal_occlusion(mut self, respect: bool) -> Self {
        self.respect_modal_occlusion = respect;
        self
    }

    /// Adds an extra safe hit rectangle that will not trigger outside-click dismissal.
    #[must_use]
    pub fn exclude_bounds(mut self, bounds: Bounds<Pixels>) -> Self {
        self.exclude_bounds.push(bounds);
        self
    }

    /// Sets a custom predicate returning `true` to ignore an outside-click event.
    #[must_use]
    pub fn should_ignore(
        mut self,
        predicate: impl Fn(&MouseDownEvent, &Window, &App) -> bool + 'static,
    ) -> Self {
        self.should_ignore = Some(Rc::new(predicate));
        self
    }

    /// Registers a simple [`DismissHandler`] fired on eligible outside clicks.
    #[must_use]
    pub fn on_dismiss(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_outside_click = Some(Rc::new(move |_, window, cx| handler(window, cx)));
        self
    }

    /// Registers an optional pre-built [`DismissHandler`].
    #[must_use]
    pub fn on_dismiss_handler(mut self, handler: Option<DismissHandler>) -> Self {
        self.on_outside_click = handler
            .map(|cb| -> OutsideClickHandler { Rc::new(move |_, window, cx| cb(window, cx)) });
        self
    }

    /// Registers a handler receiving the raw [`MouseDownEvent`] on eligible outside clicks.
    #[must_use]
    pub fn on_outside_click(
        mut self,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_outside_click = Some(Rc::new(handler));
        self
    }

    /// Returns `true` when this dispatcher is active (`backdrop_mode == OverlayBackdropMode::None`).
    pub const fn is_active(&self) -> bool {
        !self.backdrop_mode.is_active()
    }

    /// Evaluates whether a mouse-down at `pos` (in `event`) is protected by trigger/branch/modal state.
    #[expect(
        clippy::too_many_arguments,
        reason = "stateless predicate preserves explicit outside-click policy parameters"
    )]
    pub fn is_protected_position(
        overlay_id: Option<OverlayId>,
        trigger_bounds: Option<Bounds<Pixels>>,
        dismiss_on_trigger_click: bool,
        respect_open_dropdowns: bool,
        respect_modal_occlusion: bool,
        exclude_bounds: &[Bounds<Pixels>],
        pos: Point<Pixels>,
        window: &Window,
        cx: &App,
    ) -> bool {
        if respect_modal_occlusion && OverlayRegistry::is_scope_occluded_by_modal(window, cx) {
            return true;
        }
        if respect_open_dropdowns && OverlayRegistry::has_open_dropdown_menu(window, cx) {
            return true;
        }
        if let Some(id) = overlay_id {
            if OverlayRegistry::has_child_modal(window, id, cx) {
                return true;
            }
            if OverlayRegistry::is_descendant_or_branch(window, id, pos, cx) {
                return true;
            }
        }
        if !dismiss_on_trigger_click && trigger_bounds.is_some_and(|b| b.contains(&pos)) {
            return true;
        }
        exclude_bounds.iter().any(|b| b.contains(&pos))
    }

    /// Attaches `.on_mouse_down_out(...)` to `element` when [`Self::is_active`] is `true`.
    pub fn attach<E: InteractiveElement>(self, element: E) -> E {
        if !self.is_active() || self.on_outside_click.is_none() {
            return element;
        }
        element.on_mouse_down_out(move |event, window, cx| {
            let trigger_bounds = self.trigger_bounds.as_ref().and_then(|provider| provider());
            if Self::is_protected_position(
                self.overlay_id,
                trigger_bounds,
                self.dismiss_on_trigger_click,
                self.respect_open_dropdowns,
                self.respect_modal_occlusion,
                &self.exclude_bounds,
                event.position,
                window,
                cx,
            ) {
                return;
            }
            if let Some(ref should_ignore) = self.should_ignore
                && should_ignore(event, window, cx)
            {
                return;
            }
            if let Some(ref handler) = self.on_outside_click {
                handler(event, window, cx);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext as _, Context, IntoElement, ParentElement, Render,
        StatefulInteractiveElement as _, Styled, TestSupportExt, Window, bounds, deferred, div,
        point, px, size,
    };

    use super::*;
    use crate::cdk::overlay::stack::{OverlayKind, OverlayScopeElement, OverlayToken};
    use crate::test_support::open_test_window;

    struct OutsideClickHarness {
        backdrop_mode: OverlayBackdropMode,
        parent_id: OverlayId,
        child_id: OverlayId,
        _parent_token: Option<OverlayToken>,
        _child_token: Option<OverlayToken>,
        outside_dismiss_calls: Rc<Cell<usize>>,
        trigger_clicks: Rc<Cell<usize>>,
        child_clicks: Rc<Cell<usize>>,
        far_clicks: Rc<Cell<usize>>,
    }

    impl Render for OutsideClickHarness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let parent_bounds = bounds(point(px(20.), px(60.)), size(px(140.), px(80.)));
            let child_bounds = bounds(point(px(170.), px(60.)), size(px(120.), px(80.)));
            let trigger_bounds = bounds(point(px(20.), px(16.)), size(px(90.), px(28.)));

            if self._parent_token.is_none() {
                self._parent_token = Some(OverlayRegistry::push_overlay(
                    window,
                    self.parent_id,
                    OverlayKind::Popover,
                    None,
                    None,
                    None,
                    None,
                    cx,
                ));
                OverlayRegistry::set_overlay_bounds(window, self.parent_id, parent_bounds, cx);
            }
            if self._child_token.is_none() {
                self._child_token = Some(OverlayRegistry::push_overlay(
                    window,
                    self.child_id,
                    OverlayKind::Popover,
                    Some(self.parent_id),
                    None,
                    None,
                    None,
                    cx,
                ));
                OverlayRegistry::set_overlay_bounds(window, self.child_id, child_bounds, cx);
            }

            let trigger_clicks = Rc::clone(&self.trigger_clicks);
            let child_clicks = Rc::clone(&self.child_clicks);
            let far_clicks = Rc::clone(&self.far_clicks);
            let outside_dismiss_calls = Rc::clone(&self.outside_dismiss_calls);

            let trigger = div()
                .id("outside-trigger")
                .absolute()
                .top(px(16.))
                .left(px(20.))
                .w(px(90.))
                .h(px(28.))
                .on_click(move |_, _, _| trigger_clicks.set(trigger_clicks.get() + 1))
                .test_support();

            let far_button = div()
                .id("far-button")
                .absolute()
                .top(px(200.))
                .left(px(20.))
                .w(px(100.))
                .h(px(36.))
                .on_click(move |_, _, _| far_clicks.set(far_clicks.get() + 1))
                .test_support();

            let parent_popover = div()
                .id("parent-popover")
                .absolute()
                .top(px(60.))
                .left(px(20.))
                .w(px(140.))
                .h(px(80.));
            let parent_popover = OverlayOutsideClickDispatcher::new()
                .backdrop_mode(self.backdrop_mode)
                .overlay_id(self.parent_id)
                .trigger_bounds(trigger_bounds)
                .on_dismiss(move |_, _| {
                    outside_dismiss_calls.set(outside_dismiss_calls.get() + 1);
                })
                .attach(parent_popover)
                .test_support();

            let child_popover = div()
                .id("child-popover")
                .absolute()
                .top(px(60.))
                .left(px(170.))
                .w(px(120.))
                .h(px(80.))
                .on_click(move |_, _, _| child_clicks.set(child_clicks.get() + 1))
                .test_support();

            div()
                .id("outside-root")
                .size_full()
                .relative()
                .child(trigger)
                .child(far_button)
                .child(deferred(OverlayScopeElement::new(
                    Some(self.parent_id),
                    false,
                    parent_popover.into_any_element(),
                )))
                .child(deferred(OverlayScopeElement::new(
                    Some(self.child_id),
                    false,
                    child_popover.into_any_element(),
                )))
        }
    }

    #[gpui_kit::test]
    async fn outside_click_dispatcher_honors_descendants_trigger_and_backdrop_mode(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let outside_dismiss_calls = Rc::new(Cell::new(0));
        let trigger_clicks = Rc::new(Cell::new(0));
        let child_clicks = Rc::new(Cell::new(0));
        let far_clicks = Rc::new(Cell::new(0));

        let (handle, view) = open_test_window(cx, Some(size(px(400.), px(300.))), {
            let outside_dismiss_calls = Rc::clone(&outside_dismiss_calls);
            let trigger_clicks = Rc::clone(&trigger_clicks);
            let child_clicks = Rc::clone(&child_clicks);
            let far_clicks = Rc::clone(&far_clicks);
            move |_, cx| {
                cx.new(|_| OutsideClickHarness {
                    backdrop_mode: OverlayBackdropMode::None,
                    parent_id: 101,
                    child_id: 102,
                    _parent_token: None,
                    _child_token: None,
                    outside_dismiss_calls,
                    trigger_clicks,
                    child_clicks,
                    far_clicks,
                })
            }
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            // Clicking trigger fires trigger click, NOT outside-click dismiss.
            window.click("outside-trigger", cx);
            // Clicking descendant child popover fires child click, NOT parent outside-click dismiss.
            window.click("child-popover", cx);
        })
        .unwrap();
        assert_eq!(trigger_clicks.get(), 1);
        assert_eq!(child_clicks.get(), 1);
        assert_eq!(outside_dismiss_calls.get(), 0);

        // Clicking unrelated outside area triggers outside-click dismiss (and leaves target clickable in None mode).
        cx.update_window(handle, |_, window, cx| {
            window.click("far-button", cx);
        })
        .unwrap();
        assert_eq!(outside_dismiss_calls.get(), 1);
        assert_eq!(far_clicks.get(), 1);

        // Switching to Transparent backdrop mode disables OverlayOutsideClickDispatcher entirely.
        view.update(cx, |this, cx| {
            this.backdrop_mode = OverlayBackdropMode::Transparent;
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("far-button", cx);
        })
        .unwrap();
        assert_eq!(outside_dismiss_calls.get(), 1);
    }
}
