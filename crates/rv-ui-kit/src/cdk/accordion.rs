//! Headless Angular CDK-style accordion primitives built on `gpui_kit::base::Accordion*`
//! and `cdk::collections::UniqueSelectionDispatcher`.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::base::{
    Accordion as BaseAccordion, AccordionHeader, AccordionItem as BaseAccordionItem,
    AccordionPanel, AccordionTrigger,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, FocusHandle, IntoElement, KeyDownEvent, ParentElement,
    RenderOnce, SharedString, StyleRefinement, Styled, Window,
};

use super::a11y::{KeyManagerOutcome, ListItemMeta, ListKeyManager};
use super::collections::{UniqueSelectionDispatcher, UniqueSelectionToken};

type ToggleCallback = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// Coordinates single- or multi-panel expansion state across [`CdkAccordion`] items,
/// using [`UniqueSelectionDispatcher`] to synchronize single-expansion exclusion.
pub struct AccordionState {
    name: SharedString,
    multi: Rc<RefCell<bool>>,
    expanded: Rc<RefCell<BTreeSet<SharedString>>>,
    item_order: Vec<SharedString>,
    disabled_items: BTreeSet<SharedString>,
    dispatcher: UniqueSelectionDispatcher,
    _token: UniqueSelectionToken,
}

impl std::fmt::Debug for AccordionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccordionState")
            .field("name", &self.name)
            .field("multi", &*self.multi.borrow())
            .field("expanded", &self.expanded.borrow())
            .finish_non_exhaustive()
    }
}

impl AccordionState {
    /// Creates a new accordion state under `name` (`multi == false` enforces single open item).
    pub fn new(name: impl Into<SharedString>, multi: bool) -> Self {
        Self::with_dispatcher(name, multi, UniqueSelectionDispatcher::new())
    }

    /// Creates an accordion state backed by a shared [`UniqueSelectionDispatcher`].
    pub fn with_dispatcher(
        name: impl Into<SharedString>,
        multi: bool,
        dispatcher: UniqueSelectionDispatcher,
    ) -> Self {
        let name: SharedString = name.into();
        let expanded = Rc::new(RefCell::new(BTreeSet::<SharedString>::new()));
        let expanded_weak = Rc::downgrade(&expanded);
        let listen_name = name.clone();
        let multi_flag = Rc::new(RefCell::new(multi));
        let multi_ref = Rc::clone(&multi_flag);
        let token = dispatcher.listen(move |selected_id, group_name| {
            if group_name == listen_name.as_ref()
                && !*multi_ref.borrow()
                && let Some(set) = expanded_weak.upgrade()
            {
                let mut guard = set.borrow_mut();
                guard.retain(|id| id.as_ref() == selected_id);
                guard.insert(SharedString::from(selected_id.to_owned()));
            }
        });
        Self {
            name,
            multi: multi_flag,
            expanded,
            item_order: Vec::new(),
            disabled_items: BTreeSet::new(),
            dispatcher,
            _token: token,
        }
    }

    /// Name used to scope [`UniqueSelectionDispatcher`] notifications.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether multiple items may be expanded simultaneously.
    pub fn is_multi(&self) -> bool {
        *self.multi.borrow()
    }

    /// Switches between single-item and multi-item expansion.
    /// When switching to single mode while several items are open, keeps only the first open item.
    pub fn set_multi(&mut self, multi: bool) {
        if *self.multi.borrow() == multi {
            return;
        }
        *self.multi.borrow_mut() = multi;
        if !multi {
            let first_open = self
                .item_order
                .iter()
                .find(|id| self.expanded.borrow().contains(*id))
                .cloned()
                .or_else(|| self.expanded.borrow().iter().next().cloned());
            let mut guard = self.expanded.borrow_mut();
            guard.clear();
            if let Some(first) = first_open {
                guard.insert(first);
            }
        }
    }

    /// Registers an item ID and its disabled flag for keyboard traversal and `open_all`.
    pub fn register_item(&mut self, item_id: impl Into<SharedString>, disabled: bool) {
        let item_id = item_id.into();
        if !self.item_order.contains(&item_id) {
            self.item_order.push(item_id.clone());
        }
        if disabled {
            self.disabled_items.insert(item_id);
        } else {
            self.disabled_items.remove(&item_id);
        }
    }

