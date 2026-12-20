//! Headless Angular CDK-style table primitives (`CdkTable`, `CdkColumnDef`, `CdkRowDef`,
//! `TableSortState`, `TableColumnSizing`) wrapping `gpui_kit::base::Table*`.

use std::cmp::Ordering;
use std::rc::Rc;

use gpui_kit::base::{
    LogicalStyledExt as _, StyledExt as _, Table as BaseTable, TableBody, TableCell, TableHead,
    TableHeader, TableRow,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, IntoElement, KeyDownEvent, MouseButton, ParentElement,
    Pixels, RenderOnce, SharedString, StyleRefinement, Styled, Window, accesskit, div, px,
};

use super::collections::DataSource;

const DEFAULT_MAX_MULTI_SORT: usize = 3;

/// Column sort direction for [`CdkTable`] and [`TableSortState`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SortDirection {
    #[default]
    Asc,
    Desc,
}

impl SortDirection {
    /// Converts into the AccessKit sort direction attribute.
    pub const fn to_accesskit(self) -> accesskit::SortDirection {
        match self {
            Self::Asc => accesskit::SortDirection::Ascending,
            Self::Desc => accesskit::SortDirection::Descending,
        }
    }

    /// Returns the opposite direction.
    pub const fn flipped(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }
}

/// Active sort criterion for one column (`rank` implied by order in [`TableSortState::sorts`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ColumnSort {
    pub column_id: SharedString,
    pub direction: SortDirection,
}

impl ColumnSort {
    /// Creates an ascending criterion for `column_id`.
    pub fn asc(column_id: impl Into<SharedString>) -> Self {
        Self {
            column_id: column_id.into(),
            direction: SortDirection::Asc,
        }
    }

    /// Creates a descending criterion for `column_id`.
    pub fn desc(column_id: impl Into<SharedString>) -> Self {
        Self {
            column_id: column_id.into(),
            direction: SortDirection::Desc,
        }
    }
}

/// Manages single-column or ranked multi-column sorting state for [`CdkTable`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSortState {
    sorts: Vec<ColumnSort>,
    max_multi_sort: usize,
    allow_unsort: bool,
}

impl Default for TableSortState {
    fn default() -> Self {
        Self::new()
    }
}

impl TableSortState {
    /// Creates a multi-column capable sort state (up to 3 ranked columns).
    pub fn new() -> Self {
        Self {
            sorts: Vec::new(),
            max_multi_sort: DEFAULT_MAX_MULTI_SORT,
            allow_unsort: true,
        }
    }

    /// Creates a single-column sort state.
    pub fn single() -> Self {
        Self {
            sorts: Vec::new(),
            max_multi_sort: 1,
            allow_unsort: true,
        }
    }

    /// Limits maximum concurrent sort columns (`>= 1`).
    pub fn with_max_columns(mut self, max_cols: usize) -> Self {
        self.max_multi_sort = max_cols.max(1);
        if self.sorts.len() > self.max_multi_sort {
            self.sorts.truncate(self.max_multi_sort);
        }
        self
    }

    /// Controls whether cycling past `Desc` clears sorting or wraps back to `Asc`.
    pub fn allow_unsort(mut self, allow: bool) -> Self {
        self.allow_unsort = allow;
        self
    }

    /// Active ranked sort criteria.
    pub fn sorts(&self) -> &[ColumnSort] {
        &self.sorts
    }

    /// Highest-priority sort criterion, if any.
    pub fn primary(&self) -> Option<&ColumnSort> {
        self.sorts.first()
    }

