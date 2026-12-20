//! Headless CDK menu entries: items, checkboxes, radios, groups, and flattened keyboard model.

use std::rc::Rc;

use gpui_kit::base::A11yDisabledExt as _;
use gpui_kit::{
    AnyElement, App, ElementId, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    Refineable as _, RenderOnce, Role, SharedString, StatefulInteractiveElement, StyleRefinement,
    Styled, TestSupportExt, Window, accesskit, div,
};

use crate::cdk::a11y::ListKeyItem;

use super::stack::{MenuCheckboxHandler, MenuCloseReason, MenuSelectHandler, MenuStack};
use super::{CdkMenu, SubmenuBuilderFn};

struct MenuRowParts {
    id: ElementId,
    label: SharedString,
    role: Role,
    disabled: bool,
    selected: bool,
    expanded: Option<bool>,
    toggled: Option<accesskit::Toggled>,
    focus_handle: Option<FocusHandle>,
    children: Vec<AnyElement>,
    style: StyleRefinement,
    on_click: Option<MenuSelectHandler>,
}

fn render_menu_row(parts: MenuRowParts) -> AnyElement {
    let mut row = div()
        .id(parts.id)
        .role(parts.role)
        .aria_selected(parts.selected);
    if let Some(expanded) = parts.expanded {
        row = row.aria_expanded(expanded);
    }
    if let Some(toggled) = parts.toggled {
        row = row.aria_toggled(toggled);
    }
    row = if parts.children.is_empty() {
        row.child(parts.label)
    } else {
        row.children(parts.children)
    };
    if !parts.disabled
        && let Some(handler) = parts.on_click
    {
        row = row.on_click(move |_, window, cx| handler(window, cx));
    }
    row.style().refine(&parts.style);
    let mut observed = row.test_support();
    if let Some(ref handle) = parts.focus_handle {
        observed = observed.track_focus(handle);
    }
    observed.a11y_disabled(parts.disabled).into_any_element()
}

/// Actionable leaf or submenu-hosting menu item (`Role::MenuItem`).
#[derive(IntoElement)]
pub struct CdkMenuItem {
    id: ElementId,
    label: SharedString,
    pub(super) disabled: bool,
    selected: bool,
    pub(super) has_submenu: bool,
    pub(super) submenu_builder: Option<SubmenuBuilderFn>,
    pub(super) on_select: Option<MenuSelectHandler>,
    focus_handle: Option<FocusHandle>,
    children: Vec<AnyElement>,
    style: StyleRefinement,
}

struct ChoiceItemInner {
    id: ElementId,
    label: SharedString,
    checked: bool,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    children: Vec<AnyElement>,
    style: StyleRefinement,
}

impl ChoiceItemInner {
    fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, checked: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked,
            disabled: false,
            focus_handle: None,
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }

    fn render_hosted(
        self,
        role: Role,
        active: bool,
        on_click: Option<MenuSelectHandler>,
    ) -> AnyElement {
        render_menu_row(MenuRowParts {
            id: self.id,
            label: self.label,
            role,
            disabled: self.disabled,
            selected: active,
            expanded: None,
            toggled: Some(if self.checked {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            }),
            focus_handle: self.focus_handle,
            children: self.children,
            style: self.style,
            on_click,
        })
    }
}

/// Toggleable checkbox menu item (`Role::MenuItemCheckBox`).
#[derive(IntoElement)]
pub struct CdkMenuItemCheckbox {
    inner: ChoiceItemInner,
    on_toggle: Option<MenuCheckboxHandler>,
}

/// Exclusive radio choice menu item (`Role::MenuItemRadio`).
#[derive(IntoElement)]
pub struct CdkMenuItemRadio {
    inner: ChoiceItemInner,
    on_select: Option<MenuSelectHandler>,
}

/// Semantic menu item group (`Role::Group`).
#[derive(IntoElement)]
pub struct CdkMenuGroup {
    id: ElementId,
    label: Option<SharedString>,
    entries: Vec<CdkMenuEntry>,
    children: Vec<AnyElement>,
    style: StyleRefinement,
}

