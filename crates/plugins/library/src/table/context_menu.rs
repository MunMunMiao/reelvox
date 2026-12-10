use gpui_kit::assets::IconName;
use gpui_kit::{Anchor, AnyElement, Context, IntoElement, Pixels, Point, px};
use rv_core::{ColumnId, TrackClipboardMode};
use rv_i18n::{column_label, menu_copy, t, t_args};
use rv_plugin_api::{
    Invocation, MenuContext, MenuGroup, ResolvedTrackMenuAction, ResolvedTrackMenuItem,
};
use rv_ui_kit::components::{MonoMenu, MonoPopupMenuItem, MonoSubmenu, ToastTone};

use super::TrackTableView;
use super::clipboard::{copy_track_cell, copy_track_details_tsv, effective_target_ids};
use super::playback::{is_track_currently_playing, play_or_toggle_track_by_id};
use crate::state::LibraryState;

const MENU_WIDTH_PX: f32 = 236.;
const SUBMENU_WIDTH_PX: f32 = 212.;
const SUBMENU_MAX_H_PX: f32 = 320.;

#[derive(Debug, Clone)]
pub(super) struct RowContextMenuState {
    pub(super) row_id: i64,
    pub(super) col: Option<ColumnId>,
    pub(super) position: Point<Pixels>,
    pub(super) session: u64,
}

#[derive(Debug, Clone)]
pub(super) struct CanvasContextMenuState {
    pub(super) position: Point<Pixels>,
    pub(super) session: u64,
}

