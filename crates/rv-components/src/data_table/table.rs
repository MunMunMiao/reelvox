use std::rc::Rc;

use gpui_kit::base::{
    LogicalStyledExt as _, Scrollbar, ScrollbarMode, StyledExt as _, Table as BaseTable, TableHead,
    TableRow, TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Pixels, Rems, RenderOnce, ScrollHandle, SharedString,
    StyleRefinement, Styled, Window, div, px,
};

use super::super::surface_card::SurfaceCard;
use rv_ui_kit::cdk::collections::SelectionModel;
use rv_ui_kit::cdk::table::TableSortState;
pub use rv_ui_kit::cdk::table::{ColumnSort, SortDirection};
use rv_ui_kit::elevation::{FOCUS_VISIBLE_RING_PX, focus_ring_on_surface};
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

const HAIRLINE_PX: Pixels = px(1.);

/// Computes the next sort stack (`1..=3` columns) for a tri-state click or `Shift+Click`.
///
/// - Without `multi`: cycles the clicked primary column `None -> Asc -> Desc -> None`, or replaces
///   any multi-column stack with `[Asc]` for the clicked column.
/// - With `multi` (`Shift+Click`): cycles the clicked column in-place (`Asc -> Desc -> removed`),
///   or appends `Asc` up to 3 active sort columns (replacing the 3rd slot when full).
pub fn update_multi_sort(current: &[ColumnSort], column_id: &str, multi: bool) -> Vec<ColumnSort> {
    let mut sort_state = TableSortState::new();
    sort_state.set_sorts(current.to_vec());
    sort_state.toggle(column_id, multi).to_vec()
}

/// Row vertical density preset for [`DataTable`] and [`DataTableRow`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TableDensity {
    #[default]
    Compact,
    Comfortable,
}

impl TableDensity {
    const fn row_pad_y(self) -> Rems {
        match self {
            Self::Compact => metrics::SPACE_6,
            Self::Comfortable => metrics::SPACE_8,
        }
    }

    const fn row_min_h(self) -> Rems {
        match self {
            Self::Compact => metrics::CONTROL_H_MD,
            Self::Comfortable => metrics::FIELD_ROW_H,
        }
    }
}

/// Row selection model supported by [`TableSelectionState`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionMode {
    #[default]
    Single,
    Multiple,
}

/// Pure selection state helper supporting Single, `Cmd`/`Ctrl` toggle, `Shift` range, and `Cmd+A`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableSelectionState {
    pub selected: Vec<usize>,
    pub anchor: Option<usize>,
    pub cursor: Option<usize>,
}

impl TableSelectionState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_selected(&self, index: usize) -> bool {
        self.selected.contains(&index)
    }

    pub fn clear(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.cursor = None;
    }

    /// Applies a pointer click at `index` within `0..row_count`.
    pub fn apply_click(
        &mut self,
        index: usize,
        row_count: usize,
        mode: SelectionMode,
        toggle_mod: bool,
        range_mod: bool,
    ) {
        if index >= row_count {
            return;
        }
        match mode {
            SelectionMode::Single => {
                let mut model = SelectionModel::single();
                model.select(index);
                self.selected = model.selected().to_vec();
                self.anchor = Some(index);
                self.cursor = Some(index);
            }
            SelectionMode::Multiple => {
                if range_mod {
                    let anchor = self.anchor.unwrap_or(index).min(row_count - 1);
                    let (lo, hi) = if anchor <= index {
                        (anchor, index)
                    } else {
                        (index, anchor)
                    };
                    let mut model = SelectionModel::multiple();
                    model.select_many(lo..=hi);
                    self.selected = model.selected().to_vec();
                    self.anchor.get_or_insert(index);
                    self.cursor = Some(index);
                } else if toggle_mod {
                    let mut model = SelectionModel::new(true, self.selected.clone());
                    model.toggle(index);
                    self.selected = model.selected().to_vec();
                    self.selected.sort_unstable();
                    self.anchor = Some(index);
                    self.cursor = Some(index);
                } else {
                    let mut model = SelectionModel::single();
                    model.select(index);
                    self.selected = model.selected().to_vec();
                    self.anchor = Some(index);
                    self.cursor = Some(index);
                }
            }
        }
    }

    /// Selects all rows (`Multiple`) or the first row (`Single`).
    pub fn select_all(&mut self, row_count: usize, mode: SelectionMode) {
        if row_count == 0 {
            self.clear();
            return;
        }
        match mode {
            SelectionMode::Single => {
                let mut model = SelectionModel::single();
                model.select(0);
                self.selected = model.selected().to_vec();
                self.anchor = Some(0);
                self.cursor = Some(0);
            }
            SelectionMode::Multiple => {
                let mut model = SelectionModel::multiple();
                model.select_many(0..row_count);
                self.selected = model.selected().to_vec();
                self.anchor.get_or_insert(0);
                self.cursor = Some(row_count - 1);
            }
        }
    }
}

