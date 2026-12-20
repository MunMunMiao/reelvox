//! Priority-ordered GPUI portal projection (`Portal`, `ElementPortal`, `PortalOutlet`, `PortalHost`).
//!
//! Replaces ad-hoc `deferred(...)` + `anchored()` call sites across dialogs, menus, and popovers
//! with one composable CDK portal primitive supporting:
//! - Deterministic priority ordering (`deferred(...).with_priority(priority)`)
//! - Optional multi-display extension (`ExtendBeyondWindow::extend_beyond_window()`)
//! - Optional full-viewport window-origin anchoring for backdrop hit shields
//! - Optional [`OverlayScopeElement`] and [`BackgroundOverlayGate`] wrapping
//! - Reusable [`PortalOutlet`] + [`PortalHost`] attachment lifecycle management

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::base::{POPUP_PRIORITY, Positioner};
use gpui_kit::{
    Anchor, AnyElement, App, Empty, IntoElement, ParentElement, Pixels, Point, RenderOnce, Styled,
    Window, deferred, div, px,
};

use crate::cdk::overlay::{
    BackgroundOverlayGate, ExtendBeyondWindow, OverlayId, OverlayScopeElement, viewport_boundary,
};

const FULL_VIEWPORT_MARGIN: Pixels = px(0.);

/// Common contract implemented by CDK portals projected into a [`PortalHost`].
pub trait Portal {
    /// Draw priority passed to GPUI's deferred draw list (higher renders on top).
    fn priority(&self) -> usize;

    /// Whether this portal may paint beyond the host window's bounds (`beyond_window`).
    fn extend_beyond_window(&self) -> bool;

    /// Materializes this portal as a deferred GPUI element for rendering inside a host tree.
    fn into_portal_element(self, window: &Window) -> AnyElement;
}

/// Declarative element portal projecting `child` into GPUI's deferred draw queue.
#[derive(IntoElement)]
pub struct ElementPortal {
    child: AnyElement,
    priority: usize,
    extend_beyond_window: bool,
    full_viewport: bool,
    overlay_scope: Option<(Option<OverlayId>, bool)>,
    background_gate_in_modal: Option<bool>,
}

impl std::fmt::Debug for ElementPortal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ElementPortal")
            .field("priority", &self.priority)
            .field("extend_beyond_window", &self.extend_beyond_window)
            .field("full_viewport", &self.full_viewport)
            .field("overlay_scope", &self.overlay_scope)
            .field("background_gate_in_modal", &self.background_gate_in_modal)
            .finish()
    }
}

impl ElementPortal {
    /// Creates an `ElementPortal` targeting `POPUP_PRIORITY` inside the host window.
    #[must_use]
    pub fn new(child: impl IntoElement) -> Self {
        Self {
            child: child.into_any_element(),
            priority: POPUP_PRIORITY,
            extend_beyond_window: false,
            full_viewport: false,
            overlay_scope: None,
            background_gate_in_modal: None,
        }
    }

    /// Sets the GPUI deferred draw priority (higher renders closer to the user).
    #[must_use]
    pub fn priority(mut self, priority: usize) -> Self {
        self.priority = priority;
        self
    }

    /// Opts this portal into rendering beyond host window bounds on `gpui-fast`.
    #[must_use]
    pub fn extend_beyond_window(mut self, extend: bool) -> Self {
        self.extend_beyond_window = extend;
        self
    }

    /// Anchors the projected content to window origin `(0, 0)` with full viewport dimensions.
    ///
    /// Use this for backdrop shields rendered from deeply offset triggers so GPUI's deferred
    /// `element_offset` never shifts the full-viewport shield away from `(0, 0)`.
    #[must_use]
    pub fn full_viewport(mut self, full_viewport: bool) -> Self {
        self.full_viewport = full_viewport;
        self
    }

    /// Wraps the projected content inside an [`OverlayScopeElement`].
    #[must_use]
    pub fn overlay_scope(mut self, overlay_id: Option<OverlayId>, is_modal: bool) -> Self {
        self.overlay_scope = Some((overlay_id, is_modal));
        self
    }