    /// Returns `(1-based rank, SortDirection)` if `column_id` is currently sorted.
    pub fn direction_for(&self, column_id: &str) -> Option<(usize, SortDirection)> {
        self.sorts
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.column_id == column_id)
            .map(|(ix, entry)| (ix + 1, entry.direction))
    }

    /// Replaces active sort criteria directly.
    pub fn set_sorts(&mut self, mut sorts: Vec<ColumnSort>) {
        sorts.truncate(self.max_multi_sort);
        self.sorts = sorts;
    }

    /// Sets or clears a single column's sort direction.
    pub fn set_sort(
        &mut self,
        column_id: impl Into<SharedString>,
        direction: Option<SortDirection>,
    ) {
        let column_id = column_id.into();
        self.sorts = match direction {
            Some(dir) => vec![ColumnSort {
                column_id,
                direction: dir,
            }],
            None => Vec::new(),
        };
    }

    /// Clears all active sorts.
    pub fn clear(&mut self) {
        self.sorts.clear();
    }

    /// Cycles sorting for `column_id` (`None -> Asc -> Desc -> None` when `allow_unsort`, or
    /// `Asc <-> Desc` otherwise). When `multi` is true and `max_multi_sort > 1`, appends up to
    /// `max_multi_sort` columns.
    pub fn toggle(&mut self, column_id: &str, multi: bool) -> &[ColumnSort] {
        let allow_multi = multi && self.max_multi_sort > 1;
        if !allow_multi {
            if self.sorts.len() == 1 && self.sorts[0].column_id == column_id {
                match self.sorts[0].direction {
                    SortDirection::Asc => self.sorts[0].direction = SortDirection::Desc,
                    SortDirection::Desc => {
                        if self.allow_unsort {
                            self.sorts.clear();
                        } else {
                            self.sorts[0].direction = SortDirection::Asc;
                        }
                    }
                }
            } else {
                self.sorts = vec![ColumnSort::asc(column_id.to_owned())];
            }
            return &self.sorts;
        }

        if let Some(pos) = self.sorts.iter().position(|e| e.column_id == column_id) {
            match self.sorts[pos].direction {
                SortDirection::Asc => self.sorts[pos].direction = SortDirection::Desc,
                SortDirection::Desc => {
                    if self.allow_unsort {
                        self.sorts.remove(pos);
                    } else {
                        self.sorts[pos].direction = SortDirection::Asc;
                    }
                }
            }
        } else {
            if self.sorts.len() >= self.max_multi_sort {
                self.sorts.truncate(self.max_multi_sort - 1);
            }
            self.sorts.push(ColumnSort::asc(column_id.to_owned()));
        }
        &self.sorts
    }

    /// Sorts `rows` in-place according to the active ranked [`Self::sorts`] using comparator `cmp`.
    pub fn sort_slice_by<Row>(&self, rows: &mut [Row], cmp: impl Fn(&Row, &Row, &str) -> Ordering) {
        if self.sorts.is_empty() {
            return;
        }
        rows.sort_by(|a, b| {
            for entry in &self.sorts {
                let ord = cmp(a, b, entry.column_id.as_ref());
                let directed = match entry.direction {
                    SortDirection::Asc => ord,
                    SortDirection::Desc => ord.reverse(),
                };
                if directed != Ordering::Equal {
                    return directed;
                }
            }
            Ordering::Equal
        });
    }
}

/// Column width sizing policy and resize/clamp arithmetic for [`CdkColumnDef`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TableColumnSizing {
    Fixed {
        width: Pixels,
        min_width: Option<Pixels>,
        max_width: Option<Pixels>,
    },
    Flex {
        weight: f32,
        min_width: Option<Pixels>,
        max_width: Option<Pixels>,
    },
}

impl Default for TableColumnSizing {
    fn default() -> Self {
        Self::flex(1.0)
    }
}

impl TableColumnSizing {
    /// Fixed-width column sizing.
    pub fn fixed(width: Pixels) -> Self {
        Self::Fixed {
            width: width.max(px(0.)),
            min_width: None,
            max_width: None,
        }
    }

    /// Flexible proportional column sizing.
    pub fn flex(weight: f32) -> Self {
        Self::Flex {
            weight: if weight.is_finite() && weight > 0.0 {
                weight
            } else {
                1.0
            },
            min_width: None,
            max_width: None,
        }
    }

    /// Attaches optional minimum and maximum pixel width constraints.
    pub fn with_bounds(self, min_width: Option<Pixels>, max_width: Option<Pixels>) -> Self {
        let min_clean = min_width.map(|w| w.max(px(0.)));
        let max_clean = max_width.map(|w| match min_clean {
            Some(min) => w.max(min),
            None => w.max(px(0.)),
        });
        match self {
            Self::Fixed { width, .. } => Self::Fixed {
                width,
                min_width: min_clean,
                max_width: max_clean,
            },
            Self::Flex { weight, .. } => Self::Flex {
                weight,
                min_width: min_clean,
                max_width: max_clean,
            },
        }
    }

