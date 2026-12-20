//! Window-local ownership, ordered [`OverlayStack`], branch containment, and generic
//! background overlay dismissal beneath modal layers.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use gpui_kit::{
    AnyElement, App, Bounds, Deferred, Element, ElementId, Global, GlobalElementId,
    InspectorElementId, LayoutId, MouseDownEvent, Pixels, Point, WeakFocusHandle, Window, WindowId,
};

use crate::theme::TooltipRegistry;

/// Generic dismissal callback registered by non-modal overlays beneath modals.
pub type DismissHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Unique identifier for a mounted overlay entry in an [`OverlayStack`].
pub type OverlayId = u64;

/// Semantic category of an overlay in [`OverlayStack`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayKind {
    /// Full modal dialog: dims background, blocks pointer/scroll/hover behind it, traps focus.
    Modal,
    /// Keyboard focus-trapping overlay without a pointer-blocking scrim.
    TrapFocus,
    /// Floating non-modal dialog.
    Modeless,
    /// Anchor-positioned floating popover.
    Popover,
    /// Point-anchored context menu.
    ContextMenu,
    /// Cascading popup or dropdown menu.
    PopupMenu,
}

impl OverlayKind {
    /// Returns `true` when this overlay kind asserts window-level modal blocking.
    pub const fn is_modal_blocking(self) -> bool {
        matches!(self, Self::Modal)
    }

    /// Returns `true` when this overlay kind is a popup or menu surface.
    pub const fn is_popup(self) -> bool {
        matches!(self, Self::Popover | Self::ContextMenu | Self::PopupMenu)
    }
}

/// Motion choreography preset for floating overlays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverlayMotion {
    /// `160 ms` `EASE_CRISP` fade + `4 px` directional slide.
    #[default]
    Crisp,
    /// `60 ms` pure opacity fade with zero spatial slide.
    FadeOnly,
    /// `0 ms` instant mount/unmount with zero animation delay.
    Instant,
}

/// Mirrors `gpui-base`'s `ExtendBeyondWindow`: lets deferred popup layers render
/// past window bounds on `gpui-fast` while staying a no-op on `gpui-pre`.
pub trait ExtendBeyondWindow {
    /// Opts this deferred layer into rendering beyond its host window bounds when supported.
    fn extend_beyond_window(self) -> Self;
}

impl ExtendBeyondWindow for Deferred {
    #[cfg(feature = "gpui-fast")]
    fn extend_beyond_window(self) -> Self {
        self.beyond_window()
    }

    #[cfg(not(feature = "gpui-fast"))]
    fn extend_beyond_window(self) -> Self {
        self
    }
}

/// Available beyond-window screen bounds in window coordinates while prepainting a
/// `.beyond_window()` deferred layer on `gpui-fast`, or `None` when in-window / `gpui-pre`.
#[cfg(feature = "gpui-fast")]
pub fn beyond_window_area(window: &Window) -> Option<Bounds<Pixels>> {
    window.beyond_window_area()
}

/// Available beyond-window screen bounds in window coordinates while prepainting a
/// `.beyond_window()` deferred layer on `gpui-fast`, or `None` when in-window / `gpui-pre`.
#[cfg(not(feature = "gpui-fast"))]
pub fn beyond_window_area(_: &Window) -> Option<Bounds<Pixels>> {
    None
}

/// Single entry tracked inside a window's [`OverlayStack`].
#[derive(Clone, Debug)]
pub struct OverlayEntry {
    pub id: OverlayId,
    pub parent: Option<OverlayId>,
    pub kind: OverlayKind,
    pub bounds: Option<Bounds<Pixels>>,
    pub focus_scope: Option<WeakFocusHandle>,
    pub exiting: bool,
    pub modal_layer_override: Option<usize>,
    pub topmost_override: Option<bool>,
    alive: Weak<()>,
}

impl OverlayEntry {
    /// Returns `true` while this entry is neither exiting nor dropped.
    pub fn is_live_active(&self) -> bool {
        !self.exiting && self.alive.strong_count() > 0
    }
}

/// RAII token keeping a legacy modal registration alive.
#[derive(Debug)]
pub struct ActiveModalToken(Rc<()>);

/// RAII token keeping an active popup registration alive for the current frame/lifecycle.
#[derive(Debug)]
pub struct ActivePopupToken(Rc<()>);

