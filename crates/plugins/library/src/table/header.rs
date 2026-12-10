use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Element, ElementId, FocusHandle, GlobalElementId, InspectorElementId,
    InteractiveElement, Interactivity, IntoElement, KeyDownEvent, LayoutId, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Role, SharedString, Stateful, Styled, Window,
    accesskit, div, px,
};
use rv_core::{ColumnId, LibraryQuery, SortDir, SortField, SortSpec, column_meta};
use rv_i18n::{column_label, t, t_args};
use rv_ui_kit::elevation::focus_ring_shadows;
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

use super::TrackTableView;
use super::column_ghost::ColumnDragGhost;
use super::columns::{
    ColumnDrag, DEFAULT_RESIZE_STEP_PX, DROP_INDICATOR_WIDTH_PX, visual_align_name,
};
use super::sorting::{column_sort_direction, toggle_column_sort};

const RESIZE_HANDLE_WIDTH_PX: f32 = 6.;
const SORT_ICON_PX: f32 = 12.;

pub(super) fn table_sort_status(
    query: &LibraryQuery,
    total: i64,
    locale: rv_core::Locale,
) -> String {
    let sort = query.sort.unwrap_or(SortSpec {
        field: SortField::WorklistPosition,
        dir: SortDir::Asc,
    });
    let field = sort_field_label(sort.field, locale);
    let dir = sort_direction_label(sort.dir, locale);
    t_args(
        locale,
        "library.table.liveStatus",
        &[
            ("total", &total.to_string()),
            ("field", field),
            ("dir", dir),
        ],
    )
}

fn sort_direction_label(dir: SortDir, locale: rv_core::Locale) -> &'static str {
    t(
        locale,
        if dir == SortDir::Asc {
            "library.table.sortAscending"
        } else {
            "library.table.sortDescending"
        },
    )
}

fn sort_field_label(field: SortField, locale: rv_core::Locale) -> &'static str {
    let column = match field {
        SortField::Title => ColumnId::Title,
        SortField::Artist => ColumnId::Artist,
        SortField::Album => ColumnId::Album,
        SortField::AlbumArtist => ColumnId::AlbumArtist,
        SortField::Duration => ColumnId::Duration,
        SortField::Format => ColumnId::Format,
        SortField::AddedAt => ColumnId::AddedAt,
        SortField::Path => ColumnId::Path,
        SortField::Year => ColumnId::Year,
        SortField::DiscNo => ColumnId::DiscNo,
        SortField::TrackNo => ColumnId::TrackNo,
        SortField::WorklistPosition => return "#",
    };
    column_label(locale, column)
}

pub(super) struct LiveSortStatus(pub(super) Stateful<gpui_kit::Div>);

impl InteractiveElement for LiveSortStatus {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.0.interactivity()
    }
}

impl Element for LiveSortStatus {
    type RequestLayoutState = <Stateful<gpui_kit::Div> as Element>::RequestLayoutState;
    type PrepaintState = <Stateful<gpui_kit::Div> as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Element::id(&self.0)
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        Element::source_location(&self.0)
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.0.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: gpui_kit::Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.0.prepaint(id, inspector, bounds, layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: gpui_kit::Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .paint(id, inspector, bounds, layout, prepaint, window, cx);
    }

    fn a11y_role(&self) -> Option<Role> {
        self.0.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.0.write_a11y_info(node);
        node.set_live(accesskit::Live::Polite);
    }
}

trait JustifyHeader {
    fn justify_for(self, align: rv_core::ColumnAlign, rtl: bool) -> Self;
}

impl<E: Styled> JustifyHeader for E {
    fn justify_for(self, align: rv_core::ColumnAlign, rtl: bool) -> Self {
        match visual_align_name(align, rtl) {
            "right" => self.justify_end(),
            "center" => self.justify_center(),
            _ => self.justify_start(),
        }
    }
}

