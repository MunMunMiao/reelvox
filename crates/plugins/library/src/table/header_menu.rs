use gpui_kit::assets::IconName;
use gpui_kit::{Anchor, AnyElement, Context, IntoElement, Pixels, Point, px};
use rv_core::{CORE_COLUMN_IDS, ColumnId, OPTIONAL_COLUMN_IDS, SortDir, SortField, column_meta};
use rv_i18n::{column_label, t};
use rv_ui_kit::components::{MonoMenu, MonoPopupMenuItem};

use super::TrackTableView;
use super::sorting::{column_sort_direction, set_explicit_column_sort, sort_selected_subset};
use crate::state::LibraryState;

const HEADER_MENU_WIDTH_PX: f32 = 228.;

#[derive(Debug, Clone)]
pub(super) struct HeaderMenuState {
    pub(super) col: ColumnId,
    pub(super) position: Point<Pixels>,
    pub(super) session: u64,
}

pub(super) fn render_header_menu(
    view: &TrackTableView,
    cx: &mut Context<TrackTableView>,
) -> Option<AnyElement> {
    let menu = view.header_menu.as_ref()?.clone();
    let host = view.host.clone();
    let theme = host.services().theme(cx);
    let locale = host.services().locale(cx);
    let state = view.state.clone();
    let view_entity = cx.entity().clone();

    let (auto_size, visible_cols, sort_cleared, sort_dir, selected_count, active_worklist_id) = {
        let s = state.read(cx);
        let dir = column_sort_direction(s, menu.col).map(|(d, _)| d);
        let cleared = s
            .query()
            .sort
            .is_none_or(|spec| spec.field == SortField::WorklistPosition)
            && s.query().then_by.as_ref().is_none_or(Vec::is_empty);
        (
            s.auto_size_columns(),
            s.library_columns().to_vec(),
            cleared,
            dir,
            s.selected_track_ids().len(),
            s.active_worklist_id(),
        )
    };
    let meta = column_meta(menu.col);
    let sortable = meta.sort_field.is_some();
    let can_selection_sort = selected_count >= 2 && active_worklist_id.is_some();
    let last_column = visible_cols.len() <= 1;

    let v_dismiss = view_entity.clone();
    let mut body = MonoMenu::new("library-header-menu-surface", theme)
        .context_popup("library-header-menu", menu.position)
        .anchor(Anchor::TopLeft)
        .session(menu.session)
        .w(px(HEADER_MENU_WIDTH_PX))
        .on_dismiss(move |_, cx| {
            v_dismiss.update(cx, TrackTableView::dismiss_header_menu);
        });

    let s_asc = state.clone();
    let col = menu.col;
    body = body.item(
        MonoPopupMenuItem::new(
            "col-menu-sort-asc",
            t(locale, "library.columns.sortAsc"),
            theme,
        )
        .icon(IconName::ArrowUp)
        .disabled(!sortable)
        .checked(sort_dir == Some(SortDir::Asc))
        .on_click(move |_, _, cx| {
            s_asc.update(cx, |s, cx| {
                set_explicit_column_sort(s, col, SortDir::Asc, cx);
            });
        }),
    );

    let s_desc = state.clone();
    body = body.item(
        MonoPopupMenuItem::new(
            "col-menu-sort-desc",
            t(locale, "library.columns.sortDesc"),
            theme,
        )
        .icon(IconName::ArrowDown)
        .disabled(!sortable)
        .checked(sort_dir == Some(SortDir::Desc))
        .on_click(move |_, _, cx| {
            s_desc.update(cx, |s, cx| {
                set_explicit_column_sort(s, col, SortDir::Desc, cx);
            });
        }),
    );

    let s_clear = state.clone();
    body = body.item(
        MonoPopupMenuItem::new(
            "col-menu-clear-sort",
            t(locale, "library.columns.clearSort"),
            theme,
        )
        .icon(IconName::X)
        .disabled(!sortable || sort_cleared)
        .on_click(move |_, _, cx| {
            s_clear.update(cx, LibraryState::clear_sort);
        }),
    );

    let s_sel_asc = state.clone();
    body = body.item(
        MonoPopupMenuItem::new(
            "col-menu-selection-sort-asc",
            t(locale, "library.columns.selectionSortAsc"),
            theme,
        )
        .disabled(!can_selection_sort)
        .on_click(move |_, _, cx| {
            s_sel_asc.update(cx, |s, cx| {
                if let Some(next) = sort_selected_subset(
                    s.tracks(),
                    s.track_row_ids(),
                    s.selected_track_ids(),
                    col,
                    SortDir::Asc,
                    locale,
                ) {
                    s.reorder_tracks_in_active_worklist(next, cx);
                }
            });
        }),
    );

    let s_sel_desc = state.clone();
    body = body.item(
        MonoPopupMenuItem::new(
            "col-menu-selection-sort-desc",
            t(locale, "library.columns.selectionSortDesc"),
            theme,
        )
        .disabled(!can_selection_sort)
        .on_click(move |_, _, cx| {
            s_sel_desc.update(cx, |s, cx| {
                if let Some(next) = sort_selected_subset(
                    s.tracks(),
                    s.track_row_ids(),
                    s.selected_track_ids(),
                    col,
                    SortDir::Desc,
                    locale,
                ) {
                    s.reorder_tracks_in_active_worklist(next, cx);
                }
            });
        }),
    );

    body = body.separator();

    let v_fit = view_entity;
    body = body.item(
        MonoPopupMenuItem::new(
            "col-menu-auto-fit",
            t(locale, "library.columns.autoFit"),
            theme,
        )
        .on_click(move |_, window, cx| {
            v_fit.update(cx, |this, cx| {
                this.auto_fit_column(col, window, cx);
            });
        }),
    );

    let s_auto = state.clone();
    body = body.item(
        MonoPopupMenuItem::new(
            "col-menu-auto-size",
            t(locale, "library.columns.autoSizeColumns"),
            theme,
        )
        .checked(auto_size)
        .on_click(move |_, _, cx| {
            s_auto.update(cx, |s, cx| s.set_auto_size_columns(!auto_size, cx));
        }),
    );

    body = body.separator().section_label(
        "col-menu-default-group",
        t(locale, "library.columns.defaultGroup"),
    );

    for group_col in CORE_COLUMN_IDS {
        body = body.item(column_toggle_row(
            group_col,
            &visible_cols,
            last_column,
            locale,
            theme,
            &state,
        ));
    }

    body = body.separator().section_label(
        "col-menu-optional-group",
        t(locale, "library.columns.optionalGroup"),
    );

    for group_col in OPTIONAL_COLUMN_IDS {
        body = body.item(column_toggle_row(
            group_col,
            &visible_cols,
            last_column,
            locale,
            theme,
            &state,
        ));
    }

    body = body.separator();

    let s_reset = state;
    body = body.item(
        MonoPopupMenuItem::new(
            "col-menu-reset",
            t(locale, "library.columns.resetDefaults"),
            theme,
        )
        .icon(IconName::RotateCcw)
        .on_click(move |_, _, cx| {
            s_reset.update(cx, LibraryState::reset_columns);
        }),
    );

    Some(body.into_any_element())
}

fn column_toggle_row(
    col: ColumnId,
    visible_cols: &[ColumnId],
    last_column: bool,
    locale: rv_core::Locale,
    theme: rv_ui_kit::theme::MonoTheme,
    state: &gpui_kit::Entity<LibraryState>,
) -> MonoPopupMenuItem {
    let key = col.as_str();
    let shown = visible_cols.contains(&col);
    let enabled = !(shown && last_column);
    let s_col = state.clone();
    MonoPopupMenuItem::new(
        format!("col-menu-toggle-{key}"),
        column_label(locale, col),
        theme,
    )
    .checked(shown)
    .disabled(!enabled)
    .on_click(move |_, _, cx| {
        s_col.update(cx, |s, cx| s.toggle_column(col, cx));
    })
}