/// RAII token keeping a background dismiss handler alive.
#[derive(Debug)]
pub struct BackgroundOverlayToken(Rc<()>);

/// RAII token keeping an [`OverlayEntry`] alive inside [`OverlayStack`].
#[derive(Debug)]
pub struct OverlayToken(Rc<()>);

/// Ordered per-window stack of live overlays, supporting modal depth calculation,
/// topmost queries, and parent-child branch containment.
#[derive(Default, Clone, Debug)]
pub struct OverlayStack {
    entries: Vec<OverlayEntry>,
}

impl OverlayStack {
    /// Creates an empty [`OverlayStack`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns all entries currently retained in stack order (bottom to top).
    pub fn entries(&self) -> &[OverlayEntry] {
        &self.entries
    }

    /// Returns the number of tracked entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no entries remain in the stack.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Prunes entries whose RAII [`OverlayToken`] has been dropped.
    pub fn prune_dropped(&mut self) {
        self.entries.retain(|e| e.alive.strong_count() > 0);
    }

    /// Pushes or refreshes `id` on this stack, returning an RAII [`OverlayToken`].
    pub fn push(
        &mut self,
        id: OverlayId,
        kind: OverlayKind,
        parent: Option<OverlayId>,
        modal_layer_override: Option<usize>,
        topmost_override: Option<bool>,
        focus_scope: Option<WeakFocusHandle>,
    ) -> OverlayToken {
        self.prune_dropped();
        let parent = parent.filter(|&p| p != id);
        let token = OverlayToken(Rc::new(()));
        if let Some(existing) = self.entries.iter_mut().find(|e| e.id == id) {
            if existing.exiting {
                // Re-entering overlay moves back onto top of stack cleanly.
                let prev_parent = existing.parent;
                self.entries.retain(|e| e.id != id);
                self.entries.push(OverlayEntry {
                    id,
                    parent: parent.or(prev_parent),
                    kind,
                    bounds: None,
                    focus_scope,
                    exiting: false,
                    modal_layer_override,
                    topmost_override,
                    alive: Rc::downgrade(&token.0),
                });
            } else {
                existing.kind = kind;
                if parent.is_some() {
                    existing.parent = parent;
                }
                if focus_scope.is_some() {
                    existing.focus_scope = focus_scope;
                }
                existing.modal_layer_override = modal_layer_override;
                existing.topmost_override = topmost_override;
                existing.alive = Rc::downgrade(&token.0);
            }
        } else {
            self.entries.push(OverlayEntry {
                id,
                parent,
                kind,
                bounds: None,
                focus_scope,
                exiting: false,
                modal_layer_override,
                topmost_override,
                alive: Rc::downgrade(&token.0),
            });
        }
        token
    }

