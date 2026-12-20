use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, FocusHandle, IntoElement, KeyDownEvent, Modifiers,
    MouseButton, ParentElement, Point, Role, SharedString, Styled, Window, div, px,
};
use rv_components::{Icon, InteractiveSurface};
use rv_core::{ColumnId, TrackRow, TrackSelectMode};
use rv_i18n::{t, t_args};
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

use super::TrackTableView;
use super::cells::{DataCellPaint, render_data_cell};
use super::columns::DROP_INDICATOR_WIDTH_PX;
use super::formatting::RowDisplayCache;
use super::playback::{
    is_track_currently_active, is_track_currently_playing, play_or_toggle_track_by_id,
    toggle_play_pause_or_active,
};
use super::row_drag::drop_line;
use super::row_ghost::RowDragGhost;
use super::selection::select_track_with_mode;
use crate::state::LibraryState;
use crate::worklist_tabs::TrackDragPayload;

const PLAY_ICON_PX: f32 = 12.;

pub(super) struct RowPaintContext {
    pub(super) state: Entity<LibraryState>,
    pub(super) host: PluginHost,
    pub(super) view: Entity<TrackTableView>,
    pub(super) display_cache: Rc<RefCell<RowDisplayCache>>,
    pub(super) pending_covers: Rc<Cell<bool>>,
    pub(super) row_focus: FocusHandle,
    pub(super) row_count: usize,
    pub(super) index_width: f32,
    pub(super) widths: Vec<(ColumnId, f32)>,
    pub(super) is_rtl: bool,
    pub(super) theme: MonoTheme,
    pub(super) locale: rv_core::Locale,
    pub(super) drop_slot: Option<usize>,
}

pub(super) fn render_track_row(
    ctx: &RowPaintContext,
    row_idx: usize,
    row: &TrackRow,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let track_id = row.id;
    let state_entity = ctx.state.clone();
    let host = ctx.host.clone();
    let view_entity = ctx.view.clone();
    let index_width = ctx.index_width;
    let widths = &ctx.widths;
    let is_rtl = ctx.is_rtl;
    let theme = &ctx.theme;
    let locale = ctx.locale;

    let (is_selected, is_active, worklist_id, selected_ids, rev, active_playing_id, playing_now_id) = {
        let s = state_entity.read(cx);
        let playing_active = is_track_currently_active(s, track_id);
        let playing_now = is_track_currently_playing(s, track_id);
        (
            s.is_track_selected(track_id),
            s.active_track_id() == Some(track_id),
            s.active_worklist_id(),
            s.selected_track_ids().to_vec(),
            s.tracks_revision(),
            playing_active,
            playing_now,
        )
    };

    let bg = if is_selected {
        theme.bg_sel
    } else if active_playing_id {
        theme.bg_play
    } else if row_idx % 2 == 1 {
        theme.bg_row_alt
    } else {
        theme.bg
    };

    let line = drop_line(ctx.drop_slot, row_idx, ctx.row_count);
    let drop_before = line == Some(true);
    let drop_after = line == Some(false);

    let cached_display = {
        let mut cache = ctx.display_cache.borrow_mut();
        cache.ensure(rev, locale);
        cache.get_or_build(locale, row).clone()
    };

    let drag_ids = if is_selected && !selected_ids.is_empty() {
        selected_ids
    } else {
        vec![track_id]
    };
    let ghost_label = if drag_ids.len() <= 1 {
        cached_display.title.clone()
    } else {
        let count_str = drag_ids.len().to_string();
        t_args(
            locale,
            "library.table.draggingCount",
            &[("count", count_str.as_str())],
        )
    };
    let payload = TrackDragPayload {
        track_ids: drag_ids,
        source_worklist_id: worklist_id,
    };

    let hover_bg = theme.bg_hover;
    let accent_col = theme.accent;
    let row_group: SharedString = format!("track-row-group-{track_id}").into();

    let row_focus = ctx.row_focus.clone();
    let row_key_focus =
        is_active || (row_idx == 0 && ctx.state.read(cx).active_track_id().is_none());
    let row_h = super::row_height_px(window.rem_size());
    let mut row_el = div()
        .id(ElementId::Name(format!("track-row-{track_id}").into()))
        .group(row_group.clone())
        .role(Role::Row)
        .aria_selected(is_selected)
        .when(row.missing, |d| {
            d.aria_description(t(locale, "library.table.missingFile"))
        })
        .test_support()
        .when(row_key_focus, |d| d.track_focus(&row_focus))
        .relative()
        .h(px(row_h))
        .min_w_full()
        .flex_shrink_0()
        .flex_row_dir(cx)
        .items_center()
        .bg(bg)
        .when(drop_before, move |d| {
            d.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(DROP_INDICATOR_WIDTH_PX))
                    .bg(accent_col),
            )
        })
        .when(drop_after, move |d| {
            d.child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(DROP_INDICATOR_WIDTH_PX))
                    .bg(accent_col),
            )
        })
        .hover(move |s| if is_selected { s } else { s.bg(hover_bg) });

    row_el = row_el
        .on_mouse_down(MouseButton::Left, {
            let state_click = state_entity.clone();
            let focus_on_click = row_focus;
            move |ev, window, cx| {
                let mode = if ev.modifiers.shift {
                    TrackSelectMode::Range
                } else if ev.modifiers.secondary(cx) {
                    TrackSelectMode::Toggle
                } else {
                    TrackSelectMode::Single
                };
                state_click.update(cx, |s, cx| {
                    select_track_with_mode(s, track_id, mode, cx);
                });
                window.focus(&focus_on_click, cx);
                if ev.click_count >= 2 && ev.modifiers == Modifiers::default() {
                    let s = state_click.read(cx);
                    play_or_toggle_track_by_id(s, track_id);
                }
                cx.stop_propagation();
            }
        })
        .on_mouse_down(MouseButton::Right, {
            let state_ctx = state_entity.clone();
            let view_ctx = view_entity;
            move |ev, _, cx| {
                state_ctx.update(cx, |s, cx| {
                    s.sync_selection_from_host(cx);
                    if !s.is_track_selected(track_id) {
                        select_track_with_mode(s, track_id, TrackSelectMode::Single, cx);
                    }
                });
                let pos = Point {
                    x: ev.position.x,
                    y: ev.position.y,
                };
                view_ctx.update(cx, |this, cx| {
                    this.open_row_context_menu(track_id, pos, cx);
                });
                cx.stop_propagation();
            }
        })
        .on_key_down({
            let state_keys = state_entity.clone();
            move |ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "space" && !ev.keystroke.modifiers.modified() {
                    toggle_play_pause_or_active(state_keys.read(cx));
                    cx.stop_propagation();
                } else if ev.keystroke.key == "enter" && !ev.keystroke.modifiers.modified() {
                    let s = state_keys.read(cx);
                    play_or_toggle_track_by_id(s, track_id);
                    cx.stop_propagation();
                }
            }
        })
        .on_drag(payload, {
            let ghost_theme = *theme;
            let ghost_fg = theme.fg;
            move |_, _, _, cx| {
                cx.new(|_| RowDragGhost {
                    label: ghost_label.clone().into(),
                    fg: ghost_fg,
                    theme: ghost_theme,
                })
            }
        });

    row_el = row_el.child(render_index_cell(
        IndexCellPaint {
            width: index_width,
            row_idx,
            track_id,
            title: &cached_display.title,
            row_group,
            active_playing: active_playing_id,
            playing_now: playing_now_id,
            state: &state_entity,
            theme,
            locale,
        },
        window,
        cx,
    ));

    for &(col, width) in widths {
        let cell_text = cached_display.get(col).to_owned();
        let cell_el = render_data_cell(
            DataCellPaint {
                view: &ctx.view,
                host: &host,
                pending_covers: &ctx.pending_covers,
                row,
                col,
                width,
                text: cell_text,
                display_title: &cached_display.title,
                is_selected,
                is_active_playing: active_playing_id,
                is_rtl,
                locale,
                theme,
                rem_size: window.rem_size(),
            },
            cx,
        );
        row_el = row_el.child(cell_el);
    }

    row_el.into_any_element()
}

