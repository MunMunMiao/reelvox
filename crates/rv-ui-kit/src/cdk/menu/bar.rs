//! Triggers and horizontal menu bar (`CdkMenuTrigger`, `CdkContextMenuTrigger`, `CdkMenuBar`).

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::{A11yDisabledExt as _, Align, Placement};
use gpui_kit::{
    Anchor, AnyElement, App, Bounds, ElementId, Entity, FocusHandle, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, Refineable as _, RenderOnce, Role,
    SharedString, StatefulInteractiveElement, StyleRefinement, Styled, TestSupportExt, Window, div,
    px,
};

use crate::cdk::a11y::{KeyManagerOutcome, ListKeyItem, ListKeyManager};
use crate::cdk::bidi::Direction;
use crate::cdk::observers::BoundsObserver;

use super::stack::{MenuBarStepHandler, MenuCloseReason, MenuStack};
use super::{CdkMenu, TriggerMenuBuilder, id_hash};

const DEFAULT_TRIGGER_OFFSET: Pixels = px(4.);

/// Declarative menu trigger attaching click/keyboard toggle and connected positioning to [`MenuStack`].
#[derive(IntoElement)]
pub struct CdkMenuTrigger {
    id: ElementId,
    stack: MenuStack,
    placement: Placement,
    align: Align,
    offset: Pixels,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    menu_builder: Option<TriggerMenuBuilder>,
    children: Vec<AnyElement>,
    style: StyleRefinement,
}

rv_core::impl_debug_non_exhaustive!(CdkMenuTrigger, id, placement, align, disabled);

impl Styled for CdkMenuTrigger {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for CdkMenuTrigger {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl CdkMenuTrigger {
    /// Creates a menu trigger bound to `id` and `stack`.
    #[must_use]
    pub fn new(id: impl Into<ElementId>, stack: MenuStack) -> Self {
        Self {
            id: id.into(),
            stack,
            placement: Placement::Bottom,
            align: Align::Start,
            offset: DEFAULT_TRIGGER_OFFSET,
            disabled: false,
            focus_handle: None,
            menu_builder: None,
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }

    #[must_use]
    pub fn placement(mut self, placement: Placement) -> Self {
        self.placement = placement;
        self
    }

    #[must_use]
    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    #[must_use]
    pub fn offset(mut self, offset: Pixels) -> Self {
        self.offset = offset;
        self
    }

    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[must_use]
    pub fn focus_handle(mut self, handle: FocusHandle) -> Self {
        self.focus_handle = Some(handle);
        self
    }

    #[must_use]
    pub fn menu(
        mut self,
        builder: impl Fn(&MenuStack, &mut Window, &mut App) -> CdkMenu + 'static,
    ) -> Self {
        self.menu_builder = Some(Rc::new(builder));
        self
    }
}

impl RenderOnce for CdkMenuTrigger {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (id, stack) = (self.id.clone(), self.stack.clone());
        let state_key = ElementId::from(format!("cdk-menu-trigger:{}", id_hash(&id)));
        let trigger_state = window.use_keyed_state(state_key, cx, |_, cx| {
            (
                cx.focus_handle().tab_stop(true),
                Rc::new(Cell::new(None::<Bounds<Pixels>>)),
            )
        });
        let (default_focus, bounds_slot) = trigger_state.read(cx).clone();
        let focus_handle = self.focus_handle.unwrap_or(default_focus);
        let is_open = stack.is_root_open(&id);
        let mut trigger = div()
            .id(id.clone())
            .role(Role::Button)
            .aria_expanded(is_open)
            .children(self.children);