    /// Marks `id` as exiting so modality and topmost checks release immediately.
    pub fn set_exiting(&mut self, id: OverlayId, exiting: bool) {
        self.prune_dropped();
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
            entry.exiting = exiting;
        }
    }

    /// Updates painted/prepainted bounds for `id`.
    pub fn set_bounds(&mut self, id: OverlayId, bounds: Bounds<Pixels>) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
            entry.bounds = Some(bounds);
        }
    }

    /// Removes `id` and prunes dropped entries.
    pub fn remove(&mut self, id: OverlayId) {
        self.entries
            .retain(|e| e.id != id && e.alive.strong_count() > 0);
    }

    /// Counts live active modal-blocking entries.
    pub fn active_modal_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.is_live_active() && e.kind.is_modal_blocking())
            .count()
    }

    /// Returns `true` when any live popup/menu entry is active.
    pub fn has_active_popup(&self) -> bool {
        self.entries
            .iter()
            .any(|e| e.is_live_active() && e.kind.is_popup())
    }

    /// Computes the modal layer depth (`0` = primary modal, `1+` = stacked above another modal).
    pub fn modal_depth(&self, id: OverlayId) -> usize {
        let mut depth = 0usize;
        for entry in &self.entries {
            if !entry.is_live_active() {
                continue;
            }
            if entry.id == id {
                return entry
                    .modal_layer_override
                    .filter(|&l| l > 0)
                    .unwrap_or(depth);
            }
            if entry.kind.is_modal_blocking() {
                depth += 1;
            }
        }
        0
    }

    /// Returns `true` when another live modal-blocking entry sits above `id`.
    pub fn has_child_modal(&self, id: OverlayId) -> bool {
        let mut seen = false;
        for entry in &self.entries {
            if !entry.is_live_active() {
                continue;
            }
            if entry.id == id {
                seen = true;
            } else if seen && entry.kind.is_modal_blocking() {
                return true;
            }
        }
        false
    }

    /// Returns `true` when `id` is the topmost live modal on this stack.
    pub fn is_topmost_modal(&self, id: OverlayId) -> bool {
        if let Some(entry) = self
            .entries
            .iter()
            .find(|e| e.id == id && e.is_live_active())
            && entry.topmost_override == Some(false)
        {
            return false;
        }
        !self.has_child_modal(id)
    }

    /// Returns `true` when `id` is the topmost live overlay of any kind on this stack.
    pub fn is_topmost_overlay(&self, id: OverlayId) -> bool {
        let mut found = false;
        for entry in &self.entries {
            if !entry.is_live_active() {
                continue;
            }
            if entry.id == id {
                if entry.topmost_override == Some(false) {
                    return false;
                }
                found = true;
            } else if found {
                return false;
            }
        }
        found
    }

    fn is_ancestor(&self, ancestor_id: OverlayId, entry: &OverlayEntry) -> bool {
        let mut cur = entry.parent;
        let mut steps = 0usize;
        while let Some(pid) = cur {
            if pid == ancestor_id {
                return true;
            }
            steps += 1;
            if steps > self.entries.len() {
                break;
            }
            cur = self
                .entries
                .iter()
                .find(|e| e.id == pid && e.is_live_active())
                .and_then(|e| e.parent);
        }
        false
    }

    /// Returns `true` when any live overlay has `id` as an ancestor.
    pub fn has_descendant_overlay(&self, id: OverlayId) -> bool {
        self.entries
            .iter()
            .any(|e| e.is_live_active() && self.is_ancestor(id, e))
    }

    /// Returns `true` when `pos` falls inside `ancestor_id` or any live descendant branch.
    pub fn is_descendant_or_branch(&self, ancestor_id: OverlayId, pos: Point<Pixels>) -> bool {
        self.entries.iter().any(|e| {
            e.is_live_active()
                && (e.id == ancestor_id || self.is_ancestor(ancestor_id, e))
                && e.bounds.is_some_and(|b| b.contains(&pos))
        })
    }
}

/// Global registry coordinating per-window [`OverlayStack`]s, tooltip dismissal,
/// and generic background overlay dismissal hooks.
#[derive(Default)]
pub struct OverlayRegistry {
    active_modals: HashMap<WindowId, Vec<Weak<()>>>,
    active_popups: HashMap<WindowId, Vec<Weak<()>>>,
    background_dismissers: HashMap<WindowId, Vec<(Weak<()>, DismissHandler)>>,
    open_dropdown_menus: HashMap<WindowId, HashSet<ElementId>>,
    menu_close_epochs: HashMap<WindowId, u64>,
    overlay_stacks: HashMap<WindowId, OverlayStack>,
    overlay_parent_stack: RefCell<Vec<OverlayId>>,
    next_overlay_id: Cell<u64>,
    modal_render_depth: Cell<usize>,
    active_tooltip_visible: HashMap<WindowId, Weak<Cell<bool>>>,
}

impl Global for OverlayRegistry {}
rv_core::impl_debug_non_exhaustive!(OverlayRegistry);

impl OverlayRegistry {
    /// Initializes [`OverlayRegistry`] in `cx` if absent.
    pub fn ensure(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
    }

    /// Allocates a fresh non-zero [`OverlayId`].
    pub fn next_overlay_id(cx: &mut App) -> OverlayId {
        Self::ensure(cx);
        let reg = cx.global::<Self>();
        let next = reg.next_overlay_id.get().wrapping_add(1).max(1);
        reg.next_overlay_id.set(next);
        next
    }

    /// Returns the enclosing [`OverlayId`] during layout/prepaint inside an [`OverlayScopeElement`].
    pub fn current_overlay_parent(cx: &App) -> Option<OverlayId> {
        cx.try_global::<Self>()
            .and_then(|r| r.overlay_parent_stack.borrow().last().copied())
    }