/// Column header specification for [`DataTable`].
#[derive(Clone, Debug)]
pub struct DataTableColumn {
    pub id: SharedString,
    pub label: SharedString,
    /// Fixed width when `Some`, or `flex_1()` when `None`.
    pub width: Option<Rems>,
    pub align_end: bool,
    pub sortable: bool,
}

impl DataTableColumn {
    pub fn flex(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            width: None,
            align_end: false,
            sortable: false,
        }
    }

    pub fn fixed(id: impl Into<SharedString>, label: impl Into<SharedString>, width: Rems) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            width: Some(width),
            align_end: false,
            sortable: false,
        }
    }

    pub fn align_end(mut self) -> Self {
        self.align_end = true;
        self
    }

    /// Marks this column header clickable and focusable for tri-state / multi-column sorting.
    pub fn sortable(mut self, sortable: bool) -> Self {
        self.sortable = sortable;
        self
    }
}

type RowClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type RowDoubleClickHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Standardized [`DataTable`] row honoring contrast precedence:
/// `bg_sel > bg_play > bg_hover > bg_row_alt > bg`.
#[derive(IntoElement)]
pub struct DataTableRow {
    id: ElementId,
    row_index: Option<usize>,
    selected: bool,
    playing: bool,
    striped: bool,
    divider: bool,
    disabled: bool,
    density: TableDensity,
    focus_handle: Option<FocusHandle>,
    on_click: Option<RowClickHandler>,
    on_double_click: Option<RowDoubleClickHandler>,
    children: Vec<AnyElement>,
    theme: MonoTheme,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(DataTableRow, id, selected, playing, striped);

impl DataTableRow {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            row_index: None,
            selected: false,
            playing: false,
            striped: false,
            divider: true,
            disabled: false,
            density: TableDensity::default(),
            focus_handle: None,
            on_click: None,
            on_double_click: None,
            children: Vec::new(),
            theme,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        opt row_index: usize;
        selected: bool;
        playing: bool;
        striped: bool;
        divider: bool;
        disabled: bool;
        density: TableDensity;
        opt_ref_clone track_focus -> focus_handle: FocusHandle;
        opt_rc on_click: (&ClickEvent, &mut Window, &mut App);
        opt_rc on_double_click: (&mut Window, &mut App);
    }

    /// Resolves the resting background color according to `bg_sel > bg_play > bg_row_alt > bg`.
    pub const fn resting_background(
        theme: &MonoTheme,
        selected: bool,
        playing: bool,
        striped: bool,
    ) -> gpui_kit::Hsla {
        if selected {
            theme.bg_sel
        } else if playing {
            theme.bg_play
        } else if striped {
            theme.bg_row_alt
        } else {
            theme.bg
        }
    }
}

impl_styled!(DataTableRow);
impl_parent_element!(DataTableRow);

impl RenderOnce for DataTableRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let bg = Self::resting_background(&theme, self.selected, self.playing, self.striped);
        let interactive = !self.disabled
            && (self.on_click.is_some()
                || self.on_double_click.is_some()
                || self.focus_handle.is_some());
        let ring = focus_ring_on_surface(&theme);

        let mut row = TableRow::new(self.id, self.row_index.unwrap_or(1))
            .when_some(self.focus_handle, |el, handle| {
                el.track_focus(&handle.tab_stop(!self.disabled))
            })
            .w_full()
            .min_h(self.density.row_min_h())
            .px(metrics::SPACE_10)
            .py(self.density.row_pad_y())
            .bg(bg)
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(if self.disabled { theme.fg_3 } else { theme.fg })
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .when(self.selected, |el| el.aria_selected(true))
            .when(self.divider, |el| {
                el.border_b(HAIRLINE_PX).border_color(theme.divider_subtle)
            })
            .when(interactive, |el| {
                el.cursor_pointer()
                    .focus_visible(move |s| s.shadow(ring.clone()))
            })
            // Selected and playing rows outrank hover so active states never wash out.
            .when(interactive && !self.selected && !self.playing, |el| {
                el.hover(move |s| s.bg(theme.bg_hover))
            })
            .when(self.disabled, |el| el.opacity(0.55).cursor_default())
            .children(self.children)
            .refine_style(&self.style);

        if !self.disabled {
            if let Some(on_dbl) = self.on_double_click {
                row = row.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    if ev.click_count >= 2 {
                        on_dbl(window, cx);
                        cx.stop_propagation();
                    }
                });
            }
            if let Some(on_click) = self.on_click {
                row = row.on_click(move |ev, window, cx| on_click(ev, window, cx));
            }
        }
        row
    }
}

