//! Shared cascading menu stack, transparent mask inset, [`SafePolygon`] corridor, and dismissal.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::base::Placement;
use gpui_kit::{App, Bounds, ElementId, FocusHandle, Pixels, Point, WeakFocusHandle, Window, px};

use crate::cdk::a11y::FocusTrap;
use crate::cdk::overlay::{OverlayId, OverlayRegistry, OverlayToken};
use crate::interaction::{SafePolygon, SafePolygonVerdict};

/// Reason a [`MenuStack`] or menu surface closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuCloseReason {
    /// User clicked the transparent mask outside any open menu panel.
    OutsideClick,
    /// User pressed `Escape`.
    Escape,
    /// User activated a leaf item, checkbox, or radio item.
    ItemActivated,
    /// `CdkMenuBar` switched to a sibling top-level trigger.
    MenuBarSwitch,
    /// Closed by scroll strategy.
    Scroll,
    /// Closed because parent menu closed or was replaced.
    ParentClosed,
    /// Closed imperatively via [`MenuStack::close_all`] or trigger toggle.
    Programmatic,
}

/// Callback notified when a [`MenuStack`] or entry closes.
pub type MenuCloseHandler = Rc<dyn Fn(MenuCloseReason, &mut Window, &mut App)>;

/// Callback notified when a root menu inside a [`CdkMenuBar`](super::CdkMenuBar) steps `-1` / `+1`.
pub type MenuBarStepHandler = Rc<dyn Fn(isize, &mut Window, &mut App)>;

/// Callback executed when an item is selected.
pub type MenuSelectHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Callback executed when a checkbox item toggles.
pub type MenuCheckboxHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// Single open menu layer tracked inside [`MenuStack`].
#[derive(Clone)]
pub struct MenuStackEntry {
    pub depth: usize,
    pub overlay_id: OverlayId,
    pub trigger_bounds: Option<Bounds<Pixels>>,
    pub panel_bounds: Option<Bounds<Pixels>>,
    pub focus_handle: Option<FocusHandle>,
    pub on_close: Option<MenuCloseHandler>,
}

rv_core::impl_debug_non_exhaustive!(
    MenuStackEntry,
    depth,
    overlay_id,
    trigger_bounds,
    panel_bounds
);

#[derive(Default)]
struct MenuStackInner {
    epoch: u64,
    active_root_id: Option<ElementId>,
    active_point: Option<Point<Pixels>>,
    top_inset: Pixels,
    origin_focus: Option<WeakFocusHandle>,
    entries: Vec<MenuStackEntry>,
    overlay_tokens: Vec<(usize, OverlayToken)>,
    safe_polygon: Option<SafePolygon>,
    on_close_all: Vec<MenuCloseHandler>,
    menubar_step: Option<MenuBarStepHandler>,
}

/// Shared coordinator managing a cascading menu stack, transparent mask inset,
/// [`SafePolygon`] submenu grace corridor, and atomic `close_all` dismissal.
#[derive(Clone, Default)]
pub struct MenuStack {
    inner: Rc<RefCell<MenuStackInner>>,
}

impl std::fmt::Debug for MenuStack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.inner.borrow();
        f.debug_struct("MenuStack")
            .field("epoch", &inner.epoch)
            .field("active_root_id", &inner.active_root_id)
            .field("top_inset", &inner.top_inset)
            .field("depth", &inner.entries.len())
            .finish()
    }
}

impl MenuStack {
    /// Creates an empty [`MenuStack`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Monotonically incremented whenever a root menu session closes or switches.
    pub fn epoch(&self) -> u64 {
        self.inner.borrow().epoch
    }

    /// Returns `true` when at least one root menu is open.
    pub fn is_open(&self) -> bool {
        let inner = self.inner.borrow();
        inner.active_root_id.is_some() || !inner.entries.is_empty()
    }

    /// Returns the number of open menu layers currently on the stack.
    pub fn depth(&self) -> usize {
        self.inner.borrow().entries.len()
    }

    /// Returns a snapshot of currently registered entries ordered root-to-deepest.
    pub fn entries(&self) -> Vec<MenuStackEntry> {
        self.inner.borrow().entries.clone()
    }

    /// Returns the currently active root trigger/context id, if any.
    pub fn active_root_id(&self) -> Option<ElementId> {
        self.inner.borrow().active_root_id.clone()
    }

    /// Returns `true` when `id` is the currently active root menu owner.
    pub fn is_root_open(&self, id: &ElementId) -> bool {
        self.inner.borrow().active_root_id.as_ref() == Some(id)
    }

