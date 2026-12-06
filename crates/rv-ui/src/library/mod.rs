//! Virtualized track table, column chrome, and row context menus.
//!
//! `[DOMAIN_EXCEPTION]` Hand-rolled, not `gpui_component::table::DataTable`; see
//! `docs/project-decisions.md` #6 for the measurement and the revisit condition.

mod cells;
mod clipboard;
mod column_ghost;
mod columns;
mod context_menu;
mod empty_view;
mod formatting;
mod header;
mod header_menu;
mod inline_edit;
mod keyboard;
mod lifecycle;
mod order;
mod playback;
mod row_drag;
mod row_ghost;
mod rows;
mod selection;
mod sorting;
#[cfg(test)]
pub(crate) mod test_support;
mod width_cache;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{Icon, Sizable, spinner::Spinner};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, ClickEvent, Context, Div, Element, ElementId, Entity, ExternalPaths,
    FocusHandle, GlobalElementId, InspectorElementId, InteractiveElement, Interactivity,
    IntoElement, KeyDownEvent, LayoutId, ListSizingBehavior, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, Role, ScrollHandle,
    ScrollStrategy, SharedString, Stateful, Styled, Subscription, TextAlign,
    UniformListScrollHandle, Window, accesskit, div, px, uniform_list,
};
use rv_core::{
    ColumnAlign, ColumnId, LibraryQuery, LibraryView, SortDir, SortField, SortSpec,
    TRACK_HEADER_HEIGHT, TRACK_ROW_HEIGHT, TrackRow,
};

use crate::layout::TrackDragPayload;
use crate::state::{ImportDialogMode, TrackSelectMode, TrackSelectionSlice, WorkbenchState};
use cells::{CellContentPaint, DataCell, cell_content, data_cell};
use column_ghost::ColumnGhost;
use empty_view::{centered_message, empty_body};
use rv_ui_kit::components::{
    AlertBanner, AlertTone, BadgeVariant, EmptyState, StatusBadge, ToastTone,
};
use rv_ui_kit::components::{MonoButton, MonoButtonSize};
use rv_ui_kit::theme::{MonoTheme, tabular_font_features};

/// Sub-pixel drift tolerated before the RTL initial horizontal scroll snap re-applies.
const SCROLL_SNAP_TOLERANCE: gpui_kit::Pixels = px(0.5);
#[cfg(test)]
use formatting::row_index_label;
use formatting::{
    CachedRowDisplay, RowDisplayCache, cell_text, clamp_column_width, drag_track_ids_cached,
    filters_active, index_column_width, insertion_reorder, move_selection,
    plain_sort_replacing_secondary, search_active, shift_sort, sort_mark_parts, view_filtered,
    visual_align_name,
};
pub(crate) use formatting::{manual_order, worklist_position_query};
use header::{
    HeaderPaint, JustifyFor, LiveSortStatus, render_header, sort_badge, table_sort_status,
};
use playback::play_or_toggle_track_by_id;
use row_drag::drop_line;
use row_ghost::row_ghost_model;
use rows::{RowPaint, render_track_row};
use sorting::{BACKGROUND_SORT_MIN, SortInput, TypeFindKeys, next_type_find_match, sort_selection};
use width_cache::CachedResolvedWidths;