rv_core::impl_debug_non_exhaustive!(CdkMenuItem, id, label, disabled, selected, has_submenu);
rv_core::impl_debug_non_exhaustive!(CdkMenuItemCheckbox);
rv_core::impl_debug_non_exhaustive!(CdkMenuItemRadio);
rv_core::impl_debug_non_exhaustive!(CdkMenuGroup, id, label);

impl Styled for CdkMenuItem {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Styled for CdkMenuGroup {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Styled for CdkMenuItemCheckbox {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.inner.style
    }
}

impl Styled for CdkMenuItemRadio {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.inner.style
    }
}

impl ParentElement for CdkMenuItem {
    fn extend(&mut self, el: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(el);
    }
}

impl ParentElement for CdkMenuGroup {
    fn extend(&mut self, el: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(el);
    }
}

impl ParentElement for CdkMenuItemCheckbox {
    fn extend(&mut self, el: impl IntoIterator<Item = AnyElement>) {
        self.inner.children.extend(el);
    }
}

impl ParentElement for CdkMenuItemRadio {
    fn extend(&mut self, el: impl IntoIterator<Item = AnyElement>) {
        self.inner.children.extend(el);
    }
}

impl CdkMenuItem {
    /// Creates a menu item with stable `id` and accessible `label`.
    #[must_use]
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            disabled: false,
            selected: false,
            has_submenu: false,
            submenu_builder: None,
            on_select: None,
            focus_handle: None,
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }

    /// Marks this item disabled.
    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Marks this item selected.
    #[must_use]
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Marks whether this item hosts a submenu.
    #[must_use]
    pub fn has_submenu(mut self, has_submenu: bool) -> Self {
        self.has_submenu = has_submenu;
        self
    }

    /// Tracks an explicit focus handle after `.test_support()`.
    #[must_use]
    pub fn focus_handle(mut self, handle: FocusHandle) -> Self {
        self.focus_handle = Some(handle);
        self
    }

    /// Registers the selection callback invoked on click or `Enter`/`Space`.
    #[must_use]
    pub fn on_select(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }

    /// Attaches a cascading submenu built dynamically on hover/Right/click.
    #[must_use]
    pub fn submenu(
        mut self,
        builder: impl Fn(usize, &MenuStack, &mut Window, &mut App) -> CdkMenu + 'static,
    ) -> Self {
        self.has_submenu = true;
        self.submenu_builder = Some(Rc::new(builder));
        self
    }

    /// Convenience helper attaching a static list of [`CdkMenuEntry`] submenu items.
    #[must_use]
    pub fn submenu_entries(
        self,
        submenu_id: impl Into<ElementId>,
        build_entries: impl Fn() -> Vec<CdkMenuEntry> + 'static,
    ) -> Self {
        let submenu_id = submenu_id.into();
        self.submenu(move |depth, stack, _, _| {
            CdkMenu::new(submenu_id.clone())
                .depth(depth)
                .stack(stack.clone())
                .entries(build_entries())
        })
    }

    pub(super) fn render_hosted(
        self,
        active: bool,
        expanded: bool,
        stack: Option<MenuStack>,
        host_click: Option<MenuSelectHandler>,
    ) -> AnyElement {
        let has_submenu = self.has_submenu || self.submenu_builder.is_some();
        let on_select = self.on_select;
        let on_click = (!self.disabled).then(|| {
            Rc::new(move |window: &mut Window, cx: &mut App| {
                if let Some(ref cb) = on_select {
                    cb(window, cx);
                }
                if let Some(ref host) = host_click {
                    host(window, cx);
                } else if !has_submenu && let Some(ref stack) = stack {
                    stack.close_all(MenuCloseReason::ItemActivated, window, cx);
                }
            }) as MenuSelectHandler
        });
        render_menu_row(MenuRowParts {
            id: self.id,
            label: self.label,
            role: Role::MenuItem,
            disabled: self.disabled,
            selected: active || self.selected,
            expanded: has_submenu.then_some(expanded),
            toggled: None,
            focus_handle: self.focus_handle,
            children: self.children,
            style: self.style,
            on_click,
        })
    }
}

impl RenderOnce for CdkMenuItem {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let selected = self.selected;
        self.render_hosted(selected, false, None, None)
    }
}