        if !self.disabled {
            let (id_c, st_c) = (id.clone(), stack.clone());
            let (id_k, st_k) = (id, stack.clone());
            trigger = trigger
                .on_click(move |_, w, cx| {
                    if st_c.is_root_open(&id_c) {
                        st_c.close_all(MenuCloseReason::Programmatic, w, cx);
                    } else {
                        st_c.open_root(id_c.clone(), None, w, cx);
                    }
                })
                .on_key_down(move |ev, w, cx| {
                    if matches!(ev.keystroke.key.as_str(), "enter" | "space" | "down")
                        && !st_k.is_root_open(&id_k)
                    {
                        cx.stop_propagation();
                        st_k.open_root(id_k.clone(), None, w, cx);
                    }
                });
        }
        trigger.style().refine(&self.style);
        let observed_trigger = trigger
            .test_support()
            .track_focus(&focus_handle)
            .a11y_disabled(self.disabled);
        let mut container =
            div().child(BoundsObserver::track(Rc::clone(&bounds_slot)).child(observed_trigger));
        if is_open && let Some(builder) = self.menu_builder {
            let mut menu = builder(&stack, window, cx).depth(0).stack(stack);
            if let Some(tb) = bounds_slot.get() {
                menu = menu.anchor_to_trigger(tb, self.placement, self.align, self.offset);
            }
            container = container.child(menu);
        }
        container
    }
}

/// Right-click context menu region anchoring a root [`CdkMenu`] to pointer coordinates.
#[derive(IntoElement)]
pub struct CdkContextMenuTrigger {
    id: ElementId,
    stack: MenuStack,
    anchor: Anchor,
    disabled: bool,
    menu_builder: Option<TriggerMenuBuilder>,
    children: Vec<AnyElement>,
    style: StyleRefinement,
}

rv_core::impl_debug_non_exhaustive!(CdkContextMenuTrigger, id, anchor, disabled);

impl Styled for CdkContextMenuTrigger {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for CdkContextMenuTrigger {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl CdkContextMenuTrigger {
    /// Creates a context-menu target zone bound to `id` and `stack`.
    #[must_use]
    pub fn new(id: impl Into<ElementId>, stack: MenuStack) -> Self {
        Self {
            id: id.into(),
            stack,
            anchor: Anchor::TopLeft,
            disabled: false,
            menu_builder: None,
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }

    #[must_use]
    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = anchor;
        self
    }

    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[must_use]
    pub fn menu(
        mut self,
        builder: impl Fn(&MenuStack, &mut Window, &mut App) -> CdkMenu + 'static,
    ) -> Self {
        self.menu_builder = Some(Rc::new(builder));
        self
    }
}

impl RenderOnce for CdkContextMenuTrigger {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (id, stack) = (self.id.clone(), self.stack.clone());
        let is_open = stack.is_root_open(&id);
        let mut target = div().id(id.clone()).test_support().children(self.children);
        if !self.disabled {
            let (id_r, st_r) = (id, stack.clone());
            target = target.on_mouse_down(MouseButton::Right, move |ev, w, cx| {
                cx.stop_propagation();
                st_r.open_root(id_r.clone(), Some(ev.position), w, cx);
            });
        }
        target.style().refine(&self.style);
        let mut wrapper = div().child(target);
        if is_open && let Some(builder) = self.menu_builder {
            let mut menu = builder(&stack, window, cx).depth(0).stack(stack.clone());
            if let Some(pt) = stack.active_point() {
                menu = menu.anchor_at_point(pt, self.anchor);
            }
            wrapper = wrapper.child(menu);
        }
        wrapper
    }
}

/// Top-level trigger item hosted inside [`CdkMenuBar`].
pub struct CdkMenuBarItem {
    id: ElementId,
    label: SharedString,
    disabled: bool,
    menu_builder: Option<TriggerMenuBuilder>,
    style: StyleRefinement,
}

rv_core::impl_debug_non_exhaustive!(CdkMenuBarItem, id, label, disabled);

impl Styled for CdkMenuBarItem {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl CdkMenuBarItem {
    /// Creates a top-level menu-bar trigger item.
    #[must_use]
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            disabled: false,
            menu_builder: None,
            style: StyleRefinement::default(),
        }
    }

    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[must_use]
    pub fn menu(
        mut self,
        builder: impl Fn(&MenuStack, &mut Window, &mut App) -> CdkMenu + 'static,
    ) -> Self {
        self.menu_builder = Some(Rc::new(builder));
        self
    }
}

struct CdkMenuBarState {
    key_manager: ListKeyManager,
    focus_handles: Vec<FocusHandle>,
    trigger_bounds: Vec<Rc<Cell<Option<Bounds<Pixels>>>>>,
    bar_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    active_index: Option<usize>,
}

impl CdkMenuBarState {
    fn new() -> Self {
        Self {
            key_manager: ListKeyManager::new()
                .with_wrap(true)
                .with_horizontal_orientation(Direction::Ltr),
            focus_handles: Vec::new(),
            trigger_bounds: Vec::new(),
            bar_bounds: Rc::new(Cell::new(None)),
            active_index: None,
        }
    }

