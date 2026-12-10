use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::base::{ElementExt, TestSupportExt};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Bounds, Context, Entity, ExternalPaths, FocusHandle, IntoElement,
    ListSizingBehavior, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point,
    Rems, Role, ScrollHandle, ScrollStrategy, SharedString, Styled, Subscription,
    UniformListScrollHandle, Window, canvas, div, px, rems, uniform_list,
};
use rv_core::{ColumnId, TrackRow};
use rv_i18n::{column_label, t};
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::components::{AlertBanner, AlertTone, ToastTone};
use rv_ui_kit::theme::metrics;

use crate::state::LibraryState;
use crate::worklist_tabs::TrackDragPayload;

mod cells;
mod clipboard;
mod column_ghost;
mod columns;
mod context_menu;
mod empty_view;
pub(crate) mod formatting;
mod header;
mod header_menu;
mod inline_edit;
mod keyboard;
mod order;
mod playback;
mod row_drag;
mod row_ghost;
mod rows;
mod selection;
mod sorting;

use columns::{
    ColumnDrag, ColumnResize, clamp_col_width, compute_table_widths, index_column_width,
    total_table_width, visible_columns_from_settings, weights_from_widths,
};
use context_menu::{
    CanvasContextMenuState, RowContextMenuState, render_canvas_context_menu,
    render_row_context_menu,
};
use empty_view::{EmptyOverlayPaint, render_empty_or_state_overlay};
use formatting::{RowDisplayCache, cell_text};
use header::{LiveSortStatus, render_header_row, table_sort_status};
use header_menu::{HeaderMenuState, render_header_menu};
use inline_edit::InlineEditSession;
use rows::{RowPaintContext, render_track_row};

const DEFAULT_TABLE_WIDTH_PX: f32 = 960.;
const AUTO_FIT_SAMPLE_LIMIT: usize = 200;
const AUTO_FIT_PAD_PX: f32 = 28.;
const CHAR_ESTIMATE_PX: f32 = 7.5;

pub(super) const TRACK_ROW_H_REMS: Rems =
    rems(rv_core::TRACK_ROW_HEIGHT as f32 / rv_core::REM_BASE_PX);
pub(super) const TRACK_HEADER_H_REMS: Rems =
    rems(rv_core::TRACK_HEADER_HEIGHT as f32 / rv_core::REM_BASE_PX);

pub(super) fn row_height_px(rem_size: Pixels) -> f32 {
    f32::from(TRACK_ROW_H_REMS.to_pixels(rem_size))
        .round()
        .max(1.0)
}

pub(super) fn header_height_px(rem_size: Pixels) -> f32 {
    f32::from(TRACK_HEADER_H_REMS.to_pixels(rem_size))
        .round()
        .max(1.0)
}

/// Virtualized track table pane decoupled from `rv-ui` internals.
pub struct TrackTableView {
    tab_id: SharedString,
    state: Entity<LibraryState>,
    host: PluginHost,
    focus: FocusHandle,
    vscroll: UniformListScrollHandle,
    hscroll: ScrollHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    body_bounds: Rc<Cell<Bounds<Pixels>>>,
    display_cache: Rc<RefCell<RowDisplayCache>>,
    cached_widths_key: Option<(u64, u64, Vec<ColumnId>, bool, i32, i64)>,
    cached_widths: Vec<(ColumnId, f32)>,
    resolved_width_recomputes_for_test: usize,
    resize: Option<ColumnResize>,
    column_drag: Option<ColumnDrag>,
    drop_slot: Option<usize>,
    drag_pointer: Option<Point<Pixels>>,
    drag_frame_pending: bool,
    inline_edit: Option<InlineEditSession>,
    inline_error: Option<String>,
    row_menu: Option<RowContextMenuState>,
    header_menu: Option<HeaderMenuState>,
    canvas_menu: Option<CanvasContextMenuState>,
    focused_column: Option<ColumnId>,
    focused_header: Option<ColumnId>,
    header_focus: HashMap<ColumnId, FocusHandle>,
    resize_focus: HashMap<ColumnId, FocusHandle>,
    picker_focus: FocusHandle,
    menu_seq: u64,
    row_focus: FocusHandle,
    last_located_seq: u64,
    pending_locate_focus: bool,
    rtl_hscroll_snapped: Rc<Cell<bool>>,
    type_find_buf: String,
    type_find_at: Option<std::time::Instant>,
    _state_sub: Subscription,
    _bus_sub: Subscription,
}

