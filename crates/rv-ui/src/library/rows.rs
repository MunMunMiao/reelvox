//! Track row and index-cell rendering, plus the drop indicator.
use rv_ui_kit::components::MonoButton;

use super::*;
use rv_ui_kit::theme::metrics;

/// Thickness of the row drop-indicator line.
const DROP_LINE_H: gpui_kit::Pixels = px(2.);

pub(super) struct RowPaint<'a> {
    pub(super) index: usize,
    pub(super) row: &'a TrackRow,
    pub(super) cached: &'a CachedRowDisplay,
    pub(super) widths: &'a [(ColumnId, f32)],
    pub(super) index_width: f32,
    pub(super) total_width: f32,
    pub(super) selected: bool,
    pub(super) current: bool,
    pub(super) playing: bool,
    pub(super) located: bool,
    pub(super) focused: bool,
    pub(super) rtl: bool,
    pub(super) theme: MonoTheme,
    pub(super) locale: rv_core::Locale,
    pub(super) drop_before: Option<bool>,
    pub(super) state: Entity<WorkbenchState>,
    pub(super) view: Entity<TrackTableView>,
    pub(super) focus: FocusHandle,
    pub(super) roving: bool,
    pub(super) from_worklist: Option<i64>,
    pub(super) drag_ids: Arc<[i64]>,
    pub(super) editor: Option<&'a inline_edit::EditPaint>,
    pub(super) dragged_column: Option<ColumnId>,
}

pub(super) fn render_track_row(paint: RowPaint<'_>, app: &gpui_kit::App) -> AnyElement {
    let RowPaint {
        index,
        row,
        cached,
        widths,
        index_width,
        total_width,
        selected,
        current,
        playing,
        located,
        focused,
        rtl,
        theme,
        locale,
        drop_before,
        state,
        view,
        focus,
        roving,
        from_worklist,
        drag_ids,
        editor,
        dragged_column,
    } = paint;
    let track_id = row.id;
    let missing = row.missing;
    let row_group = cached.row_group.clone();
    let title = cached.cell(ColumnId::Title).clone();
    let mut line = div()
        .id(cached.row_id.clone())
        .group(row_group.clone())
        .test_support()
        .relative()
        .h(px(TRACK_ROW_HEIGHT as f32))
        .w(px(total_width))
        .min_w_full()
        .flex_shrink_0()
        .flex_row_dir(app)
        .items_center()
        .text_size(metrics::FONT_SIZE_SM)
        .cursor_pointer()
        .border_b(px(1.))
        .border_color(theme.border.opacity(0.4))
        .bg(selection::row_background(
            selected, current, located, index, theme,
        ))
        .when(!selected && !current && !located, |line| {
            line.hover(|style| style.bg(theme.bg_hover))
        })
        .role(Role::Row)
        .when(roving, |row| row.track_focus(&focus).tab_stop(true))
        .aria_selected(selected)
        .aria_label(title)
        .when(missing, |line| {
            line.opacity(0.6)
                .text_color(theme.fg_3)
                .line_through()
                .aria_description(rv_i18n::t(locale, "library.table.health.missingFile"))
        })
        .on_click({
            let state = state.clone();
            let focus = focus.clone();
            let view = view.clone();
            move |event: &ClickEvent, window, cx| {
                if !event.standard_click() || matches!(event, ClickEvent::Keyboard(_)) {
                    return;
                }
                focus.focus(window, cx);
                view.update(cx, |this, cx| {
                    let modifiers = selection::click_modifiers(event);
                    let mode = if modifiers.shift {
                        TrackSelectMode::Range
                    } else if modifiers.platform || modifiers.control {
                        TrackSelectMode::Toggle
                    } else {
                        TrackSelectMode::Replace
                    };
                    this.select_row(track_id, mode, cx);
                });
                if event.click_count() == 2 {
                    state.update(cx, |state, cx| {
                        play_or_toggle_track_by_id(state, track_id, cx);
                    });
                }
            }
        })
        .on_mouse_down(MouseButton::Right, {
            let view = view.clone();
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let position = event.position;
                view.update(cx, |this, cx| {
                    this.row_focus.focus(window, cx);
                    this.open_row_menu(track_id, Some(ColumnId::Title), position, window, cx);
                });
            }
        })
        .on_drag(
            TrackDragPayload {
                track_ids: Arc::clone(&drag_ids),
                from_worklist_id: from_worklist,
            },
            {
                let state = state.clone();
                let drag_ids = Arc::clone(&drag_ids);
                move |_payload, _offset, _window, cx| {
                    let cover_tick = state.read(cx).cover_tick().clone();
                    let ghost = row_ghost_model(&state, &drag_ids, theme, cx);
                    cx.new(|cx| {
                        cx.observe(&cover_tick, |_, _, cx| cx.notify()).detach();
                        ghost
                    })
                }
            },
        )
        .child(IndexCell {
            width: index_width,
            track_id,
            id: cached.play_id.clone(),
            index_id: cached.index_id.clone(),
            index_label: cached.index_label.clone(),
            label: if current && playing {
                cached.pause_label.clone()
            } else {
                cached.play_label.clone()
            },
            show_transport: current,
            pause: current && playing,
            row_group,
            theme,
            state: state.clone(),
            view: view.clone(),
        });
    for &(column, width) in widths {
        line = line.child(data_cell(
            app,
            DataCell {
                column,
                width,
                row,
                cached,
                locale,
                rtl,
                theme,
                state: state.clone(),
                view: view.clone(),
                editor: editor.filter(|editor| editor.column == column),
                dragging: dragged_column == Some(column),
            },
        ));
    }
    if let Some(before) = drop_before {
        line = line.child(drop_indicator(before, theme, rtl));
    }
    if selected && !located {
        line = line.child(selection::selected_edge_bar(theme, app));
    }
    if focused && !selected && !located {
        line = line.child(
            div()
                .id(SharedString::from(format!("track-focus-{track_id}")))
                .absolute()
                .inset_0()
                .border_1()
                .border_color(theme.focus)
                .test_support(),
        );
    }
    if located {
        line = line.child(
            div()
                .id(SharedString::from(format!("track-locate-{track_id}")))
                .absolute()
                .inset_0()
                .border_1()
                .border_color(theme.accent)
                .aria_label(SharedString::from("located"))
                .test_support(),
        );
    }
    line.into_any_element()
}