type SortCallback = Rc<dyn Fn(Vec<ColumnSort>, &mut Window, &mut App)>;

/// Reusable multi-column table shell with aligned sticky column headers, multi-sort (`1..=3`),
/// optional scrollable body, and `n - 1` row dividers.
#[derive(IntoElement)]
pub struct DataTable {
    id: ElementId,
    header_id: Option<ElementId>,
    columns: Vec<DataTableColumn>,
    sorts: Vec<ColumnSort>,
    on_sort: Option<SortCallback>,
    density: TableDensity,
    max_height: Option<Pixels>,
    scroll_handle: Option<ScrollHandle>,
    rows: Vec<AnyElement>,
    framed: bool,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(DataTable, id, framed, density);

impl DataTable {
    pub fn new(id: impl Into<ElementId>, columns: Vec<DataTableColumn>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            header_id: None,
            columns,
            sorts: Vec::new(),
            on_sort: None,
            density: TableDensity::default(),
            max_height: None,
            scroll_handle: None,
            rows: Vec::new(),
            framed: true,
            theme,
        }
    }

    builder_setters! {
        opt_into header_id: ElementId;
        framed: bool;
        sorts: Vec<ColumnSort>;
        opt_rc on_sort: (Vec<ColumnSort>, &mut Window, &mut App);
        density: TableDensity;
        opt max_height: Pixels;
        opt scroll_handle: ScrollHandle;
    }

    pub fn row(mut self, row: impl IntoElement) -> Self {
        self.rows.push(row.into_any_element());
        self
    }

    pub fn rows(mut self, rows: impl IntoIterator<Item = AnyElement>) -> Self {
        self.rows.extend(rows);
        self
    }
}

impl RenderOnce for DataTable {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let header_id = self
            .header_id
            .unwrap_or_else(|| (self.id.clone(), "header").into());
        let multi_active = self.sorts.len() > 1;
        let current_sorts = Rc::new(self.sorts);
        let on_sort = self.on_sort;