impl CdkMenuItemCheckbox {
    /// Creates a checkbox menu item with stable `id`, `label`, and `checked` state.
    #[must_use]
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, checked: bool) -> Self {
        Self {
            inner: ChoiceItemInner::new(id, label, checked),
            on_toggle: None,
        }
    }

    /// Marks this checkbox item disabled.
    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.inner.disabled = disabled;
        self
    }

    /// Tracks an explicit focus handle after `.test_support()`.
    #[must_use]
    pub fn focus_handle(mut self, handle: FocusHandle) -> Self {
        self.inner.focus_handle = Some(handle);
        self
    }

    /// Registers a toggle callback receiving the next `bool` checked value.
    #[must_use]
    pub fn on_toggle(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }

    pub(super) fn render_hosted(self, active: bool, stack: Option<MenuStack>) -> AnyElement {
        let (next, on_toggle) = (!self.inner.checked, self.on_toggle);
        let on_click = (!self.inner.disabled).then(|| {
            Rc::new(move |window: &mut Window, cx: &mut App| {
                if let Some(ref cb) = on_toggle {
                    cb(next, window, cx);
                }
                if let Some(ref stack) = stack {
                    stack.close_all(MenuCloseReason::ItemActivated, window, cx);
                }
            }) as MenuSelectHandler
        });
        self.inner
            .render_hosted(Role::MenuItemCheckBox, active, on_click)
    }
}

impl RenderOnce for CdkMenuItemCheckbox {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.render_hosted(false, None)
    }
}

impl CdkMenuItemRadio {
    /// Creates a radio menu item with stable `id`, `label`, and selected `checked` state.
    #[must_use]
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, checked: bool) -> Self {
        Self {
            inner: ChoiceItemInner::new(id, label, checked),
            on_select: None,
        }
    }

    /// Marks this radio item disabled.
    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.inner.disabled = disabled;
        self
    }

    /// Tracks an explicit focus handle after `.test_support()`.
    #[must_use]
    pub fn focus_handle(mut self, handle: FocusHandle) -> Self {
        self.inner.focus_handle = Some(handle);
        self
    }

    /// Registers a selection callback invoked on click or `Enter`/`Space`.
    #[must_use]
    pub fn on_select(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }

    pub(super) fn render_hosted(self, active: bool, stack: Option<MenuStack>) -> AnyElement {
        let on_select = self.on_select;
        let on_click = (!self.inner.disabled).then(|| {
            Rc::new(move |window: &mut Window, cx: &mut App| {
                if let Some(ref cb) = on_select {
                    cb(window, cx);
                }
                if let Some(ref stack) = stack {
                    stack.close_all(MenuCloseReason::ItemActivated, window, cx);
                }
            }) as MenuSelectHandler
        });
        self.inner
            .render_hosted(Role::MenuItemRadio, active, on_click)
    }
}

impl RenderOnce for CdkMenuItemRadio {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.render_hosted(false, None)
    }
}

impl CdkMenuGroup {
    /// Creates a menu group with stable `id`.
    #[must_use]
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: None,
            entries: Vec::new(),
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }

    /// Sets an accessible group label.
    #[must_use]
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Appends a structured menu entry into this group.
    #[must_use]
    pub fn entry(mut self, entry: impl Into<CdkMenuEntry>) -> Self {
        self.entries.push(entry.into());
        self
    }

    /// Appends multiple structured menu entries into this group.
    #[must_use]
    pub fn entries(mut self, entries: impl IntoIterator<Item = CdkMenuEntry>) -> Self {
        self.entries.extend(entries);
        self
    }
}

impl RenderOnce for CdkMenuGroup {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let mut group = div().id(self.id).role(Role::Group).flex().flex_col();
        if let Some(label) = self.label {
            group = group.child(label);
        }
        for entry in self.entries {
            match entry {
                CdkMenuEntry::Item(i) => group = group.child(i),
                CdkMenuEntry::Checkbox(i) => group = group.child(i),
                CdkMenuEntry::Radio(i) => group = group.child(i),
                CdkMenuEntry::Group(g) => group = group.child(g),
                CdkMenuEntry::Separator => {}
            }
        }
        group = group.children(self.children);
        group.style().refine(&self.style);
        group.test_support()
    }
}