pub(super) fn render_header_row(
    view: &mut TrackTableView,
    index_width: f32,
    widths: &[(ColumnId, f32)],
    is_rtl: bool,
    locale: rv_core::Locale,
    theme: &MonoTheme,
    window: &mut Window,
    cx: &mut Context<TrackTableView>,
) -> AnyElement {
    let header_h = super::header_height_px(window.rem_size());
    let view_entity = cx.entity().clone();
    let total_cols = widths.len();
    let drop_target = view.column_drag.as_ref().and_then(|d| d.target_index);
    let picker_column = widths.first().map_or(ColumnId::Title, |(col, _)| *col);

    let picker_focus = view.picker_focus.clone();
    let picker_ring = focus_ring_shadows(theme, theme.bg_chrome);
    let view_picker_left = view_entity.clone();
    let view_picker_right = view_entity.clone();
    let view_picker_key = view_entity.clone();
    let leading_num = div()
        .id("column-picker-trigger")
        .role(Role::Button)
        .aria_label(t(locale, "library.columns.label"))
        .test_support()
        .track_focus(&picker_focus)
        .tab_stop(true)
        .relative()
        .w(px(index_width))
        .flex_shrink_0()
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .focus_visible(move |s| s.shadow(picker_ring))
        .hover(|s| s.bg(theme.bg_hover))
        .font_features(tabular_font_features())
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(theme.fg_2)
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(px(1.))
                .bg(theme.border)
                .when(is_rtl, |l| l.left_0())
                .when(!is_rtl, |l| l.right_0()),
        )
        .child(SharedString::from("#").test_text("#"))
        .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            let pos = ev.position;
            view_picker_left.update(cx, |this, cx| {
                this.open_header_menu(picker_column, pos, cx);
            });
        })
        .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            let pos = ev.position;
            view_picker_right.update(cx, |this, cx| {
                this.open_header_menu(picker_column, pos, cx);
            });
        })
        .on_key_down(move |ev: &KeyDownEvent, window, cx| {
            view_picker_key.update(cx, |this, cx| {
                this.handle_header_key(None, ev, window, cx);
            });
        });

    let view_header_clear = view_entity.clone();
    let mut row = div()
        .id("library-table-header")
        .role(Role::Row)
        .test_support()
        .h(px(header_h))
        .min_w_full()
        .flex_shrink_0()
        .flex_row_dir(cx)
        .items_center()
        .bg(theme.bg_chrome)
        .border_b(px(1.))
        .border_color(theme.border)
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(theme.fg_2)
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            if ev.modifiers.shift
                || ev.modifiers.platform
                || ev.modifiers.control
                || rv_ui_kit::components::has_active_popup(window, cx)
                || rv_ui_kit::components::has_active_modal(window, cx)
            {
                return;
            }
            view_header_clear.update(cx, |this, cx| {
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
                    if s.worklist_actions_menu().is_none() && !s.selected_track_ids().is_empty() {
                        s.clear_selection(cx);
                    }
                });
            });
            cx.stop_propagation();
        })
        .child(leading_num);

    for (idx, &(col, width)) in widths.iter().enumerate() {
        let key = col.as_str();
        let meta = column_meta(col);
        let sort_state = column_sort_direction(view.state.read(cx), col);
        let label_text: SharedString = column_label(locale, col).into();

        let view_click = view_entity.clone();
        let view_right = view_entity.clone();
        let view_resize_down = view_entity.clone();
        let view_resize_key = view_entity.clone();
        let view_header_key = view_entity.clone();
        let state_sort = view.state.clone();
        let state_auto = view.state.clone();

        let header_id: SharedString = format!("col-header-{key}").into();
        let resize_id: SharedString = format!("col-resize-{key}").into();
        let header_focus = view.header_focus_for(col, cx);
        let resize_focus = view.resize_focus_for(col, cx);

        let sort_badge = sort_state.map(|(dir, secondary_rank)| {
            let icon = match dir {
                SortDir::Asc => IconName::ArrowUp,
                SortDir::Desc => IconName::ArrowDown,
            };
            let sort_dir_text = sort_direction_label(dir, locale);
            div()
                .id(ElementId::Name(format!("col-sort-{key}").into()))
                .test_support()
                .flex_shrink_0()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_2)
                .text_color(theme.accent)
                .aria_label(SharedString::from(match secondary_rank {
                    Some(rank) => format!("{sort_dir_text} ({rank})"),
                    None => sort_dir_text.to_owned(),
                }))
                .child(Icon::new(icon).size(px(SORT_ICON_PX)))
                .when_some(secondary_rank, |d, rank| {
                    let rank_str: SharedString = rank.to_string().into();
                    d.child(
                        div()
                            .text_size(metrics::FONT_SIZE_2XS)
                            .font_features(tabular_font_features())
                            .child(rank_str.clone().test_text(rank_str)),
                    )
                })
        });

        let show_drop_before = drop_target == Some(idx);
        let ghost_label = label_text.clone();
        let ghost_theme = *theme;
        let neighbor = widths.get(idx + 1).copied();
        let hover_bg = theme.bg_hover;
        let border_col = theme.border;
        let focus_col = theme.focus;
        let header_ring = focus_ring_shadows(theme, theme.bg_chrome);
        let min_w = f64::from(meta.min_width);
        let resize_label = t_args(
            locale,
            "library.columns.resizeHandle",
            &[("column", column_label(locale, col))],
        );

        let mut resize_handle = div()
            .id(ElementId::Name(resize_id))
            .role(Role::Splitter)
            .aria_numeric_value(f64::from(width))
            .aria_min_numeric_value(min_w)
            .aria_max_numeric_value(f64::from(rv_core::MAX_COLUMN_WIDTH as f32))
            .aria_label(SharedString::from(resize_label))
            .test_support()
            .track_focus(&resize_focus)
            .absolute()
            .top_0()
            .h_full()
            .w(px(RESIZE_HANDLE_WIDTH_PX))
            .cursor_col_resize()
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                cx.stop_propagation();
                if ev.click_count >= 2 {
                    view_resize_down.update(cx, |this, cx| {
                        this.auto_fit_column(col, window, cx);
                    });
                    return;
                }
                let is_auto = state_auto.read(cx).auto_size_columns();
                view_resize_down.update(cx, |this, cx| {
                    this.begin_column_resize(col, ev.position.x, width, neighbor, is_auto, cx);
                });
            })
            .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                let step = match ev.keystroke.key.as_str() {
                    "left" => {
                        if is_rtl {
                            DEFAULT_RESIZE_STEP_PX
                        } else {
                            -DEFAULT_RESIZE_STEP_PX
                        }
                    }
                    "right" => {
                        if is_rtl {
                            -DEFAULT_RESIZE_STEP_PX
                        } else {
                            DEFAULT_RESIZE_STEP_PX
                        }
                    }
                    _ => return,
                };
                view_resize_key.update(cx, |this, cx| {
                    let next = super::columns::clamp_col_width(col, width + step);
                    this.commit_single_column_width(col, next, cx);
                });
                cx.stop_propagation();
            });

        resize_handle = if is_rtl {
            resize_handle.left_0()
        } else {
            resize_handle.right_0()
        };

        let sortable = meta.sort_field.is_some();
        let active_header_focus = (view.focused_header == Some(col)).then_some(header_focus);
        let mut header_cell = div()
            .id(ElementId::Name(header_id))
            .role(Role::ColumnHeader)
            .aria_label(label_text.clone())
            .test_support()
            .when_some(active_header_focus, |d, focus: FocusHandle| {
                d.track_focus(&focus).tab_stop(true)
            })
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .relative()
            .overflow_hidden()
            .flex_row_dir(cx)
            .items_center()
            .px(metrics::SPACE_8)
            .gap(metrics::SPACE_4)
            .justify_for(meta.align, is_rtl)
            .cursor_pointer()
            .focus_visible(move |s| s.shadow(header_ring))
            .hover(move |s| s.bg(hover_bg))
            .when(show_drop_before, move |d| {
                if is_rtl {
                    d.border_r(px(DROP_INDICATOR_WIDTH_PX))
                        .border_color(focus_col)
                } else {
                    d.border_l(px(DROP_INDICATOR_WIDTH_PX))
                        .border_color(focus_col)
                }
            })
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .w(px(1.))
                    .bg(border_col)
                    .when(is_rtl, |l| l.left_0())
                    .when(!is_rtl, |l| l.right_0()),
            )
            .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                let pos = Point {
                    x: ev.position.x,
                    y: ev.position.y,
                };
                view_right.update(cx, |this, cx| {
                    this.focused_header = Some(col);
                    this.open_header_menu(col, pos, cx);
                });
                cx.stop_propagation();
            })
            .on_click(move |ev, window, cx| {
                view_click.update(cx, |this, cx| {
                    this.focused_header = Some(col);
                    let focus = this.header_focus_for(col, cx);
                    window.focus(&focus, cx);
                });
                if sortable {
                    let additive = ev.modifiers().shift;
                    state_sort.update(cx, |s, cx| {
                        toggle_column_sort(s, col, additive, cx);
                    });
                }
            })
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                view_header_key.update(cx, |this, cx| {
                    this.handle_header_key(Some(col), ev, window, cx);
                });
            })
            .on_drag(col, move |_, _, _, cx| {
                cx.new(|_| ColumnDragGhost {
                    label: ghost_label.clone(),
                    fg: ghost_theme.fg,
                    theme: ghost_theme,
                })
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .drag_over::<ColumnId>({
                let view_over = view_entity.clone();
                move |style, _, _, cx| {
                    view_over.update(cx, |this, cx| {
                        this.column_drag = Some(ColumnDrag {
                            target_index: Some(idx),
                        });
                        cx.notify();
                    });
                    style
                }
            })
            .on_drop::<ColumnId>({
                let view_drop = view_entity.clone();
                move |dragged_col, _, cx| {
                    view_drop.update(cx, |this, cx| {
                        this.column_drag = None;
                        this.reorder_visible_column(*dragged_col, idx, cx);
                    });
                }
            })
            .when(col != ColumnId::Cover, |d| {
                d.child(
                    div()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label_text.clone().test_text(label_text)),
                )
            })
            .children(sort_badge)
            .child(resize_handle);

        if idx + 1 == total_cols && drop_target == Some(total_cols) {
            header_cell = if is_rtl {
                header_cell
                    .border_l(px(DROP_INDICATOR_WIDTH_PX))
                    .border_color(focus_col)
            } else {
                header_cell
                    .border_r(px(DROP_INDICATOR_WIDTH_PX))
                    .border_color(focus_col)
            };
        }

        row = row.child(header_cell);
    }

    row.into_any_element()
}
