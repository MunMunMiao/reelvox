use std::rc::Rc;

use gpui_kit::base::{
    LogicalStyledExt as _, Table as BaseTable, TableHead, TableRow, TestSupportExt as _,
    TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, Entity, FocusHandle, FontWeight, IntoElement,
    KeyBinding, KeyDownEvent, MouseButton, ParentElement, Pixels, Rems, RenderOnce, SharedString,
    Styled, Window, actions, div, px, rems,
};

actions!(rv_kv_table, [InlineEditTabNext, InlineEditTabPrev]);
const KV_ROW_KEY_CONTEXT: &str = "RvKvTableRow";

pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", InlineEditTabNext, Some(KV_ROW_KEY_CONTEXT)),
        KeyBinding::new("shift-tab", InlineEditTabPrev, Some(KV_ROW_KEY_CONTEXT)),
    ]);
}

use super::super::control_size::ControlSize;
use super::super::input::{InputState, MonoInput};
use super::super::surface_card::SurfaceCard;
use rv_ui_kit::cdk::text_field::is_ime_composing;
use rv_ui_kit::elevation::focus_ring_on_surface;
use rv_ui_kit::theme::{MonoTheme, metrics};

const HAIRLINE_PX: Pixels = px(1.);
const DEFAULT_KEY_COL_W: Rems = rems(160.0 / rv_core::REM_BASE_PX);
const KV_ROW_MIN_H: Rems = rems(32.0 / rv_core::REM_BASE_PX);

type RowClickCallback = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type RowDoubleClickCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type RowVoidCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type RowCommitCallback = Rc<dyn Fn(&SharedString, &mut Window, &mut App)>;
type RowTabCallback = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// Pure inline-editing state machine for [`KeyValueTable`] cells.
///
/// Tracks selected row, active editing row, draft vs original value for `Escape` revert,
/// and `Tab` / `Shift+Tab` advancement across writable row indices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineCellEditState {
    pub selected_row: Option<usize>,
    pub editing_row: Option<usize>,
    pub draft: SharedString,
    pub original: SharedString,
}

impl InlineCellEditState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn select(&mut self, row: usize) {
        self.selected_row = Some(row);
        if self.editing_row != Some(row) {
            self.editing_row = None;
        }
    }

    pub fn begin_edit(&mut self, row: usize, current_value: impl Into<SharedString>) {
        let value = current_value.into();
        self.selected_row = Some(row);
        self.editing_row = Some(row);
        self.original = value.clone();
        self.draft = value;
    }

    pub fn set_draft(&mut self, draft: impl Into<SharedString>) {
        self.draft = draft.into();
    }

    pub fn commit(&mut self) -> Option<(usize, SharedString)> {
        let row = self.editing_row.take()?;
        let committed = self.draft.clone();
        self.original = committed.clone();
        Some((row, committed))
    }

    pub fn cancel(&mut self) -> Option<(usize, SharedString)> {
        let row = self.editing_row.take()?;
        self.draft = self.original.clone();
        Some((row, self.original.clone()))
    }

    pub fn advance_writable(&mut self, writable_rows: &[usize], reverse: bool) -> Option<usize> {
        if writable_rows.is_empty() {
            return None;
        }
        let current = self.editing_row.or(self.selected_row);
        let next = match current.and_then(|c| writable_rows.iter().position(|&r| r == c)) {
            Some(pos) if reverse => {
                if pos == 0 {
                    writable_rows[writable_rows.len() - 1]
                } else {
                    writable_rows[pos - 1]
                }
            }
            Some(pos) => writable_rows[(pos + 1) % writable_rows.len()],
            None if reverse => writable_rows[writable_rows.len() - 1],
            None => writable_rows[0],
        };
        self.selected_row = Some(next);
        self.editing_row = Some(next);
        Some(next)
    }

    pub fn is_selected(&self, row: usize) -> bool {
        self.selected_row == Some(row)
    }

    pub fn is_editing(&self, row: usize) -> bool {
        self.editing_row == Some(row)
    }
}

/// Entry inside a [`KeyValueTable`]: either a data row or a full-width section banner.
#[derive(Debug)]
pub enum KeyValueTableEntry {
    Section { id: ElementId, title: SharedString },
    Row(Box<KeyValueTableRow>),
}