    /// Returns `true` when currently rendering/prepainting inside a modal scope.
    pub fn is_inside_modal_scope(cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|r| r.modal_render_depth.get() > 0)
    }

    /// Current modal scope render nesting depth.
    pub fn modal_render_depth(cx: &App) -> usize {
        cx.try_global::<Self>()
            .map_or(0, |r| r.modal_render_depth.get())
    }

    /// Returns `true` when an active modal sits above the current modal render depth in `window`.
    pub fn is_scope_occluded_by_modal(window: &Window, cx: &App) -> bool {
        let active_modals = Self::active_modal_count(window, cx);
        active_modals > Self::modal_render_depth(cx)
    }

    /// Returns the window's monotonically increasing menu-close epoch counter.
    pub fn menu_close_epoch(window: &Window, cx: &App) -> u64 {
        cx.try_global::<Self>()
            .and_then(|r| r.menu_close_epochs.get(&window.window_handle().window_id()))
            .copied()
            .unwrap_or(0)
    }

    /// Increments the window's menu-close epoch so cached menu sessions invalidate cleanly.
    pub fn bump_menu_close_epoch(window: &Window, cx: &mut App) {
        Self::ensure(cx);
        let entry = cx
            .global_mut::<Self>()
            .menu_close_epochs
            .entry(window.window_handle().window_id())
            .or_insert(0);
        *entry = entry.wrapping_add(1);
    }

    fn has_live(map: &HashMap<WindowId, Vec<Weak<()>>>, window: &Window) -> bool {
        map.get(&window.window_handle().window_id())
            .is_some_and(|tokens| tokens.iter().any(|t| t.strong_count() > 0))
    }

    fn push_live(map: &mut HashMap<WindowId, Vec<Weak<()>>>, window: &Window, rc: &Rc<()>) {
        let tokens = map.entry(window.window_handle().window_id()).or_default();
        tokens.retain(|t| t.strong_count() > 0);
        tokens.push(Rc::downgrade(rc));
    }

    fn prune_map<T>(map: &mut HashMap<WindowId, Vec<T>>, live: impl Fn(&T) -> bool) {
        map.retain(|_, items| {
            items.retain(&live);
            !items.is_empty()
        });
    }

    /// Records a visible tooltip flag for Escape-priority dismissal.
    pub fn mark_active_tooltip_visible(window: &Window, flag: &Rc<Cell<bool>>, cx: &mut App) {
        Self::ensure(cx);
        cx.global_mut::<Self>()
            .active_tooltip_visible
            .insert(window.window_handle().window_id(), Rc::downgrade(flag));
    }

    /// Dismisses any visible tooltip in `window`, returning `true` if one was open.
    pub fn dismiss_active_tooltip_if_visible(window: &Window, cx: &mut App) -> bool {
        let wid = window.window_handle().window_id();
        let flag = cx
            .try_global::<Self>()
            .and_then(|r| r.active_tooltip_visible.get(&wid))
            .and_then(Weak::upgrade);
        if let Some(flag) = flag
            && flag.replace(false)
        {
            TooltipRegistry::hide(window, cx);
            return true;
        }
        false
    }

    /// Returns the number of live blocking modals active in `window`.
    pub fn active_modal_count(window: &Window, cx: &App) -> usize {
        let wid = window.window_handle().window_id();
        let Some(r) = cx.try_global::<Self>() else {
            return 0;
        };
        let legacy = r
            .active_modals
            .get(&wid)
            .map_or(0, |t| t.iter().filter(|w| w.strong_count() > 0).count());
        let stack = r
            .overlay_stacks
            .get(&wid)
            .map_or(0, OverlayStack::active_modal_count);
        legacy + stack
    }

    /// Returns `true` when at least one modal dialog is active in `window`.
    pub fn has_active_modal(window: &Window, cx: &App) -> bool {
        Self::active_modal_count(window, cx) > 0
    }

    /// Returns `true` when at least one popup or menu overlay is active in `window`.
    pub fn has_active_popup(window: &Window, cx: &App) -> bool {
        let wid = window.window_handle().window_id();
        cx.try_global::<Self>().is_some_and(|r| {
            Self::has_live(&r.active_popups, window)
                || r.overlay_stacks
                    .get(&wid)
                    .is_some_and(OverlayStack::has_active_popup)
        })
    }

    /// Returns a reference to the window's [`OverlayStack`] if present.
    pub fn stack_for_window<'a>(window: &Window, cx: &'a App) -> Option<&'a OverlayStack> {
        let wid = window.window_handle().window_id();
        cx.try_global::<Self>()
            .and_then(|r| r.overlay_stacks.get(&wid))
    }

    /// Legacy modal registration retained for compatibility; prefer [`Self::push_overlay`].
    pub fn register_modal(window: &Window, cx: &mut App) -> ActiveModalToken {
        Self::ensure(cx);
        TooltipRegistry::hide(window, cx);
        let token = ActiveModalToken(Rc::new(()));
        Self::push_live(&mut cx.global_mut::<Self>().active_modals, window, &token.0);
        token
    }

    /// Registers an active popup token for `window`.
    pub fn register_popup(window: &Window, cx: &mut App) -> ActivePopupToken {
        Self::ensure(cx);
        let token = ActivePopupToken(Rc::new(()));
        Self::push_live(&mut cx.global_mut::<Self>().active_popups, window, &token.0);
        token
    }

    /// Pushes or refreshes `id` on `window`'s ordered [`OverlayStack`].
    pub fn push_overlay(
        window: &Window,
        id: OverlayId,
        kind: OverlayKind,
        parent_override: Option<OverlayId>,
        modal_layer_override: Option<usize>,
        topmost_override: Option<bool>,
        focus_scope: Option<WeakFocusHandle>,
        cx: &mut App,
    ) -> OverlayToken {
        Self::ensure(cx);
        if kind.is_modal_blocking() {
            TooltipRegistry::hide(window, cx);
        }
        let wid = window.window_handle().window_id();
        let inherited_parent = if kind.is_modal_blocking() {
            None
        } else {
            Self::current_overlay_parent(cx)
        };
        let parent = parent_override.or(inherited_parent).filter(|&p| p != id);
        let stack = cx
            .global_mut::<Self>()
            .overlay_stacks
            .entry(wid)
            .or_default();
        stack.push(
            id,
            kind,
            parent,
            modal_layer_override,
            topmost_override,
            focus_scope,
        )
    }

    /// Synchronously marks an overlay `exiting` so `OverlayStack` frees modality, topmost
    /// Escape priority, and occlusion immediately while exit visuals finish fading out.
    pub fn set_overlay_exiting(window: &Window, id: OverlayId, exiting: bool, cx: &mut App) {
        if !cx.has_global::<Self>() {
            return;
        }
        let reg = cx.global_mut::<Self>();
        let wid = window.window_handle().window_id();
        if let Some(stack) = reg.overlay_stacks.get_mut(&wid) {
            stack.set_exiting(id, exiting);
        }
    }

    /// Records the resolved bounds for `id` in `window`.
    pub fn set_overlay_bounds(
        window: &Window,
        id: OverlayId,
        bounds: Bounds<Pixels>,
        cx: &mut App,
    ) {
        if !cx.has_global::<Self>() {
            return;
        }
        let reg = cx.global_mut::<Self>();
        let wid = window.window_handle().window_id();
        if let Some(stack) = reg.overlay_stacks.get_mut(&wid) {
            stack.set_bounds(id, bounds);
        }
    }

    /// Removes `id` from `window`'s [`OverlayStack`].
    pub fn remove_overlay(window: &Window, id: OverlayId, cx: &mut App) {
        if !cx.has_global::<Self>() {
            return;
        }
        let reg = cx.global_mut::<Self>();
        let wid = window.window_handle().window_id();
        if let Some(stack) = reg.overlay_stacks.get_mut(&wid) {
            stack.remove(id);
            if stack.is_empty() {
                reg.overlay_stacks.remove(&wid);
            }
        }
    }

    /// Computes the modal layer depth for `id` inside `window`.
    pub fn modal_depth(window: &Window, id: OverlayId, cx: &App) -> usize {
        Self::stack_for_window(window, cx).map_or(0, |stack| stack.modal_depth(id))
    }

    /// Returns `true` when another live modal sits above `id` in `window`.
    pub fn has_child_modal(window: &Window, id: OverlayId, cx: &App) -> bool {
        Self::stack_for_window(window, cx).is_some_and(|stack| stack.has_child_modal(id))
    }

    /// Returns `true` when `id` is the topmost modal in `window`.
    pub fn is_topmost_modal(window: &Window, id: OverlayId, cx: &App) -> bool {
        Self::stack_for_window(window, cx).is_none_or(|stack| stack.is_topmost_modal(id))
    }

    /// Returns `true` when `id` is the topmost live overlay of any kind in `window`.
    pub fn is_topmost_overlay(window: &Window, id: OverlayId, cx: &App) -> bool {
        Self::stack_for_window(window, cx).is_none_or(|stack| stack.is_topmost_overlay(id))
    }

    /// Returns `true` when `id` has at least one live descendant overlay in `window`.
    pub fn has_descendant_overlay(window: &Window, id: OverlayId, cx: &App) -> bool {
        Self::stack_for_window(window, cx).is_some_and(|stack| stack.has_descendant_overlay(id))
    }

    /// Returns `true` when `pos` lies inside `ancestor_id` or any live descendant branch.
    pub fn is_descendant_or_branch(
        window: &Window,
        ancestor_id: OverlayId,
        pos: Point<Pixels>,
        cx: &App,
    ) -> bool {
        Self::stack_for_window(window, cx)
            .is_some_and(|stack| stack.is_descendant_or_branch(ancestor_id, pos))
    }

    /// Records that a popup painted into the current frame; automatically clears
    /// on the next frame when GPUI drops the previous frame's mouse listeners.
    pub fn mark_popup_painted(window: &mut Window, cx: &mut App) {
        let token = Self::register_popup(window, cx);
        window.on_mouse_event(move |_: &MouseDownEvent, _, _, _| {
            let _ = &token;
        });
    }

    /// Registers a generic [`DismissHandler`] that runs when a modal dismisses background overlays.
    pub fn register_background_dismisser(
        window: &Window,
        dismiss: DismissHandler,
        cx: &mut App,
    ) -> BackgroundOverlayToken {
        Self::ensure(cx);
        let token = BackgroundOverlayToken(Rc::new(()));
        let callbacks = cx
            .global_mut::<Self>()
            .background_dismissers
            .entry(window.window_handle().window_id())
            .or_default();
        callbacks.retain(|(token, _)| token.strong_count() > 0);
        callbacks.push((Rc::downgrade(&token.0), dismiss));
        token
    }

    /// Tracks whether a dropdown menu identified by `id` is open in `window`.
    pub fn set_dropdown_menu_open(window: &Window, id: ElementId, open: bool, cx: &mut App) {
        Self::ensure(cx);
        let entry = cx
            .global_mut::<Self>()
            .open_dropdown_menus
            .entry(window.window_handle().window_id())
            .or_default();
        if open {
            entry.insert(id);
        } else {
            entry.remove(&id);
        }
    }

    /// Returns `true` when any dropdown menu is currently marked open in `window`.
    pub fn has_open_dropdown_menu(window: &Window, cx: &App) -> bool {
        cx.try_global::<Self>()
            .and_then(|r| {
                r.open_dropdown_menus
                    .get(&window.window_handle().window_id())
            })
            .is_some_and(|open| !open.is_empty())
    }

    /// Dismisses active tooltips and schedules all registered background overlay dismiss handlers.
    pub fn dismiss_background_overlays(window: &mut Window, cx: &mut App) {
        Self::ensure(cx);
        TooltipRegistry::hide(window, cx);
        let id = window.window_handle().window_id();
        let registry = cx.global_mut::<Self>();
        Self::prune_map(&mut registry.active_modals, |t| t.strong_count() > 0);
        Self::prune_map(&mut registry.active_popups, |t| t.strong_count() > 0);
        Self::prune_map(&mut registry.background_dismissers, |(t, _)| {
            t.strong_count() > 0
        });
        let callbacks = registry
            .background_dismissers
            .remove(&id)
            .unwrap_or_default();
        registry.open_dropdown_menus.remove(&id);
        window.defer(cx, move |window, cx| {
            for (_, dismiss) in callbacks {
                dismiss(window, cx);
            }
        });
    }
}

