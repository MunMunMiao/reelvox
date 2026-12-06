//! Data cells: text, cover, title, and status-badge cell content.
use rv_ui_kit::components::CoverSize;
use rv_ui_kit::theme::metrics;

use super::*;
use crate::cover::{TrackCover, track_cover};

pub(super) struct DataCell<'a> {
    pub(super) column: ColumnId,
    pub(super) width: f32,
    pub(super) row: &'a TrackRow,
    pub(super) cached: &'a CachedRowDisplay,
    pub(super) locale: rv_core::Locale,
    pub(super) rtl: bool,
    pub(super) theme: MonoTheme,
    pub(super) state: Entity<WorkbenchState>,
    pub(super) view: Entity<TrackTableView>,
    pub(super) editor: Option<&'a inline_edit::EditPaint>,
    pub(super) dragging: bool,
}

fn secondary_label(
    text: SharedString,
    color: gpui_kit::Hsla,
    size: Option<gpui_kit::Pixels>,
) -> AnyElement {
    let mut label = div()
        .min_w_0()
        .max_w_full()
        .whitespace_nowrap()
        .text_ellipsis()
        .overflow_hidden()
        .font_weight(gpui_kit::FontWeight::NORMAL)
        .text_color(color);
    if let Some(size) = size {
        label = label.text_size(size);
    }
    label.child(text.clone().test_text(text)).into_any_element()
}

pub(super) fn data_cell(cx: &gpui_kit::App, cell: DataCell<'_>) -> AnyElement {
    let DataCell {
        column,
        width,
        row,
        cached,
        locale,
        rtl,
        theme,
        state,
        view,
        editor,
        dragging,
    } = cell;
    let text = cached.cell(column).clone();
    let align = rv_core::column_meta(column).align;
    let align_name = visual_align_name(align, rtl);
    let track_id = row.id;
    let edit_view = view.clone();
    let tabular = matches!(
        column,
        ColumnId::Duration
            | ColumnId::Year
            | ColumnId::TrackNo
            | ColumnId::DiscNo
            | ColumnId::Bitrate
            | ColumnId::Size
            | ColumnId::SampleSpec
            | ColumnId::AddedAt
            | ColumnId::Format
    );
    let mut cell = div()
        .id(cached.cell_id(column).clone())
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .flex_row_dir(cx)
        .items_center()
        .px_2()
        .overflow_hidden()
        .justify_for_div(align, rtl)
        .text_align(match align_name {
            "right" => TextAlign::Right,
            "center" => TextAlign::Center,
            _ => TextAlign::Left,
        })
        .role(Role::Cell)
        .aria_label(text.clone());
    if dragging {
        return cell.bg(theme.bg_subtle).test_support().into_any_element();
    }
    cell = cell
        .when(inline_edit::can_edit(row, column), |cell| {
            cell.aria_keyshortcuts("F2")
        })
        .when(tabular, |cell| cell.font_features(tabular_font_features()))
        .on_mouse_down(MouseButton::Left, {
            let view = view.clone();
            move |_: &MouseDownEvent, _, cx| {
                view.update(cx, |this, _| this.focused_column = Some(column));
            }
        })
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let position = event.position;
                view.update(cx, |this, cx| {
                    this.row_focus.focus(window, cx);
                    this.focused_column = Some(column);
                    this.open_row_menu(track_id, Some(column), position, window, cx);
                });
            },
        );
    if let Some(editor) = editor {
        return cell
            .child(editor.render(locale, theme, edit_view))
            .test_support()
            .into_any_element();
    }
    if column != ColumnId::Cover && !text.is_empty() {
        let tip = text.clone();
        cell = cell.tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        });
    }
    let cover_title = if column == ColumnId::Cover {
        cached.cell(ColumnId::Title).clone()
    } else {
        text
    };
    cell.child(cell_content(
        cx,
        CellContentPaint {
            column,
            row,
            text: cover_title,
            health_issue: cached.health_issue,
            health_id: cached.health_id.clone(),
            health_pill_id: cached.health_pill_id.clone(),
            format_id: cached.format_id.clone(),
            cover_open_id: cached.cover_open_id.clone(),
            cover_subtitle: cached.cover_subtitle.clone(),
            cover_hash: cached.cover_hash.clone(),
            cue_badge_ids: cached.cue_badge_ids.clone(),
            readonly_badge_ids: cached.readonly_badge_ids.clone(),
            theme,
            locale,
            state,
        },
    ))
    .test_support()
    .into_any_element()
}

pub(super) struct CellContentPaint<'a> {
    pub(super) column: ColumnId,
    pub(super) row: &'a TrackRow,
    pub(super) text: SharedString,
    pub(super) health_issue: bool,
    pub(super) health_id: SharedString,
    pub(super) health_pill_id: SharedString,
    pub(super) format_id: SharedString,
    pub(super) cover_open_id: SharedString,
    pub(super) cover_subtitle: Option<SharedString>,
    pub(super) cover_hash: Option<SharedString>,
    pub(super) cue_badge_ids: Option<(SharedString, SharedString)>,
    pub(super) readonly_badge_ids: Option<(SharedString, SharedString)>,
    pub(super) theme: MonoTheme,
    pub(super) locale: rv_core::Locale,
    pub(super) state: Entity<WorkbenchState>,
}