/// Entry hosted inside a [`CdkMenu`] or [`CdkMenuGroup`].
pub enum CdkMenuEntry {
    Item(CdkMenuItem),
    Checkbox(CdkMenuItemCheckbox),
    Radio(CdkMenuItemRadio),
    Group(CdkMenuGroup),
    Separator,
}

rv_core::impl_debug_non_exhaustive!(opaque CdkMenuEntry);

impl From<CdkMenuItem> for CdkMenuEntry {
    fn from(i: CdkMenuItem) -> Self {
        Self::Item(i)
    }
}
impl From<CdkMenuItemCheckbox> for CdkMenuEntry {
    fn from(i: CdkMenuItemCheckbox) -> Self {
        Self::Checkbox(i)
    }
}
impl From<CdkMenuItemRadio> for CdkMenuEntry {
    fn from(i: CdkMenuItemRadio) -> Self {
        Self::Radio(i)
    }
}
impl From<CdkMenuGroup> for CdkMenuEntry {
    fn from(g: CdkMenuGroup) -> Self {
        Self::Group(g)
    }
}

pub(super) enum FlattenedKind {
    Item {
        item: CdkMenuItem,
        nav_ix: usize,
        has_submenu: bool,
        submenu_builder: Option<SubmenuBuilderFn>,
        on_select: Option<MenuSelectHandler>,
    },
    Checkbox(CdkMenuItemCheckbox, usize),
    Radio(CdkMenuItemRadio, usize),
    GroupHeader(ElementId, Option<SharedString>),
    Separator,
}

#[derive(Default)]
pub(super) struct FlattenedMenu {
    pub(super) entries: Vec<FlattenedKind>,
    pub(super) nav_items: Vec<ListKeyItem>,
    pub(super) actions: Vec<Option<MenuSelectHandler>>,
    pub(super) submenu_builders: Vec<Option<SubmenuBuilderFn>>,
}

impl FlattenedMenu {
    pub(super) fn collect(&mut self, entries: Vec<CdkMenuEntry>) {
        for entry in entries {
            match entry {
                CdkMenuEntry::Item(item) => {
                    let nav_ix = self.nav_items.len();
                    let disabled = item.disabled;
                    let has_submenu = item.has_submenu || item.submenu_builder.is_some();
                    self.nav_items
                        .push(ListKeyItem::new(item.label.clone()).disabled(disabled));
                    let submenu_builder = item.submenu_builder.clone();
                    let on_select = item.on_select.clone();
                    self.actions.push(if disabled || has_submenu {
                        None
                    } else {
                        on_select.clone()
                    });
                    self.submenu_builders
                        .push((!disabled).then_some(submenu_builder.clone()).flatten());
                    self.entries.push(FlattenedKind::Item {
                        item,
                        nav_ix,
                        has_submenu,
                        submenu_builder,
                        on_select,
                    });
                }
                CdkMenuEntry::Checkbox(item) => {
                    let nav_ix = self.nav_items.len();
                    let disabled = item.inner.disabled;
                    let next = !item.inner.checked;
                    self.nav_items
                        .push(ListKeyItem::new(item.inner.label.clone()).disabled(disabled));
                    self.actions
                        .push(
                            (!disabled)
                                .then(|| item.on_toggle.clone())
                                .flatten()
                                .map(|cb| {
                                    Rc::new(move |window: &mut Window, cx: &mut App| {
                                        cb(next, window, cx)
                                    }) as MenuSelectHandler
                                }),
                        );
                    self.submenu_builders.push(None);
                    self.entries.push(FlattenedKind::Checkbox(item, nav_ix));
                }
                CdkMenuEntry::Radio(item) => {
                    let nav_ix = self.nav_items.len();
                    let disabled = item.inner.disabled;
                    self.nav_items
                        .push(ListKeyItem::new(item.inner.label.clone()).disabled(disabled));
                    self.actions
                        .push((!disabled).then(|| item.on_select.clone()).flatten());
                    self.submenu_builders.push(None);
                    self.entries.push(FlattenedKind::Radio(item, nav_ix));
                }
                CdkMenuEntry::Group(group) => {
                    self.entries
                        .push(FlattenedKind::GroupHeader(group.id, group.label));
                    self.collect(group.entries);
                }
                CdkMenuEntry::Separator => self.entries.push(FlattenedKind::Separator),
            }
        }
    }
}