impl std::fmt::Debug for TrackTableView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackTableView")
            .field("tab_id", &self.tab_id)
            .field("width_recomputes", &self.resolved_width_recomputes_for_test)
            .finish_non_exhaustive()
    }
}

impl TrackTableView {
    pub fn new(
        tab_id: SharedString,
        state: Entity<LibraryState>,
        host: PluginHost,
        cx: &mut Context<Self>,
    ) -> Self {
        let state_sub = cx.observe(&state, |this, _, cx| {
            this.sync_locate_scroll(cx);
            cx.notify();
        });
        let bus = host.services().events(cx);
        let bus_sub = cx.subscribe(&bus, |_, _, event, cx| {
            if matches!(event, HostEvent::CoversChanged) {
                cx.notify();
            }
        });
        Self {
            tab_id,
            state,
            host,
            focus: cx.focus_handle(),
            vscroll: UniformListScrollHandle::new(),
            hscroll: ScrollHandle::new(),
            bounds: Rc::new(Cell::new(Bounds::default())),
            body_bounds: Rc::new(Cell::new(Bounds::default())),
            display_cache: Rc::new(RefCell::new(RowDisplayCache::default())),
            cached_widths_key: None,
            cached_widths: Vec::new(),
            resolved_width_recomputes_for_test: 0,
            resize: None,
            column_drag: None,
            drop_slot: None,
            drag_pointer: None,
            drag_frame_pending: false,
            inline_edit: None,
            inline_error: None,
            row_menu: None,
            header_menu: None,
            canvas_menu: None,
            focused_column: Some(ColumnId::Title),
            focused_header: None,
            header_focus: HashMap::new(),
            resize_focus: HashMap::new(),
            picker_focus: cx.focus_handle(),
            menu_seq: 0,
            row_focus: cx.focus_handle(),
            last_located_seq: 0,
            pending_locate_focus: false,
            rtl_hscroll_snapped: Rc::new(Cell::new(false)),
            type_find_buf: String::new(),
            type_find_at: None,
            _state_sub: state_sub,
            _bus_sub: bus_sub,
        }
    }