pub(super) fn render_row_context_menu(
    view: &TrackTableView,
    cx: &mut Context<TrackTableView>,
) -> Option<AnyElement> {
    let menu = view.row_menu.as_ref()?.clone();
    let host = view.host.clone();
    let theme = host.services().theme(cx);
    let locale = host.services().locale(cx);
    let state = view.state.clone();
    let view_entity = cx.entity().clone();
    let copy = menu_copy(locale);

    let (
        target_ids,
        active_worklist_id,
        worklists,
        row_has_cover,
        row_path,
        is_playing,
        has_clipboard,
        can_undo_pl,
        can_redo_pl,
        single_row_exists,
    ) = {
        let s = state.read(cx);
        let ids = effective_target_ids(s, menu.row_id);
        let clicked = s.track_by_id(menu.row_id);
        (
            ids,
            s.active_worklist_id(),
            s.worklists().to_vec(),
            clicked.is_some_and(|r| r.has_cover),
            clicked.map(|r| r.path.clone()).unwrap_or_default(),
            is_track_currently_playing(s, menu.row_id),
            s.track_clipboard().is_some(),
            s.can_undo_playlist(),
            s.can_redo_playlist(),
            clicked.is_some(),
        )
    };

    if !single_row_exists {
        return None;
    }

    let undo_edit_enabled = host.services().last_edit_batch_id(cx).is_some();
    let menu_ctx = MenuContext {
        track_ids: target_ids.clone(),
        worklist_id: active_worklist_id,
        row_has_cover,
    };
    let plugin_items = host.services().track_menu_items(&menu_ctx, cx);

    let v_dismiss = view_entity.clone();
    let mut primary = MonoMenu::new("library-row-menu-surface", theme)
        .context_popup("library-row-context-menu", menu.position)
        .anchor(Anchor::TopLeft)
        .session(menu.session)
        .w(px(MENU_WIDTH_PX))
        .on_dismiss(move |_, cx| {
            v_dismiss.update(cx, TrackTableView::dismiss_row_menu);
        });

    let s_play = state.clone();
    let row_id = menu.row_id;
    primary = primary.item(
        MonoPopupMenuItem::new(
            "ctx-row-play",
            if is_playing {
                t(locale, "library.contextMenu.pause")
            } else {
                t(locale, "library.contextMenu.play")
            },
            theme,
        )
        .icon(if is_playing {
            IconName::Pause
        } else {
            IconName::Play
        })
        .on_click(move |_, _, cx| {
            play_or_toggle_track_by_id(s_play.read(cx), row_id);
        }),
    );

    // Plugin items aggregated via HostServices::track_menu_items
    let groups = [MenuGroup::View, MenuGroup::Edit, MenuGroup::Process];
    for group in groups {
        let mut group_items: Vec<ResolvedTrackMenuItem> = plugin_items
            .iter()
            .filter(|item| item.group == group)
            .cloned()
            .collect();
        if group_items.is_empty() {
            continue;
        }
        primary = primary.separator();
        for item in group_items.drain(..) {
            match &item.action {
                ResolvedTrackMenuAction::Command(cmd) => {
                    let cmd = *cmd;
                    let plugin_id = item.plugin_id;
                    let host_run = host.clone();
                    let ids_run = target_ids.clone();
                    primary = primary.item(
                        MonoPopupMenuItem::new(
                            format!("ctx-plugin-{}-{}", item.plugin_id, item.item_id),
                            item.label.clone(),
                            theme,
                        )
                        .icon(item.icon)
                        .disabled(!item.enabled)
                        .on_click(move |_, _, cx| {
                            host_run.services().run_plugin_command(
                                plugin_id,
                                cmd,
                                Invocation {
                                    track_ids: ids_run.clone(),
                                    worklist_id: active_worklist_id,
                                    arg: None,
                                },
                                cx,
                            );
                        }),
                    );
                }
                ResolvedTrackMenuAction::Submenu(subitems) => {
                    let mut submenu = MonoSubmenu::new(item.label.clone())
                        .icon(item.icon)
                        .disabled(!item.enabled || subitems.is_empty())
                        .min_w(px(SUBMENU_WIDTH_PX))
                        .max_h(px(SUBMENU_MAX_H_PX))
                        .section_label("ctx-plugin-submenu-heading", item.label.clone());

                    for sub in subitems {
                        let host_run = host.clone();
                        let plugin_id = item.plugin_id;
                        let cmd = sub.command;
                        let arg = sub.arg.clone();
                        let ids_sub = target_ids.clone();
                        submenu = submenu.item(
                            MonoPopupMenuItem::new(
                                format!("ctx-plugin-sub-{}-{}", item.plugin_id, sub.id),
                                sub.label.clone(),
                                theme,
                            )
                            .on_click(move |_, _, cx| {
                                host_run.services().run_plugin_command(
                                    plugin_id,
                                    cmd,
                                    Invocation {
                                        track_ids: ids_sub.clone(),
                                        worklist_id: active_worklist_id,
                                        arg: arg.clone(),
                                    },
                                    cx,
                                );
                            }),
                        );
                    }
                    primary = primary.submenu(submenu);
                }
            }
        }
    }

    primary = primary.separator();

    let path_ready = !row_path.trim().is_empty();
    let reveal_label = t(
        locale,
        if cfg!(target_os = "macos") {
            "library.contextMenu.revealMac"
        } else {
            "library.contextMenu.revealOther"
        },
    );
    if target_ids.len() == 1 {
        let s_rev = state.clone();
        primary = primary.item(
            MonoPopupMenuItem::new("ctx-row-reveal", reveal_label, theme)
                .icon(IconName::FolderOpen)
                .disabled(!path_ready)
                .on_click(move |_, _, cx| {
                    s_rev.update(cx, |s, cx| s.reveal_track(row_id, cx));
                }),
        );

        let host_path = host.clone();
        let path_to_copy = row_path;
        primary = primary.item(
            MonoPopupMenuItem::new(
                "ctx-copy-paths",
                t(locale, "library.contextMenu.copyPath"),
                theme,
            )
            .icon(IconName::Copy)
            .disabled(!path_ready)
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(path_to_copy.clone()));
                host_path.services().push_toast(
                    t(locale, "library.contextMenu.pathCopied").to_owned(),
                    ToastTone::Ok,
                    cx,
                );
            }),
        );
    }

    {
        let s_cut = state.clone();
        let ids_cut = target_ids.clone();
        primary = primary.item(
            MonoPopupMenuItem::new(
                "ctx-row-cut",
                t(locale, "library.contextMenu.cutTracks"),
                theme,
            )
            .icon(IconName::Scissors)
            .disabled(active_worklist_id.is_none())
            .on_click(move |_, _, cx| {
                s_cut.update(cx, |s, cx| {
                    s.copy_tracks(ids_cut.clone(), TrackClipboardMode::Cut, cx);
                });
            }),
        );

        let s_copy = state.clone();
        let ids_copy = target_ids.clone();
        primary = primary.item(
            MonoPopupMenuItem::new(
                "ctx-row-copy",
                t(locale, "library.contextMenu.copyTracks"),
                theme,
            )
            .icon(IconName::Copy)
            .on_click(move |_, _, cx| {
                s_copy.update(cx, |s, cx| {
                    s.copy_tracks(ids_copy.clone(), TrackClipboardMode::Copy, cx);
                });
            }),
        );

        let s_paste = state.clone();
        primary = primary.item(
            MonoPopupMenuItem::new(
                "ctx-row-paste",
                t(locale, "library.contextMenu.pasteTracks"),
                theme,
            )
            .icon(IconName::ClipboardPaste)
            .disabled(!has_clipboard || active_worklist_id.is_none())
            .on_click(move |_, _, cx| {
                s_paste.update(cx, |s, cx| {
                    s.paste_tracks_after(Some(row_id), cx);
                });
            }),
        );

        if let Some(col) = menu.col {
            let s_cell = state.clone();
            let cell_label = format!("{} · {}", copy.copy, column_label(locale, col));
            primary = primary.item(
                MonoPopupMenuItem::new("ctx-row-copy-cell", cell_label, theme)
                    .icon(IconName::Copy)
                    .on_click(move |_, _, cx| {
                        s_cell.update(cx, |s, cx| copy_track_cell(s, row_id, col, cx));
                    }),
            );
        }

        let s_details = state.clone();
        let ids_details = target_ids.clone();
        primary = primary.item(
            MonoPopupMenuItem::new(
                "ctx-row-copy-tsv",
                t(locale, "library.contextMenu.copyTsv"),
                theme,
            )
            .icon(IconName::Copy)
            .on_click(move |_, _, cx| {
                s_details.update(cx, |s, cx| {
                    copy_track_details_tsv(s, &ids_details, cx);
                });
            }),
        );
    }

    primary = primary.separator();

    let other_worklists: Vec<_> = worklists
        .iter()
        .filter(|w| Some(w.id) != active_worklist_id)
        .cloned()
        .collect();

    {
        let mut add_submenu = MonoSubmenu::new(t(locale, "library.contextMenu.copyToWorklist"))
            .icon(IconName::ListPlus)
            .min_w(px(SUBMENU_WIDTH_PX))
            .max_h(px(SUBMENU_MAX_H_PX));

        if other_worklists.is_empty() {
            add_submenu = add_submenu.item(
                MonoPopupMenuItem::new(
                    "ctx-add-worklist-empty",
                    t(locale, "library.contextMenu.noOtherWorklists"),
                    theme,
                )
                .disabled(true),
            );
        } else {
            for wl in &other_worklists {
                let wl_id = wl.id;
                let wl_name = wl.name.clone();
                let toast = t_args(
                    locale,
                    "library.contextMenu.copiedToWorklist",
                    &[("name", wl_name.as_str())],
                );
                let s_add = state.clone();
                let ids_add = target_ids.clone();
                add_submenu = add_submenu.item(
                    MonoPopupMenuItem::new(format!("ctx-add-worklist-{wl_id}"), wl_name, theme)
                        .on_click(move |_, _, cx| {
                            s_add.update(cx, |s, cx| {
                                s.add_tracks_to_worklist_with_toast(
                                    wl_id,
                                    ids_add.clone(),
                                    Some(toast.clone()),
                                    cx,
                                );
                            });
                        }),
                );
            }
        }
        let s_new = state.clone();
        let ids_new = target_ids.clone();
        add_submenu = add_submenu.separator().item(
            MonoPopupMenuItem::new(
                "ctx-add-wl-new",
                t(locale, "shell.worklists.action.newList"),
                theme,
            )
            .icon(IconName::Plus)
            .on_click(move |_, _, cx| {
                s_new.update(cx, |s, cx| {
                    s.add_tracks_to_new_worklist(ids_new.clone(), false, cx);
                });
            }),
        );
        primary = primary.submenu(add_submenu);
    }

    if let Some(from_id) = active_worklist_id {
        let mut move_submenu = MonoSubmenu::new(t(locale, "library.contextMenu.moveToWorklist"))
            .icon(IconName::ArrowRight)
            .min_w(px(SUBMENU_WIDTH_PX))
            .max_h(px(SUBMENU_MAX_H_PX));

        if other_worklists.is_empty() {
            move_submenu = move_submenu.item(
                MonoPopupMenuItem::new(
                    "ctx-move-worklist-empty",
                    t(locale, "library.contextMenu.noOtherWorklists"),
                    theme,
                )
                .disabled(true),
            );
        } else {
            for wl in &other_worklists {
                let to_id = wl.id;
                let wl_name = wl.name.clone();
                let toast = t_args(
                    locale,
                    "library.contextMenu.movedToWorklist",
                    &[("name", wl_name.as_str())],
                );
                let s_mv = state.clone();
                let ids_mv = target_ids.clone();
                move_submenu = move_submenu.item(
                    MonoPopupMenuItem::new(format!("ctx-move-worklist-{to_id}"), wl_name, theme)
                        .on_click(move |_, _, cx| {
                            s_mv.update(cx, |s, cx| {
                                s.move_tracks_between_worklists_with_toast(
                                    from_id,
                                    to_id,
                                    ids_mv.clone(),
                                    Some(toast.clone()),
                                    cx,
                                );
                            });
                        }),
                );
            }
        }
        primary = primary.submenu(move_submenu);
    }

    if can_undo_pl || can_redo_pl {
        primary = primary.separator();
        if can_undo_pl {
            let s_undo = state.clone();
            primary = primary.item(
                MonoPopupMenuItem::new("ctx-row-undo-playlist", copy.undo, theme)
                    .icon(IconName::Undo2)
                    .on_click(move |_, _, cx| {
                        s_undo.update(cx, LibraryState::undo_playlist);
                    }),
            );
        }
        if can_redo_pl {
            let s_redo = state.clone();
            primary = primary.item(
                MonoPopupMenuItem::new("ctx-row-redo-playlist", copy.redo, theme)
                    .icon(IconName::Redo2)
                    .on_click(move |_, _, cx| {
                        s_redo.update(cx, LibraryState::redo_playlist);
                    }),
            );
        }
    }

    primary = primary.separator();

    if active_worklist_id.is_some() {
        let s_rem = state.clone();
        let ids_rem = target_ids.clone();
        let rem_label = if target_ids.len() > 1 {
            format!(
                "{} ({})",
                t(locale, "library.contextMenu.removeFromWorklist"),
                target_ids.len()
            )
        } else {
            t(locale, "library.contextMenu.removeFromWorklist").to_owned()
        };
        primary = primary.item(
            MonoPopupMenuItem::new("ctx-row-remove-worklist", rem_label, theme)
                .icon(IconName::Trash)
                .destructive(true)
                .on_click(move |_, _, cx| {
                    s_rem.update(cx, |s, cx| {
                        s.remove_tracks_from_active_worklist(ids_rem.clone(), cx);
                    });
                }),
        );
    }

    let s_undo_edit = state;
    primary = primary.item(
        MonoPopupMenuItem::new("ctx-undo-edit", copy.undo_tag_edit, theme)
            .icon(IconName::Undo2)
            .disabled(!undo_edit_enabled)
            .on_click(move |_, _, cx| {
                s_undo_edit.update(cx, LibraryState::undo_last_edit_batch);
            }),
    );

    Some(primary.into_any_element())
}

