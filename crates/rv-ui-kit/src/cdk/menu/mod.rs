//! Headless CDK cascading menus, context menus, triggers, and menu bars.
//!
//! - Root menu (`depth == 0`) mounts an in-window [`ElementPortal`] with
//!   [`OverlayBackdropMode::Transparent`] + [`ScrollStrategy::Block`] at [`POPUP_PRIORITY`],
//!   **before** the `.extend_beyond_window(true)` menu panel portal at [`POPUP_PRIORITY`].
//!   Outside clicks call [`MenuStack::close_all`] and swallow the click (zero click-through).
//! - Nested submenus (`depth > 0`) share [`MenuStack`], mount at `POPUP_PRIORITY + depth`, and
//!   mount **zero** duplicate full-screen masks.
//! - [`CdkMenuBar`] sets `top_inset` so sibling trigger hover-switching works while the
//!   workspace below stays blocked. Reuses [`SafePolygon`](crate::interaction::SafePolygon), [`ListKeyManager`], and [`Direction`].

pub mod bar;
pub mod items;
pub mod stack;

pub use bar::{CdkContextMenuTrigger, CdkMenuBar, CdkMenuBarItem, CdkMenuTrigger};
pub use items::{CdkMenuEntry, CdkMenuGroup, CdkMenuItem, CdkMenuItemCheckbox, CdkMenuItemRadio};
pub use stack::{
    MenuBarStepHandler, MenuCheckboxHandler, MenuCloseHandler, MenuCloseReason, MenuSelectHandler,
    MenuStack, MenuStackEntry,
};

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use gpui_kit::base::{Align, POPUP_PRIORITY, Placement};
use gpui_kit::{
    Anchor, AnyElement, App, Bounds, ElementId, Entity, FocusHandle, InteractiveElement,
    IntoElement, ParentElement, Pixels, Point, Refineable as _, RenderOnce, Role,
    StatefulInteractiveElement, StyleRefinement, Styled, TestSupportExt, Window, div, px,
};

use crate::cdk::a11y::{KeyManagerOutcome, ListKeyItem, ListKeyManager};
use crate::cdk::bidi::Direction;
use crate::cdk::observers::BoundsObserver;
use crate::cdk::overlay::{
    ConnectedPositionStrategy, OverlayBackdrop, OverlayBackdropMode, OverlayId, OverlayKind,
    OverlayRegistry, PointPositionStrategy, ScrollStrategy,
};
use crate::cdk::portal::ElementPortal;
use crate::interaction::SafePolygonVerdict;
use crate::motion;

use items::{FlattenedKind, FlattenedMenu};

const DEFAULT_SUBMENU_OFFSET: Pixels = px(2.);
const DEFAULT_MENU_MARGIN: Pixels = px(8.);

static NEXT_MENU_OVERLAY_ID: AtomicU64 = AtomicU64::new(20_000);

fn next_menu_overlay_id() -> OverlayId {
    NEXT_MENU_OVERLAY_ID.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn id_hash(id: &ElementId) -> u64 {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

/// Builder returning a nested [`CdkMenu`] when a submenu opens.
pub type SubmenuBuilderFn = Rc<dyn Fn(usize, &MenuStack, &mut Window, &mut App) -> CdkMenu>;

/// Callback building a root [`CdkMenu`] for a trigger or menu bar item.
pub type TriggerMenuBuilder = Rc<dyn Fn(&MenuStack, &mut Window, &mut App) -> CdkMenu>;

/// Positioning mode for a floating [`CdkMenu`].
#[derive(Clone, Debug)]
pub enum MenuAnchor {
    Connected {
        trigger_bounds: Bounds<Pixels>,
        placement: Placement,
        align: Align,
        offset: Pixels,
    },
    Point {
        position: Point<Pixels>,
        anchor: Anchor,
    },
    Inline,
}

struct CdkMenuPanelState {
    focus_handle: FocusHandle,
    key_manager: ListKeyManager,
    open_submenu_ix: Option<usize>,
    panel_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    row_slots: Vec<Rc<Cell<Option<Bounds<Pixels>>>>>,
    hover_intent_seq: u64,
}

impl CdkMenuPanelState {
    fn new(cx: &mut App) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_stop(false),
            key_manager: ListKeyManager::new()
                .with_wrap(true)
                .with_vertical_orientation()
                .with_typeahead(true),
            open_submenu_ix: None,
            panel_bounds: Rc::new(Cell::new(None)),
            row_slots: Vec::new(),
            hover_intent_seq: 0,
        }
    }

    fn ensure_row_slots(&mut self, count: usize) -> Vec<Rc<Cell<Option<Bounds<Pixels>>>>> {
        while self.row_slots.len() < count {
            self.row_slots.push(Rc::new(Cell::new(None)));
        }
        self.row_slots[..count].to_vec()
    }
}

