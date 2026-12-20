//! Pure `GPUI + gpui_kit::base::Positioner` cascading popup menu entity ([`MonoPopupMenu`]).
//!
//! Zero `gpui-component` dependency:
//! - Arbitrary-depth recursive submenus rendered at `POPUP_PRIORITY + depth` with
//!   `Positioner::on_position` bounds capture + [`SafePolygon`] diagonal corridor grace
//!   (`2 px` buffer, `0.1 px/ms` intent, `40 ms` fallback via `motion::dur_submenu_grace()`).
//! - Shared [`TypeaheadBuffer`] (`500 ms`), `Home`/`End`/`PageUp`/`PageDown`, scroll-into-view,
//!   `aria_active_descendant`, `on_menubar_step` handover, and [`MenuInitialSelection`].

mod render;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::base::{LayoutDirection, Placement, Side};
use gpui_kit::prelude::*;
use gpui_kit::{
    Action, App, Bounds, ClickEvent, Context, DismissEvent, ElementId, Entity, EntityId,
    EventEmitter, FocusHandle, Focusable, KeyDownEvent, KeystrokeEvent, MouseMoveEvent, Pixels,
    Point, ScrollHandle, SharedString, Subscription, Task, WeakEntity, Window,
};

use super::super::menu_row::MonoPopupMenuItem;
use rv_ui_kit::cdk::overlay::{BackgroundOverlayToken, OverlayRegistry};
use rv_ui_kit::icon::IconName;
use rv_ui_kit::interaction::{SafePolygon, SafePolygonVerdict, TypeaheadBuffer, TypeaheadOutcome};
use rv_ui_kit::motion;
use rv_ui_kit::theme::MonoTheme;

const PAGE_STEP_ITEMS: usize = 8;

/// Initial keyboard selection applied when building a root [`MonoPopupMenu`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuInitialSelection {
    First,
    Last,
    CheckedOrFirst,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ResolvedSubmenuGeometry {
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) side: Placement,
}

pub(crate) enum PopupEntry {
    Item(Box<MonoPopupMenuItem>),
    Separator,
    Submenu {
        label: SharedString,
        icon: Option<IconName>,
        disabled: bool,
        child: Entity<MonoPopupMenu>,
        bounds_cell: Rc<Cell<Option<Bounds<Pixels>>>>,
        submenu_geo: Rc<Cell<Option<ResolvedSubmenuGeometry>>>,
    },
}

pub(crate) type RootDismissSlot = Rc<RefCell<Option<Rc<dyn Fn(&mut Window, &mut App)>>>>;
pub(crate) type MenuBarStepCallback = Rc<dyn Fn(isize, &mut Window, &mut App)>;
pub(crate) type CancelCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Pure-GPUI stateful menu and recursive submenu entity.
pub struct MonoPopupMenu {
    pub(crate) surface_id: ElementId,
    pub(crate) theme: MonoTheme,
    pub(crate) depth: usize,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) scroll_handle: ScrollHandle,
    pub(crate) parent: Option<WeakEntity<Self>>,
    pub(crate) ancestors: Vec<EntityId>,
    pub(crate) root_dismiss_slot: RootDismissSlot,
    pub(crate) min_w: Option<Pixels>,
    pub(crate) max_w: Option<Pixels>,
    pub(crate) max_h: Option<Pixels>,
    pub(crate) scrollable: bool,
    pub(crate) check_side: Side,
    pub(crate) accessibility_label: Option<SharedString>,
    pub(crate) action_context: Option<FocusHandle>,
    pub(crate) initial_selection: Option<MenuInitialSelection>,
    pub(crate) loop_focus: bool,
    pub(crate) close_on_tab: bool,
    pub(crate) on_menubar_step: Option<MenuBarStepCallback>,
    pub(crate) on_cancel_dismiss: Option<CancelCallback>,
    pub(crate) entries: Vec<PopupEntry>,
    pub(crate) selected_ix: Option<usize>,
    pub(crate) active_submenu_ix: Option<usize>,
    pub(crate) pending_hover_ix: Option<usize>,
    pub(crate) hover_task: Option<Task<()>>,
    pub(crate) safe_polygon: Option<(usize, SafePolygon)>,
    pub(crate) grace_task: Option<Task<()>>,
    pub(crate) deferred_hover_ix: Option<usize>,
    pub(crate) last_pointer: Option<(Point<Pixels>, Instant)>,
    pub(crate) typeahead: TypeaheadBuffer,
    _tab_sub: Option<Subscription>,
    _bg_overlay_token: Option<BackgroundOverlayToken>,
}