        let col_count = self.columns.len();
        let row_count = 1 + self.rows.len();
        let mut header = TableRow::new(header_id, 1)
            .w_full()
            .flex_shrink_0()
            .px(metrics::SPACE_10)
            .py(self.density.row_pad_y())
            .bg(theme.surface_card_subtle)
            .border_b(HAIRLINE_PX)
            .border_color(theme.divider_subtle)
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8);

        for (col_ix, col) in self.columns.into_iter().enumerate() {
            let sort_info = current_sorts
                .iter()
                .enumerate()
                .find(|(_, entry)| entry.column_id == col.id)
                .map(|(idx, entry)| (idx + 1, entry.direction));
            let col_id_str = col.id.clone();
            let col_sortable = col.sortable && on_sort.is_some();

            let mut cell = TableHead::new(col.id.clone(), col_ix + 1);
            if col_sortable {
                let focus = window
                    .use_keyed_state(
                        (
                            ElementId::from((self.id.clone(), "col-focus")),
                            col.id.clone(),
                        ),
                        cx,
                        |_, cx| cx.focus_handle(),
                    )
                    .read(cx)
                    .clone();
                cell = cell
                    .track_focus(&focus)
                    .cursor_pointer()
                    .rounded(metrics::RADIUS_XS)
                    .border(FOCUS_VISIBLE_RING_PX)
                    .border_color(gpui_kit::transparent_black())
                    .hover(move |s| s.text_color(theme.fg))
                    .focus_visible(move |s| s.border_color(theme.focus));

                let a11y_dir = sort_info.map(|(_, dir)| dir.to_accesskit());
                cell = cell.a11y_synthetic_children(move |builder| {
                    let node = builder.parent_node();
                    match a11y_dir {
                        Some(dir) => node.set_sort_direction(dir),
                        None => node.clear_sort_direction(),
                    }
                });

                if let Some(cb) = on_sort.as_ref() {
                    let cb_click = Rc::clone(cb);
                    let sorts_click = Rc::clone(&current_sorts);
                    let col_click = col_id_str.clone();
                    cell = cell.on_click(move |ev, window, cx| {
                        let next =
                            update_multi_sort(&sorts_click, &col_click, ev.modifiers().shift);
                        cb_click(next, window, cx);
                    });

                    let cb_key = Rc::clone(cb);
                    let sorts_key = Rc::clone(&current_sorts);
                    let col_key = col_id_str;
                    cell = cell.on_key_down(move |ev: &KeyDownEvent, window, cx| {
                        let key = ev.keystroke.key.as_str();
                        if matches!(key, "enter" | "space" | " ") && !ev.is_held {
                            let next = update_multi_sort(
                                &sorts_key,
                                &col_key,
                                ev.keystroke.modifiers.shift,
                            );
                            cb_key(next, window, cx);
                            cx.stop_propagation();
                        }
                    });
                }
            }

            cell = cell
                .text_size(metrics::FONT_SIZE_XS)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if sort_info.is_some() {
                    theme.fg
                } else {
                    theme.fg_2
                })
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_4);

            cell = if let Some(w) = col.width {
                cell.w(w).flex_shrink_0()
            } else {
                cell.flex_1().min_w_0()
            };
            cell = if col.align_end {
                cell.justify_flex_end().text_end(cx)
            } else {
                cell.justify_flex_start().text_start(cx)
            };

            cell = cell.child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(col.label.clone().test_text(col.label)),
            );

            if let Some((rank, dir)) = sort_info {
                let arrow = match dir {
                    SortDirection::Asc => IconName::ArrowUp,
                    SortDirection::Desc => IconName::ArrowDown,
                };
                cell = cell.child(
                    div()
                        .flex_shrink_0()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_2)
                        .child(Icon::new(arrow).xsmall().text_color(theme.accent))
                        .when(multi_active, |el| {
                            el.child(
                                div()
                                    .font_features(tabular_font_features())
                                    .text_size(metrics::FONT_SIZE_2XS)
                                    .text_color(theme.accent)
                                    .child(format!("{rank}")),
                            )
                        }),
                );
            }

            header = header.child(cell);
        }

        let body_el = if let Some(max_h) = self.max_height {
            let scroll = self.scroll_handle.unwrap_or_else(|| {
                window
                    .use_keyed_state((self.id.clone(), "body-scroll"), cx, |_, _| {
                        ScrollHandle::default()
                    })
                    .read(cx)
                    .clone()
            });
            let body_id: ElementId = (self.id.clone(), "body").into();
            let sb_id: ElementId = (self.id.clone(), "vscroll").into();
            div()
                .relative()
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .id(body_id)
                        .test_support()
                        .track_scroll(&scroll)
                        .w_full()
                        .max_h(max_h)
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(self.rows),
                )
                .child(
                    div().absolute().inset_0().child(
                        Scrollbar::vertical(&scroll)
                            .id(sb_id)
                            .mode(ScrollbarMode::Scrolling)
                            .viewport_from_layout(),
                    ),
                )
                .into_any_element()
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .children(self.rows)
                .into_any_element()
        };

        let table_id = self.id.clone();
        let table = BaseTable::new(table_id.clone())
            .column_count(col_count)
            .row_count(row_count)
            .w_full()
            .flex()
            .flex_col()
            .child(header)
            .child(body_el);

        if self.framed {
            SurfaceCard::stage(theme)
                .id((table_id, "frame"))
                .rounded(metrics::RADIUS_CARD)
                .w_full()
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(table)
                .into_any_element()
        } else {
            table.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::{ClickOptions, TestWindowExt};
    use gpui_kit::{Context, Modifiers, Render, Role, TestAppContext, rems, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::RefCell;

    #[test]
    fn multi_sort_cycles_tri_state_and_caps_at_three_ranks() {
        let s1 = update_multi_sort(&[], "title", false);
        assert_eq!(s1, vec![ColumnSort::asc("title")]);
        let s2 = update_multi_sort(&s1, "title", false);
        assert_eq!(s2, vec![ColumnSort::desc("title")]);
        let s3 = update_multi_sort(&s2, "title", false);
        assert!(s3.is_empty());

        // Shift+Click appends up to 3 ranks, flips Asc->Desc->removed, replaces 3rd on 4th.
        let m1 = update_multi_sort(&[], "artist", true);
        let m2 = update_multi_sort(&m1, "album", true);
        let m3 = update_multi_sort(&m2, "year", true);
        assert_eq!(m3.len(), 3);
        let m4 = update_multi_sort(&m3, "bpm", true);
        assert_eq!(m4.len(), 3);
        assert_eq!(m4[2].column_id, "bpm");

        let m5 = update_multi_sort(&m4, "album", true);
        assert_eq!(m5[1], ColumnSort::desc("album"));
        let m6 = update_multi_sort(&m5, "album", true);
        assert_eq!(m6.len(), 2);
    }

    #[test]
    fn table_selection_state_handles_single_toggle_range_and_select_all() {
        let mut sel = TableSelectionState::new();
        sel.apply_click(2, 5, SelectionMode::Multiple, false, false);
        assert_eq!(sel.selected, vec![2]);

        sel.apply_click(4, 5, SelectionMode::Multiple, false, true);
        assert_eq!(sel.selected, vec![2, 3, 4]);

        sel.apply_click(0, 5, SelectionMode::Multiple, true, false);
        assert_eq!(sel.selected, vec![0, 2, 3, 4]);
        sel.apply_click(3, 5, SelectionMode::Multiple, true, false);
        assert_eq!(sel.selected, vec![0, 2, 4]);

        sel.select_all(5, SelectionMode::Multiple);
        assert_eq!(sel.selected, vec![0, 1, 2, 3, 4]);

        sel.apply_click(1, 5, SelectionMode::Single, true, true);
        assert_eq!(sel.selected, vec![1]);
    }

    struct SortableTableHarness {
        theme: MonoTheme,
        sorts: Rc<RefCell<Vec<ColumnSort>>>,
    }

    impl Render for SortableTableHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let sorts_sink = Rc::clone(&self.sorts);
            let sorts = self.sorts.borrow().clone();
            let view = cx.entity();
            div().size_full().p(metrics::SPACE_12).child(
                DataTable::new(
                    "dt-sort",
                    vec![
                        DataTableColumn::flex("c-title", "Title").sortable(true),
                        DataTableColumn::fixed("c-bpm", "BPM", rems(5.0))
                            .align_end()
                            .sortable(true),
                    ],
                    self.theme,
                )
                .density(TableDensity::Comfortable)
                .max_height(px(72.))
                .sorts(sorts)
                .on_sort(move |next, _, cx| {
                    *sorts_sink.borrow_mut() = next;
                    cx.notify(view.entity_id());
                })
                .row(
                    DataTableRow::new("dt-r1", self.theme)
                        .selected(true)
                        .child("Track 1"),
                )
                .row(
                    DataTableRow::new("dt-r2", self.theme)
                        .playing(true)
                        .child("Track 2"),
                )
                .row(
                    DataTableRow::new("dt-r3", self.theme)
                        .striped(true)
                        .child("Track 3"),
                ),
            )
        }
    }

    #[gpui_kit::test]
    fn data_table_clickable_headers_shift_multi_sort_and_row_contrast(cx: &mut TestAppContext) {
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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        assert_eq!(
            DataTableRow::resting_background(&theme, true, true, true),
            theme.bg_sel
        );
        assert_eq!(
            DataTableRow::resting_background(&theme, false, true, true),
            theme.bg_play
        );
        assert_eq!(
            DataTableRow::resting_background(&theme, false, false, true),
            theme.bg_row_alt
        );
        assert_eq!(
            DataTableRow::resting_background(&theme, false, false, false),
            theme.bg
        );

        let sorts = Rc::new(RefCell::new(Vec::new()));
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(480.), px(220.))),
            |_, cx| {
                cx.new(|_| SortableTableHarness {
                    theme,
                    sorts: Rc::clone(&sorts),
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let col_title = window.find("c-title");
            assert_eq!(col_title.role(), Some(Role::ColumnHeader));
            window.click("c-title", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(*sorts.borrow(), vec![ColumnSort::asc("c-title")]);

        cx.update_window(window, |_, window, cx| {
            window.click_with_options(
                "c-bpm",
                ClickOptions::new().with_modifiers(Modifiers {
                    shift: true,
                    ..Modifiers::default()
                }),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(
            *sorts.borrow(),
            vec![ColumnSort::asc("c-title"), ColumnSort::asc("c-bpm")]
        );
    }
}