/// Floating cascading menu (`Role::Menu`) rendered inside priority-ordered [`ElementPortal`].
#[derive(IntoElement)]
pub struct CdkMenu {
    id: ElementId,
    depth: usize,
    stack: MenuStack,
    anchor: MenuAnchor,
    margin: Pixels,
    entries: Vec<CdkMenuEntry>,
    children: Vec<AnyElement>,
    on_close: Option<MenuCloseHandler>,
    on_menubar_step: Option<MenuBarStepHandler>,
    style: StyleRefinement,
}

rv_core::impl_debug_non_exhaustive!(CdkMenu, id, depth, anchor);

impl Styled for CdkMenu {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for CdkMenu {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl CdkMenu {
    /// Creates a root (`depth == 0`) floating [`CdkMenu`].
    #[must_use]
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            depth: 0,
            stack: MenuStack::new(),
            anchor: MenuAnchor::Inline,
            margin: DEFAULT_MENU_MARGIN,
            entries: Vec::new(),
            children: Vec::new(),
            on_close: None,
            on_menubar_step: None,
            style: StyleRefinement::default(),
        }
    }

    #[must_use]
    pub fn depth(mut self, depth: usize) -> Self {
        self.depth = depth;
        self
    }

    #[must_use]
    pub fn stack(mut self, stack: MenuStack) -> Self {
        self.stack = stack;
        self
    }

    #[must_use]
    pub fn anchor(mut self, anchor: MenuAnchor) -> Self {
        self.anchor = anchor;
        self
    }

    #[must_use]
    pub fn margin(mut self, margin: Pixels) -> Self {
        self.margin = margin.max(px(0.));
        self
    }

    #[must_use]
    pub fn entry(mut self, entry: impl Into<CdkMenuEntry>) -> Self {
        self.entries.push(entry.into());
        self
    }

    #[must_use]
    pub fn entries(mut self, entries: impl IntoIterator<Item = CdkMenuEntry>) -> Self {
        self.entries.extend(entries);
        self
    }