    /// Replaces the ordered item list (`open_all` and single-mode fallback respect this order).
    pub fn sync_items(&mut self, items: impl IntoIterator<Item = (SharedString, bool)>) {
        self.item_order.clear();
        self.disabled_items.clear();
        for (id, disabled) in items {
            self.item_order.push(id.clone());
            if disabled {
                self.disabled_items.insert(id);
            }
        }
    }

    /// Shared [`UniqueSelectionDispatcher`] instance.
    pub fn dispatcher(&self) -> &UniqueSelectionDispatcher {
        &self.dispatcher
    }

    /// Returns `true` when `item_id` is currently expanded.
    pub fn is_expanded(&self, item_id: &str) -> bool {
        self.expanded.borrow().contains(item_id)
    }

    /// Returns all currently expanded item IDs.
    pub fn expanded_ids(&self) -> Vec<SharedString> {
        self.expanded.borrow().iter().cloned().collect()
    }

    /// Expands `item_id`. Returns `true` if state changed.
    pub fn open(&mut self, item_id: impl Into<SharedString>) -> bool {
        let item_id = item_id.into();
        if self.disabled_items.contains(&item_id) {
            return false;
        }
        if self.is_expanded(item_id.as_ref()) {
            return false;
        }
        if self.is_multi() {
            self.expanded.borrow_mut().insert(item_id)
        } else {
            self.dispatcher.notify(item_id.as_ref(), self.name.as_ref());
            // Ensure synchronous state even if dispatcher was externally overridden.
            let mut guard = self.expanded.borrow_mut();
            guard.clear();
            guard.insert(item_id);
            true
        }
    }

    /// Collapses `item_id`. Returns `true` if it was expanded.
    pub fn close(&mut self, item_id: &str) -> bool {
        self.expanded.borrow_mut().remove(item_id)
    }

    /// Toggles `item_id` and returns its resulting expanded state.
    pub fn toggle(&mut self, item_id: impl Into<SharedString>) -> bool {
        let item_id = item_id.into();
        if self.disabled_items.contains(&item_id) {
            return self.is_expanded(item_id.as_ref());
        }
        if self.is_expanded(item_id.as_ref()) {
            self.close(item_id.as_ref());
            false
        } else {
            self.open(item_id.clone());
            self.is_expanded(item_id.as_ref())
        }
    }

    /// Sets `item_id` explicitly to `expanded`. Returns `true` if state changed.
    pub fn set_expanded(&mut self, item_id: impl Into<SharedString>, expanded: bool) -> bool {
        let item_id = item_id.into();
        if expanded {
            self.open(item_id)
        } else {
            self.close(item_id.as_ref())
        }
    }

    /// Expands all enabled registered items when `multi == true`.
    pub fn open_all(&mut self) {
        if !self.is_multi() {
            return;
        }
        let mut guard = self.expanded.borrow_mut();
        for id in &self.item_order {
            if !self.disabled_items.contains(id) {
                guard.insert(id.clone());
            }
        }
    }

    /// Collapses all expanded items.
    pub fn close_all(&mut self) {
        self.expanded.borrow_mut().clear();
    }
}

/// One collapsible item inside a [`CdkAccordion`].
pub struct CdkAccordionItem {
    id: SharedString,
    trigger_id: Option<ElementId>,
    header_id: Option<ElementId>,
    panel_id: Option<ElementId>,
    heading_level: usize,
    expanded: Option<bool>,
    disabled: bool,
    keep_mounted: bool,
    focus_handle: Option<FocusHandle>,
    trigger_content: Option<AnyElement>,
    panel_content: Option<AnyElement>,
    on_toggle: Option<ToggleCallback>,
    header_style: StyleRefinement,
    panel_style: StyleRefinement,
    style: StyleRefinement,
}