    /// Returns `(min_width, max_width)` bounds of this sizing policy.
    pub fn bounds(self) -> (Pixels, Option<Pixels>) {
        match self {
            Self::Fixed {
                min_width,
                max_width,
                ..
            }
            | Self::Flex {
                min_width,
                max_width,
                ..
            } => {
                let min = min_width.unwrap_or(px(0.)).max(px(0.));
                let max = max_width.map(|m| m.max(min));
                (min, max)
            }
        }
    }

    /// Clamps `width` to `[min_width, max_width]`.
    pub fn clamp_width(self, width: Pixels) -> Pixels {
        let (min, max) = self.bounds();
        let clamped = width.max(min);
        match max {
            Some(max_w) => clamped.min(max_w),
            None => clamped,
        }
    }

    /// Applies pointer drag delta `delta_x` (flipping in RTL) to `current_width`, clamped to bounds.
    pub fn resize_by(self, current_width: Pixels, delta_x: Pixels, rtl: bool) -> Pixels {
        let signed = if rtl { -delta_x } else { delta_x };
        self.clamp_width(current_width + signed)
    }

    /// Resolves pixel widths for `columns` inside `available_width` (accounting for `gap` between columns),
    /// reserving `Fixed` widths first and distributing remaining space to `Flex` columns with
    /// iterative min/max clamping.
    pub fn resolve_widths(
        columns: &[CdkColumnDef],
        available_width: Pixels,
        gap: Pixels,
    ) -> Vec<Pixels> {
        let n = columns.len();
        if n == 0 {
            return Vec::new();
        }
        let gap_total = gap.max(px(0.)) * (n.saturating_sub(1) as f32);
        let budget = (f32::from(available_width) - f32::from(gap_total)).max(0.0);

        let mut widths = vec![0.0_f32; n];
        let mut fixed_sum = 0.0_f32;
        let mut flex_indices = Vec::new();

        for (ix, col) in columns.iter().enumerate() {
            match col.sizing {
                TableColumnSizing::Fixed { width, .. } => {
                    let w = f32::from(col.sizing.clamp_width(width));
                    widths[ix] = w;
                    fixed_sum += w;
                }
                TableColumnSizing::Flex { weight, .. } => {
                    flex_indices.push((ix, weight.max(0.001)));
                }
            }
        }

        let mut remaining = (budget - fixed_sum).max(0.0);
        while !flex_indices.is_empty() {
            let weight_sum: f32 = flex_indices.iter().map(|(_, w)| *w).sum();
            let mut locked_any = false;
            let mut next_flex = Vec::new();
            for &(ix, weight) in &flex_indices {
                let share = if weight_sum > 0.0 {
                    remaining * (weight / weight_sum)
                } else {
                    0.0
                };
                let (min_px, max_px) = columns[ix].sizing.bounds();
                let min_f = f32::from(min_px);
                let max_f = max_px.map(f32::from);
                if share < min_f {
                    widths[ix] = min_f;
                    remaining = (remaining - min_f).max(0.0);
                    locked_any = true;
                } else if let Some(max_val) = max_f
                    && share > max_val
                {
                    widths[ix] = max_val;
                    remaining = (remaining - max_val).max(0.0);
                    locked_any = true;
                } else {
                    widths[ix] = share;
                    next_flex.push((ix, weight));
                }
            }
            if !locked_any {
                break;
            }
            flex_indices = next_flex;
        }

        widths.into_iter().map(px).collect()
    }
}

/// Column definition metadata for [`CdkTable`].
#[derive(Clone, Debug, PartialEq)]
pub struct CdkColumnDef {
    pub id: SharedString,
    pub label: SharedString,
    pub sizing: TableColumnSizing,
    pub sortable: bool,
    pub resizable: bool,
    pub sticky: bool,
    pub aria_label: Option<SharedString>,
}