    #[must_use]
    pub fn on_close(
        mut self,
        handler: impl Fn(MenuCloseReason, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    #[must_use]
    pub fn on_menubar_step(
        mut self,
        handler: impl Fn(isize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_menubar_step = Some(Rc::new(handler));
        self
    }

    #[must_use]
    pub fn anchor_to_trigger(
        mut self,
        trigger_bounds: Bounds<Pixels>,
        placement: Placement,
        align: Align,
        offset: Pixels,
    ) -> Self {
        self.anchor = MenuAnchor::Connected {
            trigger_bounds,
            placement,
            align,
            offset,
        };
        self
    }

    #[must_use]
    pub fn anchor_at_point(mut self, position: Point<Pixels>, anchor: Anchor) -> Self {
        self.anchor = MenuAnchor::Point { position, anchor };
        self
    }
}

struct HoverIntentParams {
    state: Entity<CdkMenuPanelState>,
    stack: MenuStack,
    nav_ix: usize,
    seq: u64,
    depth: usize,
    row_bounds: Option<Bounds<Pixels>>,
    submenu_side: Placement,
}

fn schedule_hover_intent(params: HoverIntentParams, window: &mut Window, cx: &mut App) {
    let delay = motion::dur_menu_hover_intent();
    window
        .spawn(cx, async move |aw| {
            aw.background_executor().timer(delay).await;
            let _ = aw.update(|w, cx| {
                if params.state.read(cx).hover_intent_seq != params.seq {
                    return;
                }
                params.state.update(cx, |s, cx| {
                    s.open_submenu_ix = Some(params.nav_ix);
                    cx.notify();
                });
                if let (Some(tb), Some(sb)) = (
                    params.row_bounds,
                    params.stack.panel_bounds(params.depth + 1),
                ) {
                    params.stack.arm_safe_polygon(tb, sb, params.submenu_side);
                }
                w.refresh();
            });
        })
        .detach();
}

fn attach_menu_panel_keydown(
    panel: gpui_kit::Stateful<gpui_kit::Div>,
    depth: usize,
    stack: MenuStack,
    state: Entity<CdkMenuPanelState>,
    nav_items: Vec<ListKeyItem>,
    actions: Vec<Option<MenuSelectHandler>>,
    submenu_builders: Vec<Option<SubmenuBuilderFn>>,
    menubar_step: Option<MenuBarStepHandler>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    panel.on_key_down(move |event, window, cx| {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            cx.stop_propagation();
            stack.close_deepest(MenuCloseReason::Escape, window, cx);
            return;
        }
        if let Some(step) = Direction::global(cx).horizontal_step(key) {
            if step == 1 {
                if let Some(ix) = state.read(cx).key_manager.active_item_index()
                    && submenu_builders.get(ix).is_some_and(Option::is_some)
                {
                    cx.stop_propagation();
                    state.update(cx, |s, cx| {
                        s.open_submenu_ix = Some(ix);
                        cx.notify();
                    });
                    window.refresh();
                    return;
                }
                if depth == 0
                    && let Some(ref bar_step) = menubar_step
                {
                    cx.stop_propagation();
                    bar_step(1, window, cx);
                    return;
                }
            } else if step == -1 {
                if depth > 0 {
                    cx.stop_propagation();
                    stack.close_deepest(MenuCloseReason::ParentClosed, window, cx);
                    return;
                }
                if let Some(ref bar_step) = menubar_step {
                    cx.stop_propagation();
                    bar_step(-1, window, cx);
                    return;
                }
            }
        }
        let outcome = state.update(cx, |s, cx| {
            let out = s
                .key_manager
                .on_keydown_in_window(&event.keystroke, &nav_items, window, cx);
            if out.is_handled() {
                cx.notify();
            }
            out
        });
        match outcome {
            KeyManagerOutcome::Activated(_) | KeyManagerOutcome::Consumed => {
                cx.stop_propagation();
                window.refresh();
            }
            KeyManagerOutcome::NotHandled => {
                if (key == "enter" || key == "space")
                    && !event.keystroke.modifiers.modified()
                    && let Some(ix) = state.read(cx).key_manager.active_item_index()
                {
                    cx.stop_propagation();
                    if submenu_builders.get(ix).is_some_and(Option::is_some) {
                        state.update(cx, |s, cx| {
                            s.open_submenu_ix = Some(ix);
                            cx.notify();
                        });
                        window.refresh();
                    } else {
                        if let Some(Some(action)) = actions.get(ix) {
                            action(window, cx);
                        }
                        stack.close_all(MenuCloseReason::ItemActivated, window, cx);
                    }
                }
            }
        }
    })
}

fn position_menu_panel(
    anchor: MenuAnchor,
    margin: Pixels,
    observed: impl IntoElement,
    window: &Window,
    cx: &App,
) -> AnyElement {
    match anchor {
        MenuAnchor::Connected {
            trigger_bounds,
            placement,
            align,
            offset,
        } => ConnectedPositionStrategy::new(trigger_bounds)
            .placement(placement)
            .align(align)
            .offset(offset)
            .margin(margin)
            .use_beyond_window(true)
            .occlude(true)
            .build(observed, window),
        MenuAnchor::Point { position, anchor } => PointPositionStrategy::at(position)
            .anchor(anchor)
            .margin(margin)
            .use_beyond_window(true)
            .occlude(true)
            .build(observed, window, cx),
        MenuAnchor::Inline => observed.into_any_element(),
    }
}

impl RenderOnce for CdkMenu {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (depth, stack) = (self.depth, self.stack.clone());
        let key = ElementId::from(format!(
            "cdk-menu:{}:{depth}:{}",
            id_hash(&self.id),
            stack.epoch()
        ));
        let state = window.use_keyed_state(key, cx, |_, cx| CdkMenuPanelState::new(cx));
        let overlay_id = next_menu_overlay_id();
        let (panel_focus, panel_bounds_slot, open_submenu_ix) = {
            let r = state.read(cx);
            (
                r.focus_handle.clone(),
                Rc::clone(&r.panel_bounds),
                r.open_submenu_ix,
            )
        };
        let trigger_bounds = match self.anchor {
            MenuAnchor::Connected { trigger_bounds, .. } => Some(trigger_bounds),
            _ => None,
        };
        let kind = if matches!(self.anchor, MenuAnchor::Point { .. }) {
            OverlayKind::ContextMenu
        } else {
            OverlayKind::PopupMenu
        };
        stack.push(
            MenuStackEntry {
                depth,
                overlay_id,
                trigger_bounds,
                panel_bounds: panel_bounds_slot.get(),
                focus_handle: Some(panel_focus.clone()),
                on_close: self.on_close.take(),
            },
            window,
            cx,
        );
        stack.register_overlay_token(
            depth,
            OverlayRegistry::push_overlay(
                window,
                overlay_id,
                kind,
                None,
                None,
                None,
                Some(panel_focus.downgrade()),
                cx,
            ),
        );
        if depth == 0 && !panel_focus.contains_focused(window, cx) {
            panel_focus.focus(window, cx);
        }

        let mut flat = FlattenedMenu::default();
        flat.collect(std::mem::take(&mut self.entries));
        let active_ix = state.read(cx).key_manager.active_item_index();
        let submenu_side = Direction::global(cx).flip_placement(Placement::Right);
        let row_slots = state.update(cx, |s, _| s.ensure_row_slots(flat.nav_items.len()));

        let mut base = div()
            .id(self.id.clone())
            .role(Role::Menu)
            .flex()
            .flex_col()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation());
        base.interactivity()
            .on_any_mouse_up(|_, _, cx| cx.stop_propagation());
        let mut panel = attach_menu_panel_keydown(
            base,
            depth,
            stack.clone(),
            state.clone(),
            flat.nav_items,
            flat.actions,
            flat.submenu_builders,
            self.on_menubar_step.take(),
        );

        let mut pending_submenu: Option<(SubmenuBuilderFn, Bounds<Pixels>)> = None;
        for entry in flat.entries {
            match entry {
                FlattenedKind::Item {
                    mut item,
                    nav_ix,
                    has_submenu,
                    submenu_builder,
                    on_select,
                } => {
                    let is_expanded = open_submenu_ix == Some(nav_ix);
                    let disabled = item.disabled;
                    let row_slot = Rc::clone(&row_slots[nav_ix]);
                    if is_expanded
                        && let (Some(builder), Some(rb)) = (submenu_builder, row_slot.get())
                    {
                        pending_submenu = Some((builder, rb));
                    }
                    let st_c = state.clone();
                    let activate = (!disabled && has_submenu).then(|| {
                        Rc::new(move |window: &mut Window, cx: &mut App| {
                            if let Some(ref cb) = on_select {
                                cb(window, cx);
                            }
                            st_c.update(cx, |s, cx| {
                                s.key_manager.set_active_item(Some(nav_ix));
                                s.open_submenu_ix = Some(nav_ix);
                                cx.notify();
                            });
                            window.refresh();
                        }) as MenuSelectHandler
                    });
                    if has_submenu {
                        item.on_select = None;
                    }
                    let row_el = item.render_hosted(
                        active_ix == Some(nav_ix),
                        is_expanded,
                        Some(stack.clone()),
                        activate,
                    );
                    let (st_h, stk_h, slot_h) =
                        (state.clone(), stack.clone(), Rc::clone(&row_slot));
                    panel = panel.child(
                        BoundsObserver::track(row_slot).child(
                            div()
                                .id(("cdk-menu-row-wrap", nav_ix as u64))
                                .on_hover(move |hovered, window, cx| {
                                    if !*hovered || disabled {
                                        if !*hovered && open_submenu_ix == Some(nav_ix) {
                                            stk_h.record_safe_polygon_exit(
                                                window.mouse_position(),
                                                Instant::now(),
                                            );
                                        }
                                        return;
                                    }
                                    if let Some(prev) = st_h.read(cx).open_submenu_ix
                                        && prev != nav_ix
                                        && matches!(
                                            stk_h.evaluate_safe_polygon(
                                                window.mouse_position(),
                                                Instant::now()
                                            ),
                                            Some(
                                                SafePolygonVerdict::KeepOpen { .. }
                                                    | SafePolygonVerdict::LandedInSubmenu
                                            )
                                        )
                                    {
                                        return;
                                    }
                                    let seq = st_h.update(cx, |s, cx| {
                                        s.key_manager.set_active_item(Some(nav_ix));
                                        s.hover_intent_seq = s.hover_intent_seq.wrapping_add(1);
                                        if !has_submenu && s.open_submenu_ix.is_some() {
                                            s.open_submenu_ix = None;
                                            stk_h.close_above(
                                                depth,
                                                MenuCloseReason::ParentClosed,
                                                window,
                                                cx,
                                            );
                                        }
                                        cx.notify();
                                        s.hover_intent_seq
                                    });
                                    window.refresh();
                                    if has_submenu && st_h.read(cx).open_submenu_ix != Some(nav_ix)
                                    {
                                        schedule_hover_intent(
                                            HoverIntentParams {
                                                state: st_h.clone(),
                                                stack: stk_h.clone(),
                                                nav_ix,
                                                seq,
                                                depth,
                                                row_bounds: slot_h.get(),
                                                submenu_side,
                                            },
                                            window,
                                            cx,
                                        );
                                    }
                                })
                                .child(row_el),
                        ),
                    );
                }
                FlattenedKind::Checkbox(item, nav_ix) => {
                    panel = panel
                        .child(item.render_hosted(active_ix == Some(nav_ix), Some(stack.clone())))
                }
                FlattenedKind::Radio(item, nav_ix) => {
                    panel = panel
                        .child(item.render_hosted(active_ix == Some(nav_ix), Some(stack.clone())))
                }
                FlattenedKind::GroupHeader(gid, label) => {
                    let mut hdr = div().id(gid).role(Role::Group);
                    if let Some(label) = label {
                        hdr = hdr.child(label);
                    }
                    panel = panel.child(hdr.test_support());
                }
                FlattenedKind::Separator => {}
            }
        }
        panel = panel.children(self.children.drain(..));
        panel.style().refine(&self.style);
        let observed_panel_focus = panel.test_support().track_focus(&panel_focus);

        let stk_b = stack.clone();
        let observed = BoundsObserver::track(panel_bounds_slot)
            .on_bounds(move |b, _, _| stk_b.update_panel_bounds(depth, b))
            .child(observed_panel_focus);
        let positioned = position_menu_panel(self.anchor, self.margin, observed, window, cx);
        let panel_portal = ElementPortal::new(positioned)
            .priority(POPUP_PRIORITY + depth)
            .extend_beyond_window(true)
            .overlay_scope(Some(overlay_id), false);

        let mut layers = div();
        // Root menu (depth == 0) mounts ONE Transparent + ScrollStrategy::Block shield inside host
        // window at POPUP_PRIORITY BEFORE the extend_beyond_window panel; depth > 0 mounts ZERO
        // duplicate masks.
        if depth == 0 {
            let stk_m = stack.clone();
            let mask = OverlayBackdrop::new()
                .id("cdk-menu-mask")
                .mode(OverlayBackdropMode::Transparent)
                .top_inset(stack.top_inset())
                .scroll_strategy(ScrollStrategy::Block)
                .dismiss_on_press(true)
                .dismiss_on_any_button(true)
                .on_dismiss(move |window, cx| {
                    stk_m.close_all(MenuCloseReason::OutsideClick, window, cx);
                });
            layers = layers.child(
                ElementPortal::new(mask)
                    .priority(POPUP_PRIORITY)
                    .extend_beyond_window(false)
                    .full_viewport(true),
            );
        }
        layers = layers.child(panel_portal);
        if let Some((builder, rb)) = pending_submenu {
            layers = layers.child(
                builder(depth + 1, &stack, window, cx)
                    .depth(depth + 1)
                    .stack(stack)
                    .anchor_to_trigger(rb, submenu_side, Align::Start, DEFAULT_SUBMENU_OFFSET),
            );
        }
        layers.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext as _, Context, IntoElement, ParentElement, Render, Role, ScrollDelta, Styled,
        TestSupportExt, Window, div, point, px, size,
    };