impl std::fmt::Debug for CdkAccordionItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkAccordionItem")
            .field("id", &self.id)
            .field("expanded", &self.expanded)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl CdkAccordionItem {
    /// Creates an accordion item with a unique `id`.
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            trigger_id: None,
            header_id: None,
            panel_id: None,
            heading_level: 3,
            expanded: None,
            disabled: false,
            keep_mounted: false,
            focus_handle: None,
            trigger_content: None,
            panel_content: None,
            on_toggle: None,
            header_style: StyleRefinement::default(),
            panel_style: StyleRefinement::default(),
            style: StyleRefinement::default(),
        }
    }

    /// Overrides the trigger element ID (defaults to `("<id>-trigger")`).
    pub fn trigger_id(mut self, id: impl Into<ElementId>) -> Self {
        self.trigger_id = Some(id.into());
        self
    }

    /// Sets an optional heading wrapper ID (`Role::Heading`).
    pub fn header_id(mut self, id: impl Into<ElementId>) -> Self {
        self.header_id = Some(id.into());
        self
    }

    /// Sets an optional panel region ID (`Role::Region`).
    pub fn panel_id(mut self, id: impl Into<ElementId>) -> Self {
        self.panel_id = Some(id.into());
        self
    }

    /// Sets heading aria-level when `header_id` is supplied (defaults to `3`).
    pub fn heading_level(mut self, level: usize) -> Self {
        self.heading_level = level.max(1);
        self
    }

    /// Overrides expanded state directly (otherwise read from [`AccordionState`]).
    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = Some(expanded);
        self
    }

    /// Disables user toggling for this item.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Keeps the panel element mounted even while collapsed.
    pub fn keep_mounted(mut self, keep_mounted: bool) -> Self {
        self.keep_mounted = keep_mounted;
        self
    }

    /// Supplies a caller-owned focus handle for the trigger button.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// Sets the headless trigger content element.
    pub fn trigger(mut self, element: impl IntoElement) -> Self {
        self.trigger_content = Some(element.into_any_element());
        self
    }

    /// Sets the headless panel content element.
    pub fn panel(mut self, element: impl IntoElement) -> Self {
        self.panel_content = Some(element.into_any_element());
        self
    }

    /// Callback invoked with the requested next `expanded` state on click or `Enter`/`Space`.
    pub fn on_expanded_change(
        mut self,
        handler: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }

    /// Applies style refinements to the header trigger.
    pub fn header_style(mut self, style: StyleRefinement) -> Self {
        self.header_style.refine(&style);
        self
    }

    /// Applies style refinements to the panel region.
    pub fn panel_style(mut self, style: StyleRefinement) -> Self {
        self.panel_style.refine(&style);
        self
    }

    fn resolved_trigger_id(&self) -> ElementId {
        self.trigger_id
            .clone()
            .unwrap_or_else(|| ElementId::Name(SharedString::from(format!("{}-trigger", self.id))))
    }
}

impl Styled for CdkAccordionItem {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// Headless WAI-ARIA accordion container built on `gpui_kit::base::Accordion*` with
/// [`AccordionState`], [`UniqueSelectionDispatcher`], `Enter`/`Space` toggling, and
/// `Up`/`Down`/`Home`/`End` header focus navigation.
#[derive(IntoElement)]
pub struct CdkAccordion {
    id: ElementId,
    state: Option<Entity<AccordionState>>,
    multi: bool,
    items: Vec<CdkAccordionItem>,
    style: StyleRefinement,
}

impl std::fmt::Debug for CdkAccordion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkAccordion")
            .field("id", &self.id)
            .field("multi", &self.multi)
            .field("items", &self.items.len())
            .finish_non_exhaustive()
    }
}

impl CdkAccordion {
    /// Creates an empty headless [`CdkAccordion`].
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            state: None,
            multi: false,
            items: Vec::new(),
            style: StyleRefinement::default(),
        }
    }

    /// Binds an [`AccordionState`] entity controlling expansion across items.
    pub fn state(mut self, state: Entity<AccordionState>) -> Self {
        self.state = Some(state);
        self
    }

    /// Sets multi-expansion mode when using internal keyed state.
    pub fn multi(mut self, multi: bool) -> Self {
        self.multi = multi;
        self
    }

    /// Appends one [`CdkAccordionItem`].
    pub fn item(mut self, item: CdkAccordionItem) -> Self {
        self.items.push(item);
        self
    }

    /// Appends multiple [`CdkAccordionItem`]s.
    pub fn items(mut self, items: impl IntoIterator<Item = CdkAccordionItem>) -> Self {
        self.items.extend(items);
        self
    }
}