/// One row of a [`KeyValueTable`].
pub struct KeyValueTableRow {
    id: ElementId,
    label_id: Option<ElementId>,
    key_label: SharedString,
    key_badge: Option<AnyElement>,
    value: AnyElement,
    trailing: Vec<AnyElement>,
    active: bool,
    selected: bool,
    editable: bool,
    editing: bool,
    edit_input: Option<Entity<InputState>>,
    focus_handle: Option<FocusHandle>,
    on_click: Option<RowClickCallback>,
    on_double_click: Option<RowDoubleClickCallback>,
    on_key_double_click: Option<RowDoubleClickCallback>,
    on_start_edit: Option<RowVoidCallback>,
    on_commit_edit: Option<RowCommitCallback>,
    on_cancel_edit: Option<RowVoidCallback>,
    on_tab_edit: Option<RowTabCallback>,
}

impl_debug_non_exhaustive!(
    KeyValueTableRow,
    id,
    key_label,
    active,
    selected,
    editable,
    editing
);

impl KeyValueTableRow {
    pub fn new(
        id: impl Into<ElementId>,
        key_label: impl Into<SharedString>,
        value: impl IntoElement,
    ) -> Self {
        Self {
            id: id.into(),
            label_id: None,
            key_label: key_label.into(),
            key_badge: None,
            value: value.into_any_element(),
            trailing: Vec::new(),
            active: false,
            selected: false,
            editable: false,
            editing: false,
            edit_input: None,
            focus_handle: None,
            on_click: None,
            on_double_click: None,
            on_key_double_click: None,
            on_start_edit: None,
            on_commit_edit: None,
            on_cancel_edit: None,
            on_tab_edit: None,
        }
    }

    /// Creates a row showing a muted italic `<multiple values>` placeholder (multi-track batch edit).
    pub fn multiple_values(
        id: impl Into<ElementId>,
        key_label: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        let label: SharedString = placeholder.into();
        let value = div()
            .px(metrics::SPACE_4)
            .py(metrics::SPACE_2)
            .rounded(metrics::RADIUS_XS)
            .bg(theme.bg_subtle)
            .text_size(metrics::FONT_SIZE_XS)
            .italic()
            .text_color(theme.fg_3)
            .truncate()
            .child(label.clone().test_text(label));
        Self::new(id, key_label, value)
    }

    builder_setters! {
        opt_into label_id: ElementId;
        opt_el key_badge;
        active: bool;
        selected: bool;
        editable: bool;
        editing: bool;
        opt_ref_clone edit_input -> edit_input: Entity<InputState>;
        opt_ref_clone track_focus -> focus_handle: FocusHandle;
        opt_rc on_click: (&ClickEvent, &mut Window, &mut App);
        opt_rc on_double_click: (&mut Window, &mut App);
        opt_rc on_key_double_click: (&mut Window, &mut App);
        opt_rc on_start_edit: (&mut Window, &mut App);
        opt_rc on_commit_edit: (&SharedString, &mut Window, &mut App);
        opt_rc on_cancel_edit: (&mut Window, &mut App);
        opt_rc on_tab_edit: (bool, &mut Window, &mut App);
    }

    pub fn trailing(mut self, el: impl IntoElement) -> Self {
        self.trailing.push(el.into_any_element());
        self
    }
}

/// Clean 2-column key-value table with subtle `bg` / `bg_row_alt` zebra striping,
/// standardized `bg_sel` / `bg_hover` contrast, and inline cell editing support.
#[derive(IntoElement)]
pub struct KeyValueTable {
    id: ElementId,
    header_id: Option<ElementId>,
    key_col_id: Option<ElementId>,
    val_col_id: Option<ElementId>,
    key_header: Option<SharedString>,
    val_header: Option<SharedString>,
    key_col_width: Rems,
    entries: Vec<KeyValueTableEntry>,
    footer: Option<AnyElement>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(KeyValueTable, id);

impl KeyValueTable {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            header_id: None,
            key_col_id: None,
            val_col_id: None,
            key_header: None,
            val_header: None,
            key_col_width: DEFAULT_KEY_COL_W,
            entries: Vec::new(),
            footer: None,
            theme,
        }
    }

    builder_setters! {
        key_col_width: Rems;
        opt_el footer;
    }

    pub fn header(
        mut self,
        header_id: impl Into<ElementId>,
        key_col_id: impl Into<ElementId>,
        val_col_id: impl Into<ElementId>,
        key_title: impl Into<SharedString>,
        val_title: impl Into<SharedString>,
    ) -> Self {
        self.header_id = Some(header_id.into());
        self.key_col_id = Some(key_col_id.into());
        self.val_col_id = Some(val_col_id.into());
        self.key_header = Some(key_title.into());
        self.val_header = Some(val_title.into());
        self
    }

    pub fn section(mut self, id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        self.entries.push(KeyValueTableEntry::Section {
            id: id.into(),
            title: title.into(),
        });
        self
    }

    pub fn row(mut self, row: KeyValueTableRow) -> Self {
        self.entries.push(KeyValueTableEntry::Row(Box::new(row)));
        self
    }
}