    fn sync_len(&mut self, len: usize, direction: Direction, cx: &mut App) {
        self.key_manager.set_direction(direction);
        while self.focus_handles.len() < len {
            self.focus_handles.push(cx.focus_handle().tab_stop(true));
        }
        self.focus_handles.truncate(len);
        while self.trigger_bounds.len() < len {
            self.trigger_bounds.push(Rc::new(Cell::new(None)));
        }
        self.trigger_bounds.truncate(len);
    }
}

fn activate_menubar_item(
    bar_state: &Entity<CdkMenuBarState>,
    stack: &MenuStack,
    ix: usize,
    item_id: ElementId,
    window: &mut Window,
    cx: &mut App,
) {
    bar_state.update(cx, |s, cx| {
        s.active_index = Some(ix);
        s.key_manager.set_active_item(Some(ix));
        cx.notify();
    });
    stack.open_root(item_id, None, window, cx);
}

/// Horizontal application menu bar (`Role::MenuBar`) that sets `top_inset` on its [`MenuStack`]
/// so sibling trigger hover switching works while the workspace below stays shielded.
#[derive(IntoElement)]
pub struct CdkMenuBar {
    id: ElementId,
    stack: MenuStack,
    top_inset_override: Option<Pixels>,
    items: Vec<CdkMenuBarItem>,
    style: StyleRefinement,
}

rv_core::impl_debug_non_exhaustive!(CdkMenuBar, id, top_inset_override);

impl Styled for CdkMenuBar {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl CdkMenuBar {
    /// Creates a [`CdkMenuBar`] bound to `id` and `stack`.
    #[must_use]
    pub fn new(id: impl Into<ElementId>, stack: MenuStack) -> Self {
        Self {
            id: id.into(),
            stack,
            top_inset_override: None,
            items: Vec::new(),
            style: StyleRefinement::default(),
        }
    }

    /// Explicitly overrides the mask `top_inset` instead of measuring the bar's bottom edge.
    #[must_use]
    pub fn top_inset(mut self, top_inset: Pixels) -> Self {
        self.top_inset_override = Some(top_inset.max(px(0.)));
        self
    }

    /// Appends a top-level [`CdkMenuBarItem`] trigger.
    #[must_use]
    pub fn item(mut self, item: CdkMenuBarItem) -> Self {
        self.items.push(item);
        self
    }
}

impl RenderOnce for CdkMenuBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let stack = self.stack.clone();
        let state_id = ElementId::from(format!("cdk-menubar:{}", id_hash(&self.id)));
        let bar_state = window.use_keyed_state(state_id, cx, |_, _| CdkMenuBarState::new());
        let item_count = self.items.len();
        let dir = Direction::global(cx);
        bar_state.update(cx, |s, cx| s.sync_len(item_count, dir, cx));
        if !stack.is_open() && bar_state.read(cx).active_index.is_some() {
            bar_state.update(cx, |s, _| s.active_index = None);
        }

        let bar_bounds_slot = Rc::clone(&bar_state.read(cx).bar_bounds);
        stack.set_top_inset(
            self.top_inset_override
                .or_else(|| bar_bounds_slot.get().map(|b| b.bottom()))
                .unwrap_or(px(0.)),
        );

        let nav_items: Vec<ListKeyItem> = self
            .items
            .iter()
            .map(|it| ListKeyItem::new(it.label.clone()).disabled(it.disabled))
            .collect();
        let active_ix = bar_state.read(cx).active_index;
        let handles = bar_state.read(cx).focus_handles.clone();
        let trigger_slots = bar_state.read(cx).trigger_bounds.clone();
        let item_ids: Vec<ElementId> = self.items.iter().map(|i| i.id.clone()).collect();

        let step_handler: MenuBarStepHandler = {
            let (bar_state, stack, nav_items, item_ids) = (
                bar_state.clone(),
                stack.clone(),
                nav_items.clone(),
                item_ids.clone(),
            );
            Rc::new(move |delta: isize, window: &mut Window, cx: &mut App| {
                let next = bar_state.update(cx, |s, _| {
                    s.key_manager.set_active_item(s.active_index);
                    if delta >= 0 {
                        s.key_manager.set_next_item_active(&nav_items)
                    } else {
                        s.key_manager.set_previous_item_active(&nav_items)
                    }
                });
                if let Some(ix) = next
                    && let Some(id) = item_ids.get(ix).cloned()
                {
                    activate_menubar_item(&bar_state, &stack, ix, id, window, cx);
                }
            })
        };
        stack.set_menubar_step_handler(Some(Rc::clone(&step_handler)));