    /// Wraps the projected content inside a [`BackgroundOverlayGate`].
    #[must_use]
    pub fn background_gate(mut self, in_modal: bool) -> Self {
        self.background_gate_in_modal = Some(in_modal);
        self
    }

    /// Consumes this builder and produces the deferred GPUI element.
    pub fn build(self, window: &Window) -> AnyElement {
        let mut content = self.child;

        if let Some(in_modal) = self.background_gate_in_modal {
            content = BackgroundOverlayGate::new(in_modal, content).into_any_element();
        }
        if let Some((overlay_id, is_modal)) = self.overlay_scope {
            content = OverlayScopeElement::new(overlay_id, is_modal, content).into_any_element();
        }
        if self.full_viewport {
            let viewport = window.viewport_size();
            let sized = div()
                .w(viewport.width)
                .h(viewport.height)
                .relative()
                .child(content);
            content = Positioner::corner(Anchor::TopLeft, Point::default())
                .margin(FULL_VIEWPORT_MARGIN)
                .boundary(viewport_boundary(window))
                .child(sized)
                .into_any_element();
        }

        let mut layer = deferred(content).with_priority(self.priority);
        if self.extend_beyond_window {
            layer = layer.extend_beyond_window();
        }
        layer.into_any_element()
    }
}

impl Portal for ElementPortal {
    fn priority(&self) -> usize {
        self.priority
    }

    fn extend_beyond_window(&self) -> bool {
        self.extend_beyond_window
    }

    fn into_portal_element(self, window: &Window) -> AnyElement {
        self.build(window)
    }
}

impl RenderOnce for ElementPortal {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        self.build(window)
    }
}

type PortalBuilderFn = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

#[derive(Clone)]
struct PortalEntry {
    id: u64,
    priority: usize,
    extend_beyond_window: bool,
    full_viewport: bool,
    overlay_scope: Option<(Option<OverlayId>, bool)>,
    background_gate_in_modal: Option<bool>,
    render: PortalBuilderFn,
}

#[derive(Default)]
struct OutletInner {
    next_id: u64,
    entries: Vec<PortalEntry>,
}

/// Handle representing a portal attached to a [`PortalOutlet`].
///
/// Detaches automatically when dropped, or explicitly via [`PortalAttachment::detach`].
pub struct PortalAttachment {
    id: u64,
    priority: usize,
    outlet: Rc<RefCell<OutletInner>>,
    detached: bool,
}

impl std::fmt::Debug for PortalAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PortalAttachment")
            .field("id", &self.id)
            .field("priority", &self.priority)
            .field("detached", &self.detached)
            .finish()
    }
}

impl PortalAttachment {
    /// Returns the unique attachment id inside its [`PortalOutlet`].
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Returns the draw priority assigned to this attachment.
    pub const fn priority(&self) -> usize {
        self.priority
    }

    /// Detaches this portal entry from its [`PortalOutlet`] immediately.
    pub fn detach(mut self) {
        self.detach_inner();
    }

    fn detach_inner(&mut self) {
        if self.detached {
            return;
        }
        self.detached = true;
        self.outlet
            .borrow_mut()
            .entries
            .retain(|entry| entry.id != self.id);
    }
}

impl Drop for PortalAttachment {
    fn drop(&mut self) {
        self.detach_inner();
    }
}

/// Mutable attachment point for imperative/view-owned portals rendered by [`PortalHost`].
#[derive(Clone, Default)]
pub struct PortalOutlet {
    inner: Rc<RefCell<OutletInner>>,
}

impl std::fmt::Debug for PortalOutlet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.inner.borrow();
        f.debug_struct("PortalOutlet")
            .field("entry_count", &inner.entries.len())
            .finish()
    }
}

