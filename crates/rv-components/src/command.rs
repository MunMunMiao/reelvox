//! [`MonoCommand`]: pure `GPUI + gpui_kit::base::input::Input + gpui_kit::base::v_virtual_list`
//! command and `/` skill palette.
//!
//! Zero external styled-component dependency: supports virtualized rows, optional search input
//! with CJK IME composition protection, case-insensitive label/keyword filtering, keyboard
//! `ArrowUp`/`ArrowDown`/`Enter`/`Escape` navigation skipping disabled rows, and built-in
//! edge-to-edge pointer cursor semantics.

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::input::{InputEvent, InputState};
use gpui_kit::base::{
    A11yDisabledExt as _, Combobox as BaseCombobox, IndexPath, LogicalStyledExt as _,
    TestSupportExt as _, TestTextExt as _, VirtualListScrollHandle, v_virtual_list,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, DefiniteLength, ElementId, Entity, FocusHandle, Focusable,
    FontWeight, HighlightStyle, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels,
    Render, RenderOnce, Role, ScrollStrategy, SharedString, Size, Styled, StyledText, Subscription,
    Window, div, px, size,
};

use super::control_size::ControlSize;
use super::input::MonoInput;
use super::skeleton::{MonoSkeleton, MonoSkeletonShape};
use rv_ui_kit::cdk::a11y::{KeyManagerOutcome, ListItemMeta, ListKeyManager};
use rv_ui_kit::cdk::text_field::is_ime_composing;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::interaction::fuzzy_score;
use rv_ui_kit::theme::{ShellTheme, metrics};

const DEFAULT_ITEM_W: Pixels = px(240.);
const DEFAULT_VIRTUAL_MIN_H: Pixels = px(220.);
const PAGE_JUMP_ITEMS: usize = 8;
const DEFAULT_LOADING_ROWS: usize = 3;

type RowRenderer = Rc<dyn Fn(&mut Window, &App) -> AnyElement>;
type SlotRenderer = Rc<dyn Fn(&CommandState, &mut Window, &mut App) -> AnyElement>;
type ConfirmCallback = Rc<dyn Fn(IndexPath, &mut Window, &mut App)>;
type CancelCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// One level inside [`CommandState`]'s nested sub-page stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandPage {
    pub id: SharedString,
    pub title: SharedString,
}

impl CommandPage {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
        }
    }
}

/// One command-palette row with built-in edge-to-edge pointer cursor and observation hooks.
#[derive(Clone)]
pub struct MonoCommandItem {
    id: ElementId,
    label: SharedString,
    keywords: Vec<SharedString>,
    disabled: bool,
    child: Option<RowRenderer>,
}

impl_debug_non_exhaustive!(MonoCommandItem, id, label, disabled);

impl MonoCommandItem {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            keywords: Vec::new(),
            disabled: false,
            child: None,
        }
    }

    builder_setters! {
        disabled: bool;
    }

    pub fn keywords<I, S>(mut self, keywords: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<SharedString>,
    {
        self.keywords = keywords.into_iter().map(Into::into).collect();
        self
    }

    /// Custom inner row content rendered inside the pointer-aware row frame.
    pub fn child<F, E>(mut self, builder: F) -> Self
    where
        F: Fn(&mut Window, &App) -> E + 'static,
        E: IntoElement,
    {
        self.child = Some(Rc::new(move |window, cx| {
            builder(window, cx).into_any_element()
        }));
        self
    }
}

/// A labelled group of [`MonoCommandItem`] rows.
#[derive(Clone, Default)]
pub struct MonoCommandGroup {
    label: Option<SharedString>,
    items: Vec<MonoCommandItem>,
}

impl_debug_non_exhaustive!(MonoCommandGroup, label);

impl MonoCommandGroup {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn item(mut self, item: MonoCommandItem) -> Self {
        self.items.push(item);
        self
    }

    pub fn items(mut self, items: impl IntoIterator<Item = MonoCommandItem>) -> Self {
        self.items.extend(items);
        self
    }
}

#[derive(Clone)]
enum FlatRow {
    GroupHeader(SharedString),
    Item {
        path: IndexPath,
        item: MonoCommandItem,
        matched_ranges: Vec<Range<usize>>,
    },
}

