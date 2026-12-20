//! [`MonoSelect`]: pure `GPUI + AnchoredPopover` recessed select control matching [`super::MonoInput`].
//!
//! Zero external styled-component dependency: provides [`SelectItem`], [`SelectDelegate`],
//! [`SelectState`], [`SelectEvent`], [`MonoSelectItem`], and [`MonoSelect`] directly on
//! `gpui` + `gpui_kit::base::IndexPath` + [`super::AnchoredPopover`].

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::{
    A11yDisabledExt as _, IndexPath, LogicalStyledExt as _, Select as BaseSelect, StyledExt as _,
    TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, ElementId, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, IntoElement, KeyDownEvent, KeystrokeEvent, MouseButton, Pixels, RenderOnce, Role,
    ScrollHandle, SharedString, StyleRefinement, Styled, Subscription, Transformation, Window, div,
    px, radians,
};

use super::anchored_popover::{AnchoredPopover, PopoverAlign};
use super::badges::{BadgeVariant, StatusBadge};
use super::control_size::ControlSize;
use rv_ui_kit::cdk::a11y::{KeyManagerOutcome, ListKeyItem, ListKeyManager};
use rv_ui_kit::cdk::collections::SelectionModel;
use rv_ui_kit::elevation;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, ShellTheme, metrics};

const SELECT_POPOVER_MAX_H: Pixels = px(280.);
const PAGE_JUMP_ROWS: usize = 8;

/// Option contract for items hosted in [`SelectState`] and rendered by [`MonoSelect`].
pub trait SelectItem: Clone + 'static {
    type Value: Clone + PartialEq + 'static;

    fn title(&self) -> SharedString;
    fn value(&self) -> &Self::Value;

    fn disabled(&self) -> bool {
        false
    }

    fn disabled_reason(&self) -> Option<SharedString> {
        None
    }

    fn render(&self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let title = self.title();
        div().child(title.clone().test_text(title))
    }
}

/// Standard dropdown option for [`MonoSelect`] with stable `.id(...)`, `.test_support()`,
/// optional disabled state + reason badge, and edge-to-edge pointer cursor semantics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonoSelectItem<V> {
    id: SharedString,
    title: SharedString,
    value: V,
    disabled: bool,
    disabled_reason: Option<SharedString>,
}

impl<V> MonoSelectItem<V> {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>, value: V) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            value,
            disabled: false,
            disabled_reason: None,
        }
    }

    pub fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn with_disabled_reason(mut self, reason: impl Into<SharedString>) -> Self {
        self.disabled = true;
        self.disabled_reason = Some(reason.into());
        self
    }
}

impl<V: Clone + PartialEq + 'static> SelectItem for MonoSelectItem<V> {
    type Value = V;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }

    fn disabled(&self) -> bool {
        self.disabled
    }

    fn disabled_reason(&self) -> Option<SharedString> {
        self.disabled_reason.clone()
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = ShellTheme::global(cx).theme;
        let disabled = self.disabled;
        let reason = self.disabled_reason.clone();
        let badge_id = SharedString::from(format!("{}-reason", self.id));
        div()
            .id(self.id.clone())
            .test_support()
            .aria_label(self.title.clone())
            .w_full()
            .h_full()
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_6)
            .when(!disabled, |el| el.cursor_pointer())
            .when(disabled, |el| el.cursor_default())
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(self.title.clone().test_text(self.title.clone())),
            )
            .when_some(reason, |el, reason_text| {
                el.child(StatusBadge::new(
                    badge_id,
                    reason_text,
                    BadgeVariant::Neutral,
                    theme,
                ))
            })
    }
}

/// Collection backing [`SelectState`]. Implemented for `Vec<I>` where `I: SelectItem`.
pub trait SelectDelegate: Sized + 'static {
    type Item: SelectItem;

    fn sections_count(&self, _cx: &App) -> usize {
        1
    }

    fn items_count(&self, section: usize) -> usize;
    fn item(&self, ix: IndexPath) -> Option<&Self::Item>;
    fn position<V>(&self, value: &V) -> Option<IndexPath>
    where
        <Self::Item as SelectItem>::Value: PartialEq<V>;
}

impl<I: SelectItem> SelectDelegate for Vec<I> {
    type Item = I;

    fn items_count(&self, section: usize) -> usize {
        if section == 0 { self.len() } else { 0 }
    }