/// Virtualized track table.
pub struct TrackTableView {
    state: Entity<WorkbenchState>,
    selection_slice: Entity<TrackSelectionSlice>,
    focus: FocusHandle,
    row_focus: FocusHandle,
    header_focus: FocusHandle,
    picker_focus: FocusHandle,
    focused_header: Option<ColumnId>,
    header_widths: Arc<[(ColumnId, f32)]>,
    header_index_width: f32,
    cached_resolved_widths: CachedResolvedWidths,
    scroll_handle: UniformListScrollHandle,
    h_scroll: ScrollHandle,
    rtl_scroll: Option<(bool, f32, f32)>,
    column_order: Vec<ColumnId>,
    header_menu: Option<HeaderMenuState>,
    row_menu: Option<RowMenuState>,
    canvas_menu: Option<Point<Pixels>>,
    submenu: Option<MenuSubmenu>,
    memberships: SubmenuMemberships,
    #[cfg(test)]
    pub(crate) membership_queries_for_test: usize,
    menu_focus: FocusHandle,
    submenu_focus: FocusHandle,
    menu_origin: Option<FocusHandle>,
    menu_cursor: usize,
    submenu_cursor: usize,
    menu_scroll: ScrollHandle,
    submenu_scroll: ScrollHandle,
    resize: Option<ColumnResize>,
    column_drag: Option<(ColumnId, ColumnId)>,
    drop_slot: Option<usize>,
    drag_pointer: Option<Point<Pixels>>,
    drag_ids: Arc<[i64]>,
    drag_block: Option<(Arc<[i64]>, u64, row_drag::DragBlock)>,
    drag_frame_pending: bool,
    focused_track_id: Option<i64>,
    focused_worklist: Option<i64>,
    selection_anchor: Option<i64>,
    focused_column: Option<ColumnId>,
    editor: Option<inline_edit::InlineEdit>,
    located_track_id: Option<i64>,
    locate_pulse_generation: u64,
    last_locate_revision: u64,
    pending_locates: HashMap<Option<i64>, i64>,
    cached_selection_order_key: (u64, u64),
    cached_selection_order: Arc<[i64]>,
    row_cache: Rc<RefCell<RowDisplayCache>>,
    _selection_watch: Subscription,
    _redo_keystrokes: Subscription,
    type_find: String,
    type_find_at: Option<std::time::Instant>,
    type_find_keys: Option<TypeFindKeys>,
    #[cfg(test)]
    tracks_error_override: Option<String>,
    #[cfg(test)]
    tracks_loading_override: bool,
    #[cfg(test)]
    pub(crate) render_count_for_test: usize,
}

impl std::fmt::Debug for TrackTableView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TrackTableView")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
struct HeaderMenuState {
    column: ColumnId,
    position: Point<Pixels>,
}

#[derive(Clone, Debug)]
struct RowMenuState {
    track_id: i64,
    column: Option<ColumnId>,
    position: Point<Pixels>,
    paste_anchor: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuSubmenu {
    Add,
    Move,
    Plugin {
        plugin: &'static str,
        item: &'static str,
    },
}

/// `(menu track, selection revision when the menu acts on the selection, library revision)`.
type MembershipKey = (i64, Option<u64>, u64);

/// Worklist membership counts behind the row menu's Add/Move submenus: one
/// `worklist_membership_counts` query, off the GPUI thread, per opened submenu and library
/// revision, instead of one query per selected track on every render.
#[derive(Default)]
enum SubmenuMemberships {
    #[default]
    Idle,
    Loading {
        key: MembershipKey,
        _task: gpui_kit::Task<()>,
    },
    Ready {
        key: MembershipKey,
        counts: Rc<HashMap<i64, usize>>,
    },
}

#[derive(Clone, Copy, Debug)]
struct ColumnResize {
    column: ColumnId,
    start_x: f32,
    start_width: f32,
    live_width: f32,
    live_weight: Option<f64>,
    rtl: bool,
    auto: bool,
}

#[derive(Clone)]
struct ColumnDragPayload {
    column: ColumnId,
}

impl TrackTableView {
    #[cfg(test)]
    pub(super) fn set_error_for_test(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.tracks_error_override = error;
        cx.notify();
    }

    fn render_tracks_error_banner(
        &self,
        error: &str,
        stale: bool,
        theme: MonoTheme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let state = self.state.read(cx);
        let retry = MonoButton::new("track-table-retry", state.t("library.error.retry"))
            .size(MonoButtonSize::Xs)
            .build(&theme, cx)
            .on_click(cx.listener(|this, _, _, cx| {
                #[cfg(test)]
                {
                    this.tracks_error_override = None;
                }
                this.state.update(cx, WorkbenchState::reload_tracks);
                cx.notify();
            }));
        if stale {
            AlertBanner::new(
                "track-table-stale",
                AlertTone::Warn,
                state.t("library.error.stale"),
                "",
                theme,
            )
            .compact()
            .action(retry)
            .into_any_element()
        } else {
            EmptyState::new(
                "track-table-error",
                IconName::TriangleAlert,
                state.t("library.error.title"),
                format!("{}\n{error}", state.t("library.error.body")),
                theme,
            )
            .action(retry)
            .into_any_element()
        }
    }
}

impl TrackTableView {
    #[cfg(test)]
    pub(super) fn resolved_width_recomputes_for_test(&self) -> usize {
        self.cached_resolved_widths.recompute_count()
    }