impl RenderOnce for KeyValueTable {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let key_w = self.key_col_width;
        let has_header = self.header_id.is_some()
            && self.key_col_id.is_some()
            && self.val_col_id.is_some()
            && self.key_header.is_some()
            && self.val_header.is_some();
        let data_rows = self
            .entries
            .iter()
            .filter(|e| matches!(e, KeyValueTableEntry::Row(_)))
            .count();
        let total_rows = data_rows + usize::from(has_header);

        let mut table = BaseTable::new(self.id.clone())
            .column_count(2)
            .row_count(total_rows)
            .w_full()
            .flex()
            .flex_col();

        if let (Some(hid), Some(kid), Some(vid), Some(kh), Some(vh)) = (
            self.header_id,
            self.key_col_id,
            self.val_col_id,
            self.key_header,
            self.val_header,
        ) {
            table = table.child(
                TableRow::new(hid, 1)
                    .w_full()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .px(metrics::SPACE_12)
                    .py(metrics::SPACE_6)
                    .bg(theme.surface_card_subtle)
                    .border_b(HAIRLINE_PX)
                    .border_color(theme.divider_subtle)
                    .child(
                        TableHead::new(kid, 1)
                            .w(key_w)
                            .flex_shrink_0()
                            .text_size(metrics::FONT_SIZE_XS)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg_2)
                            .text_start(cx)
                            .child(kh.clone().test_text(kh)),
                    )
                    .child(
                        TableHead::new(vid, 2)
                            .flex_1()
                            .min_w_0()
                            .text_size(metrics::FONT_SIZE_XS)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg_2)
                            .text_start(cx)
                            .child(vh.clone().test_text(vh)),
                    ),
            );
        }

        let total = self.entries.len();
        let has_footer = self.footer.is_some();
        let mut stripe = 0usize;
        let mut next_row_index = if has_header { 2usize } else { 1usize };
        let ring = focus_ring_on_surface(&theme);
        for (ix, entry) in self.entries.into_iter().enumerate() {
            let is_last = ix + 1 == total && !has_footer;
            match entry {
                KeyValueTableEntry::Section { id, title } => {
                    stripe = 0;
                    table = table.child(
                        div()
                            .id(id)
                            .test_support()
                            .w_full()
                            .px(metrics::SPACE_12)
                            .py(metrics::SPACE_4)
                            .bg(theme.surface_card_subtle)
                            .border_b(HAIRLINE_PX)
                            .border_color(theme.divider_subtle)
                            .text_size(metrics::FONT_SIZE_XS)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg_2)
                            .text_start(cx)
                            .child(title.clone().test_text(title)),
                    );
                }
                KeyValueTableEntry::Row(row) => {
                    let row = *row;
                    let is_selected = row.selected || row.active;
                    let row_bg = if is_selected {
                        theme.bg_sel
                    } else if stripe % 2 == 1 {
                        theme.bg_row_alt
                    } else {
                        theme.bg
                    };
                    stripe += 1;

                    let key_label = row.key_label;
                    let mut key_inner = div()
                        .w(key_w)
                        .min_h(metrics::CONTROL_H_SM)
                        .flex_shrink_0()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_4)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(metrics::FONT_SIZE_XS)
                                .text_color(theme.fg_2)
                                .text_start(cx)
                                .child(key_label.clone().test_text(key_label)),
                        )
                        .when_some(row.key_badge, |el, badge| el.child(badge));
                    if let Some(on_key_dbl) = row.on_key_double_click {
                        key_inner =
                            key_inner.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                                if ev.click_count >= 2 {
                                    on_key_dbl(window, cx);
                                    cx.stop_propagation();
                                }
                            });
                    }
                    let key_cell = if let Some(lid) = row.label_id {
                        key_inner.id(lid).test_support().into_any_element()
                    } else {
                        key_inner.into_any_element()
                    };

                    let interactive = row.on_click.is_some()
                        || row.on_double_click.is_some()
                        || row.editable
                        || row.on_start_edit.is_some()
                        || row.focus_handle.is_some();

                    let value_body = if row.editing
                        && let Some(input_state) = row.edit_input.as_ref()
                    {
                        MonoInput::new(input_state, theme)
                            .id((row.id.clone(), "inline-input"))
                            .size(ControlSize::Compact)
                            .into_any_element()
                    } else {
                        row.value
                    };

                    let row_focus = if interactive {
                        Some(row.focus_handle.unwrap_or_else(|| {
                            window
                                .use_keyed_state(
                                    (
                                        ElementId::from((self.id.clone(), "kv-focus")),
                                        SharedString::from(format!("{:?}", row.id)),
                                    ),
                                    cx,
                                    |_, cx| cx.focus_handle(),
                                )
                                .read(cx)
                                .clone()
                        }))
                    } else {
                        None
                    };

                    let row_index = next_row_index;
                    next_row_index += 1;
                    let mut tr = TableRow::new(row.id.clone(), row_index)
                        .when_some(row_focus.clone(), |el, handle| el.track_focus(&handle))
                        .w_full()
                        .min_h(KV_ROW_MIN_H)
                        .px(metrics::SPACE_12)
                        .py(metrics::SPACE_4)
                        .bg(row_bg)
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_8)
                        .when(is_selected, |el| el.aria_selected(true))
                        .when(!is_last, |el| {
                            el.border_b(HAIRLINE_PX).border_color(theme.divider_subtle)
                        })
                        .when(interactive, |el| {
                            let ring = ring.clone();
                            el.cursor_pointer()
                                .focus_visible(move |s| s.shadow(ring.clone()))
                        })
                        .when(interactive && !is_selected, |el| {
                            el.hover(move |s| s.bg(theme.bg_hover))
                        })
                        .child(key_cell)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex_row_dir(cx)
                                .items_center()
                                .gap(metrics::SPACE_6)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(metrics::FONT_SIZE_SM)
                                        .text_color(theme.fg)
                                        .child(value_body),
                                )
                                .when(!row.trailing.is_empty(), |val| {
                                    val.child(
                                        div()
                                            .flex_shrink_0()
                                            .flex_row_dir(cx)
                                            .items_center()
                                            .gap(metrics::SPACE_4)
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .children(row.trailing),
                                    )
                                }),
                        );

                    if let Some(on_dbl) = row.on_double_click {
                        tr = tr.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                            if ev.click_count >= 2 {
                                on_dbl(window, cx);
                                cx.stop_propagation();
                            }
                        });
                    }

                    let on_click = row.on_click;
                    let on_start = row.on_start_edit;
                    let on_commit = row.on_commit_edit;
                    let on_cancel = row.on_cancel_edit;
                    let on_tab = row.on_tab_edit;
                    let editing = row.editing;
                    let editable = row.editable;
                    let edit_input = row.edit_input;

                    if on_click.is_some() || (editable && on_start.is_some()) {
                        let on_start_click = on_start.clone();
                        let click_focus = row_focus.clone();
                        tr = tr.on_click(move |ev, window, cx| {
                            if is_selected
                                && editable
                                && !editing
                                && let Some(start) = &on_start_click
                            {
                                start(window, cx);
                            } else {
                                if let Some(fh) = &click_focus {
                                    fh.focus(window, cx);
                                }
                                if let Some(click) = &on_click {
                                    click(ev, window, cx);
                                }
                            }
                        });
                    }

                    if let Some(tab) = on_tab.clone() {
                        let tab_next = Rc::clone(&tab);
                        let tab_prev = tab;
                        tr = tr
                            .key_context(KV_ROW_KEY_CONTEXT)
                            .on_action(move |_: &InlineEditTabNext, window, cx| {
                                tab_next(false, window, cx);
                                cx.stop_propagation();
                            })
                            .on_action(move |_: &InlineEditTabPrev, window, cx| {
                                tab_prev(true, window, cx);
                                cx.stop_propagation();
                            });
                    }

                    if on_start.is_some()
                        || on_commit.is_some()
                        || on_cancel.is_some()
                        || on_tab.is_some()
                    {
                        let key_focus = row_focus;
                        tr = tr.capture_key_down(move |ev: &KeyDownEvent, window, cx| {
                            let key = ev.keystroke.key.as_str();
                            let mods = ev.keystroke.modifiers;
                            if editing {
                                if key == "escape" {
                                    if let Some(cancel) = &on_cancel {
                                        cancel(window, cx);
                                    }
                                    if let Some(fh) = &key_focus {
                                        fh.focus(window, cx);
                                    }
                                    cx.stop_propagation();
                                } else if key == "tab"
                                    && !mods.control
                                    && !mods.alt
                                    && !mods.platform
                                {
                                    if let Some(tab) = &on_tab {
                                        tab(mods.shift, window, cx);
                                        cx.stop_propagation();
                                    }
                                } else if key == "enter" && !ev.is_held && !mods.modified() {
                                    if let Some(input) = &edit_input
                                        && is_ime_composing(input, cx)
                                    {
                                        return;
                                    }
                                    if let (Some(commit), Some(input)) = (&on_commit, &edit_input) {
                                        let next = input.read(cx).value();
                                        commit(&next, window, cx);
                                        if let Some(fh) = &key_focus {
                                            fh.focus(window, cx);
                                        }
                                        cx.stop_propagation();
                                    }
                                }
                            } else if !mods.modified()
                                && ((key == "f2") || (key == "enter" && !ev.is_held))
                                && let Some(start) = &on_start
                            {
                                start(window, cx);
                                cx.stop_propagation();
                            } else if key == "tab"
                                && !mods.control
                                && !mods.alt
                                && !mods.platform
                                && let Some(tab) = &on_tab
                            {
                                tab(mods.shift, window, cx);
                                cx.stop_propagation();
                            }
                        });
                    }

                    table = table.child(tr);
                }
            }
        }

        let mut card = SurfaceCard::stage(theme)
            .id((self.id, "frame"))
            .rounded(metrics::RADIUS_CARD)
            .w_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(table);
        if let Some(footer) = self.footer {
            card = card.child(footer);
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Focusable as _, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::RefCell;

    #[test]
    fn inline_cell_edit_state_supports_begin_commit_cancel_and_tab_advance() {
        let mut st = InlineCellEditState::new();
        st.select(0);
        assert!(st.is_selected(0));
        assert!(!st.is_editing(0));

        st.begin_edit(0, "Original");
        assert!(st.is_editing(0));
        st.set_draft("Edited");
        assert_eq!(st.cancel(), Some((0, "Original".into())));
        assert!(!st.is_editing(0));
        assert_eq!(st.draft, "Original");

        st.begin_edit(0, "Original");
        st.set_draft("Saved");
        assert_eq!(st.commit(), Some((0, "Saved".into())));

        assert_eq!(st.advance_writable(&[0, 2, 4], false), Some(2));
        assert_eq!(st.advance_writable(&[0, 2, 4], true), Some(0));
        assert_eq!(st.advance_writable(&[0, 2, 4], true), Some(4));
    }

    struct KeyValueHarness {
        theme: MonoTheme,
        edit: Rc<RefCell<InlineCellEditState>>,
        values: Rc<RefCell<[SharedString; 2]>>,
        inputs: [Entity<InputState>; 2],
        key_dbl_hits: Rc<std::cell::Cell<usize>>,
    }

    impl Render for KeyValueHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let st = self.edit.borrow().clone();
            let values = self.values.borrow().clone();
            let view = cx.entity();
            let mut tbl = KeyValueTable::new("kv-tbl", self.theme)
                .header("kv-hdr", "kv-col-k", "kv-col-v", "Field", "Value");

            for ix in 0..2 {
                let edit_click = Rc::clone(&self.edit);
                let edit_start = Rc::clone(&self.edit);
                let edit_commit = Rc::clone(&self.edit);
                let edit_cancel = Rc::clone(&self.edit);
                let edit_tab = Rc::clone(&self.edit);
                let values_start = Rc::clone(&self.values);
                let values_commit = Rc::clone(&self.values);
                let input = self.inputs[ix].clone();
                let input_start = self.inputs[ix].clone();
                let inputs_tab = self.inputs.clone();
                let values_tab = Rc::clone(&self.values);
                let view_click = view.clone();
                let view_start = view.clone();
                let view_commit = view.clone();
                let view_cancel = view.clone();
                let view_tab = view.clone();
                let key_dbl = Rc::clone(&self.key_dbl_hits);

                let row = KeyValueTableRow::new(
                    ("kv-r", ix),
                    if ix == 0 { "Title" } else { "Album" },
                    div().child(values[ix].clone().test_text(values[ix].clone())),
                )
                .label_id(("kv-k", ix))
                .selected(st.is_selected(ix))
                .editable(true)
                .editing(st.is_editing(ix))
                .edit_input(&input)
                .on_click(move |_, _, cx| {
                    edit_click.borrow_mut().select(ix);
                    cx.notify(view_click.entity_id());
                })
                .on_key_double_click(move |_, _| {
                    key_dbl.set(key_dbl.get() + 1);
                })
                .on_start_edit(move |window, cx| {
                    let cur = values_start.borrow()[ix].clone();
                    edit_start.borrow_mut().begin_edit(ix, cur.clone());
                    input_start.update(cx, |s, cx| {
                        s.set_value(cur, window, cx);
                        s.focus_handle(cx).focus(window, cx);
                    });
                    cx.notify(view_start.entity_id());
                })
                .on_commit_edit(move |next, _, cx| {
                    edit_commit.borrow_mut().set_draft(next.clone());
                    if let Some((row_ix, val)) = edit_commit.borrow_mut().commit() {
                        values_commit.borrow_mut()[row_ix] = val;
                    }
                    cx.notify(view_commit.entity_id());
                })
                .on_cancel_edit(move |_, cx| {
                    edit_cancel.borrow_mut().cancel();
                    cx.notify(view_cancel.entity_id());
                })
                .on_tab_edit(move |reverse, window, cx| {
                    let next = edit_tab.borrow_mut().advance_writable(&[0, 1], reverse);
                    if let Some(next_ix) = next {
                        let cur = values_tab.borrow()[next_ix].clone();
                        edit_tab.borrow_mut().begin_edit(next_ix, cur.clone());
                        inputs_tab[next_ix].update(cx, |s, cx| {
                            s.set_value(cur, window, cx);
                            s.focus_handle(cx).focus(window, cx);
                        });
                    }
                    cx.notify(view_tab.entity_id());
                });
                tbl = tbl.row(row);
            }

            tbl = tbl.row(KeyValueTableRow::multiple_values(
                "kv-multi",
                "Artist",
                "<multiple values>",
                self.theme,
            ));

            div().size_full().p(metrics::SPACE_12).child(tbl)
        }
    }

    #[gpui_kit::test]
    fn key_value_table_multiple_values_inline_edit_and_tab_advance(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let edit = Rc::new(RefCell::new(InlineCellEditState::new()));
        let values = Rc::new(RefCell::new([
            SharedString::from("Aria"),
            SharedString::from("Goldberg"),
        ]));
        let key_dbl_hits = Rc::new(std::cell::Cell::new(0));
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(520.), px(260.))),
            |window, cx| {
                let inputs = std::array::from_fn(|_| cx.new(|cx| InputState::new(window, cx)));
                cx.new(|_| KeyValueHarness {
                    theme,
                    edit: Rc::clone(&edit),
                    values: Rc::clone(&values),
                    inputs,
                    key_dbl_hits: Rc::clone(&key_dbl_hits),
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                texts(window)
                    .iter()
                    .any(|t| t.text() == "<multiple values>")
            );
            // 1st click selects row 0.
            window.click(("kv-r", 0_usize), cx);
            window.render_frame(cx);
            assert_eq!(window.find(("kv-r", 0_usize)).selected(), Some(true));
            assert!(!edit.borrow().is_editing(0));

            // 2nd click on selected editable row enters inline edit.
            window.click(("kv-r", 0_usize), cx);
            window.render_frame(cx);
            assert!(edit.borrow().is_editing(0));

            // Escape reverts and exits editing.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(!edit.borrow().is_editing(0));

            // F2 enters edit, Tab advances to writable row 1.
            window.press("f2", cx);
            window.render_frame(cx);
            assert!(edit.borrow().is_editing(0));
            window.press("tab", cx);
            window.render_frame(cx);
            assert!(edit.borrow().is_editing(1));
        })
        .unwrap();
    }
}