struct IndexCellPaint<'a> {
    width: f32,
    row_idx: usize,
    track_id: i64,
    title: &'a str,
    row_group: SharedString,
    active_playing: bool,
    playing_now: bool,
    state: &'a Entity<LibraryState>,
    theme: &'a MonoTheme,
    locale: rv_core::Locale,
}

fn render_index_cell(paint: IndexCellPaint<'_>, window: &mut Window, cx: &mut App) -> AnyElement {
    let IndexCellPaint {
        width,
        row_idx,
        track_id,
        title,
        row_group,
        active_playing,
        playing_now,
        state,
        theme,
        locale,
    } = paint;

    let play_id: SharedString = format!("track-play-{track_id}").into();
    let index_id: SharedString = format!("track-index-{track_id}").into();
    let index_label: SharedString = format!("{:02}", row_idx + 1).into();
    let play_label = t_args(
        locale,
        if playing_now {
            "library.table.pauseTrack"
        } else {
            "library.table.playTrack"
        },
        &[("title", title)],
    );
    let play_focus = window
        .use_keyed_state(play_id.clone(), cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone();
    let keyboard_focused = play_focus.is_focused(window) && window.last_input_was_keyboard();
    let show_transport = active_playing || keyboard_focused;

    let state_click = state.clone();
    let play_icon = if playing_now {
        IconName::Pause
    } else {
        IconName::Play
    };

    let button = InteractiveSurface::new(play_id, *theme)
        .track_focus(&play_focus)
        .tab_stop(true)
        .accessibility_label(play_label)
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .opacity(if show_transport { 1.0 } else { 0.0 })
        .focus_visible(|style| style.opacity(1.0))
        .text_color(if playing_now {
            theme.accent
        } else if show_transport {
            theme.fg
        } else {
            theme.fg_3
        })
        .when(!show_transport, |b| {
            let group = row_group.clone();
            b.group_hover(group, |style| style.opacity(1.0).text_color(theme.fg))
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            play_or_toggle_track_by_id(state_click.read(cx), track_id);
        })
        .child(Icon::new(play_icon).size(px(PLAY_ICON_PX)));

    div()
        .id(index_id)
        .role(Role::Cell)
        .test_support()
        .relative()
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .font_features(tabular_font_features())
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(theme.fg_3)
        .when(!show_transport, |cell| {
            let group = row_group;
            cell.child(
                div()
                    .group_hover(group, |style| style.invisible())
                    .child(index_label.clone().test_text(index_label)),
            )
        })
        .child(button)
        .into_any_element()
}