    fn item(&self, ix: IndexPath) -> Option<&Self::Item> {
        if ix.section == 0 {
            self.get(ix.row)
        } else {
            None
        }
    }

    fn position<V>(&self, value: &V) -> Option<IndexPath>
    where
        I::Value: PartialEq<V>,
    {
        self.iter()
            .position(|item| item.value() == value)
            .map(IndexPath::new)
    }
}

/// Event emitted by [`SelectState`] when the user confirms an option.
pub enum SelectEvent<D: SelectDelegate + 'static> {
    Confirm(Option<<D::Item as SelectItem>::Value>),
}

impl<D: SelectDelegate + 'static> Clone for SelectEvent<D> {
    fn clone(&self) -> Self {
        match self {
            Self::Confirm(v) => Self::Confirm(v.clone()),
        }
    }
}

impl<D: SelectDelegate + 'static> std::fmt::Debug for SelectEvent<D> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Confirm(v) => f
                .debug_struct("SelectEvent::Confirm")
                .field("has_value", &v.is_some())
                .finish_non_exhaustive(),
        }
    }
}

/// Retained selection state for [`MonoSelect`], backed by CDK [`SelectionModel`] and [`ListKeyManager`].
pub struct SelectState<D: SelectDelegate + 'static> {
    delegate: D,
    selection: SelectionModel<IndexPath>,
    key_manager: ListKeyManager,
    open: bool,
    placeholder: SharedString,
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    host_view: Rc<Cell<Option<EntityId>>>,
    _tab_sub: Subscription,
}

impl<D: SelectDelegate + 'static> std::fmt::Debug for SelectState<D> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectState")
            .field(
                "selected_index",
                &self.selection.selected().first().copied(),
            )
            .field("open", &self.open)
            .finish_non_exhaustive()
    }
}

impl<D: SelectDelegate + 'static> EventEmitter<SelectEvent<D>> for SelectState<D> {}

impl<D: SelectDelegate + 'static> Focusable for SelectState<D> {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl<D: SelectDelegate + 'static> SelectState<D> {
    pub fn new(
        delegate: D,
        selected_index: Option<IndexPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let host_view = Rc::new(Cell::new(None));
        let target_window = window.window_handle();
        let weak = cx.weak_entity();
        let tab_sub = cx.intercept_keystrokes(move |event: &KeystrokeEvent, window, cx| {
            if window.window_handle() == target_window && event.keystroke.key.as_str() == "tab" {
                let _ = weak.update(cx, |state, cx| {
                    if state.open && state.focus_handle.is_focused(window) {
                        state.open = false;
                        state.key_manager.reset_typeahead();
                        if let Some(host) = state.host_view.get() {
                            App::notify(cx, host);
                        }
                        cx.notify();
                    }
                });
            }
        });
        let mut state = Self {
            delegate,
            selection: SelectionModel::new(false, selected_index.into_iter().collect()),
            key_manager: ListKeyManager::new()
                .with_wrap(true)
                .with_page_size(Some(PAGE_JUMP_ROWS))
                .with_typeahead(true),
            open: false,
            placeholder: SharedString::default(),
            focus_handle,
            scroll_handle: ScrollHandle::new(),
            host_view,
            _tab_sub: tab_sub,
        };
        let flat = selected_index.and_then(|ix| state.flat_row_of(ix, cx));
        state.key_manager.update_active_item(flat);
        state
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub fn delegate(&self) -> &D {
        &self.delegate
    }

    pub fn delegate_mut(&mut self) -> &mut D {
        &mut self.delegate
    }

    pub fn selected_index(&self, _cx: &App) -> Option<IndexPath> {
        self.selection.selected().first().copied()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            self.key_manager.reset_typeahead();
            if let Some(host) = self.host_view.get() {
                App::notify(cx, host);
            }
            cx.notify();
        }
    }

    pub fn set_selected_index(
        &mut self,
        selected_index: Option<IndexPath>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match selected_index {
            Some(ix) => {
                self.selection.select(ix);
            }
            None => {
                self.selection.clear();
            }
        }
        let flat = selected_index.and_then(|ix| self.flat_row_of(ix, cx));
        self.key_manager.update_active_item(flat);
        cx.notify();
    }

    pub fn selected_item(&self) -> Option<&D::Item> {
        self.selection
            .selected()
            .first()
            .copied()
            .and_then(|ix| self.delegate.item(ix))
    }