impl Styled for CdkAccordion {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

struct AccordionItemKeyMeta {
    disabled: bool,
    label: SharedString,
}

impl ListItemMeta for AccordionItemKeyMeta {
    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn label(&self) -> Option<&str> {
        Some(self.label.as_ref())
    }
}

impl RenderOnce for CdkAccordion {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state.unwrap_or_else(|| {
            let name = SharedString::from(format!("{:?}", self.id));
            let multi = self.multi;
            window
                .use_keyed_state((self.id.clone(), "cdk-accordion-state"), cx, |_, _| {
                    AccordionState::new(name, multi)
                })
                .clone()
        });

        let synced: Vec<(SharedString, bool)> = self
            .items
            .iter()
            .map(|item| (item.id.clone(), item.disabled))
            .collect();
        state.update(cx, |s, _| {
            s.sync_items(synced);
        });

        let focus_handles: Vec<FocusHandle> = window
            .use_keyed_state((self.id.clone(), "cdk-accordion-focuses"), cx, |_, _| {
                Vec::<FocusHandle>::new()
            })
            .update(cx, |handles, cx| {
                while handles.len() < self.items.len() {
                    handles.push(cx.focus_handle());
                }
                handles.truncate(self.items.len());
                self.items
                    .iter()
                    .enumerate()
                    .map(|(ix, item)| {
                        item.focus_handle
                            .clone()
                            .unwrap_or_else(|| handles[ix].clone())
                    })
                    .collect()
            });

        let key_meta: Vec<AccordionItemKeyMeta> = self
            .items
            .iter()
            .map(|item| AccordionItemKeyMeta {
                disabled: item.disabled,
                label: item.id.clone(),
            })
            .collect();

        let mut root = BaseAccordion::new(self.id.clone());
        let focus_nav = focus_handles.clone();
        let meta_nav = Rc::new(key_meta);
        let meta_nav_cb = Rc::clone(&meta_nav);