impl PortalOutlet {
    /// Creates an empty [`PortalOutlet`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of currently attached portals.
    pub fn len(&self) -> usize {
        self.inner.borrow().entries.len()
    }

    /// Returns `true` when no portals are currently attached.
    pub fn is_empty(&self) -> bool {
        self.inner.borrow().entries.is_empty()
    }

    /// Attaches a dynamically rendered portal at `priority`, returning an RAII [`PortalAttachment`].
    pub fn attach<E: IntoElement + 'static>(
        &self,
        priority: usize,
        extend_beyond_window: bool,
        render: impl Fn(&mut Window, &mut App) -> E + 'static,
    ) -> PortalAttachment {
        self.attach_configured(priority, extend_beyond_window, false, None, None, render)
    }

    /// Attaches a portal with full viewport / scope / background-gate options.
    pub fn attach_configured<E: IntoElement + 'static>(
        &self,
        priority: usize,
        extend_beyond_window: bool,
        full_viewport: bool,
        overlay_scope: Option<(Option<OverlayId>, bool)>,
        background_gate_in_modal: Option<bool>,
        render: impl Fn(&mut Window, &mut App) -> E + 'static,
    ) -> PortalAttachment {
        let mut inner = self.inner.borrow_mut();
        inner.next_id = inner.next_id.wrapping_add(1);
        let id = inner.next_id;
        let render: PortalBuilderFn =
            Rc::new(move |window, cx| render(window, cx).into_any_element());
        inner.entries.push(PortalEntry {
            id,
            priority,
            extend_beyond_window,
            full_viewport,
            overlay_scope,
            background_gate_in_modal,
            render,
        });
        PortalAttachment {
            id,
            priority,
            outlet: Rc::clone(&self.inner),
            detached: false,
        }
    }

    /// Removes all attached entries from this outlet.
    pub fn clear(&self) {
        self.inner.borrow_mut().entries.clear();
    }

    fn sorted_snapshot(&self) -> Vec<PortalEntry> {
        let mut entries = self.inner.borrow().entries.clone();
        entries.sort_by_key(|entry| entry.priority);
        entries
    }
}

/// Host container rendering priority-ordered [`ElementPortal`]s and optional [`PortalOutlet`] entries.
#[derive(IntoElement)]
pub struct PortalHost {
    outlet: Option<PortalOutlet>,
    portals: Vec<ElementPortal>,
}

impl std::fmt::Debug for PortalHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PortalHost")
            .field("has_outlet", &self.outlet.is_some())
            .field("inline_portals", &self.portals.len())
            .finish()
    }
}

impl Default for PortalHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PortalHost {
    /// Creates an empty [`PortalHost`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            outlet: None,
            portals: Vec::new(),
        }
    }

    /// Creates a [`PortalHost`] bound to `outlet`.
    #[must_use]
    pub fn from_outlet(outlet: &PortalOutlet) -> Self {
        Self {
            outlet: Some(outlet.clone()),
            portals: Vec::new(),
        }
    }

    /// Attaches a [`PortalOutlet`] whose entries render inside this host sorted by priority.
    #[must_use]
    pub fn outlet(mut self, outlet: &PortalOutlet) -> Self {
        self.outlet = Some(outlet.clone());
        self
    }

    /// Pushes an [`ElementPortal`] to be projected by this host.
    #[must_use]
    pub fn push(mut self, portal: ElementPortal) -> Self {
        self.portals.push(portal);
        self
    }

    /// Convenience helper creating an [`ElementPortal`] at `priority`.
    #[must_use]
    pub fn push_at(self, priority: usize, child: impl IntoElement) -> Self {
        self.push(ElementPortal::new(child).priority(priority))
    }
}

impl RenderOnce for PortalHost {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if let Some(outlet) = self.outlet {
            for entry in outlet.sorted_snapshot() {
                let child = (entry.render)(window, cx);
                let mut portal = ElementPortal::new(child)
                    .priority(entry.priority)
                    .extend_beyond_window(entry.extend_beyond_window)
                    .full_viewport(entry.full_viewport);
                if let Some((overlay_id, is_modal)) = entry.overlay_scope {
                    portal = portal.overlay_scope(overlay_id, is_modal);
                }
                if let Some(in_modal) = entry.background_gate_in_modal {
                    portal = portal.background_gate(in_modal);
                }
                self.portals.push(portal);
            }
        }