        let mut bar = div()
            .id(self.id.clone())
            .role(Role::MenuBar)
            .flex()
            .flex_row()
            .on_key_down({
                let (bar_state, nav_items, stack, handles) =
                    (bar_state.clone(), nav_items, stack.clone(), handles.clone());
                move |event, window, cx| {
                    if event.keystroke.key.as_str() == "escape" && stack.is_open() {
                        cx.stop_propagation();
                        stack.close_all(MenuCloseReason::Escape, window, cx);
                        return;
                    }
                    let outcome = bar_state.update(cx, |s, cx| {
                        let out = s.key_manager.on_keydown_in_window(
                            &event.keystroke,
                            &nav_items,
                            window,
                            cx,
                        );
                        if out.is_handled() {
                            cx.notify();
                        }
                        out
                    });
                    if matches!(outcome, KeyManagerOutcome::Consumed)
                        && let Some(ix) = bar_state.read(cx).key_manager.active_item_index()
                    {
                        cx.stop_propagation();
                        if let Some(fh) = handles.get(ix) {
                            fh.focus(window, cx);
                        }
                        if stack.is_open()
                            && let Some(id) = item_ids.get(ix).cloned()
                        {
                            activate_menubar_item(&bar_state, &stack, ix, id, window, cx);
                        } else {
                            window.refresh();
                        }
                    } else if let KeyManagerOutcome::Activated(ix) = outcome
                        && let Some(id) = item_ids.get(ix).cloned()
                    {
                        cx.stop_propagation();
                        activate_menubar_item(&bar_state, &stack, ix, id, window, cx);
                    }
                }
            });

        let mut active_menu: Option<CdkMenu> = None;
        for (ix, item) in self.items.into_iter().enumerate() {
            let item_id = item.id.clone();
            let is_open = active_ix == Some(ix) && stack.is_root_open(&item_id);
            let slot = Rc::clone(&trigger_slots[ix]);
            if is_open && let (Some(builder), Some(tb)) = (item.menu_builder.clone(), slot.get()) {
                let sh = Rc::clone(&step_handler);
                active_menu = Some(
                    builder(&stack, window, cx)
                        .depth(0)
                        .stack(stack.clone())
                        .anchor_to_trigger(tb, Placement::Bottom, Align::Start, px(0.))
                        .on_menubar_step(move |d, w, c| sh(d, w, c)),
                );
            }
            let mut trig = div()
                .id(item_id.clone())
                .role(Role::MenuItem)
                .aria_expanded(is_open)
                .aria_selected(is_open)
                .child(item.label);
            if !item.disabled {
                let (bs_c, st_c, id_c) = (bar_state.clone(), stack.clone(), item_id.clone());
                let (bs_h, st_h, id_h) = (bar_state.clone(), stack.clone(), item_id);
                trig = trig
                    .on_click(move |_, w, cx| {
                        if st_c.is_root_open(&id_c) {
                            bs_c.update(cx, |s, cx| {
                                s.active_index = None;
                                cx.notify();
                            });
                            st_c.close_all(MenuCloseReason::Programmatic, w, cx);
                        } else {
                            activate_menubar_item(&bs_c, &st_c, ix, id_c.clone(), w, cx);
                        }
                    })
                    .on_hover(move |hovered, w, cx| {
                        if *hovered && st_h.is_open() && !st_h.is_root_open(&id_h) {
                            activate_menubar_item(&bs_h, &st_h, ix, id_h.clone(), w, cx);
                        }
                    });
            }
            trig.style().refine(&item.style);
            let observed_trig = trig
                .test_support()
                .track_focus(&handles[ix])
                .a11y_disabled(item.disabled);
            bar = bar.child(BoundsObserver::track(slot).child(observed_trig));
        }

        bar.style().refine(&self.style);
        let stk_b = stack.clone();
        let observed = BoundsObserver::track(bar_bounds_slot)
            .on_bounds(move |bounds, _, _| stk_b.set_top_inset(bounds.bottom()))
            .child(bar.test_support());
        let mut root = div().child(observed);
        if let Some(menu) = active_menu {
            root = root.child(menu);
        }
        root
    }
}