impl CdkColumnDef {
    /// Creates a flex-sized column (`weight = 1.0`).
    pub fn flex(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            sizing: TableColumnSizing::flex(1.0),
            sortable: false,
            resizable: false,
            sticky: false,
            aria_label: None,
        }
    }

    /// Creates a fixed-width column.
    pub fn fixed(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        width: Pixels,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            sizing: TableColumnSizing::fixed(width),
            sortable: false,
            resizable: false,
            sticky: false,
            aria_label: None,
        }
    }

    /// Updates [`TableColumnSizing`] directly.
    pub fn sizing(mut self, sizing: TableColumnSizing) -> Self {
        self.sizing = sizing;
        self
    }

    /// Sets minimum width constraint for this column.
    pub fn min_width(mut self, min: Pixels) -> Self {
        let (_, max) = self.sizing.bounds();
        self.sizing = self.sizing.with_bounds(Some(min), max);
        self
    }

    /// Sets maximum width constraint for this column.
    pub fn max_width(mut self, max: Pixels) -> Self {
        let (min, _) = self.sizing.bounds();
        let min_opt = if min > px(0.) { Some(min) } else { None };
        self.sizing = self.sizing.with_bounds(min_opt, Some(max));
        self
    }

    /// Marks this column header clickable and focusable for sorting.
    pub fn sortable(mut self, sortable: bool) -> Self {
        self.sortable = sortable;
        self
    }

    /// Marks this column resizable.
    pub fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }

    /// Marks this column sticky.
    pub fn sticky(mut self, sticky: bool) -> Self {
        self.sticky = sticky;
        self
    }

    /// Sets an explicit accessibility label for the header cell.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// Clamps `width` against this column's sizing limits.
    pub fn clamp_width(&self, width: Pixels) -> Pixels {
        self.sizing.clamp_width(width)
    }

    /// Computes a new clamped width after dragging by `delta_x`.
    pub fn resize_by(&self, current_width: Pixels, delta_x: Pixels, rtl: bool) -> Pixels {
        self.sizing.resize_by(current_width, delta_x, rtl)
    }
}

/// Row configuration and displayed-column projection for [`CdkTable`].
#[derive(Clone, Debug, Default)]
pub struct CdkRowDef {
    pub id: Option<SharedString>,
    pub columns: Vec<SharedString>,
    pub selected: bool,
    pub disabled: bool,
    pub style: StyleRefinement,
}

impl CdkRowDef {
    /// Creates a row definition displaying `columns` in order.
    pub fn new(columns: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        Self {
            id: None,
            columns: columns.into_iter().map(Into::into).collect(),
            selected: false,
            disabled: false,
            style: StyleRefinement::default(),
        }
    }

    /// Sets an explicit row ID prefix/name.
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Marks the row selected (`aria-selected`).
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Marks the row disabled (`a11y_disabled`).
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for CdkRowDef {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// Per-row accessibility/selection overrides returned by [`CdkTable::row_meta`].
#[derive(Clone, Debug, Default)]
pub struct CdkRowMeta {
    pub id: Option<ElementId>,
    pub selected: bool,
    pub disabled: bool,
    pub aria_label: Option<SharedString>,
}

type CellRenderer<Row> =
    Rc<dyn Fn(&Row, usize, &CdkColumnDef, &mut Window, &mut App) -> AnyElement>;
type HeaderRenderer =
    Rc<dyn Fn(&CdkColumnDef, Option<(usize, SortDirection)>, &mut Window, &mut App) -> AnyElement>;
type RowMetaResolver<Row> = Rc<dyn Fn(&Row, usize) -> CdkRowMeta>;
type SortCallback = Rc<dyn Fn(Vec<ColumnSort>, &mut Window, &mut App)>;
type RowClickCallback<Row> = Rc<dyn Fn(&Row, usize, &mut Window, &mut App)>;

/// Headless WAI-ARIA data table wrapping `gpui_kit::base::{Table, TableHeader, TableBody, TableRow, TableHead, TableCell}`
/// with column projection (`CdkRowDef`), sizing/resize math (`TableColumnSizing`), and multi-sort (`TableSortState`).
#[derive(IntoElement)]
pub struct CdkTable<Row: 'static> {
    id: ElementId,
    header_id: Option<ElementId>,
    aria_label: Option<SharedString>,
    columns: Vec<CdkColumnDef>,
    displayed_columns: Option<Vec<SharedString>>,
    rows: Vec<Row>,
    sort_state: Option<Entity<TableSortState>>,
    sorts: Vec<ColumnSort>,
    render_cell: CellRenderer<Row>,
    render_header: Option<HeaderRenderer>,
    row_meta: Option<RowMetaResolver<Row>>,
    on_sort: Option<SortCallback>,
    on_row_click: Option<RowClickCallback<Row>>,
    header_row_style: StyleRefinement,
    row_style: StyleRefinement,
    style: StyleRefinement,
}

impl<Row: 'static> std::fmt::Debug for CdkTable<Row> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkTable")
            .field("id", &self.id)
            .field("columns", &self.columns.len())
            .field("rows", &self.rows.len())
            .finish_non_exhaustive()
    }
}