    use super::*;
    use crate::test_support::open_test_window;

    struct MenuHarness {
        stack: MenuStack,
        bar_stack: MenuStack,
        use_menu_bar: bool,
        checkbox_checked: Rc<Cell<bool>>,
        radio_choice: Rc<Cell<usize>>,
        bg_clicks: Rc<Cell<usize>>,
        bg_hovers: Rc<Cell<usize>>,
        bg_scrolls: Rc<Cell<usize>>,
        item_activations: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Render for MenuHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let (bg_clicks, bg_hovers, bg_scrolls) = (
                Rc::clone(&self.bg_clicks),
                Rc::clone(&self.bg_hovers),
                Rc::clone(&self.bg_scrolls),
            );
            let item_activations = Rc::clone(&self.item_activations);
            let (checkbox_checked, radio_choice) = (
                Rc::clone(&self.checkbox_checked),
                Rc::clone(&self.radio_choice),
            );

            let top_controls: AnyElement = if self.use_menu_bar {
                let (act_file, act_edit) =
                    (Rc::clone(&item_activations), Rc::clone(&item_activations));
                CdkMenuBar::new("test-menubar", self.bar_stack.clone())
                    .top_inset(px(28.))
                    .h(px(28.))
                    .item(
                        CdkMenuBarItem::new("bar-file", "File")
                            .w(px(64.))
                            .h(px(28.))
                            .menu(move |stack, _, _| {
                                let act = Rc::clone(&act_file);
                                CdkMenu::new("bar-file-menu").stack(stack.clone()).entry(
                                    CdkMenuItem::new("file-new", "New Track")
                                        .h(px(24.))
                                        .on_select(move |_, _| act.borrow_mut().push("new")),
                                )
                            }),
                    )
                    .item(
                        CdkMenuBarItem::new("bar-edit", "Edit")
                            .w(px(64.))
                            .h(px(28.))
                            .menu(move |stack, _, _| {
                                let act = Rc::clone(&act_edit);
                                CdkMenu::new("bar-edit-menu").stack(stack.clone()).entry(
                                    CdkMenuItem::new("edit-copy", "Copy")
                                        .h(px(24.))
                                        .on_select(move |_, _| act.borrow_mut().push("copy")),
                                )
                            }),
                    )
                    .into_any_element()
            } else {
                let (act_menu, chk_flag, rad_flag) = (
                    Rc::clone(&item_activations),
                    Rc::clone(&checkbox_checked),
                    Rc::clone(&radio_choice),
                );
                CdkMenuTrigger::new("root-menu-trigger", self.stack.clone())
                    .w(px(100.))
                    .h(px(28.))
                    .menu(move |stack, _, _| {
                        let (act_a, act_s, chk_i, rad_i) = (
                            Rc::clone(&act_menu),
                            Rc::clone(&act_menu),
                            Rc::clone(&chk_flag),
                            Rc::clone(&rad_flag),
                        );
                        CdkMenu::new("root-menu")
                            .stack(stack.clone())
                            .w(px(160.))
                            .entry(
                                CdkMenuItem::new("item-alpha", "Alpha")
                                    .h(px(24.))
                                    .on_select(move |_, _| act_a.borrow_mut().push("alpha")),
                            )
                            .entry(
                                CdkMenuItem::new("item-disabled", "Disabled")
                                    .h(px(24.))
                                    .disabled(true)
                                    .on_select(move |_, _| {}),
                            )
                            .entry(
                                CdkMenuItem::new("item-more", "More")
                                    .h(px(24.))
                                    .submenu_entries("submenu-l1", move || {
                                        let act_l = Rc::clone(&act_s);
                                        vec![CdkMenuEntry::Item(
                                            CdkMenuItem::new("sub-leaf", "Deep Leaf")
                                                .h(px(24.))
                                                .on_select(move |_, _| {
                                                    act_l.borrow_mut().push("deep-leaf")
                                                }),
                                        )]
                                    }),
                            )
                            .entry(
                                CdkMenuGroup::new("toggles-group")
                                    .entry(
                                        CdkMenuItemCheckbox::new(
                                            "item-chk",
                                            "Show Waveform",
                                            chk_i.get(),
                                        )
                                        .h(px(24.))
                                        .on_toggle(move |next, _, _| chk_i.set(next)),
                                    )
                                    .entry(
                                        CdkMenuItemRadio::new(
                                            "item-rad-1",
                                            "Mono Mode",
                                            rad_i.get() == 1,
                                        )
                                        .h(px(24.))
                                        .on_select(move |_, _| rad_i.set(1)),
                                    ),
                            )
                    })
                    .child("Open Menu")
                    .into_any_element()
            };

