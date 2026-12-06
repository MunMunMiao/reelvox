//! Floating ghost shown while a column header is dragged to a new position.

use super::*;
use rv_ui_kit::theme::metrics;

pub(super) struct ColumnGhost {
    column: ColumnId,
    width: f32,
    mark: Option<(Option<u8>, SortDir)>,
    state: Entity<WorkbenchState>,
    rows: Vec<(usize, TrackRow, bool, bool)>,
    scroll_y: Pixels,
    body_height: Pixels,
    table_scroll: ScrollHandle,
    pointer_offset_x: Pixels,
    pointer_y: Pixels,
    theme: MonoTheme,
    locale: rv_core::Locale,
    rtl: bool,
}

impl ColumnGhost {
    pub(super) fn new(
        column: ColumnId,
        width: f32,
        mark: Option<(Option<u8>, SortDir)>,
        table: &TrackTableView,
        pointer_offset_x: Pixels,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Self {
        let snapshot = table.state.read(cx);
        let scroll = &table.scroll_handle.0.borrow().base_handle;
        let scroll_y = (-scroll.offset().y).max(px(0.));
        let body_height = scroll.bounds().size.height;
        let row_height = TRACK_ROW_HEIGHT as f32;
        let start = (scroll_y.as_f32() / row_height).floor() as usize;
        let end = ((scroll_y + body_height).as_f32() / row_height).ceil() as usize;
        let selected = table.selection_slice.read(cx).selected_track_id_set();
        let rows = snapshot
            .tracks_page()
            .rows
            .iter()
            .enumerate()
            .take(end)
            .skip(start)
            .map(|(index, row)| {
                (
                    index,
                    row.clone(),
                    selected.contains(&row.id),
                    snapshot.player_snapshot().track_id == Some(row.id),
                )
            })
            .collect();
        Self {
            column,
            width,
            mark,
            state: table.state.clone(),
            rows,
            scroll_y,
            body_height,
            table_scroll: table.h_scroll.clone(),
            pointer_offset_x,
            pointer_y: window.mouse_position().y,
            theme: snapshot.mono_theme(),
            locale: snapshot.locale(),
            rtl: snapshot.is_rtl(),
        }
    }
}

impl Render for ColumnGhost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let column = self.column;
        let theme = self.theme;
        let align = rv_core::column_meta(column).align;
        let label = SharedString::from(rv_i18n::column_label(self.locale, column));
        let table = self.table_scroll.bounds();
        let width = px(self.width).min(table.size.width);
        let drag_offset = window.mouse_position().x - self.pointer_offset_x - table.left();
        let left = drag_offset.clamp(px(0.), table.size.width - width) - drag_offset;
        div().w(width).child(
            div()
                .id("col-drag-preview")
                .test_support()
                .relative()
                .left(left)
                .top(self.pointer_y - window.mouse_position().y)
                .overflow_hidden()
                .rounded(px(theme.radius_sm))
                .bg(theme.bg_elev)
                .shadow_md()
                .child(
                    div()
                        .id("col-drag-header")
                        .test_support()
                        .h(px(TRACK_HEADER_HEIGHT as f32))
                        .flex_row_dir(cx)
                        .items_center()
                        .justify_for(align, self.rtl)
                        .px_2()
                        .gap_1()
                        .bg(theme.bg_chrome)
                        .border_b(px(1.))
                        .border_color(theme.border)
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg)
                        .aria_label(label.clone())
                        .when(column != ColumnId::Cover, |header| {
                            header.child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(label.clone().test_text(label)),
                            )
                        })
                        .children(
                            self.mark
                                .map(|(rank, dir)| sort_badge(cx, column, rank, dir, theme)),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .h(self.body_height)
                        .overflow_hidden()
                        .text_size(metrics::FONT_SIZE_SM)
                        .children(self.rows.iter().map(|(index, row, selected, current)| {
                            let text = SharedString::from(cell_text(row, column, self.locale));
                            let health_issue = formatting::summarize_health(row, self.locale).issue;
                            div()
                                .id(SharedString::from(format!("col-drag-cell-{}", row.id)))
                                .test_support()
                                .absolute()
                                .top(px(*index as f32 * TRACK_ROW_HEIGHT as f32) - self.scroll_y)
                                .w_full()
                                .h(px(TRACK_ROW_HEIGHT as f32))
                                .flex_row_dir(cx)
                                .items_center()
                                .justify_for(align, self.rtl)
                                .overflow_hidden()
                                .px_2()
                                .border_b(px(1.))
                                .border_color(theme.border.opacity(0.4))
                                .bg(selection::row_background(
                                    *selected, *current, false, *index, theme,
                                ))
                                .aria_label(text.clone())
                                .child(cell_content(
                                    cx,
                                    CellContentPaint {
                                        column,
                                        row,
                                        text,
                                        health_issue,
                                        health_id: SharedString::from(format!("health-{}", row.id)),
                                        health_pill_id: SharedString::from(format!(
                                            "health-{}-pill",
                                            row.id
                                        )),
                                        format_id: SharedString::from(format!("format-{}", row.id)),
                                        cover_open_id: SharedString::from(format!(
                                            "cover-open-{}",
                                            row.id
                                        )),
                                        cover_subtitle: row
                                            .artist
                                            .as_deref()
                                            .filter(|a| !a.trim().is_empty())
                                            .map(|a| SharedString::from(a.to_owned())),
                                        cover_hash: row.cover_hash.clone().map(SharedString::from),
                                        cue_badge_ids: row.cue_path.is_some().then(|| {
                                            (
                                                SharedString::from(format!("cue-badge-{}", row.id)),
                                                SharedString::from(format!(
                                                    "cue-badge-{}-pill",
                                                    row.id
                                                )),
                                            )
                                        }),
                                        readonly_badge_ids: (!row.writable).then(|| {
                                            (
                                                SharedString::from(format!(
                                                    "readonly-badge-{}",
                                                    row.id
                                                )),
                                                SharedString::from(format!(
                                                    "readonly-badge-{}-pill",
                                                    row.id
                                                )),
                                            )
                                        }),
                                        theme,
                                        locale: self.locale,
                                        state: self.state.clone(),
                                    },
                                ))
                        })),
                ),
        )
    }
}
