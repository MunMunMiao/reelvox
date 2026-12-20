use gpui_kit::assets::IconName;
use gpui_kit::{Anchor, AnyElement, Context, IntoElement, Pixels, Point, px};
use rv_components::{MonoMenu, MonoPopupMenuItem, MonoSubmenu, ToastTone};
use rv_core::{ColumnId, TrackClipboardMode, WorklistMode};
use rv_i18n::{column_label, menu_copy, reveal_in_file_manager_label, t, t_args};
use rv_plugin_api::{
    Invocation, MenuContext, MenuGroup, ResolvedTrackMenuAction, ResolvedTrackMenuItem,
};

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
        is_watched,
        platform,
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
            s.is_active_worklist_watched(),
            s.app().app_capabilities().platform,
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
    let action_item =
        |id: &'static str,
         label: String,
         icon: IconName,
         disabled: bool,
         on_click: Box<dyn Fn(&mut LibraryState, &mut Context<LibraryState>)>| {
            let s = state.clone();
            MonoPopupMenuItem::new(id, label, theme)
                .icon(icon)
                .disabled(disabled)
                .on_click(move |_, _, cx| s.update(cx, |state, cx| on_click(state, cx)))
        };

    // 1. Playback actions (Play/Pause, Play Next, Add to Queue)
    let ids_play_next = target_ids.clone();
    let ids_add_queue = target_ids.clone();
    primary = primary
        .item(
            MonoPopupMenuItem::new(
                "ctx-row-play",
                t(
                    locale,
                    if is_playing {
                        "library.contextMenu.pause"
                    } else {
                        "library.contextMenu.play"
                    },
                ),
                theme,
            )
            .icon(if is_playing {
                IconName::Pause
            } else {
                IconName::Play
            })
            .on_click(move |_, _, cx| play_or_toggle_track_by_id(s_play.read(cx), row_id)),
        )
        .item(action_item(
            "ctx-row-play-next",
            t(locale, "library.contextMenu.playNext").to_owned(),
            IconName::ListStart,
            false,
            Box::new(move |s, cx| s.play_next_tracks(ids_play_next.clone(), cx)),
        ))
        .item(action_item(
            "ctx-row-add-queue",
            t(locale, "library.contextMenu.addToQueue").to_owned(),
            IconName::ListPlus,
            false,
            Box::new(move |s, cx| s.append_tracks_to_queue(ids_add_queue.clone(), cx)),
        ));

    // 2. Plugin-contributed items aggregated via HostServices::track_menu_items
    let groups = [MenuGroup::Process, MenuGroup::View, MenuGroup::Edit];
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
                        .max_h(px(SUBMENU_MAX_H_PX));

                    for sub in subitems {
                        let host_run = host.clone();
                        let plugin_id = item.plugin_id;
                        let cmd = sub.command;
                        let arg = sub.arg.clone();
                        let ids_sub = target_ids.clone();
                        let is_disabled = cmd.is_empty();
                        submenu = submenu.item(
                            MonoPopupMenuItem::new(
                                format!("ctx-plugin-sub-{}-{}", item.plugin_id, sub.id),
                                sub.label.clone(),
                                theme,
                            )
                            .disabled(is_disabled)
                            .on_click(move |_, _, cx| {
                                if cmd.is_empty() {
                                    return;
                                }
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

    // 3. Reveal in file manager (single-track selection ONLY, 3-way platform label)
    let path_ready = !row_path.trim().is_empty();
    if target_ids.len() == 1 {
        let reveal_label = reveal_in_file_manager_label(locale, platform);
        primary = primary.item(action_item(
            "ctx-row-reveal",
            reveal_label.to_owned(),
            IconName::FolderOpen,
            !path_ready,
            Box::new(move |s, cx| s.reveal_track(row_id, cx)),
        ));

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

    // 4. Clipboard & copy actions (Cut/Paste omitted on WatchedFolder)
    {
        if !is_watched {
            let ids_cut = target_ids.clone();
            primary = primary.item(action_item(
                "ctx-row-cut",
                t(locale, "library.contextMenu.cutTracks").to_owned(),
                IconName::Scissors,
                active_worklist_id.is_none(),
                Box::new(move |s, cx| s.copy_tracks(ids_cut.clone(), TrackClipboardMode::Cut, cx)),
            ));
        }

        let ids_copy = target_ids.clone();
        primary = primary.item(action_item(
            "ctx-row-copy",
            t(locale, "library.contextMenu.copyTracks").to_owned(),
            IconName::Copy,
            false,
            Box::new(move |s, cx| s.copy_tracks(ids_copy.clone(), TrackClipboardMode::Copy, cx)),
        ));

        if !is_watched {
            primary = primary.item(action_item(
                "ctx-row-paste",
                t(locale, "library.contextMenu.pasteTracks").to_owned(),
                IconName::ClipboardPaste,
                !has_clipboard || active_worklist_id.is_none(),
                Box::new(move |s, cx| s.paste_tracks_after(Some(row_id), cx)),
            ));
        }

        if let Some(col) = menu.col {
            primary = primary.item(action_item(
                "ctx-row-copy-cell",
                format!("{} · {}", copy.copy, column_label(locale, col)),
                IconName::Copy,
                false,
                Box::new(move |s, cx| copy_track_cell(s, row_id, col, cx)),
            ));
        }

        let ids_details = target_ids.clone();
        primary = primary.item(action_item(
            "ctx-row-copy-tsv",
            t(locale, "library.contextMenu.copyTsv").to_owned(),
            IconName::Copy,
            false,
            Box::new(move |s, cx| copy_track_details_tsv(s, &ids_details, cx)),
        ));
    }

    primary = primary.separator();

    // 5. Playlist membership (excluding WatchedFolder targets; Remove hidden on WatchedFolder)
    let other_custom_worklists: Vec<_> = worklists
        .iter()
        .filter(|w| {
            Some(w.id) != active_worklist_id
                && w.kind != WorklistMode::WatchedFolder
                && !w.is_watched_folder()
        })
        .cloned()
        .collect();

    let worklist_submenu = |label_key: &str,
                            icon: IconName,
                            empty_id: &'static str,
                            item_prefix: &'static str,
                            toast_key: &'static str,
                            move_from: Option<i64>| {
        let mut sub = MonoSubmenu::new(t(locale, label_key))
            .icon(icon)
            .min_w(px(SUBMENU_WIDTH_PX))
            .max_h(px(SUBMENU_MAX_H_PX));
        if other_custom_worklists.is_empty() {
            sub = sub.item(
                MonoPopupMenuItem::new(
                    empty_id,
                    t(locale, "library.contextMenu.noOtherWorklists"),
                    theme,
                )
                .disabled(true),
            );
        } else {
            for wl in &other_custom_worklists {
                let target_id = wl.id;
                let toast = t_args(locale, toast_key, &[("name", wl.name.as_str())]);
                let s_op = state.clone();
                let ids_op = target_ids.clone();
                sub = sub.item(
                    MonoPopupMenuItem::new(
                        format!("{item_prefix}-{target_id}"),
                        wl.name.clone(),
                        theme,
                    )
                    .on_click(move |_, _, cx| {
                        s_op.update(cx, |s, cx| match move_from {
                            Some(from_id) => s.move_tracks_between_worklists_with_toast(
                                from_id,
                                target_id,
                                ids_op.clone(),
                                Some(toast.clone()),
                                cx,
                            ),
                            None => s.add_tracks_to_worklist_with_toast(
                                target_id,
                                ids_op.clone(),
                                Some(toast.clone()),
                                cx,
                            ),
                        });
                    }),
                );
            }
        }
        sub
    };

    let s_new = state.clone();
    let ids_new = target_ids.clone();
    let add_submenu = worklist_submenu(
        "library.contextMenu.addToOtherList",
        IconName::ListPlus,
        "ctx-add-worklist-empty",
        "ctx-add-worklist",
        "library.contextMenu.copiedToWorklist",
        None,
    )
    .separator()
    .item(
        MonoPopupMenuItem::new(
            "ctx-add-wl-new",
            t(locale, "library.worklist.newCustom"),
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

    if let Some(from_id) = active_worklist_id
        && !is_watched
    {
        primary = primary.submenu(worklist_submenu(
            "library.contextMenu.moveToWorklist",
            IconName::ArrowRight,
            "ctx-move-worklist-empty",
            "ctx-move-worklist",
            "library.contextMenu.movedToWorklist",
            Some(from_id),
        ));
    }

    if is_watched {
        primary = primary.item(action_item(
            "ctx-row-refresh-watched",
            t(locale, "library.watched.refreshNow").to_owned(),
            IconName::RefreshCw,
            false,
            Box::new(LibraryState::refresh_active_watched_folder),
        ));
    } else {
        primary = append_playlist_undo_redo(
            primary,
            &state,
            (can_undo_pl, "ctx-row-undo-playlist", copy.undo),
            (can_redo_pl, "ctx-row-redo-playlist", copy.redo),
            theme,
        );

        if active_worklist_id.is_some() {
            let ids_rem = target_ids.clone();
            let rem_label = if target_ids.len() > 1 {
                format!(
                    "{} ({})",
                    t(locale, "library.contextMenu.removeFromCurrentList"),
                    target_ids.len()
                )
            } else {
                t(locale, "library.contextMenu.removeFromCurrentList").to_owned()
            };
            primary = primary.separator().item(
                action_item(
                    "ctx-row-remove-worklist",
                    rem_label,
                    IconName::Trash,
                    false,
                    Box::new(move |s, cx| {
                        s.remove_tracks_from_active_worklist(ids_rem.clone(), cx);
                    }),
                )
                .destructive(true),
            );
        }
    }

    if undo_edit_enabled {
        primary = primary.separator().item(action_item(
            "ctx-undo-edit",
            copy.undo_tag_edit.to_owned(),
            IconName::Undo2,
            false,
            Box::new(LibraryState::undo_last_edit_batch),
        ));
    }

    Some(primary.into_any_element())
}

fn append_playlist_undo_redo(
    mut menu: MonoMenu,
    state: &gpui_kit::Entity<LibraryState>,
    (can_undo, undo_id, undo_label): (bool, &'static str, &'static str),
    (can_redo, redo_id, redo_label): (bool, &'static str, &'static str),
    theme: rv_ui_kit::theme::MonoTheme,
) -> MonoMenu {
    if can_undo || can_redo {
        menu = menu.separator();
        for (enabled, id, label, icon, action) in [
            (
                can_undo,
                undo_id,
                undo_label,
                IconName::Undo2,
                LibraryState::undo_playlist as fn(&mut LibraryState, &mut Context<LibraryState>),
            ),
            (
                can_redo,
                redo_id,
                redo_label,
                IconName::Redo2,
                LibraryState::redo_playlist as fn(&mut LibraryState, &mut Context<LibraryState>),
            ),
        ] {
            if enabled {
                let s = state.clone();
                menu = menu.item(
                    MonoPopupMenuItem::new(id, label, theme)
                        .icon(icon)
                        .on_click(move |_, _, cx| s.update(cx, action)),
                );
            }
        }
    }
    menu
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

    let (active_worklist_id, is_watched, has_clipboard, can_undo_pl, can_redo_pl, has_rows) = {
        let s = state.read(cx);
        (
            s.active_worklist_id(),
            s.is_active_worklist_watched(),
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
    let host_new_watched = host.clone();
    surface = surface
        .item(
            MonoPopupMenuItem::new(
                "ctx-canvas-new-worklist",
                t(locale, "library.worklist.newCustom"),
                theme,
            )
            .icon(IconName::Plus)
            .on_click(move |_, _, cx| {
                s_new.update(cx, |s, cx| s.create_worklist(None, None, cx));
            }),
        )
        .item(
            MonoPopupMenuItem::new(
                "ctx-canvas-new-watched",
                t(locale, "library.worklist.newWatched"),
                theme,
            )
            .icon(IconName::FolderOpen)
            .on_click(move |_, _, cx| {
                host_new_watched.services().open_watched_folder_dialog(cx);
            }),
        );

    if is_watched {
        let s_refresh = state.clone();
        surface = surface.item(
            MonoPopupMenuItem::new(
                "ctx-canvas-refresh-watched",
                t(locale, "library.watched.refreshNow"),
                theme,
            )
            .icon(IconName::RefreshCw)
            .on_click(move |_, _, cx| {
                s_refresh.update(cx, LibraryState::refresh_active_watched_folder);
            }),
        );
    } else {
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
    }

    let s_all = state.clone();
    surface = surface.item(
        MonoPopupMenuItem::new("ctx-canvas-select-all", copy.select_all, theme)
            .disabled(!has_rows)
            .on_click(move |_, _, cx| {
                s_all.update(cx, LibraryState::select_all);
            }),
    );

    if !is_watched {
        surface = append_playlist_undo_redo(
            surface,
            &state,
            (can_undo_pl, "ctx-canvas-undo-playlist", copy.undo),
            (can_redo_pl, "ctx-canvas-redo-playlist", copy.redo),
            theme,
        );
    }

    Some(surface.into_any_element())
}
