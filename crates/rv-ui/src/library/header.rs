//! Column header row: sort badges, resize handles, and the live sort-status announcement.

use super::*;
use rv_ui_kit::theme::metrics;

/// Hit area of a column resize divider.
const RESIZE_HANDLE_W: gpui_kit::Pixels = px(6.);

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
    rv_i18n::t_args(
        locale,
        "library.table.liveStatus",
        &[
            ("total", &total.to_string()),
            ("field", field),
            ("dir", dir),
        ],
    )
}

pub(super) struct LiveSortStatus(pub(super) Stateful<Div>);

impl InteractiveElement for LiveSortStatus {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.0.interactivity()
    }
}

impl Element for LiveSortStatus {
    type RequestLayoutState = <Stateful<Div> as Element>::RequestLayoutState;
    type PrepaintState = <Stateful<Div> as Element>::PrepaintState;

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
        bounds: Bounds<Pixels>,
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
        bounds: Bounds<Pixels>,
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

fn sort_direction_label(dir: SortDir, locale: rv_core::Locale) -> &'static str {
    rv_i18n::t(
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
    rv_i18n::column_label(locale, column)
}

pub(super) struct HeaderPaint {
    pub(super) widths: Arc<[(ColumnId, f32)]>,
    pub(super) index_width: f32,
    pub(super) total_width: f32,
    pub(super) rtl: bool,
    pub(super) theme: MonoTheme,
    pub(super) locale: rv_core::Locale,
    pub(super) sort: Option<SortSpec>,
    pub(super) then_by: Option<Vec<SortSpec>>,
    pub(super) view: Entity<TrackTableView>,
    pub(super) picker_column: ColumnId,
    pub(super) picker_focus: FocusHandle,
    pub(super) header_focus: FocusHandle,
    pub(super) active_column: Option<ColumnId>,
    pub(super) dragged_column: Option<ColumnId>,
}

pub(super) fn render_header(paint: HeaderPaint, cx: &gpui_kit::App) -> AnyElement {
    let mut header = div()
        .id("track-table-header")
        .h(px(TRACK_HEADER_HEIGHT as f32))
        .w(px(paint.total_width))
        .min_w_full()
        .flex_shrink_0()
        .flex_row_dir(cx)
        .bg(paint.theme.bg_chrome)
        .border_b(px(1.))
        .border_color(paint.theme.border)
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(paint.theme.fg_2);
    header = header.child(index_header(
        paint.index_width,
        paint.theme,
        paint.view.clone(),
        paint.picker_column,
        paint.locale,
        paint.rtl,
        paint.picker_focus.clone(),
    ));
    for &(column, width) in paint.widths.iter() {
        header = header.child(column_header(cx, column, width, &paint));
    }
    header.role(Role::Row).test_support().into_any_element()
}

fn index_header(
    width: f32,
    theme: MonoTheme,
    view: Entity<TrackTableView>,
    column: ColumnId,
    locale: rv_core::Locale,
    rtl: bool,
    focus: FocusHandle,
) -> AnyElement {
    let focus_ring = theme.focus;
    div()
        .id("column-picker-trigger")
        .relative()
        .test_support()
        .track_focus(&focus)
        .tab_stop(true)
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .focus_visible(move |style| style.border_color(focus_ring))
        .on_action({
            let view = view.clone();
            move |_: &crate::actions::SpacebarPlaybackToggle, window, cx| {
                cx.stop_propagation();
                view.update(cx, |this, cx| {
                    this.open_header_menu_from_key(None, window, cx)
                });
            }
        })
        .on_key_down({
            let view = view.clone();
            move |event, window, cx| {
                view.update(cx, |this, cx| {
                    this.handle_header_key(None, event, window, cx)
                });
            }
        })
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .role(Role::Button)
        .aria_label(rv_i18n::t(locale, "library.columns.label"))
        .font_features(tabular_font_features())
        .hover(|style| style.bg(theme.bg_hover))
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(px(1.))
                .bg(theme.border)
                .when(rtl, |line| line.left_0())
                .when(!rtl, |line| line.right_0()),
        )
        .child(SharedString::from("#").test_text("#"))
        .on_mouse_down(MouseButton::Left, {
            let view = view.clone();
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let position = event.position;
                view.update(cx, |this, cx| {
                    this.picker_focus.focus(window, cx);
                    this.open_header_menu(column, position, window, cx);
                });
            }
        })
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let position = event.position;
                view.update(cx, |this, cx| {
                    this.picker_focus.focus(window, cx);
                    this.open_header_menu(column, position, window, cx);
                });
            },
        )
        .into_any_element()
}