    #[cfg(test)]
    pub(super) fn header_widths_for_test(&self) -> &[(ColumnId, f32)] {
        &self.header_widths
    }
}

impl Render for TrackTableView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_count_for_test = self.render_count_for_test.saturating_add(1);
        }
        self.remember_locate_request(cx);
        let active_worklist = self.state.read(cx).active_worklist_id();
        if self.focused_worklist != active_worklist {
            self.focused_worklist = active_worklist;
            self.focused_track_id = None;
            self.selection_anchor = None;
        }
        if self.drop_slot.is_some() && !cx.has_active_drag() {
            self.clear_row_drag();
        }
        if !cx.has_active_drag() {
            self.column_drag = None;
        }
        if self.state.read(cx).visible_columns() != self.column_order.as_slice() {
            let visible = self.state.read(cx).visible_columns().to_vec();
            self.sync_column_order(&visible);
        }
        self.finish_hidden_editor(window, cx);
        self.consume_locate(window, cx);
        let viewport_width = window.viewport_size().width.as_f32();
        let live_auto_weight = self
            .resize
            .filter(|resize| resize.auto)
            .and_then(|resize| resize.live_weight.map(|weight| (resize.column, weight)));
        let (selection_revision, selected) = {
            let selection = self.selection_slice.read(cx);
            (
                selection.selection_revision(),
                Arc::clone(selection.selected_track_id_set()),
            )
        };
        let (
            theme,
            locale,
            rtl,
            row_count,
            total,
            tracks_revision,
            loading,
            query,
            player_track_id,
            player_playing,
            from_worklist,
            auto,
            index_width,
            center_width,
            base_widths,
            base_columns_width,
            focused_row_valid,
        ) = {
            let snapshot = self.state.read(cx);
            let theme = snapshot.mono_theme();
            let locale = snapshot.locale();
            let rtl = snapshot.is_rtl();
            let row_count = snapshot.tracks_page().rows.len();
            let total = snapshot.tracks_page().total;
            let tracks_revision = snapshot.tracks_revision();
            let loading = snapshot.tracks_loading();
            #[cfg(test)]
            let loading = loading || self.tracks_loading_override;
            let query = snapshot.query().clone();
            let player = snapshot.player_snapshot();
            let player_track_id = player.track_id;
            let player_playing = player.status == rv_audio::PlayerStatus::Playing;
            let from_worklist = snapshot.active_worklist_id();
            let auto = snapshot.auto_size_columns();
            // Side docks have no dock-level popout. `DockZoneView` resolves widths
            // from these open flags directly; a bottom-dock popout is vertical.
            let workspace = snapshot.workspace();
            let dock_widths = crate::state::resolve_workbench_dock_widths(
                f64::from(viewport_width),
                workspace.docks.left.open,
                workspace.docks.left.size as f64,
                workspace.docks.right.open,
                workspace.docks.right.size as f64,
            );
            let index_width = index_column_width(total);
            let center_width =
                (viewport_width - dock_widths.left as f32 - dock_widths.right as f32).max(0.0);
            let available = (center_width - index_width - 16.0).max(320.0);
            let (base_widths, base_columns_width) = self.cached_resolved_widths.resolve(
                viewport_width,
                available,
                rtl,
                auto,
                &self.column_order,
                snapshot.column_weights(),
                snapshot.column_widths(),
                live_auto_weight,
            );
            let focused_row_valid = self
                .focused_track_id
                .is_none_or(|id| snapshot.track_index_by_id(id).is_some());
            (
                theme,
                locale,
                rtl,
                row_count,
                total,
                tracks_revision,
                loading,
                query,
                player_track_id,
                player_playing,
                from_worklist,
                auto,
                index_width,
                center_width,
                base_widths,
                base_columns_width,
                focused_row_valid,
            )
        };
        let rows_empty = row_count == 0;
        if !focused_row_valid {
            self.focused_track_id = None;
            self.selection_anchor = None;
        }
        let keyboard_focus_visible = window.last_input_was_keyboard()
            && (self.row_focus.is_focused(window) || self.focus.is_focused(window));
        let focused_id = self.focused_track_id.filter(|_| keyboard_focus_visible);
        let roving_index = self.cursor_index(cx).unwrap_or_default();
        let row_focus = self.row_focus.clone();

        let (header_widths, columns_width) = if !auto && let Some(resize) = self.resize {
            let mut adjusted = base_widths.to_vec();
            for (column, width) in &mut adjusted {
                if *column == resize.column {
                    *width = resize.live_width;
                }
            }
            let sum = adjusted.iter().map(|(_, width)| *width).sum::<f32>();
            (Arc::from(adjusted), sum)
        } else {
            (base_widths, base_columns_width)
        };
        let total_width = index_width + columns_width;
        self.header_widths = Arc::clone(&header_widths);
        self.header_index_width = index_width;
        let dragged_column = self.column_drag.map(|(from, _)| from);
        let widths = if let Some((from, over)) = self.column_drag
            && let Some(a) = header_widths.iter().position(|(column, _)| *column == from)
            && let Some(b) = header_widths.iter().position(|(column, _)| *column == over)
            && a != b
        {
            // Keep the original hit slots while painting the displaced columns.
            let mut reordered = header_widths.to_vec();
            let placeholder = reordered.remove(a);
            reordered.insert(b, placeholder);
            Arc::from(reordered)
        } else {
            header_widths
        };
        let scroll_layout = (rtl, total_width, center_width);
        let mut rtl_snap_target = None;
        if self.rtl_scroll != Some(scroll_layout) {
            let direction_changed = self.rtl_scroll.is_none_or(|(old, _, _)| old != rtl);
            let scroll = self.h_scroll.clone();
            if direction_changed || (rtl && scroll.offset().x <= -scroll.max_offset().x + px(1.)) {
                rtl_snap_target = Some(rtl);
                window.on_next_frame(move |window, _| {
                    let offset =
                        gpui_kit::point(if rtl { -scroll.max_offset().x } else { px(0.) }, px(0.));
                    if scroll.offset() != offset {
                        scroll.set_offset(offset);
                        window.refresh();
                    }
                });
            }
            self.rtl_scroll = Some(scroll_layout);
        }
        let order_key = (tracks_revision, selection_revision);
        if self.cached_selection_order_key != order_key {
            self.cached_selection_order_key = order_key;
            self.cached_selection_order = if selected.len() > 1 {
                self.state
                    .read(cx)
                    .track_row_ids()
                    .iter()
                    .copied()
                    .filter(|id| selected.contains(id))
                    .collect()
            } else {
                Arc::from([])
            };
        }
        let selection_in_order = Arc::clone(&self.cached_selection_order);
        let located = self.located_track_id;
        let drag_block = self.drop_slot.map(|_| self.drag_block(cx));
        let drop_slot = self
            .drop_slot
            .filter(|slot| drag_block.is_some_and(|block| block.would_change(*slot, row_count)));
        let view = cx.entity();
        let state = self.state.clone();
        let column_for_picker = self
            .column_order
            .first()
            .copied()
            .unwrap_or(ColumnId::Title);
        if self
            .focused_header
            .is_none_or(|id| !self.column_order.contains(&id))
        {
            self.focused_header = self.column_order.first().copied();
        }

        let header_row = render_header(
            HeaderPaint {
                widths: Arc::clone(&widths),
                index_width,
                total_width,
                rtl,
                theme,
                locale,
                sort: query.sort,
                then_by: query.then_by.clone(),
                view: view.clone(),
                picker_column: column_for_picker,
                picker_focus: self.picker_focus.clone(),
                header_focus: self.header_focus.clone(),
                active_column: self.focused_header,
                dragged_column,
            },
            cx,
        );
        let error = self.state.read(cx).tracks_error();
        #[cfg(test)]
        let error = self.tracks_error_override.as_deref().or(error);
        let error = error.filter(|_| !loading);
        let stale_banner = error
            .filter(|_| !rows_empty)
            .map(|error| self.render_tracks_error_banner(error, true, theme, cx));
        let stale_banner = stale_banner.or_else(|| {
            (loading && !rows_empty).then(|| {
                AlertBanner::new(
                    "track-table-refreshing",
                    AlertTone::Info,
                    self.state.read(cx).t("library.table.loading"),
                    "",
                    theme,
                )
                .compact()
                .into_any_element()
            })
        });
        let empty_error =
            error.filter(|_| rows_empty && !self.state.read(cx).worklists().is_empty());
        let canvas_scrolls = !rows_empty;
        let row_view = view.clone();
        let editor = self.editor.as_ref().map(inline_edit::InlineEdit::paint);
        let canvas_body = if let Some(error) = empty_error {
            self.render_tracks_error_banner(error, false, theme, cx)
        } else if loading && rows_empty {
            centered_message(
                "track-table-loading",
                self.state.read(cx).t("library.table.loading"),
                theme,
                cx,
            )
        } else if rows_empty {
            empty_body(theme, &query, state.clone(), cx)
        } else {
            let row_state = state.clone();
            let row_cache = Rc::clone(&self.row_cache);
            let mut list =
                uniform_list("track-table-rows", row_count, move |range, _window, app| {
                    let snapshot = row_state.read(app);
                    let rows = &snapshot.tracks_page().rows;
                    let mut cache = row_cache.borrow_mut();
                    cache.prepare(tracks_revision, locale, rows.len());
                    let roving = if range.contains(&roving_index) {
                        roving_index
                    } else {
                        range.start
                    };
                    range
                        .filter_map(|index| {
                            let row = rows.get(index)?;
                            let cached = cache.get_or_insert(index, row, locale);
                            let id = row.id;
                            let is_selected = selected.contains(&id);
                            Some(render_track_row(
                                RowPaint {
                                    index,
                                    row,
                                    cached: &cached,
                                    widths: &widths,
                                    index_width,
                                    total_width,
                                    selected: is_selected,
                                    current: player_track_id == Some(id),
                                    playing: player_playing,
                                    located: located == Some(id),
                                    focused: focused_id == Some(id),
                                    rtl,
                                    theme,
                                    locale,
                                    drop_before: drop_line(drop_slot, index, row_count),
                                    state: row_state.clone(),
                                    view: row_view.clone(),
                                    focus: row_focus.clone(),
                                    roving: index == roving,
                                    from_worklist,
                                    editor: editor.as_ref().filter(|editor| editor.track_id == id),
                                    dragged_column,
                                    drag_ids: drag_track_ids_cached(
                                        &selection_in_order,
                                        is_selected,
                                        &cached.single_drag_id,
                                    ),
                                },
                                app,
                            ))
                        })
                        .collect()
                });
            list.style().restrict_scroll_to_axis = Some(true);
            list.with_sizing_behavior(ListSizingBehavior::Auto)
                .track_scroll(&self.scroll_handle)
                .w(px(total_width))
                .min_w_full()
                .flex_1()
                .min_h(px(0.))
                .test_support()
                .into_any_element()
        };
        let canvas = div()
            .id("track-table-canvas")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .when(canvas_scrolls, |this| this.w(px(total_width)).min_w_full())
            .when(!canvas_scrolls, |this| this.w_full().min_w(px(0.)))
            .relative()
            .overflow_hidden()
            .test_support()
            .on_action(cx.listener(
                |this, _: &crate::actions::SpacebarPlaybackToggle, window, cx| {
                    if this.row_focus.is_focused(window) {
                        this.toggle_playback(window, cx);
                    }
                    cx.stop_propagation();
                },
            ))
            .on_drag_move::<TrackDragPayload>(cx.listener(
                |this, event: &gpui_kit::DragMoveEvent<TrackDragPayload>, window, cx| {
                    let position = event.event.position;
                    if event.drag(cx).from_worklist_id == this.state.read(cx).active_worklist_id()
                        && event.bounds.contains(&position)
                        && this.h_scroll.bounds().contains(&position)
                    {
                        this.drag_ids = Arc::clone(&event.drag(cx).track_ids);
                        this.update_row_drag(position, cx);
                        this.schedule_drag_scroll(window, cx);
                    } else if this.clear_row_drag() {
                        cx.notify();
                    }
                },
            ))
            .on_scroll(cx.listener(|this, _, window, cx| {
                if this.drag_pointer.is_some() {
                    this.schedule_drag_scroll(window, cx);
                }
            }))
            .on_drop(cx.listener(|this, payload: &TrackDragPayload, window, cx| {
                cx.stop_propagation();
                this.drop_tracks(payload, window.mouse_position().y, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                move |event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    view.update(cx, |this, cx| {
                        this.focus.focus(window, cx);
                        this.open_canvas(event.position, window, cx);
                    });
                },
            )
            .child(canvas_body);
        let hscroll = div()
            .id("track-table-hscroll")
            .w_full()
            .flex()
            .flex_col()
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(&self.h_scroll)
            .on_drag_move::<ColumnDragPayload>(cx.listener(
                |this, event: &gpui_kit::DragMoveEvent<ColumnDragPayload>, _, cx| {
                    let from = event.drag(cx).column;
                    if this.column_drag.is_some_and(|(active, _)| active == from) {
                        let Some(over) =
                            this.column_at_x(event.event.position.x, this.state.read(cx).is_rtl())
                        else {
                            return;
                        };
                        if this.column_drag.replace((from, over)) != Some((from, over)) {
                            cx.notify();
                        }
                    }
                },
            ))
            .child(header_row);
        let body = div()
            .id("track-table-region")
            .test_support()
            .role(Role::Region)
            .aria_label(rv_i18n::t(locale, "library.title"))
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h(px(0.))
            .overflow_hidden()
            .relative();
        let body = if canvas_scrolls {
            body.child(hscroll.flex_1().min_h(px(0.)).child(canvas).test_support())
        } else {
            body.child(hscroll.flex_shrink_0().test_support())
                .child(canvas)
        };
        let body = if let Some(target_rtl) = rtl_snap_target {
            let scroll = self.h_scroll.clone();
            body.child(
                gpui_kit::canvas(
                    move |_, window, _| {
                        let expected = if target_rtl {
                            -scroll.max_offset().x
                        } else {
                            px(0.)
                        };
                        if (scroll.offset().x - expected).abs() > SCROLL_SNAP_TOLERANCE {
                            scroll.set_offset(gpui_kit::point(expected, px(0.)));
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .w_0()
                .h_0(),
            )
        } else {
            body
        };

        let header_menu = self.render_header_menu(theme, locale, window, cx);
        let context_layer = self.render_context_layer(theme, locale, window, cx);
        let accent = theme.accent;

        div()
            .id("track-table-view")
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg)
            .text_color(theme.fg)
            .overflow_hidden()
            .relative()
            .track_focus(&self.focus)
            .tab_stop(rows_empty)
            .role(Role::Table)
            .aria_label(rv_i18n::t(locale, "library.table.caption"))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.inline_edit_key(event, window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_key(event, window, cx);
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                if this.drop_slot.is_some() && !cx.has_active_drag() {
                    this.clear_row_drag();
                    cx.notify();
                }
                this.on_resize_move(event, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.release_pointer_overlay(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    if this.column_drag.is_some() && cx.has_active_drag() {
                        this.drop_column(event.position.x, cx);
                        cx.stop_active_drag(window);
                    }
                    this.release_pointer_overlay(cx);
                }),
            )
            .on_drop(cx.listener(|this, _: &ColumnDragPayload, window, cx| {
                this.drop_column(window.mouse_position().x, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                }),
            )
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_1().border_color(accent))
            .on_drop({
                let state = self.state.clone();
                move |paths: &ExternalPaths, _window, cx| {
                    let files = paths
                        .paths()
                        .iter()
                        .map(|path| path.to_string_lossy().into_owned())
                        .filter(|path| !path.is_empty())
                        .collect::<Vec<_>>();
                    if files.is_empty() {
                        state.update(cx, |state, cx| {
                            state.push_toast(
                                state.t("library.import.pathsMissing"),
                                ToastTone::Warn,
                                cx,
                            );
                        });
                        return;
                    }
                    let worklist_id = state.read(cx).active_worklist_id();
                    state.update(cx, |state, cx| {
                        state.import_paths_to_worklist(files, worklist_id, false, true, cx);
                    });
                }
            })
            .when_some(stale_banner, |this, banner| {
                this.child(div().flex_shrink_0().px_2().py_1().child(banner))
            })
            .when_some(self.inline_error(), |this, message| {
                this.child(
                    AlertBanner::new(
                        "track-inline-error",
                        AlertTone::Err,
                        message.to_owned(),
                        "",
                        theme,
                    )
                    .compact(),
                )
            })
            .when(from_worklist.is_some(), |table| {
                let status = SharedString::from(table_sort_status(&query, total, locale));
                table.child(
                    LiveSortStatus(
                        div()
                            .id("track-table-sort-status")
                            .absolute()
                            .size(px(1.))
                            .overflow_hidden()
                            .opacity(0.)
                            .role(Role::Status)
                            .aria_label(status.clone())
                            .child(status.clone().test_text(status)),
                    )
                    .test_support(),
                )
            })
            .child(
                body.child(
                    div()
                        .absolute()
                        .top(px(TRACK_HEADER_HEIGHT as f32))
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .child(
                            Scrollbar::vertical(&self.scroll_handle)
                                .id("track-table-vscroll")
                                .mode(ScrollbarMode::Always)
                                .viewport_from_layout(),
                        ),
                )
                .child(
                    div().absolute().inset_0().child(
                        Scrollbar::horizontal(&self.h_scroll)
                            .id("track-table-hscroll-bar")
                            .mode(ScrollbarMode::Always)
                            .viewport_from_layout(),
                    ),
                ),
            )
            .child(header_menu)
            .child(context_layer)
            .child(
                div()
                    .id("track-table-tab")
                    .aria_label("library")
                    .test_support(),
            )
    }
}

#[cfg(test)]
mod tests;