impl_debug_non_exhaustive!(MonoPopupMenu, surface_id, depth);

impl EventEmitter<DismissEvent> for MonoPopupMenu {}

impl Focusable for MonoPopupMenu {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MonoPopupMenu {
    /// Builds a root [`MonoPopupMenu`] entity.
    pub fn build(
        theme: MonoTheme,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(Self, &mut Window, &mut Context<Self>) -> Self,
    ) -> Entity<Self> {
        Self::build_at_depth(
            "popup-menu".into(),
            theme,
            0,
            None,
            Vec::new(),
            Rc::new(RefCell::new(None)),
            window,
            cx,
            f,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "recursive menu builder threads depth, ancestor IDs, and shared root dismiss slot"
    )]
    pub(crate) fn build_at_depth(
        surface_id: ElementId,
        theme: MonoTheme,
        depth: usize,
        parent: Option<WeakEntity<Self>>,
        ancestors: Vec<EntityId>,
        root_dismiss_slot: RootDismissSlot,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(Self, &mut Window, &mut Context<Self>) -> Self,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let menu = Self {
                surface_id,
                theme,
                depth,
                focus_handle: cx.focus_handle(),
                scroll_handle: ScrollHandle::new(),
                parent,
                ancestors,
                root_dismiss_slot,
                min_w: None,
                max_w: None,
                max_h: None,
                scrollable: true,
                check_side: Side::Right,
                accessibility_label: None,
                action_context: None,
                initial_selection: None,
                loop_focus: true,
                close_on_tab: false,
                on_menubar_step: None,
                on_cancel_dismiss: None,
                entries: Vec::new(),
                selected_ix: None,
                active_submenu_ix: None,
                pending_hover_ix: None,
                hover_task: None,
                safe_polygon: None,
                grace_task: None,
                deferred_hover_ix: None,
                last_pointer: None,
                typeahead: TypeaheadBuffer::new(),
                _tab_sub: None,
                _bg_overlay_token: None,
            };
            let mut built = f(menu, window, cx);
            if built.depth == 0 && !OverlayRegistry::is_inside_modal_scope(cx) {
                let weak = cx.weak_entity();
                built._bg_overlay_token = Some(OverlayRegistry::register_background_dismisser(
                    window,
                    Rc::new(move |window, cx| {
                        let _ = weak.update(cx, |menu, cx| {
                            menu.emit_root_dismiss(window, cx);
                        });
                    }),
                    cx,
                ));
            }
            if built.close_on_tab && built.depth == 0 {
                let target_window = window.window_handle();
                let weak = cx.weak_entity();
                built._tab_sub = Some(cx.intercept_keystrokes(
                    move |event: &KeystrokeEvent, window, cx| {
                        if window.window_handle() == target_window
                            && event.keystroke.key.as_str() == "tab"
                        {
                            let _ = weak.update(cx, |menu, cx| {
                                let in_menu = menu
                                    .all_focus_handles(cx)
                                    .iter()
                                    .any(|h| h.contains_focused(window, cx));
                                if in_menu {
                                    menu.emit_root_dismiss(window, cx);
                                }
                            });
                        }
                    },
                ));
            }
            if built.selected_ix.is_none()
                && let Some(initial) = built.initial_selection
            {
                built.selected_ix = match initial {
                    MenuInitialSelection::First => built.first_interactive_ix(),
                    MenuInitialSelection::Last => built.last_interactive_ix(),
                    MenuInitialSelection::CheckedOrFirst => built
                        .checked_interactive_ix()
                        .or_else(|| built.first_interactive_ix()),
                };
                if built.selected_ix.is_some() {
                    built.scroll_to_entry(built.selected_ix);
                }
            }
            built
        })
    }

    builder_setters! {
        into surface_id: ElementId;
        opt min_w: Pixels;
        opt max_w: Pixels;
        opt max_h: Pixels;
        scrollable: bool;
        check_side: Side;
        opt_into accessibility_label: SharedString;
        opt action_context: FocusHandle;
        opt initial_selection: MenuInitialSelection;
        loop_focus: bool;
        close_on_tab: bool;
        opt_rc on_menubar_step: (isize, &mut Window, &mut App);
        opt_rc on_cancel_dismiss: (&mut Window, &mut App);
    }

    pub(crate) fn set_on_root_dismiss(&mut self, handler: Rc<dyn Fn(&mut Window, &mut App)>) {
        *self.root_dismiss_slot.borrow_mut() = Some(handler);
    }

    pub(crate) fn notify_self_and_ancestors(&self, cx: &mut Context<Self>) {
        cx.notify();
        for &ancestor_id in &self.ancestors {
            App::notify(cx, ancestor_id);
        }
    }

    /// Appends a [`MonoPopupMenuItem`] (including headers built via `mono_popup_menu_header`).
    pub fn item(mut self, item: impl Into<MonoPopupMenuItem>) -> Self {
        self.entries.push(PopupEntry::Item(Box::new(item.into())));
        self
    }

    /// Appends a horizontal hairline separator.
    pub fn separator(mut self) -> Self {
        self.entries.push(PopupEntry::Separator);
        self
    }

    /// Appends a child submenu row linked to `child`.
    pub fn submenu(
        mut self,
        label: impl Into<SharedString>,
        icon: Option<IconName>,
        disabled: bool,
        child: Entity<Self>,
    ) -> Self {
        self.entries.push(PopupEntry::Submenu {
            label: label.into(),
            icon,
            disabled,
            child,
            bounds_cell: Rc::new(Cell::new(None)),
            submenu_geo: Rc::new(Cell::new(None)),
        });
        self
    }

    /// Convenience action-backed item builder for simple test/caller menus.
    pub fn menu(self, label: impl Into<SharedString>, action: Box<dyn Action>) -> Self {
        let label = label.into();
        let id = ElementId::Name(label.clone());
        let theme = self.theme;
        self.item(MonoPopupMenuItem::new(id, label, theme).action(action))
    }

    /// Collects the focus handle of this menu and every nested submenu in its tree.
    pub fn all_focus_handles(&self, cx: &App) -> Vec<FocusHandle> {
        let mut out = vec![self.focus_handle.clone()];
        for entry in &self.entries {
            if let PopupEntry::Submenu { child, .. } = entry {
                out.extend(child.read(cx).all_focus_handles(cx));
            }
        }
        out
    }

    pub(crate) fn clear_safe_polygon(&mut self) {
        self.safe_polygon = None;
        self.grace_task = None;
        self.deferred_hover_ix = None;
    }

    /// Closes the deepest open child submenu if one is open; returns `true` when a child
    /// submenu was closed and `false` when no child submenu was open.
    pub fn close_deepest_open_submenu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(sub_ix) = self.active_submenu_ix else {
            return false;
        };
        if let Some(PopupEntry::Submenu { child, .. }) = self.entries.get(sub_ix) {
            let child = child.clone();
            let closed_deeper = child.update(cx, |c, cx| c.close_deepest_open_submenu(window, cx));
            if closed_deeper {
                return true;
            }
            child.update(cx, |c, cx| c.reset_state(cx));
        }
        self.active_submenu_ix = None;
        self.pending_hover_ix = None;
        self.hover_task = None;
        self.clear_safe_polygon();
        window.focus(&self.focus_handle, cx);
        self.notify_self_and_ancestors(cx);
        true
    }

    pub(crate) fn reset_state(&mut self, cx: &mut Context<Self>) {
        self.selected_ix = None;
        self.pending_hover_ix = None;
        self.hover_task = None;
        self.clear_safe_polygon();
        self.typeahead.reset();
        if let Some(sub_ix) = self.active_submenu_ix.take()
            && let Some(PopupEntry::Submenu { child, .. }) = self.entries.get(sub_ix)
        {
            let child = child.clone();
            child.update(cx, |c, cx| c.reset_state(cx));
        }
        self.notify_self_and_ancestors(cx);
    }

    pub(crate) fn is_entry_interactive(entry: &PopupEntry) -> bool {
        match entry {
            PopupEntry::Item(item) => !item.disabled && !item.is_header,
            PopupEntry::Submenu { disabled, .. } => !*disabled,
            PopupEntry::Separator => false,
        }
    }

    pub(crate) fn first_interactive_ix(&self) -> Option<usize> {
        self.entries.iter().position(Self::is_entry_interactive)
    }

    pub(crate) fn last_interactive_ix(&self) -> Option<usize> {
        self.entries.iter().rposition(Self::is_entry_interactive)
    }

    pub(crate) fn checked_interactive_ix(&self) -> Option<usize> {
        self.entries.iter().position(|entry| match entry {
            PopupEntry::Item(item) => {
                !item.disabled && !item.is_header && item.checked == Some(true)
            }
            PopupEntry::Submenu { .. } | PopupEntry::Separator => false,
        })
    }

    fn interactive_indices(&self) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(ix, entry)| Self::is_entry_interactive(entry).then_some(ix))
            .collect()
    }

    fn step_selection(&self, forward: bool) -> Option<usize> {
        let enabled = self.interactive_indices();
        if enabled.is_empty() {
            return None;
        }
        match self.selected_ix {
            None => {
                if forward {
                    enabled.first().copied()
                } else {
                    enabled.last().copied()
                }
            }
            Some(cur) => {
                if let Some(pos) = enabled.iter().position(|&ix| ix == cur) {
                    let next_pos = if forward {
                        if pos + 1 < enabled.len() {
                            pos + 1
                        } else if self.loop_focus {
                            0
                        } else {
                            pos
                        }
                    } else if pos > 0 {
                        pos - 1
                    } else if self.loop_focus {
                        enabled.len() - 1
                    } else {
                        0
                    };
                    Some(enabled[next_pos])
                } else if forward {
                    enabled.first().copied()
                } else {
                    enabled.last().copied()
                }
            }
        }
    }

    fn page_selection(&self, forward: bool) -> Option<usize> {
        let enabled = self.interactive_indices();
        if enabled.is_empty() {
            return None;
        }
        let cur_pos = self
            .selected_ix
            .and_then(|cur| enabled.iter().position(|&ix| ix == cur));
        let next_pos = match cur_pos {
            Some(pos) if forward => (pos + PAGE_STEP_ITEMS).min(enabled.len() - 1),
            Some(pos) => pos.saturating_sub(PAGE_STEP_ITEMS),
            None if forward => 0,
            None => enabled.len() - 1,
        };
        Some(enabled[next_pos])
    }

    fn scroll_to_entry(&self, ix: Option<usize>) {
        if self.scrollable
            && let Some(ix) = ix
        {
            self.scroll_handle.scroll_to_item(ix);
        }
    }

    pub(crate) fn emit_root_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_ix = None;
        self.active_submenu_ix = None;
        self.pending_hover_ix = None;
        self.hover_task = None;
        self.clear_safe_polygon();
        self.typeahead.reset();
        self.notify_self_and_ancestors(cx);
        if self.depth == 0 {
            cx.emit(DismissEvent);
        }
        let cb = self.root_dismiss_slot.borrow().clone();
        if let Some(cb) = cb {
            cb(window, cx);
        }
    }

    fn sync_preview_submenu_for_selection(&mut self, cx: &mut Context<Self>) {
        self.pending_hover_ix = None;
        self.hover_task = None;
        self.clear_safe_polygon();
        let next_sub = self.selected_ix.and_then(|ix| match self.entries.get(ix) {
            Some(PopupEntry::Submenu {
                disabled: false, ..
            }) => Some(ix),
            _ => None,
        });
        if self.active_submenu_ix != next_sub {
            if let Some(prev_ix) = self.active_submenu_ix
                && let Some(PopupEntry::Submenu { child, .. }) = self.entries.get(prev_ix)
            {
                let child = child.clone();
                child.update(cx, |c, cx| c.reset_state(cx));
            }
            self.active_submenu_ix = next_sub;
        }
    }

    pub(crate) fn activate_entry(
        &mut self,
        ix: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.typeahead.reset();
        let Some(entry) = self.entries.get(ix) else {
            return;
        };
        match entry {
            PopupEntry::Item(item) if !item.disabled && !item.is_header => {
                let on_click = item.on_click.clone();
                let action = item.action.as_ref().map(|a| a.boxed_clone());
                let action_ctx = self.action_context.clone();
                if let Some(on_click) = on_click {
                    on_click(event, window, cx);
                }
                if let Some(action) = action {
                    if let Some(ctx_handle) = action_ctx {
                        window.focus(&ctx_handle, cx);
                    }
                    window.dispatch_action(action, cx);
                }
                self.emit_root_dismiss(window, cx);
            }
            PopupEntry::Submenu {
                disabled: false,
                child,
                ..
            } => {
                let child = child.clone();
                self.pending_hover_ix = None;
                self.hover_task = None;
                self.clear_safe_polygon();
                self.selected_ix = Some(ix);
                self.active_submenu_ix = Some(ix);
                let child_focus = child.update(cx, |c, cx| {
                    if c.selected_ix.is_none() {
                        c.selected_ix = c.first_interactive_ix();
                    }
                    c.notify_self_and_ancestors(cx);
                    c.focus_handle.clone()
                });
                window.focus(&child_focus, cx);
                self.notify_self_and_ancestors(cx);
            }
            _ => {}
        }
    }

    fn ensure_safe_polygon_for_active(&mut self) -> Option<&mut SafePolygon> {
        let sub_ix = self.active_submenu_ix?;
        if self
            .safe_polygon
            .as_ref()
            .is_some_and(|(ix, _)| *ix == sub_ix)
        {
            return self.safe_polygon.as_mut().map(|(_, poly)| poly);
        }
        let Some(PopupEntry::Submenu {
            bounds_cell,
            submenu_geo,
            ..
        }) = self.entries.get(sub_ix)
        else {
            return None;
        };
        let trigger_bounds = bounds_cell.get()?;
        let geo = submenu_geo.get()?;
        let mut poly = SafePolygon::new(trigger_bounds, geo.bounds, geo.side);
        if let Some((prev_pt, prev_at)) = self.last_pointer {
            poly.record_exit(prev_pt, prev_at);
        }
        self.safe_polygon = Some((sub_ix, poly));
        self.safe_polygon.as_mut().map(|(_, poly)| poly)
    }

    fn should_defer_hover_for_corridor(
        &mut self,
        target_ix: usize,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(sub_ix) = self.active_submenu_ix else {
            return false;
        };
        if sub_ix == target_ix {
            return false;
        }
        let now = cx.background_executor().now();
        let Some(poly) = self.ensure_safe_polygon_for_active() else {
            return false;
        };
        match poly.evaluate(pos, now) {
            SafePolygonVerdict::LandedInSubmenu => true,
            SafePolygonVerdict::KeepOpen { needs_grace_timer } => {
                self.deferred_hover_ix = Some(target_ix);
                if needs_grace_timer && self.grace_task.is_none() {
                    self.arm_submenu_grace_timer(window, cx);
                }
                true
            }
            SafePolygonVerdict::Close => {
                self.clear_safe_polygon();
                false
            }
        }
    }

    fn arm_submenu_grace_timer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let delay = motion::dur_submenu_grace();
        self.grace_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update_in(cx, |menu, window, cx| {
                menu.grace_task = None;
                let now = cx.background_executor().now();
                let expired = menu
                    .safe_polygon
                    .as_ref()
                    .is_some_and(|(_, poly)| poly.is_grace_expired(now));
                if expired {
                    let pending = menu.deferred_hover_ix.take();
                    menu.safe_polygon = None;
                    if let Some(ix) = pending {
                        menu.apply_hover_now(ix, window, cx);
                    } else if let Some(prev_ix) = menu.active_submenu_ix.take()
                        && let Some(PopupEntry::Submenu { child, .. }) = menu.entries.get(prev_ix)
                    {
                        let child = child.clone();
                        child.update(cx, |c, cx| c.reset_state(cx));
                        menu.notify_self_and_ancestors(cx);
                    }
                }
            });
        }));
    }

    pub(crate) fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = cx.background_executor().now();
        let pos = event.position;
        if let Some(sub_ix) = self.active_submenu_ix
            && let Some(PopupEntry::Submenu { bounds_cell, .. }) = self.entries.get(sub_ix)
            && let Some(trigger_bounds) = bounds_cell.get()
        {
            if trigger_bounds.contains(&pos) {
                if let Some(poly) = self.ensure_safe_polygon_for_active() {
                    poly.record_exit(pos, now);
                    poly.has_landed = false;
                }
                self.grace_task = None;
                self.deferred_hover_ix = None;
            } else if let Some(poly) = self.ensure_safe_polygon_for_active() {
                match poly.evaluate(pos, now) {
                    SafePolygonVerdict::LandedInSubmenu => {
                        self.grace_task = None;
                    }
                    SafePolygonVerdict::KeepOpen { needs_grace_timer } => {
                        if needs_grace_timer && self.grace_task.is_none() {
                            self.arm_submenu_grace_timer(window, cx);
                        }
                    }
                    SafePolygonVerdict::Close => {
                        let pending = self.deferred_hover_ix.take();
                        self.clear_safe_polygon();
                        if let Some(ix) = pending {
                            self.apply_hover_now(ix, window, cx);
                        } else if let Some(prev_ix) = self.active_submenu_ix.take()
                            && let Some(PopupEntry::Submenu { child, .. }) =
                                self.entries.get(prev_ix)
                        {
                            let child = child.clone();
                            child.update(cx, |c, cx| c.reset_state(cx));
                            self.notify_self_and_ancestors(cx);
                        }
                    }
                }
            }
        }
        self.last_pointer = Some((pos, now));
    }

    fn apply_hover_now(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.entries.get(ix) {
            Some(PopupEntry::Item(item)) if !item.disabled && !item.is_header => {
                self.selected_ix = Some(ix);
                self.pending_hover_ix = None;
                self.hover_task = None;
                if let Some(prev_ix) = self.active_submenu_ix.take()
                    && let Some(PopupEntry::Submenu { child, .. }) = self.entries.get(prev_ix)
                {
                    let child = child.clone();
                    child.update(cx, |c, cx| c.reset_state(cx));
                }
                self.notify_self_and_ancestors(cx);
            }
            Some(PopupEntry::Submenu {
                disabled: false, ..
            }) => {
                self.handle_submenu_hover(ix, true, window, cx);
            }
            _ => {}
        }
    }

    pub(crate) fn handle_item_hover(
        &mut self,
        ix: usize,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !hovered {
            return;
        }
        let Some(entry) = self.entries.get(ix) else {
            return;
        };
        if !Self::is_entry_interactive(entry) {
            return;
        }
        if self.should_defer_hover_for_corridor(ix, window.mouse_position(), window, cx) {
            return;
        }
        self.selected_ix = Some(ix);
        self.pending_hover_ix = None;
        self.hover_task = None;
        self.clear_safe_polygon();
        if let Some(prev_ix) = self.active_submenu_ix.take()
            && let Some(PopupEntry::Submenu { child, .. }) = self.entries.get(prev_ix)
        {
            let child = child.clone();
            child.update(cx, |c, cx| c.reset_state(cx));
        }
        self.notify_self_and_ancestors(cx);
    }

    pub(crate) fn handle_submenu_hover(
        &mut self,
        ix: usize,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !hovered {
            if self.pending_hover_ix == Some(ix) {
                self.pending_hover_ix = None;
                self.hover_task = None;
            }
            if self.active_submenu_ix == Some(ix) {
                let now = cx.background_executor().now();
                let pos = self
                    .last_pointer
                    .map(|(p, _)| p)
                    .unwrap_or_else(|| window.mouse_position());
                if let Some(poly) = self.ensure_safe_polygon_for_active() {
                    poly.record_exit(pos, now);
                }
            }
            return;
        }
        let is_enabled = matches!(
            self.entries.get(ix),
            Some(PopupEntry::Submenu {
                disabled: false,
                ..
            })
        );
        if !is_enabled {
            return;
        }
        if self.active_submenu_ix == Some(ix) {
            self.selected_ix = Some(ix);
            self.pending_hover_ix = None;
            self.hover_task = None;
            self.grace_task = None;
            self.deferred_hover_ix = None;
            cx.notify();
            return;
        }
        if self.should_defer_hover_for_corridor(ix, window.mouse_position(), window, cx) {
            return;
        }
        self.selected_ix = Some(ix);

        // Immediate switch if a sibling submenu at this level is already open, or under reduce_motion.
        if self.active_submenu_ix.is_some() || !motion::should_animate(cx) {
            self.open_submenu_now(ix, cx);
            return;
        }

        self.pending_hover_ix = Some(ix);
        let delay = motion::dur_menu_hover_intent();
        self.hover_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |menu, cx| {
                if menu.pending_hover_ix == Some(ix) {
                    menu.open_submenu_now(ix, cx);
                }
            });
        }));
        cx.notify();
    }

    fn open_submenu_now(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.pending_hover_ix = None;
        self.hover_task = None;
        self.clear_safe_polygon();
        if let Some(prev_ix) = self.active_submenu_ix
            && prev_ix != ix
            && let Some(PopupEntry::Submenu { child, .. }) = self.entries.get(prev_ix)
        {
            let child = child.clone();
            child.update(cx, |c, cx| c.reset_state(cx));
        }
        self.active_submenu_ix = Some(ix);
        self.notify_self_and_ancestors(cx);
    }

    pub(crate) fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rtl = LayoutDirection::global(cx).is_rtl();
        let enter_sub_key = if rtl { "left" } else { "right" };
        let exit_sub_key = if rtl { "right" } else { "left" };

        match event.keystroke.key.as_str() {
            "down" => {
                self.typeahead.reset();
                self.clear_safe_polygon();
                self.selected_ix = self.step_selection(true);
                self.scroll_to_entry(self.selected_ix);
                self.sync_preview_submenu_for_selection(cx);
                self.notify_self_and_ancestors(cx);
                cx.stop_propagation();
            }
            "up" => {
                self.typeahead.reset();
                self.clear_safe_polygon();
                self.selected_ix = self.step_selection(false);
                self.scroll_to_entry(self.selected_ix);
                self.sync_preview_submenu_for_selection(cx);
                self.notify_self_and_ancestors(cx);
                cx.stop_propagation();
            }
            "home" => {
                self.typeahead.reset();
                self.clear_safe_polygon();
                self.selected_ix = self.first_interactive_ix();
                self.scroll_to_entry(self.selected_ix);
                self.sync_preview_submenu_for_selection(cx);
                self.notify_self_and_ancestors(cx);
                cx.stop_propagation();
            }
            "end" => {
                self.typeahead.reset();
                self.clear_safe_polygon();
                self.selected_ix = self.last_interactive_ix();
                self.scroll_to_entry(self.selected_ix);
                self.sync_preview_submenu_for_selection(cx);
                self.notify_self_and_ancestors(cx);
                cx.stop_propagation();
            }
            "pageup" => {
                self.typeahead.reset();
                self.clear_safe_polygon();
                self.selected_ix = self.page_selection(false);
                self.scroll_to_entry(self.selected_ix);
                self.sync_preview_submenu_for_selection(cx);
                self.notify_self_and_ancestors(cx);
                cx.stop_propagation();
            }
            "pagedown" => {
                self.typeahead.reset();
                self.clear_safe_polygon();
                self.selected_ix = self.page_selection(true);
                self.scroll_to_entry(self.selected_ix);
                self.sync_preview_submenu_for_selection(cx);
                self.notify_self_and_ancestors(cx);
                cx.stop_propagation();
            }
            key if key == enter_sub_key => {
                self.typeahead.reset();
                self.clear_safe_polygon();
                if let Some(ix) = self.selected_ix
                    && let Some(PopupEntry::Submenu {
                        disabled: false,
                        child,
                        ..
                    }) = self.entries.get(ix)
                {
                    let child = child.clone();
                    self.open_submenu_now(ix, cx);
                    let child_focus = child.update(cx, |c, cx| {
                        c.selected_ix = c.first_interactive_ix();
                        cx.notify();
                        c.focus_handle.clone()
                    });
                    window.focus(&child_focus, cx);
                    cx.stop_propagation();
                } else if self.depth == 0
                    && let Some(step) = self.on_menubar_step.clone()
                {
                    step(1, window, cx);
                    cx.stop_propagation();
                }
            }
            key if key == exit_sub_key => {
                self.typeahead.reset();
                self.clear_safe_polygon();
                if self.depth > 0 {
                    if let Some(parent) = self.parent.as_ref().and_then(WeakEntity::upgrade) {
                        self.reset_state(cx);
                        let parent_focus = parent.update(cx, |p, cx| {
                            p.active_submenu_ix = None;
                            p.pending_hover_ix = None;
                            p.hover_task = None;
                            p.clear_safe_polygon();
                            cx.notify();
                            p.focus_handle.clone()
                        });
                        window.focus(&parent_focus, cx);
                        cx.stop_propagation();
                    }
                } else if self.close_deepest_open_submenu(window, cx) {
                    cx.stop_propagation();
                } else if let Some(step) = self.on_menubar_step.clone() {
                    step(-1, window, cx);
                    cx.stop_propagation();
                }
            }
            "enter" => {
                if let Some(ix) = self.selected_ix {
                    self.activate_entry(ix, &ClickEvent::default(), window, cx);
                    cx.stop_propagation();
                }
            }
            "space" | " " => match self.run_typeahead(&event.keystroke, window, cx) {
                TypeaheadOutcome::Match(_) | TypeaheadOutcome::NoMatch => {
                    cx.stop_propagation();
                }
                TypeaheadOutcome::NotHandled => {
                    if let Some(ix) = self.selected_ix {
                        self.activate_entry(ix, &ClickEvent::default(), window, cx);
                        cx.stop_propagation();
                    }
                }
            },
            "tab" if self.close_on_tab => {
                self.typeahead.reset();
                self.clear_safe_polygon();
                self.emit_root_dismiss(window, cx);
            }
            "escape" => {
                self.typeahead.reset();
                self.clear_safe_polygon();
                if self.close_deepest_open_submenu(window, cx) {
                    // Closed a deeper child submenu of `self`.
                } else if self.depth > 0
                    && let Some(parent) = self.parent.as_ref().and_then(WeakEntity::upgrade)
                {
                    self.selected_ix = None;
                    self.pending_hover_ix = None;
                    self.hover_task = None;
                    let parent_focus = parent.update(cx, |p, cx| {
                        p.active_submenu_ix = None;
                        p.pending_hover_ix = None;
                        p.hover_task = None;
                        p.clear_safe_polygon();
                        p.notify_self_and_ancestors(cx);
                        p.focus_handle.clone()
                    });
                    window.focus(&parent_focus, cx);
                } else if let Some(cancel) = self.on_cancel_dismiss.clone() {
                    cancel(window, cx);
                    self.emit_root_dismiss(window, cx);
                } else {
                    self.emit_root_dismiss(window, cx);
                }
                cx.stop_propagation();
            }
            _ => match self.run_typeahead(&event.keystroke, window, cx) {
                TypeaheadOutcome::Match(_) | TypeaheadOutcome::NoMatch => {
                    cx.stop_propagation();
                }
                TypeaheadOutcome::NotHandled => {}
            },
        }
    }

    fn run_typeahead(
        &mut self,
        keystroke: &gpui_kit::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> TypeaheadOutcome {
        let labels: Vec<Option<&str>> = self
            .entries
            .iter()
            .map(|entry| match entry {
                PopupEntry::Item(it) if !it.disabled && !it.is_header => Some(it.label.as_ref()),
                PopupEntry::Submenu {
                    label,
                    disabled: false,
                    ..
                } => Some(label.as_ref()),
                _ => None,
            })
            .collect();
        let outcome =
            self.typeahead
                .handle_key_in_window(keystroke, self.selected_ix, labels, window, cx);
        if let TypeaheadOutcome::Match(ix) = outcome {
            self.clear_safe_polygon();
            self.selected_ix = Some(ix);
            self.scroll_to_entry(Some(ix));
            self.sync_preview_submenu_for_selection(cx);
            self.notify_self_and_ancestors(cx);
        }
        outcome
    }
}