/// Returns `true` when any popup or menu overlay is currently open in `window`.
pub fn has_active_popup(window: &Window, cx: &App) -> bool {
    OverlayRegistry::has_active_popup(window, cx)
}

/// Returns `true` when any modal dialog layer is currently active in `window`.
pub fn has_active_modal(window: &Window, cx: &App) -> bool {
    OverlayRegistry::has_active_modal(window, cx)
}

/// Layout/prepaint/paint scope wrapper propagating `overlay_id` parent lineage
/// and modal render depth to descendant overlays.
pub struct OverlayScopeElement {
    overlay_id: Option<OverlayId>,
    is_modal: bool,
    child: AnyElement,
}

rv_core::impl_debug_non_exhaustive!(OverlayScopeElement, overlay_id, is_modal);

impl OverlayScopeElement {
    /// Wraps `child` in an overlay scope with optional parent `overlay_id` and `is_modal` flag.
    pub fn new(overlay_id: Option<OverlayId>, is_modal: bool, child: AnyElement) -> Self {
        Self {
            overlay_id,
            is_modal,
            child,
        }
    }

    fn with_scope<R>(
        overlay_id: Option<OverlayId>,
        is_modal: bool,
        cx: &mut App,
        run: impl FnOnce(&mut App) -> R,
    ) -> R {
        OverlayRegistry::ensure(cx);
        let pushed_parent = if let Some(id) = overlay_id {
            cx.global::<OverlayRegistry>()
                .overlay_parent_stack
                .borrow_mut()
                .push(id);
            true
        } else {
            false
        };
        if is_modal {
            let depth = &cx.global::<OverlayRegistry>().modal_render_depth;
            depth.set(depth.get() + 1);
        }
        let out = run(cx);
        if is_modal {
            let depth = &cx.global::<OverlayRegistry>().modal_render_depth;
            depth.set(depth.get().saturating_sub(1));
        }
        if pushed_parent {
            cx.global::<OverlayRegistry>()
                .overlay_parent_stack
                .borrow_mut()
                .pop();
        }
        out
    }
}