    /// Returns the recorded context-menu pointer position for the current root session, if any.
    pub fn active_point(&self) -> Option<Point<Pixels>> {
        self.inner.borrow().active_point
    }

    /// Configures the top inset preserved unoccluded above the transparent menu mask.
    pub fn set_top_inset(&self, top_inset: Pixels) {
        self.inner.borrow_mut().top_inset = top_inset.max(px(0.));
    }

    /// Returns the current transparent-mask `top_inset`.
    pub fn top_inset(&self) -> Pixels {
        self.inner.borrow().top_inset
    }

    /// Explicitly sets the focus handle restored when this menu session closes.
    pub fn set_origin_focus(&self, origin: Option<WeakFocusHandle>) {
        self.inner.borrow_mut().origin_focus = origin;
    }

    /// Clears any active [`SafePolygon`] corridor.
    pub fn clear_safe_polygon(&self) {
        self.inner.borrow_mut().safe_polygon = None;
    }

    /// Registers a callback fired when a root menu asks `CdkMenuBar` to step `-1` / `+1`.
    pub fn set_menubar_step(
        &self,
        handler: Option<impl Fn(isize, &mut Window, &mut App) + 'static>,
    ) {
        self.inner.borrow_mut().menubar_step =
            handler.map(|h| -> MenuBarStepHandler { Rc::new(h) });
    }

    pub(super) fn set_menubar_step_handler(&self, handler: Option<MenuBarStepHandler>) {
        self.inner.borrow_mut().menubar_step = handler;
    }

    /// Captures the currently focused handle so closing restores focus safely once.
    pub fn capture_origin_focus(&self, window: &Window, cx: &App) {
        let mut inner = self.inner.borrow_mut();
        if inner.origin_focus.is_none() {
            inner.origin_focus = window.focused(cx).map(|h| h.downgrade());
        }
    }

    /// Opens a root session keyed by `root_id` (optionally anchored at context `point`).
    pub fn open_root(
        &self,
        root_id: ElementId,
        point: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.is_open() {
            self.close_all(MenuCloseReason::MenuBarSwitch, window, cx);
        } else {
            self.capture_origin_focus(window, cx);
        }
        let mut inner = self.inner.borrow_mut();
        inner.active_root_id = Some(root_id);
        inner.active_point = point;
        drop(inner);
        window.refresh();
    }

    /// Registers or refreshes `entry` at `entry.depth`, closing any deeper stale entries.
    pub fn push(&self, entry: MenuStackEntry, window: &mut Window, cx: &mut App) {
        let depth = entry.depth;
        self.close_above(depth, MenuCloseReason::ParentClosed, window, cx);
        let mut inner = self.inner.borrow_mut();
        if let Some(existing) = inner.entries.iter_mut().find(|e| e.depth == depth) {
            *existing = entry;
        } else {
            inner.entries.push(entry);
            inner.entries.sort_by_key(|e| e.depth);
        }
    }

    /// Stores the [`OverlayToken`] keeping `depth` alive in [`OverlayRegistry`].
    pub fn register_overlay_token(&self, depth: usize, token: OverlayToken) {
        let mut inner = self.inner.borrow_mut();
        inner.overlay_tokens.retain(|(d, _)| *d < depth);
        inner.overlay_tokens.push((depth, token));
    }

    /// Updates the prepainted panel bounds for `depth`.
    pub fn update_panel_bounds(&self, depth: usize, bounds: Bounds<Pixels>) {
        if let Some(e) = self
            .inner
            .borrow_mut()
            .entries
            .iter_mut()
            .find(|e| e.depth == depth)
        {
            e.panel_bounds = Some(bounds);
        }
    }

    /// Returns the last recorded panel bounds for `depth`, if available.
    pub fn panel_bounds(&self, depth: usize) -> Option<Bounds<Pixels>> {
        self.inner
            .borrow()
            .entries
            .iter()
            .find(|e| e.depth == depth)
            .and_then(|e| e.panel_bounds)
    }

    /// Returns `true` when `pos` lies inside any open menu panel on this stack.
    pub fn contains_point(&self, pos: Point<Pixels>) -> bool {
        self.inner
            .borrow()
            .entries
            .iter()
            .filter_map(|e| e.panel_bounds)
            .any(|b| b.contains(&pos))
    }