pub(super) fn cell_content(cx: &gpui_kit::App, paint: CellContentPaint<'_>) -> AnyElement {
    let CellContentPaint {
        column,
        row,
        text,
        health_issue,
        health_id,
        health_pill_id,
        format_id,
        cover_open_id,
        cover_subtitle,
        cover_hash,
        cue_badge_ids,
        readonly_badge_ids,
        theme,
        locale,
        state,
    } = paint;
    let metadata_color = if row.missing { theme.fg_3 } else { theme.fg };
    match column {
        ColumnId::Cover => CoverCell {
            id: cover_open_id,
            state,
            cover: TrackCover {
                track_id: row.id,
                cover_hash,
                has_cover: row.has_cover,
                cleared: false,
                size: CoverSize::Xs,
                preview: true,
                title: Some(text),
                subtitle: cover_subtitle,
            },
        }
        .into_any_element(),
        ColumnId::Title => title_cell(
            cx,
            cue_badge_ids,
            readonly_badge_ids,
            text,
            metadata_color,
            theme,
            locale,
        ),
        ColumnId::Format => StatusBadge::new(format_id, text, BadgeVariant::Neutral, theme)
            .mono(true)
            .into_any_element(),
        ColumnId::Health => status_badge(
            health_id,
            health_pill_id,
            text,
            if health_issue {
                BadgeVariant::Err
            } else {
                BadgeVariant::Ok
            },
            true,
            theme,
        ),
        ColumnId::Path | ColumnId::AddedAt => {
            secondary_label(text, metadata_color, Some(metrics::FONT_SIZE_XS))
        }
        ColumnId::SampleSpec => secondary_label(text, metadata_color, Some(metrics::FONT_SIZE_XS)),
        ColumnId::Artist
        | ColumnId::Album
        | ColumnId::Genre
        | ColumnId::Year
        | ColumnId::TrackNo
        | ColumnId::DiscNo
        | ColumnId::AlbumArtist
        | ColumnId::Bitrate
        | ColumnId::Size
        | ColumnId::Duration => secondary_label(text, metadata_color, None),
    }
}

trait JustifyDiv {
    fn justify_for_div(self, align: ColumnAlign, rtl: bool) -> Self;
}

impl JustifyDiv for gpui_kit::Stateful<gpui_kit::Div> {
    fn justify_for_div(self, align: ColumnAlign, rtl: bool) -> Self {
        match visual_align_name(align, rtl) {
            "right" => self.justify_end(),
            "center" => self.justify_center(),
            _ => self.justify_start(),
        }
    }
}

// The uniform-list callback borrows rows from state. Resolve the cover after that borrow ends.
#[derive(IntoElement)]
struct CoverCell {
    id: SharedString,
    state: Entity<WorkbenchState>,
    cover: TrackCover,
}

impl gpui_kit::RenderOnce for CoverCell {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .id(self.id)
            .flex()
            .items_center()
            .justify_center()
            .child(track_cover(&self.state, self.cover, cx))
            .test_support()
    }
}

fn title_cell(
    cx: &gpui_kit::App,
    cue_badge_ids: Option<(SharedString, SharedString)>,
    readonly_badge_ids: Option<(SharedString, SharedString)>,
    text: SharedString,
    color: gpui_kit::Hsla,
    theme: MonoTheme,
    locale: rv_core::Locale,
) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex_row_dir(cx)
        .items_center()
        .gap_1()
        .overflow_hidden()
        .child(
            div()
                .min_w_0()
                .whitespace_nowrap()
                .text_ellipsis()
                .overflow_hidden()
                .font_weight(gpui_kit::FontWeight::NORMAL)
                .text_color(color)
                .child(text.clone().test_text(text)),
        )
        .when_some(cue_badge_ids, |cell, (id, pill_id)| {
            cell.child(status_badge(
                id,
                pill_id,
                SharedString::new_static(rv_i18n::t(locale, "library.table.cue")),
                BadgeVariant::Cue,
                false,
                theme,
            ))
        })
        .when_some(readonly_badge_ids, |cell, (id, pill_id)| {
            cell.child(status_badge(
                id,
                pill_id,
                SharedString::new_static(rv_i18n::t(locale, "library.table.readOnly")),
                BadgeVariant::Neutral,
                false,
                theme,
            ))
        })
        .into_any_element()
}

fn status_badge(
    id: SharedString,
    pill_id: SharedString,
    label: SharedString,
    variant: BadgeVariant,
    dot: bool,
    theme: MonoTheme,
) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .aria_label(label.clone())
        .flex()
        .flex_shrink_0()
        .min_w_0()
        .max_w_full()
        .items_center()
        .child(StatusBadge::new(pill_id, label, variant, theme).dot(dot))
        .into_any_element()
}