        if self.portals.is_empty() {
            return Empty.into_any_element();
        }

        self.portals.sort_by_key(Portal::priority);
        let mut container = div();
        for portal in self.portals {
            container = container.child(portal.into_portal_element(window));
        }
        container.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement, Render,
        StatefulInteractiveElement as _, Styled, TestSupportExt, Window, div, px, size,
    };

    use super::*;
    use crate::cdk::overlay::{OverlayBackdrop, OverlayBackdropMode, ScrollStrategy};
    use crate::test_support::open_test_window;

    struct PortalHarness {
        outlet: PortalOutlet,
        paint_order: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Render for PortalHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let paint_order_high = Rc::clone(&self.paint_order);
            let paint_order_low = Rc::clone(&self.paint_order);

            // Push higher priority BEFORE lower priority to verify PortalHost sorts by priority.
            let host = PortalHost::from_outlet(&self.outlet)
                .push(
                    ElementPortal::new(
                        div()
                            .id("portal-high")
                            .occlude()
                            .w(px(80.))
                            .h(px(40.))
                            .on_click(move |_, _, _| paint_order_high.borrow_mut().push("high"))
                            .test_support(),
                    )
                    .priority(POPUP_PRIORITY + 5)
                    .extend_beyond_window(true),
                )
                .push(
                    ElementPortal::new(
                        div()
                            .id("portal-low")
                            .w(px(80.))
                            .h(px(40.))
                            .on_click(move |_, _, _| paint_order_low.borrow_mut().push("low"))
                            .test_support(),
                    )
                    .priority(POPUP_PRIORITY),
                );

            div()
                .id("portal-root")
                .size_full()
                .pt(px(80.))
                .pl(px(120.))
                .child(host)
        }
    }

    #[gpui_kit::test]
    async fn portal_host_orders_priority_and_full_viewport_anchors_to_origin(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let outlet = PortalOutlet::new();
        let paint_order = Rc::new(RefCell::new(Vec::new()));
        let shield_dismissed = Rc::new(RefCell::new(false));

        let _attachment = outlet.attach_configured(POPUP_PRIORITY + 1, false, true, None, None, {
            let shield_dismissed = Rc::clone(&shield_dismissed);
            move |_, _| {
                let shield_dismissed = Rc::clone(&shield_dismissed);
                OverlayBackdrop::new()
                    .id("outlet-shield")
                    .mode(OverlayBackdropMode::Transparent)
                    .scroll_strategy(ScrollStrategy::Block)
                    .on_dismiss(move |_, _| {
                        *shield_dismissed.borrow_mut() = true;
                    })
            }
        });
        assert_eq!(outlet.len(), 1);

        let (handle, _view) = open_test_window(cx, Some(size(px(400.), px(300.))), {
            let outlet = outlet.clone();
            let paint_order = Rc::clone(&paint_order);
            move |_, cx| {
                cx.new(|_| PortalHarness {
                    outlet,
                    paint_order,
                })
            }
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let shield = window.find("outlet-shield");
            assert_eq!(shield.bounds().origin, Point::default());
            assert_eq!(shield.bounds().size, size(px(400.), px(300.)));

            // Clicking portal-high (priority +5) hits high rather than shield (priority +1) or portal-low.
            window.click("portal-high", cx);
            assert!(!*shield_dismissed.borrow());
        })
        .unwrap();
        assert_eq!(*paint_order.borrow(), vec!["high"]);

        // Detaching removes the outlet entry cleanly on next render.
        drop(_attachment);
        assert!(outlet.is_empty());
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("outlet-shield").is_none());
        })
        .unwrap();
    }
}
