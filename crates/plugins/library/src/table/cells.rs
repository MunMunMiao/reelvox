use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ElementId, Entity, Hsla, IntoElement, MouseButton, ParentElement, Pixels, Rems,
    Role, SharedString, Styled, TextAlign, div, px, rems,
};
use rv_core::{ColumnAlign, ColumnId, TrackRow, column_meta};
use rv_i18n::t;
use rv_plugin_api::PluginHost;
use rv_ui_kit::components::{BadgeVariant, CoverArt, CoverSize, StatusBadge};
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

use super::TrackTableView;
use super::columns::visual_align_name;
use super::inline_edit::{InlineEditPaint, inline_field_for_column, render_inline_editor};

/// 20px cover at the 16px rem. Scales with `rem_size` and stays inside the row.
const COVER_THUMB_REMS: Rems = rems(20. / rv_core::REM_BASE_PX);

fn cover_thumb_size(rem_size: Pixels) -> CoverSize {
    let row_h = super::row_height_px(rem_size);
    let designed = f32::from(COVER_THUMB_REMS.to_pixels(rem_size));
    let budget = (row_h - 2.0).max(16.0);
    CoverSize::custom_px(designed.min(budget))
}

pub(super) struct DataCellPaint<'a> {
    pub(super) view: &'a Entity<TrackTableView>,
    pub(super) host: &'a PluginHost,
    pub(super) inline_edit: Option<&'a InlineEditPaint>,
    pub(super) row: &'a TrackRow,
    pub(super) col: ColumnId,
    pub(super) width: f32,
    pub(super) text: String,
    pub(super) display_title: &'a str,
    pub(super) is_selected: bool,
    pub(super) is_active_playing: bool,
    pub(super) is_rtl: bool,
    pub(super) locale: rv_core::Locale,
    pub(super) theme: &'a MonoTheme,
    pub(super) rem_size: Pixels,
}

trait JustifyFor {
    fn justify_for(self, align: ColumnAlign, rtl: bool) -> Self;
}

impl JustifyFor for gpui_kit::Stateful<gpui_kit::Div> {
    fn justify_for(self, align: ColumnAlign, rtl: bool) -> Self {
        match visual_align_name(align, rtl) {
            "right" => self.justify_end(),
            "center" => self.justify_center(),
            _ => self.justify_start(),
        }
    }
}