    pub fn selected_value(&self) -> Option<&<D::Item as SelectItem>::Value> {
        self.selected_item().map(SelectItem::value)
    }

    pub fn set_selected_value(
        &mut self,
        value: &<D::Item as SelectItem>::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = self.delegate.position(value);
        self.set_selected_index(next, window, cx);
    }

    pub fn set_items(&mut self, delegate: D, _window: &mut Window, cx: &mut Context<Self>) {
        self.delegate = delegate;
        if let Some(ix) = self.selection.selected().first().copied()
            && self.delegate.item(ix).is_none()
        {
            self.selection.clear();
        }
        let synced = self
            .highlighted_path(cx)
            .filter(|ix| self.delegate.item(*ix).is_some())
            .or_else(|| self.selection.selected().first().copied())
            .and_then(|ix| self.flat_row_of(ix, cx));
        self.key_manager.update_active_item(synced);
        cx.notify();
    }

    fn flat_entries(&self, cx: &App) -> (Vec<IndexPath>, Vec<ListKeyItem>) {
        let mut paths = Vec::new();
        let mut items = Vec::new();
        for section in 0..self.delegate.sections_count(cx) {
            for row in 0..self.delegate.items_count(section) {
                let path = IndexPath::new(row).section(section);
                if let Some(item) = self.delegate.item(path) {
                    paths.push(path);
                    items.push(ListKeyItem::new(item.title()).disabled(item.disabled()));
                }
            }
        }
        (paths, items)
    }

    fn highlighted_path(&self, cx: &App) -> Option<IndexPath> {
        let active = self.key_manager.active_item_index()?;
        let (paths, _) = self.flat_entries(cx);
        paths.get(active).copied()
    }

    fn set_highlighted_path(&mut self, path: Option<IndexPath>, cx: &App) {
        let flat = path.and_then(|ix| self.flat_row_of(ix, cx));
        self.key_manager.update_active_item(flat);
    }

    fn flat_row_of(&self, target: IndexPath, cx: &App) -> Option<usize> {
        let mut flat = 0_usize;
        for section in 0..self.delegate.sections_count(cx) {
            for row in 0..self.delegate.items_count(section) {
                let path = IndexPath::new(row).section(section);
                if path == target {
                    return Some(flat);
                }
                flat += 1;
            }
        }
        None
    }

    fn scroll_to_path(&self, path: Option<IndexPath>, cx: &App) {
        if let Some(path) = path
            && let Some(flat_ix) = self.flat_row_of(path, cx)
        {
            self.scroll_handle.scroll_to_item(flat_ix);
        }
    }

    fn ensure_initial_highlight(&mut self, cx: &App) {
        if self.highlighted_path(cx).is_none() {
            let fallback = self.selection.selected().first().copied().or_else(|| {
                let (paths, items) = self.flat_entries(cx);
                items
                    .iter()
                    .position(|item| !item.disabled)
                    .and_then(|ix| paths.get(ix).copied())
            });
            self.set_highlighted_path(fallback, cx);
        }
    }