impl<Row: 'static> CdkTable<Row> {
    /// Creates a headless [`CdkTable`] with `columns` and a `render_cell` closure.
    pub fn new(
        id: impl Into<ElementId>,
        columns: Vec<CdkColumnDef>,
        render_cell: impl Fn(&Row, usize, &CdkColumnDef, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            header_id: None,
            aria_label: None,
            columns,
            displayed_columns: None,
            rows: Vec::new(),
            sort_state: None,
            sorts: Vec::new(),
            render_cell: Rc::new(render_cell),
            render_header: None,
            row_meta: None,
            on_sort: None,
            on_row_click: None,
            header_row_style: StyleRefinement::default(),
            row_style: StyleRefinement::default(),
            style: StyleRefinement::default(),
        }
    }

    /// Sets the header row element ID.
    pub fn header_id(mut self, id: impl Into<ElementId>) -> Self {
        self.header_id = Some(id.into());
        self
    }

    /// Sets the table's accessible name.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// Restricts and orders displayed columns via [`CdkRowDef::columns`].
    pub fn row_def(mut self, row_def: &CdkRowDef) -> Self {
        self.displayed_columns = Some(row_def.columns.clone());
        self.row_style.refine(&row_def.style);
        self
    }

    /// Explicitly sets the ordered list of displayed column IDs.
    pub fn displayed_columns(
        mut self,
        cols: impl IntoIterator<Item = impl Into<SharedString>>,
    ) -> Self {
        self.displayed_columns = Some(cols.into_iter().map(Into::into).collect());
        self
    }

    /// Supplies row data directly.
    pub fn rows(mut self, rows: impl IntoIterator<Item = Row>) -> Self {
        self.rows.extend(rows);
        self
    }

    /// Connects a [`DataSource<Row>`] by cloning its current slice snapshot.
    pub fn data_source<D: DataSource<Row>>(mut self, source: &D) -> Self
    where
        Row: Clone,
    {
        self.rows.extend(source.connect().iter().cloned());
        self
    }

    /// Connects an external [`TableSortState`] entity.
    pub fn sort_state(mut self, state: Entity<TableSortState>) -> Self {
        self.sort_state = Some(state);
        self
    }

    /// Supplies controlled sort criteria when not using an external [`TableSortState`] entity.
    pub fn sorts(mut self, sorts: Vec<ColumnSort>) -> Self {
        self.sorts = sorts;
        self
    }

    /// Customizes header cell content inside `gpui_kit::base::TableHead`.
    pub fn render_header(
        mut self,
        f: impl Fn(&CdkColumnDef, Option<(usize, SortDirection)>, &mut Window, &mut App) -> AnyElement
        + 'static,
    ) -> Self {
        self.render_header = Some(Rc::new(f));
        self
    }

    /// Supplies per-row metadata (`id`, `selected`, `disabled`, `aria_label`).
    pub fn row_meta(mut self, f: impl Fn(&Row, usize) -> CdkRowMeta + 'static) -> Self {
        self.row_meta = Some(Rc::new(f));
        self
    }

    /// Callback invoked whenever a sortable column header is clicked or activated via keyboard.
    pub fn on_sort(
        mut self,
        handler: impl Fn(Vec<ColumnSort>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_sort = Some(Rc::new(handler));
        self
    }

    /// Callback invoked when an enabled data row is clicked.
    pub fn on_row_click(
        mut self,
        handler: impl Fn(&Row, usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_row_click = Some(Rc::new(handler));
        self
    }

    /// Refines styles on the header `TableRow`.
    pub fn header_row_style(mut self, style: StyleRefinement) -> Self {
        self.header_row_style.refine(&style);
        self
    }

    /// Refines styles on each body `TableRow`.
    pub fn row_style(mut self, style: StyleRefinement) -> Self {
        self.row_style.refine(&style);
        self
    }
}

impl<Row: 'static> Styled for CdkTable<Row> {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl<Row: 'static> RenderOnce for CdkTable<Row> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let visible_columns: Vec<CdkColumnDef> = match &self.displayed_columns {
            Some(ids) => ids
                .iter()
                .filter_map(|id| self.columns.iter().find(|c| &c.id == id).cloned())
                .collect(),
            None => self.columns,
        };

        let sort_entity = self.sort_state.unwrap_or_else(|| {
            let initial = self.sorts.clone();
            window
                .use_keyed_state((self.id.clone(), "cdk-table-sort"), cx, |_, _| {
                    let mut st = TableSortState::new();
                    st.set_sorts(initial);
                    st
                })
                .clone()
        });
        if !self.sorts.is_empty() {
            let desired = self.sorts;
            sort_entity.update(cx, |s, _| {
                if s.sorts() != desired.as_slice() {
                    s.set_sorts(desired);
                }
            });
        }

        let parent_view = window.current_view();
        let header_id = self
            .header_id
            .unwrap_or_else(|| (self.id.clone(), "header").into());
        let col_count = visible_columns.len();
        let row_count = 1 + self.rows.len();

        let mut header_row = TableRow::new(header_id, 1)
            .w_full()
            .flex_row_dir(cx)
            .items_center()
            .refine_style(&self.header_row_style);

        for (col_ix, col) in visible_columns.iter().enumerate() {
            let sort_info = sort_entity.read(cx).direction_for(col.id.as_ref());
            let mut head = TableHead::new(col.id.clone(), col_ix + 1);
            if let Some(label) = &col.aria_label {
                head = head.aria_label(label.clone());
            } else {
                head = head.aria_label(col.label.clone());
            }
            head = match col.sizing {
                TableColumnSizing::Fixed { width, .. } => {
                    head.w(col.sizing.clamp_width(width)).flex_shrink_0()
                }
                TableColumnSizing::Flex { weight, .. } => head
                    .flex_1()
                    .flex_basis(px(0.))
                    .min_w(col.sizing.bounds().0)
                    .flex_grow(weight),
            };

            if col.sortable {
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
                let a11y_dir = sort_info.map(|(_, d)| d.to_accesskit());
                let sort_click = sort_entity.clone();
                let sort_key = sort_entity.clone();
                let col_id_click = col.id.clone();
                let col_id_key = col.id.clone();
                let on_sort_click = self.on_sort.clone();
                let on_sort_key = self.on_sort.clone();

                head = head
                    .track_focus(&focus)
                    .a11y_synthetic_children(move |builder| {
                        let node = builder.parent_node();
                        match a11y_dir {
                            Some(d) => node.set_sort_direction(d),
                            None => node.clear_sort_direction(),
                        }
                    })
                    .on_click(move |ev, window, cx| {
                        let next = sort_click.update(cx, |s, _| {
                            s.toggle(col_id_click.as_ref(), ev.modifiers().shift)
                                .to_vec()
                        });
                        if let Some(cb) = &on_sort_click {
                            cb(next, window, cx);
                        }
                        cx.notify(parent_view);
                    })
                    .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                        let key = ev.keystroke.key.as_str();
                        if matches!(key, "enter" | "space" | " ") && !ev.is_held {
                            let next = sort_key.update(cx, |s, _| {
                                s.toggle(col_id_key.as_ref(), ev.keystroke.modifiers.shift)
                                    .to_vec()
                            });
                            if let Some(cb) = &on_sort_key {
                                cb(next, window, cx);
                            }
                            cx.notify(parent_view);
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                    });
            }

            let content = match &self.render_header {
                Some(f) => f(col, sort_info, window, cx),
                None => div().child(col.label.clone()).into_any_element(),
            };
            head = head.child(content);
            header_row = header_row.child(head);
        }

        let header_group = TableHeader::new((self.id.clone(), "thead"))
            .w_full()
            .child(header_row);

        let mut body_group = TableBody::new((self.id.clone(), "tbody"))
            .w_full()
            .flex()
            .flex_col();

        for (row_ix, row) in self.rows.into_iter().enumerate() {
            let meta = self
                .row_meta
                .as_ref()
                .map(|f| f(&row, row_ix))
                .unwrap_or_default();
            let row_id = meta.id.unwrap_or_else(|| {
                ElementId::from((self.id.clone(), SharedString::from(format!("row-{row_ix}"))))
            });
            let row_rc = Rc::new(row);

            let mut row_el = TableRow::new(row_id.clone(), row_ix + 2)
                .w_full()
                .flex_row_dir(cx)
                .items_center()
                .aria_selected(meta.selected)
                .when_some(meta.aria_label, |el, l| el.aria_label(l))
                .refine_style(&self.row_style);

            if !meta.disabled
                && let Some(on_row_click) = &self.on_row_click
            {
                let cb = Rc::clone(on_row_click);
                let row_for_click = Rc::clone(&row_rc);
                row_el = row_el
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(move |_, window, cx| {
                        cb(&row_for_click, row_ix, window, cx);
                    });
            }

            for (col_ix, col) in visible_columns.iter().enumerate() {
                let cell_id: ElementId = (row_id.clone(), col.id.clone()).into();
                let mut cell = TableCell::new(cell_id, col_ix + 1);
                cell = match col.sizing {
                    TableColumnSizing::Fixed { width, .. } => {
                        cell.w(col.sizing.clamp_width(width)).flex_shrink_0()
                    }
                    TableColumnSizing::Flex { weight, .. } => cell
                        .flex_1()
                        .flex_basis(px(0.))
                        .min_w(col.sizing.bounds().0)
                        .flex_grow(weight),
                };
                cell = cell.child((self.render_cell)(&row_rc, row_ix, col, window, cx));
                row_el = row_el.child(cell);
            }

            body_group = body_group.child(row_el.when(meta.disabled, |el| {
                el.a11y_synthetic_children(|b| {
                    b.parent_node().set_disabled();
                })
            }));
        }

        let mut table = BaseTable::new(self.id)
            .row_count(row_count)
            .column_count(col_count)
            .w_full()
            .flex()
            .flex_col()
            .when_some(self.aria_label, |el, label| el.accessibility_label(label))
            .child(header_group)
            .child(body_group);
        table.style().refine(&self.style);
        table
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdk::collections::ArrayDataSource;
    use gpui_kit::test::{ClickOptions, TestWindowExt};
    use gpui_kit::{Context, Modifiers, Render, Role, TestAppContext, size};

    #[test]
    fn column_sizing_clamps_resizes_and_resolves_fixed_plus_flex_waterfilling() {
        let fixed = TableColumnSizing::fixed(px(80.)).with_bounds(Some(px(60.)), Some(px(140.)));
        assert_eq!(fixed.clamp_width(px(40.)), px(60.));
        assert_eq!(fixed.clamp_width(px(200.)), px(140.));
        assert_eq!(fixed.resize_by(px(80.), px(40.), false), px(120.));
        assert_eq!(
            fixed.resize_by(px(80.), px(40.), true),
            px(40.).max(px(60.))
        );

        let cols = vec![
            CdkColumnDef::fixed("id", "ID", px(50.)),
            CdkColumnDef::flex("title", "Title").min_width(px(120.)),
            CdkColumnDef::flex("artist", "Artist").max_width(px(80.)),
        ];
        // Available = 320, gaps = 2 * 10 = 20 => budget = 300.
        // Fixed = 50 -> remaining 250 split across 2 flex cols -> 125 each; artist caps at 80,
        // freeing 45 -> title gets 170!
        let widths = TableColumnSizing::resolve_widths(&cols, px(320.), px(10.));
        assert_eq!(widths, vec![px(50.), px(170.), px(80.)]);
    }

    #[test]
    fn table_sort_state_cycles_multi_sort_and_sorts_rows() {
        let mut sort = TableSortState::new();
        assert_eq!(sort.toggle("title", false), &[ColumnSort::asc("title")]);
        assert_eq!(sort.toggle("title", false), &[ColumnSort::desc("title")]);
        assert!(sort.toggle("title", false).is_empty());

        sort.toggle("artist", true);
        sort.toggle("bpm", true);
        assert_eq!(sort.direction_for("artist"), Some((1, SortDirection::Asc)));
        assert_eq!(sort.direction_for("bpm"), Some((2, SortDirection::Asc)));

        let mut rows = vec![("B", 120u32), ("A", 140), ("A", 110)];
        sort.sort_slice_by(&mut rows, |l, r, col| match col {
            "artist" => l.0.cmp(r.0),
            "bpm" => l.1.cmp(&r.1),
            _ => Ordering::Equal,
        });
        assert_eq!(rows, vec![("A", 110), ("A", 140), ("B", 120)]);
    }

    #[gpui_kit::test]
    fn cdk_table_wraps_gpui_base_aria_roles_column_projection_and_sort(cx: &mut TestAppContext) {
        #[derive(Clone)]
        struct TrackRow {
            id: &'static str,
            title: &'static str,
            bpm: u32,
        }

        struct TableHarness {
            sort_state: Entity<TableSortState>,
            source: ArrayDataSource<TrackRow>,
            clicked_rows: Rc<std::cell::RefCell<Vec<usize>>>,
        }

        impl Render for TableHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let clicked = Rc::clone(&self.clicked_rows);
                let cols = vec![
                    CdkColumnDef::flex("title", "Title").sortable(true),
                    CdkColumnDef::fixed("bpm", "BPM", px(80.)).sortable(true),
                    CdkColumnDef::fixed("hidden", "Hidden", px(60.)),
                ];
                let row_def = CdkRowDef::new(["title", "bpm"]);
                CdkTable::new(
                    "tracks-table",
                    cols,
                    |row: &TrackRow, _, col, _, _| match col.id.as_ref() {
                        "title" => div().child(row.title).into_any_element(),
                        "bpm" => div().child(format!("{}", row.bpm)).into_any_element(),
                        _ => div().into_any_element(),
                    },
                )
                .accessibility_label("Tracks")
                .row_def(&row_def)
                .data_source(&self.source)
                .sort_state(self.sort_state.clone())
                .row_meta(|row, ix| CdkRowMeta {
                    id: Some(ElementId::Name(row.id.into())),
                    selected: ix == 0,
                    disabled: false,
                    aria_label: Some(row.title.into()),
                })
                .on_row_click(move |_, ix, _, _| clicked.borrow_mut().push(ix))
                .w(px(320.))
            }
        }

        cx.update(gpui_kit::init);
        let clicked_rows = Rc::new(std::cell::RefCell::new(Vec::new()));
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(360.), px(220.))), |_, cx| {
                let sort_state = cx.new(|_| TableSortState::new());
                let source = ArrayDataSource::new(vec![
                    TrackRow {
                        id: "r-1",
                        title: "Alpha",
                        bpm: 120,
                    },
                    TrackRow {
                        id: "r-2",
                        title: "Beta",
                        bpm: 95,
                    },
                ]);
                cx.new(|_| TableHarness {
                    sort_state,
                    source,
                    clicked_rows: Rc::clone(&clicked_rows),
                })
            });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("tracks-table").role(), Some(Role::Table));
            assert_eq!(window.find("title").role(), Some(Role::ColumnHeader));
            assert!(window.try_find("hidden").is_none());
            assert_eq!(window.find("r-1").role(), Some(Role::Row));
            assert_eq!(window.find("r-1").selected(), Some(true));

            window.click("title", cx);
            window.render_frame(cx);
            assert_eq!(
                entity.read(cx).sort_state.read(cx).direction_for("title"),
                Some((1, SortDirection::Asc))
            );

            window.click_with_options(
                "bpm",
                ClickOptions::new().with_modifiers(Modifiers {
                    shift: true,
                    ..Modifiers::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(
                entity.read(cx).sort_state.read(cx).direction_for("bpm"),
                Some((2, SortDirection::Asc))
            );

            window.click("r-2", cx);
            window.render_frame(cx);
            assert_eq!(*clicked_rows.borrow(), vec![1]);
        })
        .unwrap();
    }
}