        root = root.on_key_down(move |ev: &KeyDownEvent, window, cx| {
            let Some(current) = focus_nav.iter().position(|h| h.is_focused(window)) else {
                return;
            };
            let mut km = ListKeyManager::new()
                .with_vertical_orientation()
                .with_home_and_end(true)
                .with_wrap(true)
                .with_typeahead(false);
            km.update_active_item(Some(current));
            let outcome =
                km.on_keydown_in_window(&ev.keystroke, meta_nav_cb.as_slice(), window, cx);
            if let KeyManagerOutcome::Activated(next) = outcome
                && let Some(handle) = focus_nav.get(next)
            {
                handle.focus(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        });

        for (ix, mut item) in self.items.into_iter().enumerate() {
            let is_expanded = item
                .expanded
                .unwrap_or_else(|| state.read(cx).is_expanded(item.id.as_ref()));
            let disabled = item.disabled;
            let trigger_id = item.resolved_trigger_id();
            let focus = focus_handles[ix].clone();
            let item_id = item.id.clone();
            let state_click = state.clone();
            let on_toggle_click = item.on_toggle.clone();
            let parent_view = window.current_view();

            // `AccordionTrigger` wires GPUI `on_click`, which natively handles both
            // pointer clicks and keyboard `Enter`/`Space` activation on the focused trigger.
            let mut trigger = AccordionTrigger::new(trigger_id)
                .track_focus(&focus)
                .open(is_expanded)
                .disabled(disabled)
                .on_change(move |next_open, _, window, cx| {
                    state_click.update(cx, |s, _| {
                        s.set_expanded(item_id.clone(), next_open);
                    });
                    if let Some(cb) = &on_toggle_click {
                        cb(next_open, window, cx);
                    }
                    cx.notify(parent_view);
                });

            if let Some(content) = item.trigger_content.take() {
                trigger = trigger.child(content);
            }
            trigger.style().refine(&item.header_style);

            let mut header = AccordionHeader::new(trigger).level(item.heading_level);
            if let Some(hid) = item.header_id {
                header = header.id(hid);
            }

            let mut panel = AccordionPanel::new()
                .open(is_expanded)
                .keep_mounted(item.keep_mounted);
            if let Some(pid) = item.panel_id {
                panel = panel.id(pid);
            }
            if let Some(body) = item.panel_content.take() {
                panel = panel.child(body);
            }
            panel.style().refine(&item.panel_style);

            let mut base_item = BaseAccordionItem::new()
                .open(is_expanded)
                .disabled(disabled)
                .header(header)
                .panel(panel);
            base_item.style().refine(&item.style);
            root = root.child(base_item);
        }

        let mut styled_root = root;
        styled_root.style().refine(&self.style);
        styled_root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::TestSupportExt as _;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, Role, TestAppContext, div, px, size};

    #[test]
    fn accordion_state_enforces_single_via_unique_selection_dispatcher_and_multi_mode() {
        let dispatcher = UniqueSelectionDispatcher::new();
        let mut single = AccordionState::with_dispatcher("faq", false, dispatcher.clone());
        single.sync_items([("a".into(), false), ("b".into(), false), ("c".into(), true)]);

        assert!(single.open("a"));
        assert!(single.is_expanded("a"));
        assert!(!single.open("c"));
        assert!(!single.is_expanded("c"));

        // Opening another item via dispatcher collapses `a` automatically.
        dispatcher.notify("b", "faq");
        assert!(!single.is_expanded("a"));
        assert!(single.is_expanded("b"));

        // Different dispatcher group does not disturb `faq`.
        dispatcher.notify("other", "unrelated-accordion");
        assert!(single.is_expanded("b"));

        // Switching to multi allows opening all enabled items.
        single.set_multi(true);
        single.open_all();
        assert!(single.is_expanded("a"));
        assert!(single.is_expanded("b"));
        assert!(!single.is_expanded("c"));

        // Switching back to single collapses extras, retaining the first open item.
        single.set_multi(false);
        assert!(single.is_expanded("a"));
        assert!(!single.is_expanded("b"));
    }

    #[gpui_kit::test]
    fn cdk_accordion_supports_pointer_and_keyboard_toggle_plus_arrow_navigation(
        cx: &mut TestAppContext,
    ) {
        struct AccordionHarness {
            state: Entity<AccordionState>,
        }
        impl Render for AccordionHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                CdkAccordion::new("cdk-acc")
                    .state(self.state.clone())
                    .item(
                        CdkAccordionItem::new("sec-1")
                            .trigger_id("trig-1")
                            .header_id("hdr-1")
                            .panel_id("panel-1")
                            .trigger("Section 1")
                            .panel(div().id("body-1").test_support().child("Content 1")),
                    )
                    .item(
                        CdkAccordionItem::new("sec-2")
                            .trigger_id("trig-2")
                            .disabled(true)
                            .trigger("Section 2 (Disabled)")
                            .panel(div().id("body-2").test_support().child("Content 2")),
                    )
                    .item(
                        CdkAccordionItem::new("sec-3")
                            .trigger_id("trig-3")
                            .panel_id("panel-3")
                            .trigger("Section 3")
                            .panel(div().id("body-3").test_support().child("Content 3")),
                    )
            }
        }

        cx.update(gpui_kit::init);
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(360.), px(320.))), |_, cx| {
                let state = cx.new(|_| AccordionState::new("acc", false));
                cx.new(|_| AccordionHarness { state })
            });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("cdk-acc").role(), Some(Role::Group));
            assert_eq!(window.find("hdr-1").role(), Some(Role::Heading));
            assert_eq!(window.find("trig-1").role(), Some(Role::Button));
            assert_eq!(window.find("trig-1").expanded(), Some(false));
            assert!(window.try_find("body-1").is_none());

            // Click first trigger -> opens panel 1.
            window.click("trig-1", cx);
            window.render_frame(cx);
            assert_eq!(window.find("trig-1").expanded(), Some(true));
            assert_eq!(window.find("panel-1").role(), Some(Role::Region));
            assert!(window.find("body-1").visible());

            // Down arrow skips disabled trig-2 and lands on trig-3; Enter opens sec-3 and closes sec-1.
            window.press("down", cx);
            window.render_frame(cx);
            assert_eq!(window.find("trig-3").focused(), Some(true));

            window.press("enter", cx);
            window.render_frame(cx);
            assert!(entity.read(cx).state.read(cx).is_expanded("sec-3"));
            assert!(!entity.read(cx).state.read(cx).is_expanded("sec-1"));
            assert!(window.try_find("body-1").is_none());
            assert!(window.find("body-3").visible());

            // Space collapses sec-3.
            window.press("space", cx);
            window.render_frame(cx);
            assert!(!entity.read(cx).state.read(cx).is_expanded("sec-3"));
            assert!(window.try_find("body-3").is_none());
        })
        .unwrap();
    }
}