impl Element for OverlayScopeElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let overlay_id = self.overlay_id;
        let is_modal = self.is_modal;
        (
            Self::with_scope(overlay_id, is_modal, cx, |cx| {
                self.child.request_layout(window, cx)
            }),
            (),
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(id) = self.overlay_id {
            OverlayRegistry::set_overlay_bounds(window, id, bounds, cx);
        }
        Self::with_scope(self.overlay_id, self.is_modal, cx, |cx| {
            self.child.prepaint(window, cx)
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        Self::with_scope(self.overlay_id, self.is_modal, cx, |cx| {
            self.child.paint(window, cx)
        });
    }
}

/// Modal-scoped convenience wrapper around [`OverlayScopeElement`].
pub struct ModalScopeElement(OverlayScopeElement);

rv_core::impl_debug_non_exhaustive!(ModalScopeElement);

impl ModalScopeElement {
    /// Creates an anonymous modal scope around `child`.
    pub fn new(child: AnyElement) -> Self {
        Self(OverlayScopeElement::new(None, true, child))
    }

    /// Creates a modal/non-modal scope tagged with `id` around `child`.
    pub fn with_overlay(id: OverlayId, is_modal: bool, child: AnyElement) -> Self {
        Self(OverlayScopeElement::new(Some(id), is_modal, child))
    }
}

impl Element for ModalScopeElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.0.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.prepaint(id, inspector, bounds, state, window, cx);
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut (),
        prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .paint(id, inspector, bounds, layout, prepaint, window, cx);
    }
}

