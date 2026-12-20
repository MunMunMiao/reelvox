//! Top-right `•••` cascading overflow menu on [`crate::WorklistTabsBar`].

use std::path::Path;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyElement, Entity, IntoElement, px};
use rv_components::{MonoPopupMenuItem, MonoSubmenu, OverflowMenuButton, ToastTone};
use rv_core::{ColumnId, SortDir, SortField, SortSpec, WorklistMode, column_meta};
use rv_i18n::{column_label, t};
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::MonoTheme;

use crate::state::LibraryState;

const OVERFLOW_MENU_WIDTH_PX: f32 = 224.;
const OVERFLOW_SUBMENU_WIDTH_PX: f32 = 204.;

const SORT_COLUMNS: &[ColumnId] = &[
    ColumnId::Title,
    ColumnId::Artist,
    ColumnId::Album,
    ColumnId::AlbumArtist,
    ColumnId::Year,
    ColumnId::TrackNo,
    ColumnId::Duration,
    ColumnId::AddedAt,
];

pub(crate) fn render_worklist_overflow_button(
    state: &Entity<LibraryState>,
    host: &PluginHost,
    locale: rv_core::Locale,
    theme: MonoTheme,
    _cx: &gpui_kit::App,
) -> AnyElement {
    let state_menu = state.clone();
    let host_menu = host.clone();
    let overflow_label = t(locale, "library.worklist.moreActions");
    OverflowMenuButton::new(
        "worklist-overflow-menu",
        overflow_label,
        theme,
        move |mut menu, _window, cx| {
            let (presets, active_preset_id, active_wl, current_sort, sort_cleared) = {
                let s = state_menu.read(cx);
                let cleared = s
                    .query()
                    .sort
                    .is_none_or(|spec| spec.field == SortField::WorklistPosition)
                    && s.query().then_by.as_ref().is_none_or(Vec::is_empty);
                (
                    s.column_presets().to_vec(),
                    s.active_worklist_preset_id(),
                    s.active_worklist().cloned(),
                    s.query().sort,
                    cleared,
                )
            };

            let mut presets_sub = MonoSubmenu::new(t(locale, "settings.nav.columnPresets"))
                .icon(IconName::Columns3)
                .min_w(px(OVERFLOW_SUBMENU_WIDTH_PX));
            for preset in presets {
                let pid = preset.id;
                let s_sel = state_menu.clone();
                presets_sub = presets_sub.item(
                    MonoPopupMenuItem::new(
                        format!("worklist-overflow-preset-{pid}"),
                        preset.name,
                        theme,
                    )
                    .checked(active_preset_id == Some(pid))
                    .on_click(move |_, _, cx| {
                        s_sel.update(cx, |s, cx| s.select_worklist_column_preset(pid, cx));
                    }),
                );
            }
            let host_manage = host_menu.clone();
            presets_sub = presets_sub.separator().item(
                MonoPopupMenuItem::new(
                    "worklist-overflow-manage-presets",
                    t(locale, "library.worklist.managePresets"),
                    theme,
                )
                .icon(IconName::SlidersHorizontal)
                .on_click(move |_, _, cx| {
                    host_manage.services().open_settings_page(
                        crate::ID,
                        crate::SETTINGS_PAGE_PRESETS,
                        cx,
                    );
                }),
            );

            let mut sort_sub = MonoSubmenu::new(t(locale, "library.worklist.sortList"))
                .icon(IconName::List)
                .min_w(px(OVERFLOW_SUBMENU_WIDTH_PX));
            let s_clr_sort = state_menu.clone();
            sort_sub = sort_sub
                .item(
                    MonoPopupMenuItem::new(
                        "worklist-overflow-sort-clear",
                        t(locale, "library.columns.clearSort"),
                        theme,
                    )
                    .icon(IconName::RotateCcw)
                    .checked(sort_cleared)
                    .disabled(sort_cleared)
                    .on_click(move |_, _, cx| s_clr_sort.update(cx, LibraryState::clear_sort)),
                )
                .separator();
            for &col in SORT_COLUMNS {
                let Some(field) = column_meta(col).sort_field else {
                    continue;
                };
                let active_dir = current_sort.filter(|s| s.field == field).map(|s| s.dir);
                let next_dir = match active_dir {
                    Some(SortDir::Asc) => SortDir::Desc,
                    _ => SortDir::Asc,
                };
                let s_sort = state_menu.clone();
                let mut item = MonoPopupMenuItem::new(
                    format!("worklist-overflow-sort-{}", col.as_str()),
                    column_label(locale, col),
                    theme,
                )
                .checked(active_dir.is_some())
                .on_click(move |_, _, cx| {
                    s_sort.update(cx, |s, cx| {
                        s.set_sort(
                            Some(SortSpec {
                                field,
                                dir: next_dir,
                            }),
                            Vec::new(),
                            cx,
                        );
                    });
                });
                if let Some(dir) = active_dir {
                    item = item.icon(match dir {
                        SortDir::Asc => IconName::ArrowUp,
                        SortDir::Desc => IconName::ArrowDown,
                    });
                }
                sort_sub = sort_sub.item(item);
            }

            let active_id = active_wl.as_ref().map(|w| w.id);
            let s_cols = state_menu.clone();
            let h_cols = host_menu.clone();
            menu = menu
                .w(px(OVERFLOW_MENU_WIDTH_PX))
                .submenu(presets_sub)
                .item(
                    MonoPopupMenuItem::new(
                        "worklist-overflow-customize-columns",
                        t(locale, "library.worklist.customizeColumns"),
                        theme,
                    )
                    .icon(IconName::SlidersHorizontal)
                    .on_click(move |_, _, cx| {
                        if let Some(wid) = active_id {
                            s_cols.update(cx, |s, cx| s.open_column_settings_dialog(wid, cx));
                        } else {
                            h_cols.services().open_settings_page(
                                crate::ID,
                                crate::SETTINGS_PAGE_PRESETS,
                                cx,
                            );
                        }
                    }),
                )
                .submenu(sort_sub)
                .separator();

            if let Some(wl) = active_wl.as_ref()
                && (wl.kind == WorklistMode::WatchedFolder || wl.is_watched_folder())
            {
                let watched_path = wl.watched_root_path.clone();
                let h_reveal = host_menu.clone();
                menu.item(
                    MonoPopupMenuItem::new(
                        "worklist-overflow-reveal-watched",
                        t(locale, "library.worklist.revealWatchedFolder"),
                        theme,
                    )
                    .icon(IconName::FolderOpen)
                    .disabled(watched_path.as_deref().is_none_or(str::is_empty))
                    .on_click(move |_, _, cx| {
                        if let Some(path) = watched_path.as_deref()
                            && h_reveal
                                .services()
                                .app(cx)
                                .shell_hooks()
                                .reveal_in_file_manager(Path::new(path))
                                .is_err()
                        {
                            h_reveal.services().push_toast(
                                t(locale, "library.contextMenu.revealError").to_owned(),
                                ToastTone::Err,
                                cx,
                            );
                        }
                    }),
                )
            } else {
                let s_clear = state_menu.clone();
                menu.item(
                    MonoPopupMenuItem::new(
                        "worklist-overflow-clear-list",
                        t(locale, "library.worklist.clearCurrentList"),
                        theme,
                    )
                    .icon(IconName::Trash)
                    .destructive(true)
                    .disabled(active_id.is_none())
                    .on_click(move |_, _, cx| {
                        if let Some(wid) = active_id {
                            s_clear.update(cx, |s, cx| s.request_clear_worklist(wid, cx));
                        }
                    }),
                )
            }
        },
    )
    .into_any_element()
}