    fn handle_key_down(
        &mut self,
        keystroke: &gpui_kit::Keystroke,
        loop_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> KeyManagerOutcome {
        let key = keystroke.key.as_str();
        if matches!(key, "enter" | "escape") {
            return KeyManagerOutcome::NotHandled;
        }
        if !self.open && matches!(key, "down" | "up" | "home" | "end" | "pageup" | "pagedown") {
            return KeyManagerOutcome::NotHandled;
        }
        let (paths, items) = self.flat_entries(cx);
        if items.is_empty() {
            return KeyManagerOutcome::NotHandled;
        }
        self.key_manager.set_wrap(loop_focus);
        if self.key_manager.active_item_index().is_none() {
            let fallback = self
                .selection
                .selected()
                .first()
                .copied()
                .and_then(|ix| paths.iter().position(|p| *p == ix));
            self.key_manager.update_active_item(fallback);
        }
        let outcome = self
            .key_manager
            .on_keydown_in_window(keystroke, &items, window, cx);
        if let KeyManagerOutcome::Activated(flat_ix) = outcome
            && let Some(matched_path) = paths.get(flat_ix).copied()
        {
            if self.open {
                self.scroll_to_path(Some(matched_path), cx);
                cx.notify();
            } else {
                self.confirm_path(matched_path, window, cx);
            }
        }
        outcome
    }

    fn confirm_path(&mut self, path: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.delegate.item(path) else {
            return;
        };
        if item.disabled() {
            return;
        }
        let val = item.value().clone();
        self.selection.select(path);
        let flat = self.flat_row_of(path, cx);
        self.key_manager.update_active_item(flat);
        self.open = false;
        self.key_manager.reset_typeahead();
        window.focus(&self.focus_handle, cx);
        cx.emit(SelectEvent::Confirm(Some(val)));
        cx.notify();
    }
}

/// Pure-GPUI dropdown picker over a [`SelectState`].
#[derive(IntoElement)]
pub struct MonoSelect<D: SelectDelegate + 'static>
where
    <D::Item as SelectItem>::Value: PartialEq + Clone,
{
    state: Entity<SelectState<D>>,
    theme: MonoTheme,
    id: Option<ElementId>,
    size: ControlSize,
    accessibility_label: Option<SharedString>,
    disabled: bool,
    loop_focus: bool,
    style: StyleRefinement,
}

impl<D: SelectDelegate + 'static> std::fmt::Debug for MonoSelect<D>
where
    <D::Item as SelectItem>::Value: PartialEq + Clone,
{
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MonoSelect")
            .field("id", &self.id)
            .field("size", &self.size)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl<D: SelectDelegate + 'static> MonoSelect<D>
where
    <D::Item as SelectItem>::Value: PartialEq + Clone,
{
    pub fn new(state: &Entity<SelectState<D>>, theme: MonoTheme) -> Self {
        Self {
            state: state.clone(),
            theme,
            id: None,
            size: ControlSize::Default,
            accessibility_label: None,
            disabled: false,
            loop_focus: true,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        opt_into id: ElementId;
        size: ControlSize;
        opt_into accessibility_label: SharedString;
        disabled: bool;
        loop_focus: bool;
    }
}

impl<D: SelectDelegate + 'static> Styled for MonoSelect<D>
where
    <D::Item as SelectItem>::Value: PartialEq + Clone,
{
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl<D: SelectDelegate + 'static> RenderOnce for MonoSelect<D>
where
    <D::Item as SelectItem>::Value: PartialEq + Clone,
{
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (height, font, pad_x, radius) = self.size.select_metrics();
        let has_explicit_width = self.style.size.width.is_some();
        let trigger_id = self
            .id
            .unwrap_or_else(|| ("mono-select", self.state.entity_id()).into());
        let theme = self.theme;
        let disabled = self.disabled;

        let parent_view = window.current_view();
        let (focus_handle, open, selected_ix, highlighted_ix, display_text, is_placeholder, scroll) = {
            let s = self.state.read(cx);
            s.host_view.set(Some(parent_view));
            let (txt, is_ph) = match s.selected_item() {
                Some(item) => (item.title(), false),
                None => (s.placeholder.clone(), true),
            };
            (
                s.focus_handle.clone(),
                s.open && !disabled,
                s.selection.selected().first().copied(),
                s.highlighted_path(cx),
                txt,
                is_ph,
                s.scroll_handle.clone(),
            )
        };

        let focused = !disabled && focus_handle.is_focused(window);
        let keyboard_focused = focused && window.last_input_was_keyboard();
        let border = if keyboard_focused {
            theme.focus
        } else if focused || open {
            elevation::pointer_focus_border_color(&theme)
        } else {
            theme.input_border
        };
        let ring = elevation::focus_ring_shadows(&theme, theme.surface_field);

        let state_for_click = self.state.clone();
        let state_for_key = self.state.clone();
        let state_for_open = self.state.clone();
        let state_for_confirm = self.state.clone();
        let state_for_dismiss = self.state.clone();
        let focus_for_click = focus_handle.clone();
        let focus_for_open = focus_handle.clone();
        let loop_focus = self.loop_focus;
        let chevron_t = motion::sample_bool(
            (trigger_id.clone(), "select-chevron"),
            open,
            motion::transition_micro(),
            window,
            cx,
        );
        let chevron_angle = std::f32::consts::PI * chevron_t;

        let base_select = BaseSelect::new(trigger_id.clone())
            .open(open)
            .disabled(disabled)
            .focus_handle(&focus_handle)
            .accessibility_value(display_text.clone())
            .when_some(self.accessibility_label, |el, label| {
                el.accessibility_label(label)
            })
            .on_open_change(move |next_open, window, cx| {
                if next_open {
                    window.focus(&focus_for_open, cx);
                }
                state_for_open.update(cx, |s, cx| {
                    s.open = next_open;
                    s.key_manager.reset_typeahead();
                    if s.open {
                        s.ensure_initial_highlight(cx);
                        let highlighted = s.highlighted_path(cx);
                        s.scroll_to_path(highlighted, cx);
                    }
                    cx.notify();
                });
                cx.notify(parent_view);
            })
            .on_confirm(move |window, cx| {
                state_for_confirm.update(cx, |s, cx| {
                    s.key_manager.reset_typeahead();
                    if let Some(path) = s.highlighted_path(cx) {
                        s.confirm_path(path, window, cx);
                    } else {
                        s.open = false;
                        cx.notify();
                    }
                });
                cx.notify(parent_view);
            })
            .on_dismiss(move |_, cx| {
                state_for_dismiss.update(cx, |s, cx| {
                    s.open = false;
                    s.key_manager.reset_typeahead();
                    cx.notify();
                });
                cx.notify(parent_view);
            })
            .w_full()
            .h(height)
            .rounded(radius)
            .bg(theme.surface_field)
            .border_1()
            .border_color(border)
            .when(keyboard_focused, |el| el.shadow(ring))
            .when(disabled, |el| el.opacity(0.5))
            .refine_style(&self.style)
            .child(
                div()
                    .id((trigger_id.clone(), "surface"))
                    .size_full()
                    .px(pad_x)
                    .rounded(radius)
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap(metrics::SPACE_6)
                    .text_size(font)
                    .text_color(if is_placeholder || disabled {
                        theme.fg_3
                    } else {
                        theme.fg
                    })
                    .when(!disabled, move |el| {
                        el.cursor_pointer()
                            .hover(move |s| s.bg(theme.surface_menu_hover))
                            .on_click(move |_: &ClickEvent, window, cx| {
                                window.focus(&focus_for_click, cx);
                                state_for_click.update(cx, |s, cx| {
                                    s.open = !s.open;
                                    s.key_manager.reset_typeahead();
                                    if s.open {
                                        s.ensure_initial_highlight(cx);
                                        let highlighted = s.highlighted_path(cx);
                                        s.scroll_to_path(highlighted, cx);
                                    }
                                    cx.notify();
                                });
                                cx.notify(parent_view);
                            })
                    })
                    .when(disabled, |el| el.cursor_default())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(display_text.clone().test_text(display_text)),
                    )
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .xsmall()
                            .text_color(theme.fg_3)
                            .transform(Transformation::rotate(radians(chevron_angle))),
                    ),
            );

        let trigger = div()
            .when(!has_explicit_width, |el| el.w_full())
            .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                if disabled {
                    return;
                }
                let key = event.keystroke.key.as_str();
                if key == "tab" {
                    if open {
                        state_for_key.update(cx, |s, cx| {
                            s.open = false;
                            s.key_manager.reset_typeahead();
                            cx.notify();
                        });
                        cx.notify(parent_view);
                    }
                    return;
                }
                if !open && matches!(key, "down" | "up") {
                    // BaseSelect::SelectDown / SelectUp already opens via `on_open_change`.
                    cx.stop_propagation();
                    return;
                }
                let outcome = state_for_key.update(cx, |s, cx| {
                    s.handle_key_down(&event.keystroke, loop_focus, window, cx)
                });
                if outcome.is_handled() {
                    cx.notify(parent_view);
                    cx.stop_propagation();
                }
            })
            .child(base_select);