    /// Registers a [`SafePolygon`] grace corridor between a parent row and child submenu.
    pub fn arm_safe_polygon(
        &self,
        trigger_bounds: Bounds<Pixels>,
        submenu_bounds: Bounds<Pixels>,
        side: Placement,
    ) {
        self.inner.borrow_mut().safe_polygon =
            Some(SafePolygon::new(trigger_bounds, submenu_bounds, side));
    }

    /// Records pointer exit onto the active [`SafePolygon`], if present.
    pub fn record_safe_polygon_exit(&self, point: Point<Pixels>, now: Instant) {
        if let Some(ref mut poly) = self.inner.borrow_mut().safe_polygon {
            poly.record_exit(point, now);
        }
    }

    /// Evaluates `point` against the active [`SafePolygon`] grace corridor.
    pub fn evaluate_safe_polygon(
        &self,
        point: Point<Pixels>,
        now: Instant,
    ) -> Option<SafePolygonVerdict> {
        self.inner
            .borrow_mut()
            .safe_polygon
            .as_mut()
            .map(|p| p.evaluate(point, now))
    }

    /// Registers a callback invoked whenever [`Self::close_all`] completes.
    pub fn on_close_all(&self, handler: impl Fn(MenuCloseReason, &mut Window, &mut App) + 'static) {
        self.inner.borrow_mut().on_close_all.push(Rc::new(handler));
    }

    /// Closes all entries strictly deeper than `max_depth` from deepest upward.
    pub fn close_above(
        &self,
        max_depth: usize,
        reason: MenuCloseReason,
        window: &mut Window,
        cx: &mut App,
    ) {
        let removed: Vec<MenuStackEntry> = {
            let mut inner = self.inner.borrow_mut();
            let (mut popped, mut kept) = (Vec::new(), Vec::new());
            for entry in inner.entries.drain(..) {
                if entry.depth > max_depth {
                    popped.push(entry);
                } else {
                    kept.push(entry);
                }
            }
            inner.entries = kept;
            inner.overlay_tokens.retain(|(d, _)| *d <= max_depth);
            if max_depth == 0 {
                inner.safe_polygon = None;
            }
            popped
        };
        for entry in removed.into_iter().rev() {
            if let Some(ref cb) = entry.on_close {
                cb(reason, window, cx);
            }
        }
    }

    /// Closes only the deepest open layer. Returns `false` if the stack was empty.
    pub fn close_deepest(
        &self,
        reason: MenuCloseReason,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(depth) = self.inner.borrow().entries.iter().map(|e| e.depth).max() else {
            return false;
        };
        if depth == 0 {
            self.close_all(reason, window, cx);
        } else {
            self.close_above(depth - 1, reason, window, cx);
            if let Some(fh) = self
                .inner
                .borrow()
                .entries
                .iter()
                .find(|e| e.depth == depth - 1)
                .and_then(|e| e.focus_handle.clone())
            {
                fh.focus(window, cx);
            }
            window.refresh();
        }
        true
    }

    /// Closes every open layer (root + submenus), bumps epoch, notifies handlers, and restores focus.
    pub fn close_all(&self, reason: MenuCloseReason, window: &mut Window, cx: &mut App) {
        let (removed, handles, origin, callbacks) = {
            let mut inner = self.inner.borrow_mut();
            if inner.entries.is_empty() && inner.active_root_id.is_none() {
                return;
            }
            inner.epoch = inner.epoch.wrapping_add(1);
            inner.active_root_id = None;
            inner.active_point = None;
            inner.safe_polygon = None;
            inner.overlay_tokens.clear();
            let removed = std::mem::take(&mut inner.entries);
            let handles: Vec<FocusHandle> = removed
                .iter()
                .filter_map(|e| e.focus_handle.clone())
                .collect();
            let origin = if reason == MenuCloseReason::MenuBarSwitch {
                None
            } else {
                inner.origin_focus.take()
            };
            let callbacks = inner.on_close_all.clone();
            (removed, handles, origin, callbacks)
        };
        for entry in removed.into_iter().rev() {
            if let Some(ref cb) = entry.on_close {
                cb(reason, window, cx);
            }
        }
        OverlayRegistry::bump_menu_close_epoch(window, cx);
        for cb in callbacks {
            cb(reason, window, cx);
        }
        if let Some(origin) = origin.and_then(|w| w.upgrade()) {
            let current = window.focused(cx);
            if current.is_none() || handles.iter().any(|fh| fh.contains_focused(window, cx)) {
                origin.focus(window, cx);
            } else {
                let mut none = None;
                FocusTrap::new(cx).restore_focus_once(&mut none, window, cx);
            }
        }
        window.refresh();
    }
}