    pub fn focus_table(&self, window: &mut Window, cx: &mut gpui_kit::App) {
        window.focus(&self.focus, cx);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn header_widths_for_test(&self) -> &[(ColumnId, f32)] {
        &self.cached_widths
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn resolved_width_recomputes_for_test(&self) -> usize {
        self.resolved_width_recomputes_for_test
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_auto_size(&self, enabled: bool, cx: &mut Context<Self>) {
        self.state
            .update(cx, |s, cx| s.set_auto_size_columns(enabled, cx));
    }

    fn sync_locate_scroll(&mut self, cx: &mut Context<Self>) {
        let s = self.state.read(cx);
        if let Some((seq, track_id)) = s.last_located_track()
            && seq != self.last_located_seq
            && let Some(idx) = s.track_index(track_id)
        {
            self.last_located_seq = seq;
            self.vscroll.scroll_to_item(idx, ScrollStrategy::Center);
            self.pending_locate_focus = true;
        }
    }

    pub(super) fn header_focus_for(
        &mut self,
        col: ColumnId,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.header_focus
            .entry(col)
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    pub(super) fn resize_focus_for(
        &mut self,
        col: ColumnId,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.resize_focus
            .entry(col)
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    pub(super) fn begin_column_resize(
        &mut self,
        col: ColumnId,
        start_x: Pixels,
        start_width: f32,
        neighbor: Option<(ColumnId, f32)>,
        auto_size: bool,
        cx: &mut Context<Self>,
    ) {
        self.header_menu = None;
        self.row_menu = None;
        self.canvas_menu = None;
        self.resize = Some(ColumnResize {
            col,
            start_x,
            start_width,
            current_width: start_width,
            neighbor_col: neighbor.map(|(c, _)| c),
            neighbor_start_width: neighbor.map_or(0.0, |(_, w)| w),
            auto_size,
        });
        cx.notify();
    }

    fn apply_resize_move(&mut self, pos_x: Pixels, is_rtl: bool, cx: &mut Context<Self>) {
        let Some(mut resize) = self.resize else {
            return;
        };
        let raw_dx = (pos_x - resize.start_x).as_f32();
        let dx = if is_rtl { -raw_dx } else { raw_dx };
        let next_width = clamp_col_width(resize.col, resize.start_width + dx);
        resize.current_width = next_width;
        self.resize = Some(resize);

        let actual_delta = next_width - resize.start_width;
        for (col, w) in &mut self.cached_widths {
            if *col == resize.col {
                *w = next_width;
            } else if resize.auto_size && Some(*col) == resize.neighbor_col {
                *w = clamp_col_width(*col, resize.neighbor_start_width - actual_delta);
            }
        }
        cx.notify();
    }

    fn finish_column_resize(&mut self, cx: &mut Context<Self>) {
        let Some(resize) = self.resize.take() else {
            return;
        };
        if resize.auto_size {
            let weights = weights_from_widths(&self.cached_widths);
            self.state
                .update(cx, |s, cx| s.set_column_weights(weights, cx));
        } else {
            let final_w = resize.current_width.round() as i64;
            self.state.update(cx, |s, cx| {
                s.set_column_width(resize.col, final_w, cx);
            });
        }
        self.cached_widths_key = None;
        cx.notify();
    }

    pub(super) fn commit_single_column_width(
        &mut self,
        col: ColumnId,
        next_width: f32,
        cx: &mut Context<Self>,
    ) {
        let auto_size = self.state.read(cx).auto_size_columns();
        if auto_size {
            for (c, w) in &mut self.cached_widths {
                if *c == col {
                    *w = next_width;
                }
            }
            let weights = weights_from_widths(&self.cached_widths);
            self.state
                .update(cx, |s, cx| s.set_column_weights(weights, cx));
        } else {
            self.state.update(cx, |s, cx| {
                s.set_column_width(col, next_width.round() as i64, cx);
            });
        }
        self.cached_widths_key = None;
        cx.notify();
    }

    pub(super) fn auto_fit_column(
        &mut self,
        col: ColumnId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let locale = self.host.services().locale(cx);
        let s = self.state.read(cx);
        let mut max_chars = column_label(locale, col).chars().count();
        for row in s.tracks().iter().take(AUTO_FIT_SAMPLE_LIMIT) {
            let len = cell_text(locale, row, col).chars().count();
            if len > max_chars {
                max_chars = len;
            }
        }
        let estimated = (max_chars as f32) * CHAR_ESTIMATE_PX + AUTO_FIT_PAD_PX;
        let next = clamp_col_width(col, estimated);
        self.commit_single_column_width(col, next, cx);
    }

    pub(super) fn reorder_visible_column(
        &mut self,
        dragged: ColumnId,
        target_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let mut cols = self.state.read(cx).library_columns().to_vec();
        let Some(from_idx) = cols.iter().position(|c| *c == dragged) else {
            return;
        };
        let item = cols.remove(from_idx);
        let insert_idx = target_idx.min(cols.len());
        cols.insert(insert_idx, item);
        self.cached_widths_key = None;
        self.state.update(cx, |s, cx| s.set_columns_order(cols, cx));
    }

    pub(super) fn open_header_menu(
        &mut self,
        col: ColumnId,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.row_menu = None;
        self.canvas_menu = None;
        self.menu_seq = self.menu_seq.wrapping_add(1);
        self.header_menu = Some(HeaderMenuState {
            col,
            position,
            session: self.menu_seq,
        });
        cx.notify();
    }

    pub(super) fn dismiss_header_menu(&mut self, cx: &mut Context<Self>) {
        if self.header_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn open_row_context_menu(
        &mut self,
        row_id: i64,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.header_menu = None;
        self.canvas_menu = None;
        let total = self.state.read(cx).tracks_page().map_or(0, |p| p.total);
        let col = self.column_at_x(position.x, index_column_width(total), cx);
        if let Some(c) = col {
            self.focused_column = Some(c);
        }
        self.menu_seq = self.menu_seq.wrapping_add(1);
        self.row_menu = Some(RowContextMenuState {
            row_id,
            col,
            position,
            session: self.menu_seq,
        });
        cx.notify();
    }

    pub(super) fn dismiss_row_menu(&mut self, cx: &mut Context<Self>) {
        if self.row_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn open_canvas_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.header_menu = None;
        self.row_menu = None;
        self.menu_seq = self.menu_seq.wrapping_add(1);
        self.canvas_menu = Some(CanvasContextMenuState {
            position,
            session: self.menu_seq,
        });
        cx.notify();
    }

    pub(super) fn dismiss_canvas_menu(&mut self, cx: &mut Context<Self>) {
        if self.canvas_menu.take().is_some() {
            cx.notify();
        }
    }

    fn column_at_x(&self, x: Pixels, index_width: f32, cx: &gpui_kit::App) -> Option<ColumnId> {
        let bounds = self.bounds.get();
        let is_rtl = self.host.services().is_rtl(cx);
        let h_offset = self.hscroll.offset().x.as_f32();
        let local_x = if is_rtl {
            (bounds.right() - x).as_f32() + h_offset
        } else {
            (x - bounds.left()).as_f32() - h_offset
        };
        let mut cursor = index_width;
        if local_x < cursor {
            return None;
        }
        for &(col, w) in &self.cached_widths {
            if local_x <= cursor + w {
                return Some(col);
            }
            cursor += w;
        }
        None
    }

    fn ensure_resolved_widths(
        &mut self,
        available_width: f32,
        index_width: f32,
        cx: &gpui_kit::App,
    ) {
        if self.resize.is_some() && !self.cached_widths.is_empty() {
            return;
        }
        let s = self.state.read(cx);
        let visible_cols = visible_columns_from_settings(s.library_columns());
        let auto_size = s.auto_size_columns();
        let width_bucket = available_width.round() as i32;
        let rev = s.tracks_revision();
        let settings_rev = s.settings_revision();
        let total = s.tracks_page().map_or(0, |p| p.total);
        let key = (
            rev,
            settings_rev,
            visible_cols.clone(),
            auto_size,
            width_bucket,
            total,
        );

        let widths_unchanged = self
            .cached_widths_key
            .as_ref()
            .is_some_and(|prev| prev == &key)
            && !self.cached_widths.is_empty();
        if widths_unchanged {
            return;
        }

        self.resolved_width_recomputes_for_test =
            self.resolved_width_recomputes_for_test.saturating_add(1);
        self.cached_widths = compute_table_widths(
            &visible_cols,
            s.column_widths(),
            s.column_weights(),
            auto_size,
            available_width,
            index_width,
        );
        self.cached_widths_key = Some(key);
    }
}

impl gpui_kit::Render for TrackTableView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_locate_scroll(cx);
        if self.pending_locate_focus {
            self.pending_locate_focus = false;
            window.focus(&self.row_focus, cx);
        }
        if self.drop_slot.is_some() && !cx.has_active_drag() {
            self.clear_row_drag();
        }
        if self.column_drag.is_some() && !cx.has_active_drag() {
            self.column_drag = None;
        }

        let theme = self.host.services().theme(cx);
        let locale = self.host.services().locale(cx);
        let is_rtl = self.host.services().is_rtl(cx);

        let pane_width = {
            let w = self.bounds.get().size.width.as_f32();
            if w > 1.0 {
                w
            } else {
                let hinted = self
                    .host
                    .services()
                    .pane_size(&self.tab_id, window, cx)
                    .width
                    .as_f32();
                if hinted > 1.0 {
                    hinted
                } else {
                    DEFAULT_TABLE_WIDTH_PX
                }
            }
        };

        let (row_count, total, is_loading, error, query, active_worklist_id) = {
            let s = self.state.read(cx);
            (
                s.tracks().len(),
                s.tracks_page().map_or(0, |p| p.total),
                s.tracks_loading(),
                s.tracks_error().map(str::to_owned),
                s.query().clone(),
                s.active_worklist_id(),
            )
        };

        let index_width = index_column_width(total);
        self.ensure_resolved_widths(pane_width, index_width, cx);
        let widths = self.cached_widths.clone();
        let total_w = total_table_width(index_width, &widths);

        let header = render_header_row(
            self,
            index_width,
            &widths,
            is_rtl,
            locale,
            &theme,
            window,
            cx,
        );

        let rows_empty = row_count == 0;
        let stale_banner = error
            .as_deref()
            .filter(|_| !rows_empty && !is_loading)
            .map(|_| {
                let s_retry = self.state.clone();
                AlertBanner::new(
                    "track-table-stale",
                    AlertTone::Warn,
                    t(locale, "library.error.stale"),
                    "",
                    theme,
                )
                .compact()
                .action(
                    rv_ui_kit::components::MonoButton::new(
                        "track-table-stale-retry",
                        t(locale, "library.error.retry"),
                    )
                    .size(rv_ui_kit::components::MonoButtonSize::Xs)
                    .build(&theme, cx)
                    .on_click(move |_, _, cx| {
                        s_retry.update(cx, LibraryState::reload);
                    }),
                )
            });

        let body: AnyElement = if rows_empty {
            render_empty_or_state_overlay(
                EmptyOverlayPaint {
                    state: &self.state,
                    host: &self.host,
                    theme: &theme,
                    locale,
                    is_loading,
                    error: error.as_deref(),
                    query: &query,
                    active_worklist_id,
                },
                cx,
            )
        } else {
            let paint_ctx = RowPaintContext {
                state: self.state.clone(),
                host: self.host.clone(),
                view: cx.entity().clone(),
                display_cache: Rc::clone(&self.display_cache),
                row_focus: self.row_focus.clone(),
                row_count,
                index_width,
                widths,
                is_rtl,
                theme,
                locale,
                drop_slot: self.drop_slot,
                inline_edit: self.inline_edit.as_ref().map(InlineEditSession::paint),
            };
            let mut list =
                uniform_list("library-track-list", row_count, move |range, window, cx| {
                    let rows_snapshot: Vec<TrackRow> = paint_ctx
                        .state
                        .read(cx)
                        .tracks()
                        .get(range.clone())
                        .map(<[TrackRow]>::to_vec)
                        .unwrap_or_default();
                    let mut items = Vec::with_capacity(rows_snapshot.len());
                    for (offset, row) in rows_snapshot.iter().enumerate() {
                        let idx = range.start + offset;
                        items.push(render_track_row(&paint_ctx, idx, row, window, cx));
                    }
                    items
                });
            list.style().restrict_scroll_to_axis = Some(true);
            let list = list
                .with_sizing_behavior(ListSizingBehavior::Auto)
                .track_scroll(&self.vscroll)
                .flex_1()
                .min_h(px(0.))
                .w_full();

            let body_bounds_ref = self.body_bounds.clone();
            let clear_view = cx.entity().clone();
            let drag_move_view = cx.entity().clone();
            let drag_drop_view = cx.entity().clone();
            let scroll_view = cx.entity().clone();
            div()
                .id("library-table-body")
                .test_support()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_hidden()
                .on_prepaint(move |bounds, _, _| {
                    body_bounds_ref.set(bounds);
                })
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    if ev.modifiers.shift
                        || ev.modifiers.platform
                        || ev.modifiers.control
                        || rv_ui_kit::components::has_active_popup(window, cx)
                        || rv_ui_kit::components::has_active_modal(window, cx)
                    {
                        return;
                    }
                    clear_view.update(cx, |this, cx| {
                        if this.row_menu.is_some()
                            || this.header_menu.is_some()
                            || this.canvas_menu.is_some()
                            || this.resize.is_some()
                            || this.column_drag.is_some()
                            || this.inline_edit.is_some()
                        {
                            return;
                        }
                        this.focus.focus(window, cx);
                        this.state.update(cx, |s, cx| {
                            if s.worklist_actions_menu().is_none()
                                && !s.selected_track_ids().is_empty()
                            {
                                s.clear_selection(cx);
                            }
                        });
                    });
                    cx.stop_propagation();
                })
                .on_drag_move::<TrackDragPayload>(move |ev, window, cx| {
                    let pos = ev.event.position;
                    let from_wl = ev.drag(cx).source_worklist_id;
                    let ids = ev.drag(cx).track_ids.clone();
                    let in_bounds = ev.bounds.contains(&pos);
                    let row_h = row_height_px(window.rem_size());
                    drag_move_view.update(cx, |this, cx| {
                        let active_wl = this.state.read(cx).active_worklist_id();
                        if in_bounds && active_wl.is_some() && from_wl == active_wl {
                            this.update_row_drag(pos, &ids, row_h, row_count, cx);
                            this.schedule_drag_scroll(window, cx);
                        } else if this.clear_row_drag() {
                            cx.notify();
                        }
                    });
                })
                .on_scroll(move |_, window, cx| {
                    scroll_view.update(cx, |this, cx| {
                        if this.drag_pointer.is_some() {
                            this.schedule_drag_scroll(window, cx);
                        }
                    });
                })
                .on_drop::<TrackDragPayload>(move |payload, window, cx| {
                    cx.stop_propagation();
                    let y = window.mouse_position().y;
                    let row_h = row_height_px(window.rem_size());
                    drag_drop_view.update(cx, |this, cx| {
                        this.drop_tracks(payload, y, row_h, cx);
                    });
                })
                .child(list)
                .into_any_element()
        };

        // 1 allowed canvas() probe: snaps initial RTL horizontal scroll offset cleanly once painted.
        let hscroll_for_rtl = self.hscroll.clone();
        let rtl_snapped = Rc::clone(&self.rtl_hscroll_snapped);
        let rtl_probe = canvas(
            move |_, _, _| {},
            move |bounds, _, _, _| {
                if is_rtl && !rtl_snapped.get() && bounds.size.width > px(0.) {
                    let max_off = hscroll_for_rtl.max_offset().x;
                    if max_off > px(0.) {
                        hscroll_for_rtl.set_offset(Point::new(-max_off, px(0.)));
                    }
                    rtl_snapped.set(true);
                }
            },
        )
        .w_0()
        .h_0();

        let bounds_ref = self.bounds.clone();
        let view_move = cx.entity().clone();
        let view_up = cx.entity().clone();
        let view_up_out = cx.entity().clone();
        let view_canvas_right = cx.entity().clone();
        let view_keys = cx.entity().clone();

        let table_content = div()
            .id("library-table-scroll")
            .flex_1()
            .min_h(px(0.))
            .min_w(px(0.))
            .w_full()
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(&self.hscroll)
            .child(
                div()
                    .id("library-table-inner")
                    .min_w(total_w)
                    .w_full()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(body),
            );

        let table_viewport = div()
            .id("library-table-viewport")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
            .child(table_content)
            .child(
                div()
                    .absolute()
                    .top(px(header_height_px(window.rem_size())))
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .child(
                        Scrollbar::vertical(&self.vscroll)
                            .id("track-table-vscroll")
                            .mode(ScrollbarMode::Always)
                            .viewport_from_layout(),
                    ),
            )
            .child(
                div().absolute().inset_0().child(
                    Scrollbar::horizontal(&self.hscroll)
                        .id("track-table-hscroll-bar")
                        .mode(ScrollbarMode::Always)
                        .viewport_from_layout(),
                ),
            );

        let accent = theme.accent;
        let host_drop = self.host.clone();
        let state_drop = self.state.clone();
        let mut root = div()
            .id("library-track-table")
            .role(Role::Table)
            .aria_label(t(locale, "library.table.caption"))
            .test_support()
            .track_focus(&self.focus)
            .tab_stop(rows_empty)
            .size_full()
            .min_h(px(0.))
            .min_w(px(0.))
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(theme.bg)
            .on_prepaint(move |bounds, _, _| {
                bounds_ref.set(bounds);
            })
            .on_key_down(move |ev, window, cx| {
                view_keys.update(cx, |this, cx| this.handle_key_down(ev, window, cx));
            })
            .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                let pos = Point {
                    x: ev.position.x,
                    y: ev.position.y,
                };
                view_canvas_right.update(cx, |this, cx| this.open_canvas_menu(pos, cx));
            })
            .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| {
                view_move.update(cx, |this, cx| {
                    if this.drop_slot.is_some() && !cx.has_active_drag() && this.clear_row_drag() {
                        cx.notify();
                    }
                    if this.resize.is_some() {
                        this.apply_resize_move(ev.position.x, is_rtl, cx);
                    }
                });
            })
            .on_mouse_up(MouseButton::Left, move |_: &MouseUpEvent, _, cx| {
                view_up.update(cx, |this, cx| {
                    if this.resize.is_some() {
                        this.finish_column_resize(cx);
                    }
                });
            })
            .on_mouse_up_out(MouseButton::Left, move |_: &MouseUpEvent, window, cx| {
                view_up_out.update(cx, |this, cx| {
                    if this.resize.is_some() {
                        this.finish_column_resize(cx);
                    }
                    if this.column_drag.take().is_some() {
                        if cx.has_active_drag() {
                            cx.stop_active_drag(window);
                        }
                        cx.notify();
                    }
                });
            })
            // [DOMAIN_EXCEPTION] external file drag-over border
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_1().border_color(accent))
            .on_drop::<ExternalPaths>(move |paths, _, cx| {
                let files: Vec<String> = paths
                    .paths()
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .filter(|p| !p.is_empty())
                    .collect();
                if files.is_empty() {
                    let loc = host_drop.services().locale(cx);
                    host_drop.services().push_toast(
                        t(loc, "library.import.pathsMissing").to_owned(),
                        ToastTone::Warn,
                        cx,
                    );
                    return;
                }
                let worklist_id = state_drop.read(cx).active_worklist_id();
                host_drop
                    .services()
                    .import_paths_to_worklist(files, worklist_id, cx);
            })
            .when_some(stale_banner, |d, banner| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .px(metrics::SPACE_8)
                        .py(metrics::SPACE_4)
                        .child(banner),
                )
            })
            .when_some(self.inline_error.clone(), |d, msg| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .px(metrics::SPACE_8)
                        .py(metrics::SPACE_4)
                        .child(
                            AlertBanner::new("track-inline-error", AlertTone::Err, msg, "", theme)
                                .compact(),
                        ),
                )
            })
            .when(active_worklist_id.is_some(), |d| {
                let status: SharedString = table_sort_status(&query, total, locale).into();
                d.child(
                    LiveSortStatus(
                        div()
                            .id("track-table-sort-status")
                            .absolute()
                            .size(px(1.))
                            .overflow_hidden()
                            .opacity(0.)
                            .role(Role::Status)
                            .aria_label(status.clone())
                            .child(status),
                    )
                    .test_support(),
                )
            })
            .child(rtl_probe)
            .child(table_viewport);

        if let Some(menu) = render_header_menu(self, cx) {
            root = root.child(menu);
        }
        if let Some(menu) = render_row_context_menu(self, cx) {
            root = root.child(menu);
        }
        if let Some(menu) = render_canvas_context_menu(self, cx) {
            root = root.child(menu);
        }

        root
    }
}

#[cfg(test)]
mod height_tests {
    use super::{header_height_px, row_height_px};
    use gpui_kit::px;
    use rv_core::UiFontSize;

    #[test]
    fn row_and_header_heights_follow_ui_font_size() {
        let cases = [
            (UiFontSize::Compact, 24.0, 22.0),
            (UiFontSize::Default, 27.0, 25.0),
            (UiFontSize::Large, 30.0, 28.0),
            (UiFontSize::ExtraLarge, 34.0, 31.0),
        ];
        for (step, row, header) in cases {
            let rem = px(step.rem_size_px());
            assert_eq!(row_height_px(rem), row, "{step:?} row");
            assert_eq!(header_height_px(rem), header, "{step:?} header");
        }
    }
}