        let mut option_rows: Vec<AnyElement> = Vec::new();
        if open {
            let sections = self.state.read(cx).delegate.sections_count(cx);
            for section in 0..sections {
                let count = self.state.read(cx).delegate.items_count(section);
                for row in 0..count {
                    let path = IndexPath::new(row).section(section);
                    let item_opt = self.state.read(cx).delegate.item(path).cloned();
                    let Some(item) = item_opt else {
                        continue;
                    };
                    let item_disabled = item.disabled();
                    let is_selected = selected_ix == Some(path);
                    let is_highlighted = highlighted_ix == Some(path);
                    let state_pick = self.state.clone();
                    let state_hover = self.state.clone();
                    let content = item.render(window, cx).into_any_element();
                    let row_bg = if is_highlighted && !item_disabled {
                        theme.surface_menu_hover
                    } else {
                        gpui_kit::transparent_black()
                    };
                    let hover_bg = theme.surface_menu_hover;

                    let option_el = div()
                        .id(("select-opt", section * 10_000 + row))
                        .test_support()
                        .role(Role::ListBoxOption)
                        .aria_selected(is_selected)
                        .when(is_highlighted && !item_disabled, |el| {
                            el.aria_active_descendant()
                        })
                        .w_full()
                        .h(metrics::MENU_ROW_H)
                        .px(metrics::SPACE_8)
                        .rounded(metrics::RADIUS_SM)
                        .bg(row_bg)
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(if item_disabled { theme.fg_3 } else { theme.fg })
                        .flex_row_dir(cx)
                        .items_center()
                        .justify_between()
                        .gap(metrics::SPACE_8)
                        .when(!item_disabled, |el| {
                            el.cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_hover(move |hovered, _, cx| {
                                    if *hovered {
                                        state_hover.update(cx, |s, cx| {
                                            if s.highlighted_path(cx) != Some(path) {
                                                s.set_highlighted_path(Some(path), cx);
                                                cx.notify();
                                            }
                                        });
                                    }
                                })
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(move |_, window, cx| {
                                    state_pick.update(cx, |s, cx| s.confirm_path(path, window, cx));
                                    cx.notify(parent_view);
                                })
                        })
                        .when(item_disabled, |el| el.cursor_default().opacity(0.55))
                        .child(div().flex_1().min_w_0().h_full().child(content))
                        .when(is_selected, |el| {
                            el.child(Icon::new(IconName::Check).small().text_color(theme.fg))
                        })
                        .a11y_disabled(item_disabled)
                        .into_any_element();
                    option_rows.push(option_el);
                }
            }
        }