fn column_header(
    cx: &gpui_kit::App,
    column: ColumnId,
    width: f32,
    paint: &HeaderPaint,
) -> AnyElement {
    let theme = paint.theme;
    let locale = paint.locale;
    let view = paint.view.clone();
    let rtl = paint.rtl;
    let focus = (paint.active_column == Some(column)).then_some(&paint.header_focus);
    let dragging = paint.dragged_column == Some(column);
    let label = rv_i18n::column_label(locale, column).to_owned();
    let meta = rv_core::column_meta(column);
    let mark = meta
        .sort_field
        .and_then(|field| sort_mark_parts(paint.sort, paint.then_by.as_deref(), field));
    let sort_status = mark.map(|(rank, dir)| {
        let dir = sort_direction_label(dir, locale);
        rank.map_or_else(|| dir.to_owned(), |rank| format!("{dir} ({rank})"))
    });
    let id = SharedString::from(format!("col-header-{}", column.as_str()));
    let resize_id = SharedString::from(format!("col-resize-{}", column.as_str()));
    let focus_ring = theme.focus;
    div()
        .id(id)
        .test_support()
        .when_some(focus, |header, focus| {
            header.track_focus(focus).tab_stop(true)
        })
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .focus_visible(move |style| style.border_color(focus_ring))
        .on_action({
            let view = view.clone();
            move |_: &crate::actions::SpacebarPlaybackToggle, _, cx| {
                cx.stop_propagation();
                view.update(cx, |this, cx| {
                    this.sort_by_click(column, Default::default(), cx)
                });
            }
        })
        .on_key_down({
            let view = view.clone();
            move |event, window, cx| {
                view.update(cx, |this, cx| {
                    this.handle_header_key(Some(column), event, window, cx)
                });
            }
        })
        .relative()
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .overflow_hidden()
        .flex_row_dir(cx)
        .items_center()
        .px_2()
        .gap_1()
        .justify_for(meta.align, rtl)
        .cursor_pointer()
        .hover(|style| style.bg(theme.bg_hover))
        .role(Role::ColumnHeader)
        .aria_label(SharedString::from(label.clone()))
        .when_some(sort_status, |header, status| {
            header.aria_description(status)
        })
        .on_click({
            let view = view.clone();
            move |event: &ClickEvent, window, cx| {
                if event.standard_click() {
                    view.update(cx, |this, cx| {
                        this.focused_header = Some(column);
                        this.header_focus.focus(window, cx);
                        this.sort_by_click(column, selection::click_modifiers(event), cx);
                        cx.notify();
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
                    this.focused_header = Some(column);
                    this.header_focus.focus(window, cx);
                    this.open_header_menu(column, position, window, cx);
                });
            }
        })
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(px(1.))
                .bg(theme.border)
                .when(rtl, |line| line.left_0())
                .when(!rtl, |line| line.right_0()),
        )
        .on_drag(ColumnDragPayload { column }, {
            let view = view.clone();
            move |_payload, offset, window, cx| {
                let ghost = view.update(cx, |this, cx| {
                    this.column_drag = Some((column, column));
                    cx.notify();
                    ColumnGhost::new(column, width, mark, this, offset.x, window, cx)
                });
                cx.new(|_| ghost)
            }
        })
        .when(dragging, |header| header.bg(theme.bg_subtle))
        .when(!dragging, |header| {
            header
                .when(column != ColumnId::Cover, |header| {
                    header.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(SharedString::from(label.clone()).test_text(label)),
                    )
                })
                .children(mark.map(|(rank, dir)| sort_badge(cx, column, rank, dir, theme)))
                .child(resize_handle(resize_id, column, width, rtl, locale, view))
        })
        .into_any_element()
}

pub(super) trait JustifyFor {
    fn justify_for(self, align: ColumnAlign, rtl: bool) -> Self;
}

impl<E: Styled> JustifyFor for E {
    fn justify_for(self, align: ColumnAlign, rtl: bool) -> Self {
        match visual_align_name(align, rtl) {
            "right" => self.justify_end(),
            "center" => self.justify_center(),
            _ => self.justify_start(),
        }
    }
}

pub(super) fn sort_badge(
    cx: &gpui_kit::App,
    column: ColumnId,
    rank: Option<u8>,
    dir: SortDir,
    theme: MonoTheme,
) -> AnyElement {
    let icon = if dir == SortDir::Asc {
        IconName::ArrowUp
    } else {
        IconName::ArrowDown
    };
    div()
        .id(SharedString::from(format!("col-sort-{}", column.as_str())))
        .flex_shrink_0()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_2)
        .text_color(theme.accent)
        .child(Icon::new(icon).size(metrics::ICON_SIZE_XS))
        .children(rank.map(|rank| {
            let rank = SharedString::from(rank.to_string());
            div()
                .whitespace_nowrap()
                .font_features(tabular_font_features())
                .text_size(metrics::FONT_SIZE_2XS)
                .child(rank.clone().test_text(rank))
        }))
        .test_support()
        .into_any_element()
}

fn resize_handle(
    id: SharedString,
    column: ColumnId,
    width: f32,
    rtl: bool,
    locale: rv_core::Locale,
    view: Entity<TrackTableView>,
) -> AnyElement {
    let mut handle = div()
        .id(id)
        .absolute()
        .top(px(0.))
        .h_full()
        .w(RESIZE_HANDLE_W)
        .role(Role::Splitter)
        .aria_numeric_value(f64::from(width))
        .aria_min_numeric_value(f64::from(rv_core::column_meta(column).min_width))
        .aria_max_numeric_value(2000.)
        .aria_label(SharedString::from(rv_i18n::t_args(
            locale,
            "library.columns.resizeHandle",
            &[("column", rv_i18n::column_label(locale, column))],
        )))
        .cursor_col_resize();
    handle = if rtl {
        handle.left(px(0.))
    } else {
        handle.right(px(0.))
    };
    handle
        .on_mouse_down(
            MouseButton::Left,
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let position = event.position;
                let count = event.click_count;
                view.update(cx, |this, cx| {
                    if count >= 2 {
                        this.auto_fit_column(column, window, cx);
                        return;
                    }
                    this.resize = Some(ColumnResize {
                        column,
                        start_x: position.x.as_f32(),
                        start_width: width,
                        live_width: width,
                        live_weight: None,
                        rtl,
                        auto: this.state.read(cx).auto_size_columns(),
                    });
                });
            },
        )
        .test_support()
        .into_any_element()
}