#[derive(IntoElement)]
struct IndexCell {
    width: f32,
    track_id: i64,
    id: SharedString,
    index_id: SharedString,
    index_label: SharedString,
    label: SharedString,
    show_transport: bool,
    pause: bool,
    row_group: SharedString,
    theme: MonoTheme,
    state: Entity<WorkbenchState>,
    view: Entity<TrackTableView>,
}

impl gpui_kit::RenderOnce for IndexCell {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            width,
            track_id,
            id,
            index_id,
            index_label,
            label,
            show_transport,
            pause,
            row_group,
            theme,
            state,
            view,
        } = self;
        let focus = window
            .use_keyed_state(id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        // Focus refreshes rendering for Tab, pointer, and accessibility transfers alike.
        let focused = focus.is_focused(window);
        let keyboard_focused = focused && window.last_input_was_keyboard();
        if focused {
            view.update(cx, |this, cx| this.set_focused_track(track_id, window, cx));
        }
        let show_transport = show_transport || keyboard_focused;
        div()
            .id(index_id)
            .role(Role::Cell)
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .font_features(tabular_font_features())
            .text_color(theme.fg_3)
            .when(!show_transport, |cell| {
                let group = row_group.clone();
                cell.child(
                    div()
                        .group_hover(group, |style| style.invisible())
                        .child(index_label.clone().test_text(index_label)),
                )
            })
            .child(
                MonoButton::bare(id)
                    .build_base(&theme)
                    .key_context("TrackPlayButton")
                    .role(Role::Button)
                    .track_focus(&focus)
                    .tab_stop(true)
                    .aria_label(label)
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(if show_transport { 1.0 } else { 0.0 })
                    .focus_visible(|style| style.opacity(1.0))
                    .text_color(if pause && keyboard_focused {
                        theme.accent
                    } else if show_transport {
                        theme.fg
                    } else {
                        theme.fg_3
                    })
                    .when(!show_transport, |button| {
                        let group = row_group.clone();
                        button.group_hover(group, |style| style.opacity(1.0).text_color(theme.fg))
                    })
                    .when(pause && !keyboard_focused, |button| {
                        let group = row_group.clone();
                        button.group_hover(group, |style| style.text_color(theme.accent))
                    })
                    .on_mouse_down(MouseButton::Left, {
                        let focus = focus.clone();
                        let view = view.clone();
                        move |_, window, cx| {
                            cx.stop_propagation();
                            focus.focus(window, cx);
                            view.update(cx, |this, cx| {
                                this.set_focused_track(track_id, window, cx)
                            });
                        }
                    })
                    .on_key_down(|event, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                            && !event.keystroke.modifiers.modified()
                        {
                            cx.stop_propagation();
                        }
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        focus.focus(window, cx);
                        view.update(cx, |this, cx| this.set_focused_track(track_id, window, cx));
                        state.update(cx, |state, cx| {
                            play_or_toggle_track_by_id(state, track_id, cx);
                        });
                    })
                    .child(if pause && keyboard_focused {
                        Icon::new(IconName::Pause)
                            .size(metrics::ICON_SIZE_SM)
                            .into_any_element()
                    } else if pause {
                        div()
                            .relative()
                            .size_full()
                            .child(
                                div()
                                    .id("track-active-play-indicator")
                                    .test_support()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .group_hover(row_group.clone(), |style| style.invisible())
                                    .text_color(theme.accent)
                                    .child(Icon::new(IconName::Play).size(metrics::ICON_SIZE_XS)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .invisible()
                                    .group_hover(row_group, |style| style.visible())
                                    .child(Icon::new(IconName::Pause).size(metrics::ICON_SIZE_SM)),
                            )
                            .into_any_element()
                    } else {
                        Icon::new(IconName::Play)
                            .size(metrics::ICON_SIZE_SM)
                            .into_any_element()
                    }),
            )
            .test_support()
    }
}

fn drop_indicator(before: bool, theme: MonoTheme, rtl: bool) -> AnyElement {
    let mut dot = div()
        .absolute()
        .top(-metrics::SPACE_2)
        .size(metrics::ICON_SIZE_3XS)
        .rounded_full()
        .bg(theme.accent);
    dot = if rtl {
        dot.right(px(0.))
    } else {
        dot.left(px(0.))
    };
    div()
        .id("row-drop-indicator")
        .absolute()
        .left(px(0.))
        .right(px(0.))
        .h(DROP_LINE_H)
        .top(if before {
            px(0.)
        } else {
            px(TRACK_ROW_HEIGHT as f32) - DROP_LINE_H
        })
        .bg(theme.accent)
        .child(dot)
        .test_support()
        .into_any_element()
}