        let pop_id = ElementId::Name(SharedString::from(format!("{trigger_id:?}:listbox")));
        let state_close = self.state;
        let trigger_style = if has_explicit_width {
            StyleRefinement::default()
        } else {
            StyleRefinement::default().w_full()
        };
        // Always mount AnchoredPopover with `.open(open)` so transitioning `true -> false`
        // releases PopupOverlayState's OverlayToken & DeferredPopover synchronously.
        AnchoredPopover::new(pop_id, theme)
            .open(open)
            .toggle_on_trigger(false)
            .trigger(trigger)
            .trigger_style(trigger_style)
            .align(PopoverAlign::Start)
            .match_trigger_width(true)
            .max_height(SELECT_POPOVER_MAX_H)
            .scroll_handle(scroll)
            .role(Some(Role::ListBox))
            .auto_focus(false)
            .on_close(move |_, cx| {
                state_close.update(cx, |s, cx| {
                    s.open = false;
                    cx.notify();
                });
                cx.notify(parent_view);
            })
            .children(option_rows)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    struct SelectHarness {
        state: Entity<SelectState<Vec<MonoSelectItem<&'static str>>>>,
        theme: MonoTheme,
    }

    impl Render for SelectHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().flex().flex_col().items_start().child(
                MonoSelect::new(&self.state, self.theme)
                    .id("select")
                    .accessibility_label("Language"),
            )
        }
    }

    fn open(cx: &mut TestAppContext) -> gpui_kit::AnyWindowHandle {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
            cx.set_reduce_motion(true);
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(360.), px(240.))),
            |window, cx| {
                cx.new(|cx| {
                    let state = cx.new(|cx| {
                        SelectState::new(
                            vec![
                                MonoSelectItem::new("choice-en", "English", "English"),
                                MonoSelectItem::new("choice-fr", "French", "French"),
                                MonoSelectItem::new("choice-jp", "Japanese", "Japanese")
                                    .with_disabled_reason("Soon"),
                            ],
                            Some(IndexPath::new(0)),
                            window,
                            cx,
                        )
                    });
                    SelectHarness { state, theme }
                })
            },
        );
        cx.run_until_parked();
        window
    }

    #[gpui_kit::test]
    fn renders_field_border_label_and_keyboard_focus_ring(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let window = open(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let select = window.find("select");
            assert_eq!(select.label(), Some("Language"));
            assert_eq!(
                select.bounds().size.height,
                metrics::CONTROL_H_MD.to_pixels(window.rem_size())
            );
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == theme.input_border),
                "resting border uses input_border"
            );

            for _ in 0..20 {
                if window.find("select").focused() == Some(true) {
                    break;
                }
                window.press("tab", cx);
                window.render_frame(cx);
            }
            assert_eq!(window.find("select").focused(), Some(true));
            window.render_frame(cx);
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == theme.focus),
                "keyboard focus paints the focus border"
            );

            window.click("select", cx);
            window.render_frame(cx);
            window.hover("choice-fr", cx);
            window.render_frame(cx);
        })
        .expect("interact with MonoSelect");
        assert_eq!(
            cx.update(|cx| {
                cx.debug_state()["windows"][0]["cursor_style"]
                    .as_str()
                    .map(str::to_owned)
            })
            .as_deref(),
            Some("PointingHand"),
            "opened MonoSelect dropdown options must show PointingHand cursor"
        );
    }

    #[gpui_kit::test]
    fn select_supports_typeahead_home_end_page_tab_close_and_loop_focus_guard(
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
        struct ExtendedHarness {
            state: Entity<SelectState<Vec<MonoSelectItem<&'static str>>>>,
            next_focus: FocusHandle,
            theme: MonoTheme,
        }
        impl Render for ExtendedHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        MonoSelect::new(&self.state, self.theme)
                            .id("ext-select")
                            .loop_focus(false)
                            .accessibility_label("Format"),
                    )
                    .child(
                        div()
                            .id("after-select")
                            .test_support()
                            .track_focus(&self.next_focus)
                            .tab_stop(true)
                            .child("Next"),
                    )
            }
        }
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(360.), px(280.))),
            |window, cx| {
                cx.new(|cx| {
                    let state = cx.new(|cx| {
                        SelectState::new(
                            vec![
                                MonoSelectItem::new("opt-a", "AAC", "aac"),
                                MonoSelectItem::new("opt-f", "FLAC", "flac"),
                                MonoSelectItem::new("opt-m", "MP3", "mp3"),
                                MonoSelectItem::new("opt-o", "Opus", "opus"),
                            ],
                            Some(IndexPath::new(0)),
                            window,
                            cx,
                        )
                    });
                    ExtendedHarness {
                        state,
                        next_focus: cx.focus_handle(),
                        theme,
                    }
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("ext-select").value(), Some("AAC"));

            // Closed typeahead jumps selection directly.
            let focus = entity.read(cx).state.read(cx).focus_handle.clone();
            focus.focus(window, cx);
            window.input("m", cx);
            window.render_frame(cx);
            assert_eq!(
                entity.read(cx).state.read(cx).selected_value().copied(),
                Some("mp3")
            );

            // Open with ArrowDown and use Home/End/Typeahead.
            window.press("down", cx);
            window.render_frame(cx);
            assert!(entity.read(cx).state.read(cx).open);
            window.press("end", cx);
            window.render_frame(cx);
            assert_eq!(
                entity.read(cx).state.read(cx).highlighted_path(cx),
                Some(IndexPath::new(3))
            );
            // With loop_focus = false, Down at last option clamps at 3.
            window.press("down", cx);
            window.render_frame(cx);
            assert_eq!(
                entity.read(cx).state.read(cx).highlighted_path(cx),
                Some(IndexPath::new(3))
            );
            window.press("home", cx);
            window.render_frame(cx);
            assert_eq!(
                entity.read(cx).state.read(cx).highlighted_path(cx),
                Some(IndexPath::new(0))
            );

            // Tab closes the open select cleanly.
            window.press("tab", cx);
            window.render_frame(cx);
            assert!(!entity.read(cx).state.read(cx).open);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn mono_select_inside_modal_releases_overlay_token_so_second_escape_closes_modal(
        cx: &mut TestAppContext,
    ) {
        use crate::modal_dialog::ModalDialog;
        use rv_ui_kit::cdk::overlay::OverlayRegistry;

        struct ModalSelectHarness {
            modal_open: bool,
            select: Entity<SelectState<Vec<MonoSelectItem<&'static str>>>>,
            theme: MonoTheme,
        }

        impl Render for ModalSelectHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let view = cx.entity();
                div().size_full().child(
                    ModalDialog::new("select-modal", self.theme)
                        .open(self.modal_open)
                        .on_close(move |_, cx| {
                            view.update(cx, |this, cx| {
                                this.modal_open = false;
                                cx.notify();
                            });
                        })
                        .child(
                            MonoSelect::new(&self.select, self.theme)
                                .id("modal-select")
                                .accessibility_label("Language"),
                        ),
                )
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
            cx.set_reduce_motion(true);
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(480.), px(360.))),
            |window, cx| {
                cx.new(|cx| {
                    let select = cx.new(|cx| {
                        SelectState::new(
                            vec![
                                MonoSelectItem::new("choice-en", "English", "en"),
                                MonoSelectItem::new("choice-fr", "French", "fr"),
                            ],
                            Some(IndexPath::new(0)),
                            window,
                            cx,
                        )
                    });
                    ModalSelectHarness {
                        modal_open: true,
                        select,
                        theme,
                    }
                })
            },
        );
        cx.run_until_parked();

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("select-modal").visible());

            // Programmatic close() must notify the hosting view and release overlay state.
            window.click("modal-select", cx);
            window.render_frame(cx);
            assert!(window.try_find("choice-en").is_some());
            assert!(OverlayRegistry::has_active_popup(window, cx));
            let select_state = entity.read(cx).select.clone();
            select_state.update(cx, |s, cx| s.close(cx));
            window.render_frame(cx);
            assert!(window.try_find("choice-en").is_none());
            assert!(!OverlayRegistry::has_active_popup(window, cx));

            // Reopen and verify two-stage Escape: first closes dropdown, second closes modal.
            window.click("modal-select", cx);
            window.render_frame(cx);
            assert!(window.try_find("choice-en").is_some());
            assert!(
                OverlayRegistry::has_active_popup(window, cx),
                "opening MonoSelect should register an active popup overlay"
            );

            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.try_find("choice-en").is_none());
            assert!(window.find("select-modal").visible());
            assert!(
                !OverlayRegistry::has_active_popup(window, cx),
                "closing MonoSelect must release its popup overlay token"
            );

            window.press("escape", cx);
            window.render_frame(cx);
            assert!(
                window.try_find("select-modal").is_none(),
                "second Escape should close hosting ModalDialog cleanly"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn mono_select_transparent_backdrop_closes_on_outside_click_and_swallows_click(
        cx: &mut TestAppContext,
    ) {
        use crate::MonoButton;
        use rv_ui_kit::cdk::overlay::OverlayRegistry;

        struct OutsideClickHarness {
            select: Entity<SelectState<Vec<MonoSelectItem<&'static str>>>>,
            underlying_clicks: Rc<Cell<usize>>,
            theme: MonoTheme,
        }

        impl Render for OutsideClickHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let under = Rc::clone(&self.underlying_clicks);
                div()
                    .id("select-outside-root")
                    .test_support()
                    .size_full()
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .top(px(20.))
                            .left(px(20.))
                            .w(px(180.))
                            .child(
                                MonoSelect::new(&self.select, self.theme)
                                    .id("select-backdrop-test")
                                    .accessibility_label("Codec"),
                            ),
                    )
                    .child(
                        div().absolute().top(px(220.)).left(px(220.)).child(
                            MonoButton::new("select-underlying-btn", "Under")
                                .build(&self.theme, cx)
                                .on_click(move |_, _, _| {
                                    under.set(under.get() + 1);
                                }),
                        ),
                    )
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let underlying_clicks = Rc::new(Cell::new(0));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(440.), px(320.))),
            |window, cx| {
                let select = cx.new(|cx| {
                    SelectState::new(
                        vec![
                            MonoSelectItem::new("sel-flac", "FLAC", "flac"),
                            MonoSelectItem::new("sel-wav", "WAV", "wav"),
                        ],
                        Some(IndexPath::new(0)),
                        window,
                        cx,
                    )
                });
                let underlying_clicks = Rc::clone(&underlying_clicks);
                cx.new(|_| OutsideClickHarness {
                    select,
                    underlying_clicks,
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("select-backdrop-test", cx);
            window.render_frame(cx);
            assert!(entity.read(cx).select.read(cx).is_open());
            assert!(OverlayRegistry::has_active_popup(window, cx));

            let under_pos = window.find("select-underlying-btn").bounds().center();
            window.click_at("select-outside-root", under_pos, cx);
            window.render_frame(cx);
            assert!(!entity.read(cx).select.read(cx).is_open());
            assert!(!OverlayRegistry::has_active_popup(window, cx));
            assert_eq!(underlying_clicks.get(), 0);
        })
        .unwrap();
    }
}