pub(super) fn render_data_cell(paint: DataCellPaint<'_>, cx: &mut gpui_kit::App) -> AnyElement {
    let DataCellPaint {
        view,
        host,
        inline_edit,
        row,
        col,
        width,
        text,
        display_title,
        is_selected,
        is_active_playing,
        is_rtl,
        locale,
        theme,
        rem_size,
    } = paint;
    let track_id = row.id;
    let meta = column_meta(col);
    let align_name = visual_align_name(meta.align, is_rtl);
    let editable = inline_field_for_column(col).is_some();

    let fg: Hsla = if row.missing {
        theme.fg_3
    } else if is_active_playing && col == ColumnId::Title {
        theme.accent
    } else if is_selected {
        theme.fg
    } else {
        theme.fg_2
    };

    let cell_id = ElementId::Name(format!("cell-{}-{track_id}", col.as_str()).into());
    if let Some(editor) = render_inline_editor(inline_edit, view.clone(), track_id, col, theme) {
        return div()
            .id(cell_id)
            .test_support()
            .w(px(width))
            .flex_shrink_0()
            .h_full()
            .px(metrics::SPACE_8)
            .flex_row_dir(cx)
            .items_center()
            .overflow_hidden()
            .child(editor)
            .into_any_element();
    }

    let tabular = matches!(
        col,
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

    let view_focus = view.clone();
    let mut cell = div()
        .id(cell_id)
        .role(Role::Cell)
        .aria_label(SharedString::from(if col == ColumnId::Cover {
            display_title.to_owned()
        } else {
            text.clone()
        }))
        .w(px(width))
        .flex_shrink_0()
        .h_full()
        .px(metrics::SPACE_8)
        .flex_row_dir(cx)
        .items_center()
        .justify_for(meta.align, is_rtl)
        .text_align(match align_name {
            "right" => TextAlign::Right,
            "center" => TextAlign::Center,
            _ => TextAlign::Left,
        })
        .overflow_hidden()
        .text_size(metrics::FONT_SIZE_SM)
        .text_color(fg)
        .when(editable, |d| d.aria_keyshortcuts("F2"))
        .when(tabular, |d| d.font_features(tabular_font_features()))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            view_focus.update(cx, |this, _| {
                this.focused_column = Some(col);
            });
        });

    let view_right = view.clone();
    cell = cell.on_mouse_down(MouseButton::Right, move |_, _, _| {
        let _ = &view_right;
    });

    match col {
        ColumnId::Cover => {
            let image = if row.has_cover {
                host.services()
                    .cover_thumbnail(row.id, row.cover_hash.as_deref(), cx)
            } else {
                None
            };
            let title = display_title.to_owned();
            let subtitle = row.artist.clone();
            let host_preview = host.clone();
            let preview_label = t(locale, "shell.viewer.previewCover");
            cell = cell.justify_center().child(
                div()
                    .id(ElementId::Name(format!("cover-open-{track_id}").into()))
                    .test_support()
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_center()
                    .child(
                        CoverArt::new(track_id, image, cover_thumb_size(rem_size), *theme)
                            .on_preview(
                                preview_label,
                                row.has_cover && track_id > 0,
                                move |window, cx| {
                                    host_preview.services().open_cover_lightbox(
                                        track_id,
                                        title.clone(),
                                        subtitle.clone(),
                                        window,
                                        cx,
                                    );
                                },
                            ),
                    ),
            );
        }
        ColumnId::Title => {
            let shared_text: SharedString = text.into();
            let cue_label = t(locale, "library.table.cue");
            let ro_label = t(locale, "library.table.readOnly");
            cell = cell.child(
                div()
                    .w_full()
                    .min_w(px(0.))
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_4)
                    .overflow_hidden()
                    .child(
                        div()
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(shared_text.clone().test_text(shared_text)),
                    )
                    .when(row.cue_path.is_some(), |d| {
                        d.child(
                            div()
                                .id(ElementId::Name(format!("cue-badge-{track_id}").into()))
                                .test_support()
                                .aria_label(cue_label)
                                .flex_shrink_0()
                                .child(StatusBadge::new(
                                    SharedString::from(format!("cue-badge-{track_id}-pill")),
                                    cue_label,
                                    BadgeVariant::Cue,
                                    *theme,
                                )),
                        )
                    })
                    .when(!row.writable, |d| {
                        d.child(
                            div()
                                .id(ElementId::Name(format!("readonly-badge-{track_id}").into()))
                                .test_support()
                                .aria_label(ro_label)
                                .flex_shrink_0()
                                .child(StatusBadge::new(
                                    SharedString::from(format!("readonly-badge-{track_id}-pill")),
                                    ro_label,
                                    BadgeVariant::Neutral,
                                    *theme,
                                )),
                        )
                    }),
            );
        }
        ColumnId::Format => {
            let shared_text: SharedString = text.into();
            let format_fg = if row.missing { theme.fg_3 } else { theme.fg_2 };
            cell = cell.child(
                div()
                    .id(ElementId::Name(format!("format-{track_id}").into()))
                    .test_support()
                    .min_w(px(0.))
                    .max_w_full()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .overflow_hidden()
                    .font_family(rv_ui_kit::theme::mono_font_family(cx))
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(format_fg)
                    .child(shared_text.clone().test_text(shared_text)),
            );
        }
        ColumnId::Path | ColumnId::AddedAt | ColumnId::SampleSpec => {
            let shared_text: SharedString = text.into();
            cell = cell.text_size(metrics::FONT_SIZE_XS).child(
                div()
                    .min_w(px(0.))
                    .max_w_full()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .overflow_hidden()
                    .child(shared_text.clone().test_text(shared_text)),
            );
        }
        _ => {
            let shared_text: SharedString = text.into();
            cell = cell.child(
                div()
                    .min_w(px(0.))
                    .max_w_full()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .overflow_hidden()
                    .child(shared_text.clone().test_text(shared_text)),
            );
        }
    }

    cell.test_support().into_any_element()
}