pub(super) fn render_canvas_context_menu(
    view: &TrackTableView,
    cx: &mut Context<TrackTableView>,
) -> Option<AnyElement> {
    let menu = view.canvas_menu.as_ref()?.clone();
    let host = view.host.clone();
    let theme = host.services().theme(cx);
    let locale = host.services().locale(cx);
    let copy = menu_copy(locale);
    let state = view.state.clone();
    let view_entity = cx.entity().clone();

    let (active_worklist_id, has_clipboard, can_undo_pl, can_redo_pl, has_rows) = {
        let s = state.read(cx);
        (
            s.active_worklist_id(),
            s.track_clipboard().is_some(),
            s.can_undo_playlist(),
            s.can_redo_playlist(),
            !s.track_row_ids().is_empty(),
        )
    };

    let mut surface = MonoMenu::new("library-canvas-menu-surface", theme)
        .context_popup("library-canvas-context-menu", menu.position)
        .anchor(Anchor::TopLeft)
        .session(menu.session)
        .w(px(MENU_WIDTH_PX))
        .on_dismiss(move |_, cx| {
            view_entity.update(cx, TrackTableView::dismiss_canvas_menu);
        });

    let s_new = state.clone();
    surface = surface.item(
        MonoPopupMenuItem::new(
            "ctx-canvas-new-worklist",
            t(locale, "shell.worklists.action.newList"),
            theme,
        )
        .icon(IconName::Plus)
        .on_click(move |_, _, cx| {
            s_new.update(cx, |s, cx| s.create_worklist(None, None, cx));
        }),
    );

    let s_paste = state.clone();
    surface = surface.item(
        MonoPopupMenuItem::new(
            "ctx-canvas-paste",
            t(locale, "library.contextMenu.pasteTracks"),
            theme,
        )
        .icon(IconName::ClipboardPaste)
        .disabled(!has_clipboard || active_worklist_id.is_none())
        .on_click(move |_, _, cx| {
            s_paste.update(cx, |s, cx| s.paste_tracks_after(None, cx));
        }),
    );

    let s_all = state.clone();
    surface = surface.item(
        MonoPopupMenuItem::new("ctx-canvas-select-all", copy.select_all, theme)
            .disabled(!has_rows)
            .on_click(move |_, _, cx| {
                s_all.update(cx, LibraryState::select_all);
            }),
    );

    if can_undo_pl || can_redo_pl {
        surface = surface.separator();
        if can_undo_pl {
            let s_undo = state.clone();
            surface = surface.item(
                MonoPopupMenuItem::new("ctx-canvas-undo-playlist", copy.undo, theme)
                    .icon(IconName::Undo2)
                    .on_click(move |_, _, cx| {
                        s_undo.update(cx, LibraryState::undo_playlist);
                    }),
            );
        }
        if can_redo_pl {
            let s_redo = state;
            surface = surface.item(
                MonoPopupMenuItem::new("ctx-canvas-redo-playlist", copy.redo, theme)
                    .icon(IconName::Redo2)
                    .on_click(move |_, _, cx| {
                        s_redo.update(cx, LibraryState::redo_playlist);
                    }),
            );
        }
    }

    Some(surface.into_any_element())
}