#[derive(Clone, Copy)]
enum CommandNav {
    Next,
    Prev,
    First,
    Last,
    PageDown,
    PageUp,
}

/// Retained state for [`MonoCommand`]: search input, virtualized scroll handle, sub-page stack,
/// and active row.
pub struct CommandState {
    input: Entity<InputState>,
    focus_handle: FocusHandle,
    scroll_handle: VirtualListScrollHandle,
    selected: Option<IndexPath>,
    pending_scroll_to_top: bool,
    pages: Vec<CommandPage>,
    rows: Rc<Vec<FlatRow>>,
    item_sizes: Rc<Vec<Size<Pixels>>>,
    on_confirm: Option<ConfirmCallback>,
    on_select: Option<ConfirmCallback>,
    on_cancel: Option<CancelCallback>,
    _input_sub: Subscription,
}

impl_debug_non_exhaustive!(CommandState, selected);

impl Focusable for CommandState {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CommandState {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let sub = cx.subscribe(&input, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.selected = None;
                this.pending_scroll_to_top = true;
                cx.notify();
            }
        });
        Self {
            input,
            focus_handle: cx.focus_handle(),
            scroll_handle: VirtualListScrollHandle::new(),
            selected: None,
            pending_scroll_to_top: false,
            pages: Vec::new(),
            rows: Rc::new(Vec::new()),
            item_sizes: Rc::new(Vec::new()),
            on_confirm: None,
            on_select: None,
            on_cancel: None,
            _input_sub: sub,
        }
    }

    pub fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    pub fn query(&self, cx: &App) -> SharedString {
        self.input.read(cx).value()
    }

    pub fn set_query(
        &mut self,
        query: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query: SharedString = query.into();
        if self.query(cx) == query {
            return;
        }
        self.input
            .update(cx, |s, cx| s.set_value(query, window, cx));
        self.selected = None;
        self.pending_scroll_to_top = true;
        cx.notify();
    }

    pub fn selected_index(&self) -> Option<IndexPath> {
        self.selected
    }

    pub fn pages(&self) -> &[CommandPage] {
        &self.pages
    }

    pub fn current_page(&self) -> Option<&CommandPage> {
        self.pages.last()
    }

    pub fn push_page(&mut self, page: CommandPage, window: &mut Window, cx: &mut Context<Self>) {
        self.pages.push(page);
        if !self.query(cx).is_empty() {
            self.input
                .update(cx, |s, cx| s.set_value(SharedString::default(), window, cx));
        }
        self.selected = None;
        self.pending_scroll_to_top = true;
        cx.notify();
    }

    pub fn pop_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<CommandPage> {
        let popped = self.pages.pop()?;
        if !self.query(cx).is_empty() {
            self.input
                .update(cx, |s, cx| s.set_value(SharedString::default(), window, cx));
        }
        self.selected = None;
        self.pending_scroll_to_top = true;
        cx.notify();
        Some(popped)
    }

    pub fn clear_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pages.is_empty() {
            return;
        }
        self.pages.clear();
        if !self.query(cx).is_empty() {
            self.input
                .update(cx, |s, cx| s.set_value(SharedString::default(), window, cx));
        }
        self.selected = None;
        self.pending_scroll_to_top = true;
        cx.notify();
    }

    fn enabled_paths(&self) -> Vec<(usize, IndexPath)> {
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(flat_ix, row)| match row {
                FlatRow::Item { path, item, .. } if !item.disabled => Some((flat_ix, *path)),
                _ => None,
            })
            .collect()
    }

    fn move_selection(&mut self, nav: CommandNav, window: &mut Window, cx: &mut Context<Self>) {
        struct EnabledMeta;
        impl ListItemMeta for EnabledMeta {}

        let enabled = self.enabled_paths();
        if enabled.is_empty() {
            self.selected = None;
            return;
        }
        let metas: Vec<EnabledMeta> = (0..enabled.len()).map(|_| EnabledMeta).collect();
        let current_pos = self
            .selected
            .and_then(|sel| enabled.iter().position(|(_, p)| *p == sel));
        let mut km = ListKeyManager::new()
            .with_wrap(true)
            .with_typeahead(false)
            .with_page_size(Some(PAGE_JUMP_ITEMS));
        km.update_active_item(current_pos);

        let now = cx.background_executor().now();
        let next_pos = match nav {
            CommandNav::Next => km.set_next_item_active(&metas),
            CommandNav::Prev => km.set_previous_item_active(&metas),
            CommandNav::First => km.set_first_item_active(&metas),
            CommandNav::Last => km.set_last_item_active(&metas),
            CommandNav::PageDown => {
                let stroke = gpui_kit::Keystroke {
                    key: "pagedown".into(),
                    key_char: None,
                    modifiers: Default::default(),
                };
                match km.on_keydown(&stroke, &metas, now) {
                    KeyManagerOutcome::Activated(ix) => Some(ix),
                    _ => None,
                }
            }
            CommandNav::PageUp => {
                if current_pos.is_none() {
                    km.set_last_item_active(&metas)
                } else {
                    let stroke = gpui_kit::Keystroke {
                        key: "pageup".into(),
                        key_char: None,
                        modifiers: Default::default(),
                    };
                    match km.on_keydown(&stroke, &metas, now) {
                        KeyManagerOutcome::Activated(ix) => Some(ix),
                        _ => None,
                    }
                }
            }
        };
        let Some(next_pos) = next_pos else {
            return;
        };
        let (flat_ix, path) = enabled[next_pos];
        self.selected = Some(path);
        let include_header = matches!(
            nav,
            CommandNav::Prev | CommandNav::First | CommandNav::PageUp
        ) && flat_ix > 0
            && matches!(self.rows.get(flat_ix - 1), Some(FlatRow::GroupHeader(_)));
        let scroll_ix = if include_header { flat_ix - 1 } else { flat_ix };
        self.scroll_handle
            .scroll_to_item(scroll_ix, ScrollStrategy::Nearest);
        if let Some(cb) = self.on_select.clone() {
            cb(path, window, cx);
        }
        cx.notify();
    }

    /// Handles navigation, page-stack `Backspace`/`Escape`, and confirm events forwarded from a
    /// decoupled external input or modal header.
    pub fn handle_external_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_key_down(event, true, window, cx);
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        handle_confirm_cancel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_ime_composing(&self.input, cx) {
            return;
        }
        let mods = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        if mods.control && !mods.alt && !mods.platform {
            match key {
                "n" => {
                    self.move_selection(CommandNav::Next, window, cx);
                    cx.stop_propagation();
                    return;
                }
                "p" => {
                    self.move_selection(CommandNav::Prev, window, cx);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        match key {
            "down" => {
                self.move_selection(CommandNav::Next, window, cx);
                cx.stop_propagation();
            }
            "up" => {
                self.move_selection(CommandNav::Prev, window, cx);
                cx.stop_propagation();
            }
            "home" => {
                self.move_selection(CommandNav::First, window, cx);
                cx.stop_propagation();
            }
            "end" => {
                self.move_selection(CommandNav::Last, window, cx);
                cx.stop_propagation();
            }
            "pagedown" => {
                self.move_selection(CommandNav::PageDown, window, cx);
                cx.stop_propagation();
            }
            "pageup" => {
                self.move_selection(CommandNav::PageUp, window, cx);
                cx.stop_propagation();
            }
            "backspace" if self.query(cx).is_empty() && !self.pages.is_empty() => {
                self.pop_page(window, cx);
                cx.stop_propagation();
            }
            "enter" if handle_confirm_cancel => {
                if let Some(path) = self.selected
                    && let Some(cb) = self.on_confirm.clone()
                {
                    cb(path, window, cx);
                    cx.stop_propagation();
                }
            }
            "escape" if handle_confirm_cancel => {
                if !self.pages.is_empty() {
                    self.pop_page(window, cx);
                    cx.stop_propagation();
                } else if let Some(cb) = self.on_cancel.clone() {
                    cb(window, cx);
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }
}

impl Render for CommandState {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ShellTheme::global(cx).theme;
        let rows = Rc::clone(&self.rows);
        let sizes = Rc::clone(&self.item_sizes);
        let selected = self.selected;

        v_virtual_list(
            cx.entity(),
            "mono-command-list",
            sizes,
            move |state, visible_range, window, cx| {
                let mut out = Vec::with_capacity(visible_range.len());
                let entity = cx.entity();
                for flat_ix in visible_range {
                    match &rows[flat_ix] {
                        FlatRow::GroupHeader(title) => {
                            out.push(
                                div()
                                    .w_full()
                                    .h(metrics::CONTROL_H_XS)
                                    .px(metrics::SPACE_8)
                                    .flex_row_dir(cx)
                                    .items_center()
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg_3)
                                    .child(title.clone().test_text(title.clone()))
                                    .into_any_element(),
                            );
                        }
                        FlatRow::Item {
                            path,
                            item,
                            matched_ranges,
                        } => {
                            let path = *path;
                            let disabled = item.disabled;
                            let is_active = selected == Some(path) && !disabled;
                            let bg = if is_active {
                                theme.surface_menu_hover
                            } else {
                                gpui_kit::transparent_black()
                            };
                            let hover_bg = theme.surface_menu_hover;
                            let label = item.label.clone();
                            let inner = match &item.child {
                                Some(render) => render(window, cx),
                                None if !matched_ranges.is_empty() => {
                                    let highlights: Vec<(Range<usize>, HighlightStyle)> =
                                        matched_ranges
                                            .iter()
                                            .cloned()
                                            .map(|range| {
                                                (
                                                    range,
                                                    HighlightStyle {
                                                        color: Some(theme.accent),
                                                        font_weight: Some(FontWeight::SEMIBOLD),
                                                        ..HighlightStyle::default()
                                                    },
                                                )
                                            })
                                            .collect();
                                    div()
                                        .text_size(metrics::FONT_SIZE_SM)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(
                                            StyledText::new(label.clone())
                                                .with_highlights(highlights),
                                        )
                                        .into_any_element()
                                }
                                None => div()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(label.clone())
                                    .into_any_element(),
                            };
                            let entity_hover = entity.clone();
                            let on_confirm = state.on_confirm.clone();
                            let on_select = state.on_select.clone();

                            let row_el = div()
                                .id(item.id.clone())
                                .test_support()
                                .role(Role::ListBoxOption)
                                .aria_label(label.clone())
                                .aria_selected(is_active)
                                .when(is_active, |el| el.aria_active_descendant())
                                .w_full()
                                .h(metrics::MENU_ROW_H)
                                .px(metrics::SPACE_8)
                                .rounded(metrics::RADIUS_SM)
                                .bg(bg)
                                .text_color(if disabled { theme.fg_3 } else { theme.fg })
                                .flex_row_dir(cx)
                                .items_center()
                                .when(!disabled, |el| {
                                    el.cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .on_hover(move |hovered, window, cx| {
                                            if *hovered {
                                                entity_hover.update(cx, |s, cx| {
                                                    if s.selected != Some(path) {
                                                        s.selected = Some(path);
                                                        if let Some(cb) = &on_select {
                                                            cb(path, window, cx);
                                                        }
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
                                            if let Some(cb) = &on_confirm {
                                                cb(path, window, cx);
                                            }
                                        })
                                })
                                .when(disabled, |el| el.cursor_default().opacity(0.55))
                                .child(inner)
                                .a11y_disabled(disabled)
                                .test_text(label)
                                .into_any_element();
                            out.push(row_el);
                        }
                    }
                }
                out
            },
        )
        .track_scroll(&self.scroll_handle)
        .w_full()
        .flex_1()
        .min_h_0()
    }
}

/// Pure-GPUI command palette built on `Input` + `v_virtual_list` with fuzzy match scoring,
/// inline highlights, loading rows, and nested [`CommandPage`] stack.
#[derive(IntoElement)]
pub struct MonoCommand {
    state: Entity<CommandState>,
    searchable: bool,
    filterable: bool,
    loading: bool,
    bordered: bool,
    list_box: bool,
    list_id: Option<ElementId>,
    list_aria_label: Option<SharedString>,
    max_h: Option<DefiniteLength>,
    controlled_selected: Option<IndexPath>,
    groups: Vec<MonoCommandGroup>,
    unsectioned: Vec<MonoCommandItem>,
    empty: Option<SlotRenderer>,
    header: Option<SlotRenderer>,
    footer: Option<SlotRenderer>,
    on_confirm: Option<ConfirmCallback>,
    on_select: Option<ConfirmCallback>,
    on_cancel: Option<CancelCallback>,
}

impl_debug_non_exhaustive!(MonoCommand, searchable, filterable, loading, bordered);

macro_rules! command_slot_builders {
    ($($name:ident),*) => {$(
        pub fn $name<F, E>(mut self, f: F) -> Self
        where
            F: Fn(&CommandState, &mut Window, &mut App) -> E + 'static,
            E: IntoElement,
        {
            self.$name = Some(Rc::new(move |state, window, cx| {
                f(state, window, cx).into_any_element()
            }));
            self
        }
    )*};
}

impl MonoCommand {
    pub fn new(state: &Entity<CommandState>) -> Self {
        Self {
            state: state.clone(),
            searchable: true,
            filterable: true,
            loading: false,
            bordered: true,
            list_box: true,
            list_id: None,
            list_aria_label: None,
            max_h: None,
            controlled_selected: None,
            groups: Vec::new(),
            unsectioned: Vec::new(),
            empty: None,
            header: None,
            footer: None,
            on_confirm: None,
            on_select: None,
            on_cancel: None,
        }
    }

    builder_setters! {
        searchable: bool;
        filterable: bool;
        loading: bool;
        bordered: bool;
        list_box: bool;
        opt_into list_id: ElementId;
        opt_into list_aria_label: SharedString;
        opt_into max_h: DefiniteLength;
        into controlled_selected: Option<IndexPath>;
        opt_rc on_confirm: (IndexPath, &mut Window, &mut App);
        opt_rc on_select: (IndexPath, &mut Window, &mut App);
        opt_rc on_cancel: (&mut Window, &mut App);
    }

    command_slot_builders!(empty, header, footer);

    pub fn item(mut self, item: MonoCommandItem) -> Self {
        self.unsectioned.push(item);
        self
    }

    pub fn group(mut self, group: MonoCommandGroup) -> Self {
        self.groups.push(group);
        self
    }
}

impl RenderOnce for MonoCommand {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = ShellTheme::global(cx).theme;
        let rem = window.rem_size();
        let row_h = metrics::MENU_ROW_H.to_pixels(rem);
        let hdr_h = metrics::CONTROL_H_XS.to_pixels(rem);

        let query = if self.filterable {
            self.state.read(cx).query(cx)
        } else {
            SharedString::default()
        };
        let query_trimmed = query.trim();

        let mut all_groups = self.groups;
        if !self.unsectioned.is_empty() {
            all_groups.insert(
                0,
                MonoCommandGroup {
                    label: None,
                    items: self.unsectioned,
                },
            );
        }

        let mut flat_rows = Vec::new();
        let mut sizes = Vec::new();
        let mut matched_items = 0_usize;

        for (section_ix, group) in all_groups.into_iter().enumerate() {
            let mut section_rows: Vec<(f32, usize, IndexPath, MonoCommandItem, Vec<Range<usize>>)> =
                Vec::new();
            for (item_ix, item) in group.items.into_iter().enumerate() {
                if !self.filterable || query_trimmed.is_empty() {
                    section_rows.push((
                        1.0,
                        item_ix,
                        IndexPath::new(item_ix).section(section_ix),
                        item,
                        Vec::new(),
                    ));
                } else {
                    let kw_refs: Vec<&str> = item.keywords.iter().map(AsRef::as_ref).collect();
                    if let Some(m) = fuzzy_score(query_trimmed, item.label.as_ref(), &kw_refs) {
                        section_rows.push((
                            m.score,
                            item_ix,
                            IndexPath::new(item_ix).section(section_ix),
                            item,
                            m.matched_ranges,
                        ));
                    }
                }
            }
            if section_rows.is_empty() {
                continue;
            }
            if self.filterable && !query_trimmed.is_empty() {
                section_rows.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            }
            if let Some(title) = group.label {
                flat_rows.push(FlatRow::GroupHeader(title));
                sizes.push(size(DEFAULT_ITEM_W, hdr_h));
            }
            for (_, _, path, item, matched_ranges) in section_rows {
                matched_items += 1;
                flat_rows.push(FlatRow::Item {
                    path,
                    item,
                    matched_ranges,
                });
                sizes.push(size(DEFAULT_ITEM_W, row_h));
            }
        }

        let total_list_h: Pixels = sizes.iter().fold(px(0.), |acc, s| acc + s.height);

        let controlled_selected = self.controlled_selected;
        let (focus_handle, input_state) = self.state.update(cx, |s, _| {
            s.rows = Rc::new(flat_rows);
            s.item_sizes = Rc::new(sizes);
            s.on_confirm = self.on_confirm;
            s.on_select = self.on_select;
            s.on_cancel = self.on_cancel;
            if let Some(controlled) = controlled_selected {
                s.selected = Some(controlled);
            }
            if s.selected.is_none()
                || !s
                    .enabled_paths()
                    .iter()
                    .any(|(_, p)| Some(*p) == s.selected)
            {
                s.selected = s.enabled_paths().first().map(|(_, p)| *p);
            }
            if std::mem::take(&mut s.pending_scroll_to_top) && !s.rows.is_empty() {
                s.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
            }
            (s.focus_handle.clone(), s.input.clone())
        });

        let header_el = self
            .header
            .as_ref()
            .map(|f| self.state.update(cx, |s, cx| f(s, window, cx)));
        let footer_el = self
            .footer
            .as_ref()
            .map(|f| self.state.update(cx, |s, cx| f(s, window, cx)));
        let show_loading_rows = self.loading && matched_items == 0;
        let empty_el = (!self.loading && matched_items == 0).then(|| match &self.empty {
            Some(f) => self.state.update(cx, |s, cx| f(s, window, cx)),
            None => div()
                .py(metrics::SPACE_16)
                .w_full()
                .flex()
                .justify_center()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg_3)
                .child("No matches")
                .into_any_element(),
        });

        let state_for_keys = self.state.clone();
        let root_id = ElementId::from(("mono-command", self.state.entity_id()));
        let loading = self.loading;

        let list_id = self
            .list_id
            .unwrap_or_else(|| ("mono-command-list-box", self.state.entity_id()).into());
        let list_box = self.list_box;
        let list_aria_label = self.list_aria_label;
        let list_section: AnyElement = if show_loading_rows {
            let loading_row_h = row_h;
            let skel_rows = (0..DEFAULT_LOADING_ROWS).map(|ix| {
                div()
                    .id((root_id.clone(), format!("cmd-skel-{ix}")))
                    .test_support()
                    .w_full()
                    .h(loading_row_h)
                    .px(metrics::SPACE_8)
                    .flex()
                    .items_center()
                    .child(
                        MonoSkeleton::new((root_id.clone(), format!("cmd-skel-line-{ix}")))
                            .shape(MonoSkeletonShape::Line)
                            .w_full()
                            .h(metrics::FONT_SIZE_SM.to_pixels(rem))
                            .theme(theme),
                    )
            });
            div()
                .id(list_id)
                .when(list_box, |el| el.role(Role::ListBox))
                .when_some(list_aria_label, |el, label| el.aria_label(label))
                .w_full()
                .flex()
                .flex_col()
                .a11y_synthetic_children(move |b| {
                    if loading {
                        b.parent_node().set_busy();
                    }
                })
                .children(skel_rows)
                .into_any_element()
        } else if let Some(empty) = empty_el {
            div()
                .id(list_id)
                .when(list_box, |el| el.role(Role::ListBox))
                .when_some(list_aria_label, |el, label| el.aria_label(label))
                .w_full()
                .flex()
                .flex_col()
                .child(empty)
                .into_any_element()
        } else {
            let list_min_h = if self.max_h.is_some() {
                total_list_h.min(DEFAULT_VIRTUAL_MIN_H)
            } else {
                total_list_h
            };
            div()
                .id(list_id)
                .when(list_box, |el| el.role(Role::ListBox))
                .when_some(list_aria_label, |el, label| el.aria_label(label))
                .w_full()
                .h(total_list_h)
                .flex_1()
                .min_h(list_min_h)
                .flex()
                .flex_col()
                .child(self.state)
                .into_any_element()
        };

        fn style_command_container<E: Styled + ParentElement + gpui_kit::prelude::FluentBuilder>(
            el: E,
            max_h: Option<DefiniteLength>,
            bordered: bool,
            theme: &rv_ui_kit::theme::MonoTheme,
            children: Vec<AnyElement>,
        ) -> E {
            el.w_full()
                .when_some(max_h, |el, h| el.max_h(h))
                .flex()
                .flex_col()
                .p(metrics::SPACE_6)
                .gap(metrics::SPACE_4)
                .bg(theme.bg_elev)
                .when(bordered, |el| {
                    el.border_1()
                        .border_color(theme.border_strong)
                        .rounded(metrics::RADIUS_LG)
                })
                .children(children)
        }

        let mut children: Vec<AnyElement> = Vec::with_capacity(4);
        if let Some(hdr) = header_el {
            children.push(hdr);
        }
        if self.searchable {
            children.push(
                MonoInput::new(&input_state, theme)
                    .size(ControlSize::Default)
                    .prefix(Icon::new(IconName::Search).small().text_color(theme.fg_3))
                    .cleanable(true)
                    .into_any_element(),
            );
        }
        children.push(list_section);
        if let Some(ftr) = footer_el {
            children.push(ftr);
        }

        let searchable = self.searchable;
        let container: AnyElement = if searchable {
            let confirm_state = state_for_keys.clone();
            let dismiss_state = state_for_keys.clone();
            style_command_container(
                BaseCombobox::new(root_id)
                    .open(true)
                    .focus_handle(&focus_handle)
                    .on_confirm(move |window, cx| {
                        confirm_state.update(cx, |s, cx| {
                            if is_ime_composing(&s.input, cx) {
                                return;
                            }
                            if let Some(path) = s.selected
                                && let Some(cb) = s.on_confirm.clone()
                            {
                                cb(path, window, cx);
                            }
                        });
                    })
                    .on_dismiss(move |window, cx| {
                        dismiss_state.update(cx, |s, cx| {
                            if is_ime_composing(&s.input, cx) {
                                return;
                            }
                            if !s.pages.is_empty() {
                                s.pop_page(window, cx);
                            } else if let Some(cb) = s.on_cancel.clone() {
                                cb(window, cx);
                            }
                        });
                    }),
                self.max_h,
                self.bordered,
                &theme,
                children,
            )
            .into_any_element()
        } else {
            style_command_container(
                div().id(root_id).test_support().track_focus(&focus_handle),
                self.max_h,
                self.bordered,
                &theme,
                children,
            )
            .into_any_element()
        };

        div()
            .w_full()
            .capture_key_down(move |event, window, cx| {
                state_for_keys.update(cx, |s, cx| {
                    s.handle_key_down(event, !searchable, window, cx);
                });
            })
            .child(container)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::{TestQueryExt as _, TestWindowExt};
    use gpui_kit::{Context, MouseMoveEvent, PlatformInput, Render, TestAppContext, point, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;

    struct CommandHarness {
        state: Entity<CommandState>,
        confirmed: Rc<Cell<Option<IndexPath>>>,
    }

    impl Render for CommandHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let confirmed = Rc::clone(&self.confirmed);
            div().size_full().child(
                MonoCommand::new(&self.state)
                    .searchable(false)
                    .filterable(false)
                    .bordered(false)
                    .group(
                        MonoCommandGroup::new()
                            .label("ACTIONS")
                            .item(MonoCommandItem::new("cmd-enabled", "Open library"))
                            .item(
                                MonoCommandItem::new("cmd-disabled", "Unavailable").disabled(true),
                            ),
                    )
                    .on_confirm(move |ix, _, _| confirmed.set(Some(ix))),
            )
        }
    }

    #[gpui_kit::test]
    fn command_rows_show_pointing_hand_when_enabled_and_default_when_disabled(
        cx: &mut TestAppContext,
    ) {
        let confirmed = Rc::new(Cell::new(None));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(420.), px(260.))),
            |window, cx| {
                let state = cx.new(|cx| CommandState::new(window, cx));
                let confirmed = Rc::clone(&confirmed);
                cx.new(|_| CommandHarness { state, confirmed })
            },
        );

        let cursor_at = |cx: &mut TestAppContext, pos: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.update_window(window, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: pos,
                        ..Default::default()
                    }),
                    cx,
                );
                window.render_frame(cx);
            })
            .expect("move pointer");
            cx.update(|cx| {
                cx.debug_state()["windows"][0]["cursor_style"]
                    .as_str()
                    .map(str::to_owned)
            })
        };

        let (enabled_bounds, disabled_bounds) = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                (
                    window.find("cmd-enabled").bounds(),
                    window.find("cmd-disabled").bounds(),
                )
            })
            .expect("measure rows");

        assert_eq!(
            cursor_at(cx, enabled_bounds.center()).as_deref(),
            Some("PointingHand"),
        );
        assert_eq!(
            cursor_at(
                cx,
                point(enabled_bounds.center().x, enabled_bounds.top() + px(1.))
            )
            .as_deref(),
            Some("PointingHand"),
        );
        assert_ne!(
            cursor_at(cx, disabled_bounds.center()).as_deref(),
            Some("PointingHand"),
        );

        cx.update_window(window, |_, window, cx| {
            window.click("cmd-enabled", cx);
            window.render_frame(cx);
        })
        .expect("click enabled row");
        assert_eq!(confirmed.get(), Some(IndexPath::new(0).section(0)));
    }

    #[gpui_kit::test]
    fn command_fuzzy_ranks_preserves_selection_on_noop_set_query_and_pops_subpages(
        cx: &mut TestAppContext,
    ) {
        let cancelled = Rc::new(Cell::new(0_usize));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        struct FuzzyCommandHarness {
            state: Entity<CommandState>,
            loading: bool,
            cancelled: Rc<Cell<usize>>,
        }
        impl Render for FuzzyCommandHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let cancelled = Rc::clone(&self.cancelled);
                div().size_full().p_2().child(
                    MonoCommand::new(&self.state)
                        .loading(self.loading)
                        .group(
                            MonoCommandGroup::new()
                                .label("COMMANDS")
                                .item(MonoCommandItem::new("c-mid", "Export Track"))
                                .item(MonoCommandItem::new("c-best", "Track Info"))
                                .item(MonoCommandItem::new("c-third", "Analyze Track Waveform")),
                        )
                        .on_cancel(move |_, _| cancelled.set(cancelled.get() + 1)),
                )
            }
        }
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(420.), px(320.))),
            |window, cx| {
                let state = cx.new(|cx| CommandState::new(window, cx));
                let cancelled = Rc::clone(&cancelled);
                cx.new(|_| FuzzyCommandHarness {
                    state,
                    loading: false,
                    cancelled,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let state = entity.read(cx).state.clone();
            state.update(cx, |s, cx| {
                s.set_query("tra", window, cx);
            });
            window.render_frame(cx);

            // Best prefix match "Track Info" (c-best) must rank above "Export Track" (c-mid).
            let options = window.find_all_by_role(Role::ListBoxOption);
            assert_eq!(options.len(), 3);
            assert_eq!(options[0].label(), Some("Track Info"));
            assert_eq!(
                state.read(cx).selected_index(),
                Some(IndexPath::new(1).section(0))
            );

            // Step to second item, then re-issue identical `set_query("tra")` -> must NOT wipe selection!
            let focus = state.read(cx).focus_handle.clone();
            focus.focus(window, cx);
            window.press("down", cx);
            window.render_frame(cx);
            let chosen = state.read(cx).selected_index();
            assert_eq!(chosen, Some(IndexPath::new(0).section(0)));
            state.update(cx, |s, cx| s.set_query("tra", window, cx));
            window.render_frame(cx);
            assert_eq!(state.read(cx).selected_index(), chosen);

            // Sub-page stack: Backspace on non-empty query doesn't pop; Escape pops sub-page before cancel!
            state.update(cx, |s, cx| {
                s.push_page(CommandPage::new("sub", "EQ Presets"), window, cx);
            });
            window.render_frame(cx);
            assert_eq!(state.read(cx).pages().len(), 1);
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(state.read(cx).pages().is_empty());
            assert_eq!(cancelled.get(), 0);
            window.press("escape", cx);
            assert_eq!(cancelled.get(), 1);

            // Loading state suppresses "No matches" collapse when query matches 0 items.
            entity.update(cx, |h, cx| {
                h.loading = true;
                h.state
                    .update(cx, |s, cx| s.set_query("zzzzzz", window, cx));
                cx.notify();
            });
            window.render_frame(cx);
            assert!(
                !gpui_kit::base::test_support::texts(window)
                    .iter()
                    .any(|t| t.text() == "No matches")
            );
        })
        .unwrap();
    }
}