/// Gate element that hides and un-paints background popups during the same frame
/// in which a blocking modal becomes active.
pub struct BackgroundOverlayGate {
    in_modal: bool,
    child: AnyElement,
}

rv_core::impl_debug_non_exhaustive!(BackgroundOverlayGate, in_modal);

impl BackgroundOverlayGate {
    /// Creates a background gate; `in_modal = true` exempts overlays mounted inside a modal.
    pub fn new(in_modal: bool, child: AnyElement) -> Self {
        Self { in_modal, child }
    }
}

impl Element for BackgroundOverlayGate {
    type RequestLayoutState = ();
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if !self.in_modal && OverlayRegistry::has_active_modal(window, cx) {
            return false;
        }
        self.child.prepaint(window, cx);
        true
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        visible: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *visible {
            OverlayRegistry::mark_popup_painted(window, cx);
            self.child.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AppContext as _, EmptyView, TestAppContext, point, px, size};
    use std::cell::Cell;

    #[gpui_kit::test]
    fn overlay_stack_derives_depth_topmost_child_modal_and_branch_containment(
        cx: &mut TestAppContext,
    ) {
        let (window, _) =
            crate::test_support::open_test_window(cx, None, |_, cx| cx.new(|_| EmptyView));
        cx.update_window(window, |_, window, cx| {
            let modal_0 = OverlayRegistry::next_overlay_id(cx);
            let modal_1 = OverlayRegistry::next_overlay_id(cx);
            let pop = OverlayRegistry::next_overlay_id(cx);
            let sub = OverlayRegistry::next_overlay_id(cx);

            let t0 = OverlayRegistry::push_overlay(
                window,
                modal_0,
                OverlayKind::Modal,
                None,
                None,
                None,
                None,
                cx,
            );
            assert_eq!(OverlayRegistry::modal_depth(window, modal_0, cx), 0);
            assert!(OverlayRegistry::is_topmost_modal(window, modal_0, cx));
            assert!(!OverlayRegistry::has_child_modal(window, modal_0, cx));
            assert!(has_active_modal(window, cx));

            let t1 = OverlayRegistry::push_overlay(
                window,
                modal_1,
                OverlayKind::Modal,
                None,
                None,
                None,
                None,
                cx,
            );
            assert_eq!(OverlayRegistry::modal_depth(window, modal_1, cx), 1);
            assert!(OverlayRegistry::has_child_modal(window, modal_0, cx));
            assert!(!OverlayRegistry::is_topmost_modal(window, modal_0, cx));
            assert!(OverlayRegistry::is_topmost_modal(window, modal_1, cx));

            // Exiting modal_1 releases topmost immediately even before token drops.
            OverlayRegistry::set_overlay_exiting(window, modal_1, true, cx);
            assert!(!OverlayRegistry::has_child_modal(window, modal_0, cx));
            assert!(OverlayRegistry::is_topmost_modal(window, modal_0, cx));
            drop(t1);
            OverlayRegistry::remove_overlay(window, modal_1, cx);

            // Branch containment across parent popover -> child submenu.
            let tp = OverlayRegistry::push_overlay(
                window,
                pop,
                OverlayKind::Popover,
                Some(modal_0),
                None,
                None,
                None,
                cx,
            );
            let ts = OverlayRegistry::push_overlay(
                window,
                sub,
                OverlayKind::PopupMenu,
                Some(pop),
                None,
                None,
                None,
                cx,
            );
            assert!(has_active_popup(window, cx));
            OverlayRegistry::set_overlay_bounds(
                window,
                pop,
                Bounds::new(point(px(20.), px(20.)), size(px(120.), px(80.))),
                cx,
            );
            OverlayRegistry::set_overlay_bounds(
                window,
                sub,
                Bounds::new(point(px(140.), px(20.)), size(px(100.), px(60.))),
                cx,
            );
            assert!(OverlayRegistry::has_descendant_overlay(window, modal_0, cx));
            assert!(!OverlayRegistry::is_topmost_overlay(window, modal_0, cx));
            assert!(OverlayRegistry::is_topmost_overlay(window, sub, cx));
            assert!(OverlayRegistry::is_descendant_or_branch(
                window,
                pop,
                point(px(180.), px(40.)),
                cx
            ));
            assert!(!OverlayRegistry::is_descendant_or_branch(
                window,
                pop,
                point(px(10.), px(10.)),
                cx
            ));

            drop((ts, tp, t0));
            OverlayRegistry::remove_overlay(window, modal_0, cx);
            assert!(!has_active_modal(window, cx));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn generic_background_dismisser_fires_without_styled_menu_coupling(cx: &mut TestAppContext) {
        let (window, _) =
            crate::test_support::open_test_window(cx, None, |_, cx| cx.new(|_| EmptyView));
        let dismissed = Rc::new(Cell::new(0));
        let token = cx
            .update_window(window, |_, window, cx| {
                let count = Rc::clone(&dismissed);
                let token = OverlayRegistry::register_background_dismisser(
                    window,
                    Rc::new(move |_, _| {
                        count.set(count.get() + 1);
                    }),
                    cx,
                );
                OverlayRegistry::dismiss_background_overlays(window, cx);
                token
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(dismissed.get(), 1);
        drop(token);
    }
}