            let act_ctx = Rc::clone(&self.item_activations);
            let ctx_zone = CdkContextMenuTrigger::new("ctx-trigger", self.stack.clone())
                .w(px(140.))
                .h(px(40.))
                .menu(move |stack, _, _| {
                    let act = Rc::clone(&act_ctx);
                    CdkMenu::new("ctx-menu").stack(stack.clone()).entry(
                        CdkMenuItem::new("ctx-inspect", "Inspect")
                            .h(px(24.))
                            .on_select(move |_, _| act.borrow_mut().push("inspect")),
                    )
                })
                .child("Right Click Me");

            let ws_btn = div()
                .id("ws-button")
                .mt(px(80.))
                .w(px(140.))
                .h(px(40.))
                .on_hover(move |hovered, _, _| {
                    if *hovered {
                        bg_hovers.set(bg_hovers.get() + 1);
                    }
                })
                .on_click(move |_, _, _| bg_clicks.set(bg_clicks.get() + 1))
                .test_support();
            let ws_scroll = div()
                .id("ws-scroll")
                .w_full()
                .flex_1()
                .on_scroll(move |_, _, _| bg_scrolls.set(bg_scrolls.get() + 1))
                .child(ws_btn)
                .child(ctx_zone)
                .test_support();

            div()
                .id("menu-harness-root")
                .size_full()
                .flex()
                .flex_col()
                .child(top_controls)
                .child(ws_scroll)
        }
    }

    fn spawn_menu_harness(
        cx: &mut gpui_kit::TestAppContext,
    ) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<MenuHarness>) {
        cx.update(gpui_kit::init);
        open_test_window(cx, Some(size(px(480.), px(360.))), |_, cx| {
            cx.new(|_| MenuHarness {
                stack: MenuStack::new(),
                bar_stack: MenuStack::new(),
                use_menu_bar: false,
                checkbox_checked: Rc::new(Cell::new(false)),
                radio_choice: Rc::new(Cell::new(0)),
                bg_clicks: Rc::new(Cell::new(0)),
                bg_hovers: Rc::new(Cell::new(0)),
                bg_scrolls: Rc::new(Cell::new(0)),
                item_activations: Rc::new(RefCell::new(Vec::new())),
            })
        })
    }

    #[gpui_kit::test]
    async fn root_transparent_mask_closes_menu_and_swallows_outside_click_and_scroll(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (handle, view) = spawn_menu_harness(cx);
        let (stack, bg_clicks, bg_hovers, bg_scrolls) = view.update(cx, |this, _| {
            (
                this.stack.clone(),
                Rc::clone(&this.bg_clicks),
                Rc::clone(&this.bg_hovers),
                Rc::clone(&this.bg_scrolls),
            )
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("root-menu-trigger", cx);
            window.render_frame(cx);
            assert!(stack.is_open());
            assert_eq!(window.find_all("cdk-menu-mask").len(), 1);
            window.hover("ws-button", cx);
            window.scroll("ws-scroll", ScrollDelta::Lines(point(0.0, -3.0)), cx);
            window.render_frame(cx);
            assert_eq!(
                bg_hovers.get(),
                0,
                "open mask must occlude hover over workspace button"
            );
            assert_eq!(
                bg_scrolls.get(),
                0,
                "open mask must block scroll over workspace"
            );
            window.click("ws-button", cx);
            window.render_frame(cx);
        })
        .unwrap();

        assert!(!stack.is_open());
        assert_eq!(
            bg_clicks.get(),
            0,
            "outside click must be swallowed by transparent mask"
        );

        cx.update_window(handle, |_, window, cx| {
            window.click("ws-button", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(bg_clicks.get(), 1);
    }

    #[gpui_kit::test]
    async fn nested_submenu_stack_mounts_zero_duplicate_mask_and_closes_together(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (handle, view) = spawn_menu_harness(cx);
        let (stack, checkbox_checked, radio_choice, item_activations) =
            view.update(cx, |this, _| {
                (
                    this.stack.clone(),
                    Rc::clone(&this.checkbox_checked),
                    Rc::clone(&this.radio_choice),
                    Rc::clone(&this.item_activations),
                )
            });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("root-menu-trigger", cx);
            window.render_frame(cx);
            assert_eq!(window.find("root-menu").role(), Some(Role::Menu));
            assert_eq!(window.find("item-alpha").role(), Some(Role::MenuItem));
            assert_eq!(window.find("item-chk").role(), Some(Role::MenuItemCheckBox));
            assert_eq!(window.find("item-chk").checked(), Some(false));
            assert_eq!(window.find("item-rad-1").role(), Some(Role::MenuItemRadio));

            window.click("item-more", cx);
            window.render_frame(cx);
            assert_eq!(stack.depth(), 2);
            assert_eq!(
                window.find_all("cdk-menu-mask").len(),
                1,
                "submenu depth > 0 must mount zero duplicate mask"
            );
            assert!(window.try_find("sub-leaf").is_some());

            window.click("sub-leaf", cx);
            window.render_frame(cx);
        })
        .unwrap();

        assert!(!stack.is_open());
        assert_eq!(stack.depth(), 0);
        assert_eq!(*item_activations.borrow(), vec!["deep-leaf"]);

        cx.update_window(handle, |_, window, cx| {
            window.right_click("ctx-trigger", cx);
            window.render_frame(cx);
            assert!(stack.is_open());
            assert_eq!(window.find_all("cdk-menu-mask").len(), 1);
            window.press("down", cx);
            window.press("enter", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert!(!stack.is_open());
        assert_eq!(*item_activations.borrow(), vec!["deep-leaf", "inspect"]);

        cx.update_window(handle, |_, window, cx| {
            window.click("root-menu-trigger", cx);
            window.render_frame(cx);
            window.click("item-chk", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert!(checkbox_checked.get());
        cx.update_window(handle, |_, window, cx| {
            window.click("root-menu-trigger", cx);
            window.render_frame(cx);
            window.click("item-rad-1", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(radio_choice.get(), 1);
    }

    #[gpui_kit::test]
    async fn menubar_top_inset_allows_sibling_hover_switching_while_blocking_workspace_below(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (handle, view) = spawn_menu_harness(cx);
        view.update(cx, |this, cx| {
            this.use_menu_bar = true;
            cx.notify();
        });
        let (bar_stack, bg_clicks, bg_hovers, bg_scrolls, item_activations) =
            view.update(cx, |this, _| {
                (
                    this.bar_stack.clone(),
                    Rc::clone(&this.bg_clicks),
                    Rc::clone(&this.bg_hovers),
                    Rc::clone(&this.bg_scrolls),
                    Rc::clone(&this.item_activations),
                )
            });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("test-menubar").role(), Some(Role::MenuBar));

            window.click("bar-file", cx);
            window.render_frame(cx);
            assert!(bar_stack.is_open());
            assert_eq!(bar_stack.top_inset(), px(28.));
            assert!(window.try_find("bar-file-menu").is_some());
            assert_eq!(window.find("cdk-menu-mask").bounds().top(), px(28.));

            window.hover("ws-button", cx);
            window.scroll("ws-scroll", ScrollDelta::Lines(point(0.0, -3.0)), cx);
            window.render_frame(cx);
            assert_eq!(bg_hovers.get(), 0);
            assert_eq!(bg_scrolls.get(), 0);

            window.hover("bar-edit", cx);
            window.render_frame(cx);
            assert!(bar_stack.is_open());
            assert!(window.try_find("bar-file-menu").is_none());
            assert!(window.try_find("bar-edit-menu").is_some());

            window.click("ws-button", cx);
            window.render_frame(cx);
        })
        .unwrap();

        assert!(!bar_stack.is_open());
        assert_eq!(bg_clicks.get(), 0);
        assert!(item_activations.borrow().is_empty());
    }
}
