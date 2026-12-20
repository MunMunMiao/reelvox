use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::LogicalStyledExt;
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, Context, ElementId, Entity, FocusHandle, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Point, Render, ScrollHandle, SharedString, Styled, Subscription,
    Window, div, px,
};
use rv_components::tabs::HorizontalTabStripState;
use rv_components::{
    AlertBanner, AlertTone, ConfirmDialog, ControlSize, FieldLabel, FieldRow, HorizontalTabStrip,
    InputEvent, InputState, ModalDialog, ModalFooter, ModalHeader, MonoButton, MonoButtonVariant,
    MonoCheckbox, MonoDropdownSelect, MonoInput, MonoMenu, MonoPopupMenuItem, MonoSegmentedTab,
    MonoSegmentedTabs, SelectOption, SettingsCard, SurfaceCard, strip_tab_with_folder,
    tab_strip_bar,
};
use rv_core::{ALL_COLUMN_IDS, WorklistMode, WorklistSummary};
use rv_i18n::{column_label, t, t_args};
use rv_plugin_api::PluginHost;
use rv_plugin_api::pane::observed_text;
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::state::{LibraryState, WorklistDraft};
use crate::worklist_overflow::render_worklist_overflow_button;

const RENAME_INPUT_WIDTH_PX: f32 = 128.;
const ACTIONS_MENU_WIDTH_PX: f32 = 224.;
const ACTIONS_MENU_FALLBACK_X_PX: f32 = 16.;
const ACTIONS_MENU_FALLBACK_Y_PX: f32 = 34.;
const POPUP_GAP_PX: f32 = 4.;
const COLUMN_MODAL_WIDTH_PX: f32 = 460.;
const COLUMN_MODAL_MAX_H_PX: f32 = 420.;
const COLUMN_MODAL_CHECK_WIDTH_PX: f32 = 188.;

/// Payload carried when dragging one or more track rows onto a worklist tab.
#[derive(Debug, Clone)]
pub struct TrackDragPayload {
    pub track_ids: Vec<i64>,
    pub source_worklist_id: Option<i64>,
}

/// Payload carried when dragging a worklist tab to reorder it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorklistTabDragPayload {
    pub worklist_id: i64,
}

/// Horizontal 34px worklist tab strip mounted directly above the track table.
///
/// Follows the v2 header/tab-strip contract:
/// - Zero trailing `+` add-playlist button and zero block-level gear popover.
/// - `WatchedFolder` tabs show a leading `12px` folder icon via [`strip_tab_with_folder`];
///   `Custom` tabs display text only.
/// - Right-clicking any tab or empty strip space opens `WorklistActionsMenu`.
pub struct WorklistTabsBar {
    state: Entity<LibraryState>,
    host: PluginHost,
    strip: HorizontalTabStripState,
    focus: FocusHandle,
    tab_focus: HashMap<i64, FocusHandle>,
    draft_input: Option<(i64, Entity<InputState>)>,
    render_count_for_test: usize,
    _draft_sub: Option<Subscription>,
    _state_sub: Subscription,
}

rv_core::impl_debug_non_exhaustive!(WorklistTabsBar);

impl WorklistTabsBar {
    pub fn new(state: Entity<LibraryState>, host: PluginHost, cx: &mut Context<Self>) -> Self {
        let state_sub = cx.observe(&state, |_, _, cx| {
            cx.notify();
        });
        Self {
            state,
            host,
            strip: HorizontalTabStripState::default(),
            focus: cx.focus_handle(),
            tab_focus: HashMap::new(),
            draft_input: None,
            render_count_for_test: 0,
            _draft_sub: None,
            _state_sub: state_sub,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn render_count_for_test(&self) -> usize {
        self.render_count_for_test
    }

    pub fn scroll_handle(&self) -> &ScrollHandle {
        self.strip.scroll_handle()
    }

    fn sync_draft_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.state.read(cx).worklist_draft().cloned();
        let wanted = draft.as_ref().map(|WorklistDraft::Rename { id, .. }| *id);
        let current = self.draft_input.as_ref().map(|(id, _)| *id);
        if wanted != current {
            self.draft_input = None;
            self._draft_sub = None;
            if let Some(WorklistDraft::Rename { id, name }) = draft {
                let input = cx.new(|cx| {
                    let mut state = InputState::new(window, cx);
                    state.set_value(name, window, cx);
                    state.focus(window, cx);
                    state.select_all(window, cx);
                    state
                });
                let state_entity = self.state.clone();
                let sub = cx.subscribe(&input, move |_, input, event, cx| match event {
                    InputEvent::Change => {
                        let value = input.read(cx).value().to_string();
                        state_entity.update(cx, |s, cx| s.update_worklist_draft_name(value, cx));
                    }
                    InputEvent::PressEnter { .. } => {
                        state_entity.update(cx, LibraryState::commit_worklist_draft);
                    }
                    InputEvent::Blur | InputEvent::Focus => {}
                });
                self._draft_sub = Some(sub);
                self.draft_input = Some((id, input));
            }
        }
    }

    fn focus_for_tab(&mut self, id: i64, cx: &mut Context<Self>) -> FocusHandle {
        self.tab_focus
            .entry(id)
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    fn move_worklist_tab_focus(
        &mut self,
        current_id: i64,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let worklists = self.state.read(cx).worklists().to_vec();
        if worklists.is_empty() {
            return;
        }
        let Some(pos) = worklists.iter().position(|w| w.id == current_id) else {
            return;
        };
        let next_pos =
            (pos as isize + delta).clamp(0, worklists.len().saturating_sub(1) as isize) as usize;
        let next_id = worklists[next_pos].id;
        let handle = self.focus_for_tab(next_id, cx);
        window.focus(&handle, cx);
    }

    fn worklist_display_name(worklist: &WorklistSummary) -> SharedString {
        worklist.name.clone().into()
    }

    fn render_worklist_tab(
        &mut self,
        worklist: &WorklistSummary,
        index: usize,
        is_active: bool,
        is_rtl: bool,
        locale: rv_core::Locale,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = worklist.id;
        if let Some((draft_id, input)) = &self.draft_input
            && *draft_id == id
        {
            let rename_valid = !input.read(cx).value().trim().is_empty();
            let rename_label = t(locale, "shell.worklists.renameLabel");
            let confirm_label = t(locale, "shell.confirm");
            let cancel_label = t(locale, "shell.worklists.clearCancel");
            let state_cancel_key = self.state.clone();
            let state_confirm = self.state.clone();
            let state_cancel_btn = self.state.clone();
            let confirm_btn = MonoButton::icon_only(
                SharedString::from(format!("worklist-draft-confirm-{id}")),
                IconName::Check,
                confirm_label,
            )
            .variant(MonoButtonVariant::Ghost)
            .size(ControlSize::Compact)
            .build(theme, cx)
            .disabled(!rename_valid)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                state_confirm.update(cx, LibraryState::commit_worklist_draft);
            });
            let cancel_btn = MonoButton::icon_only(
                SharedString::from(format!("worklist-draft-cancel-{id}")),
                IconName::X,
                cancel_label,
            )
            .variant(MonoButtonVariant::Ghost)
            .size(ControlSize::Compact)
            .build(theme, cx)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                state_cancel_btn.update(cx, LibraryState::cancel_worklist_draft);
            });

            return div()
                .id(ElementId::Name(format!("worklist-rename-wrap-{id}").into()))
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_4)
                .px(metrics::SPACE_4)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "escape" {
                        state_cancel_key.update(cx, LibraryState::cancel_worklist_draft);
                        cx.stop_propagation();
                    }
                })
                .child(
                    MonoInput::new(input, *theme)
                        .size(ControlSize::Compact)
                        .id(SharedString::from(format!("worklist-rename-{id}")))
                        .aria_label(rename_label)
                        .cleanable(false)
                        .w(px(RENAME_INPUT_WIDTH_PX)),
                )
                .child(confirm_btn)
                .child(cancel_btn)
                .into_any_element();
        }

        let label = Self::worklist_display_name(worklist);
        let focus_handle = self.focus_for_tab(id, cx);
        let is_drop_target = self.state.read(cx).drop_target_worklist_id() == Some(id);
        let is_watched =
            worklist.kind == WorklistMode::WatchedFolder || worklist.is_watched_folder();
        let state_click = self.state.clone();
        let state_right = self.state.clone();
        let state_dbl = self.state.clone();
        let state_drop_track = self.state.clone();
        let state_drop_tab = self.state.clone();
        let state_drag_hover = self.state.clone();

        let view_for_keys = cx.entity().clone();
        let state_for_keys = self.state.clone();
        let worklists_snapshot = self.state.read(cx).worklists().to_vec();
        let current_idx = index;

        let tab_id: SharedString = format!("worklist-tab-{id}").into();
        let ghost_name = label.clone();
        let ghost_theme = *theme;

        strip_tab_with_folder(
            tab_id,
            label.clone(),
            is_active,
            is_watched,
            Some(&focus_handle),
            theme,
            cx,
        )
        .px(metrics::SPACE_8)
        .when(is_drop_target, |d| d.border_color(theme.focus))
        .child(div().truncate().child(label))
        .on_click(move |ev, _, cx| {
            state_click.update(cx, |s, cx| s.select_worklist(id, cx));
            if ev.click_count() >= 2 {
                state_dbl.update(cx, |s, cx| s.start_rename_worklist(id, cx));
            }
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
            let anchor = Point {
                x: ev.position.x,
                y: ev.position.y + px(POPUP_GAP_PX),
            };
            state_right.update(cx, |s, cx| {
                s.open_worklist_actions_menu(Some(id), Some(anchor), true, cx);
            });
            cx.stop_propagation();
        })
        .on_key_down(move |ev: &KeyDownEvent, window, cx| {
            let mods = ev.keystroke.modifiers;
            if mods.secondary(cx) {
                return;
            }
            let key = ev.keystroke.key.as_str();
            if key == "f10" && mods.shift {
                let anchor = Point {
                    x: px(ACTIONS_MENU_FALLBACK_X_PX),
                    y: px(ACTIONS_MENU_FALLBACK_Y_PX),
                };
                state_for_keys.update(cx, |s, cx| {
                    s.open_worklist_actions_menu(Some(id), Some(anchor), true, cx);
                });
                cx.stop_propagation();
                return;
            }
            if mods.alt && !mods.shift && matches!(key, "left" | "right") {
                let delta = if (key == "right") != is_rtl { 1 } else { -1 };
                state_for_keys.update(cx, |s, cx| {
                    let mut ids: Vec<i64> = s.worklists().iter().map(|w| w.id).collect();
                    if let Some(from) = ids.iter().position(|w| *w == id)
                        && let Some(to) =
                            from.checked_add_signed(delta).filter(|to| *to < ids.len())
                    {
                        ids.swap(from, to);
                        s.reorder_worklists(ids, cx);
                    }
                });
                cx.stop_propagation();
                return;
            }
            let delta: isize = match key {
                "left" => {
                    if is_rtl {
                        1
                    } else {
                        -1
                    }
                }
                "right" => {
                    if is_rtl {
                        -1
                    } else {
                        1
                    }
                }
                "home" => -(current_idx as isize),
                "end" => worklists_snapshot.len() as isize,
                "enter" | "space" => {
                    state_for_keys.update(cx, |s, cx| s.select_worklist(id, cx));
                    cx.stop_propagation();
                    return;
                }
                "f2" => {
                    state_for_keys.update(cx, |s, cx| s.start_rename_worklist(id, cx));
                    cx.stop_propagation();
                    return;
                }
                _ => return,
            };
            view_for_keys.update(cx, |this, cx| {
                this.move_worklist_tab_focus(id, delta, window, cx);
            });
            cx.stop_propagation();
        })
        .on_drag(
            WorklistTabDragPayload { worklist_id: id },
            move |_, _, _, cx| {
                cx.new(|_| WorklistDragGhost {
                    name: ghost_name.clone(),
                    theme: ghost_theme,
                })
            },
        )
        .drag_over::<TrackDragPayload>(move |style, _, _, cx| {
            state_drag_hover.update(cx, |s, cx| s.set_drop_target_worklist(Some(id), cx));
            style
        })
        .on_drop::<TrackDragPayload>(move |payload, window, cx| {
            let alt = window.modifiers().alt;
            let track_ids = payload.track_ids.clone();
            let from_id = payload.source_worklist_id;
            state_drop_track.update(cx, |s, cx| {
                s.set_drop_target_worklist(None, cx);
                if s.is_worklist_watched(id) {
                    s.push_watched_locked_toast(cx);
                    return;
                }
                let target_name = s
                    .worklists()
                    .iter()
                    .find(|w| w.id == id)
                    .map(|w| w.name.as_str())
                    .unwrap_or("");
                let copied = t_args(
                    locale,
                    "library.contextMenu.copiedToWorklist",
                    &[("name", target_name)],
                );
                let moved = t_args(
                    locale,
                    "library.contextMenu.movedToWorklist",
                    &[("name", target_name)],
                );
                if alt || from_id.is_some_and(|from| s.is_worklist_watched(from)) {
                    s.add_tracks_to_worklist_with_toast(id, track_ids, Some(copied), cx);
                    return;
                }
                if from_id == Some(id) {
                    return;
                }
                if let Some(from) = from_id {
                    s.move_tracks_between_worklists_with_toast(
                        from,
                        id,
                        track_ids,
                        Some(moved),
                        cx,
                    );
                } else {
                    s.add_tracks_to_worklist_with_toast(id, track_ids, Some(copied), cx);
                }
            });
        })
        .on_drop::<WorklistTabDragPayload>(move |payload, _, cx| {
            let dragged_id = payload.worklist_id;
            if dragged_id == id {
                return;
            }
            state_drop_tab.update(cx, |s, cx| {
                let mut ids: Vec<i64> = s.worklists().iter().map(|w| w.id).collect();
                let Some(from_idx) = ids.iter().position(|w| *w == dragged_id) else {
                    return;
                };
                let Some(to_idx) = ids.iter().position(|w| *w == id) else {
                    return;
                };
                let item = ids.remove(from_idx);
                ids.insert(to_idx, item);
                s.reorder_worklists(ids, cx);
            });
        })
        .into_any_element()
    }
}

struct WorklistDragGhost {
    name: SharedString,
    theme: MonoTheme,
}

impl Render for WorklistDragGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        SurfaceCard::drag_ghost(self.theme)
            .id("library-worklist-drag-ghost")
            .px(metrics::SPACE_10)
            .py(metrics::SPACE_4)
            .flex_row_dir(cx)
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(self.theme.fg)
            .child(self.name.clone())
    }
}

impl Render for WorklistTabsBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_count_for_test = self.render_count_for_test.saturating_add(1);
        self.sync_draft_input(window, cx);
        let theme = self.host.services().theme(cx);
        let locale = self.host.services().locale(cx);
        let is_rtl = self.host.services().is_rtl(cx);
        let (worklists, active_id, worklist_error) = {
            let s = self.state.read(cx);
            (
                s.worklists().to_vec(),
                s.active_worklist_id(),
                s.worklist_error().map(str::to_owned),
            )
        };

        let mut tabs: Vec<AnyElement> = Vec::with_capacity(worklists.len());
        for (idx, worklist) in worklists.iter().enumerate() {
            let is_active = Some(worklist.id) == active_id;
            tabs.push(
                self.render_worklist_tab(worklist, idx, is_active, is_rtl, locale, &theme, cx),
            );
        }

        let tabs_label = t(locale, "shell.tabs.label");
        let state_bg_menu = self.state.clone();
        let strip = HorizontalTabStrip::new(
            "worklist-tab-strip",
            Some(tabs_label.into()),
            self.strip.clone(),
            theme,
        )
        .on_background_right_click(move |ev, _, cx| {
            let anchor = Point {
                x: ev.position.x,
                y: ev.position.y + px(POPUP_GAP_PX),
            };
            state_bg_menu.update(cx, |s, cx| {
                s.open_worklist_actions_menu(None, Some(anchor), true, cx);
            });
        })
        .children(tabs);

        let overflow_btn =
            render_worklist_overflow_button(&self.state, &self.host, locale, theme, cx);

        let state_bar_clear = self.state.clone();
        let mut bar = tab_strip_bar("worklist-tabs-bar", &theme, cx)
            .track_focus(&self.focus)
            .px(metrics::SPACE_6)
            .gap(metrics::SPACE_4)
            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                if ev.modifiers.shift
                    || ev.modifiers.secondary(cx)
                    || rv_components::has_active_popup(window, cx)
                    || rv_components::has_active_modal(window, cx)
                {
                    return;
                }
                state_bar_clear.update(cx, |s, cx| {
                    if s.worklist_actions_menu().is_none() && !s.selected_track_ids().is_empty() {
                        s.clear_selection(cx);
                    }
                });
                cx.stop_propagation();
            })
            .child(strip);

        if let Some(error) = worklist_error {
            let state_dismiss = self.state.clone();
            bar = bar.child(
                AlertBanner::new("worklist-error-banner", AlertTone::Err, "", error, theme)
                    .inline()
                    .dismissible(
                        "worklist-error-dismiss",
                        t(locale, "shell.close"),
                        move |_, _, cx| {
                            state_dismiss.update(cx, LibraryState::clear_worklist_error);
                        },
                    ),
            );
        }

        bar.child(overflow_btn)
    }
}

/// Overlay popup menu for creating, binding watched folders, renaming, configuring columns, or deleting a worklist.
#[derive(Debug)]
pub(crate) struct WorklistActionsMenu;

impl WorklistActionsMenu {
    pub(crate) fn render(
        state: &Entity<LibraryState>,
        host: &PluginHost,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let menu = state.read(cx).worklist_actions_menu()?.clone();
        let theme = host.services().theme(cx);
        let locale = host.services().locale(cx);
        let anchor = menu.anchor.unwrap_or_else(|| Point {
            x: px(ACTIONS_MENU_FALLBACK_X_PX),
            y: px(ACTIONS_MENU_FALLBACK_Y_PX),
        });

        let (target_worklist, target_idx, total_worklists) = {
            let s = state.read(cx);
            let worklists = s.worklists();
            let found = if menu.empty {
                None
            } else {
                menu.worklist_id.and_then(|id| {
                    worklists
                        .iter()
                        .position(|w| w.id == id)
                        .map(|idx| (worklists[idx].clone(), idx))
                })
            };
            (
                found.as_ref().map(|(w, _)| w.clone()),
                found.map(|(_, idx)| idx),
                worklists.len(),
            )
        };
        if !menu.empty && target_worklist.is_none() {
            return None;
        }

        let target_id = target_worklist.as_ref().map(|w| w.id);
        let insert_idx = target_idx.map(|idx| (idx + 1) as i64);
        let is_watched = target_worklist
            .as_ref()
            .is_some_and(|w| w.kind == WorklistMode::WatchedFolder || w.is_watched_folder());
        let only = total_worklists <= 1;

        let state_dismiss = state.clone();
        let mut surface = MonoMenu::new("worklist-actions-surface", theme)
            .context_popup("worklist-actions-menu", anchor)
            .anchor(Anchor::TopLeft)
            .session(menu.session)
            .auto_focus(menu.focus_first)
            .w(px(ACTIONS_MENU_WIDTH_PX))
            .on_dismiss(move |_, cx| {
                state_dismiss.update(cx, LibraryState::close_worklist_actions_menu);
            });

        let state_new = state.clone();
        let state_new_watched = state.clone();
        let host_new_watched = host.clone();
        surface = surface
            .item(
                MonoPopupMenuItem::new(
                    "menu-worklist-new",
                    t(locale, "library.worklist.newCustom"),
                    theme,
                )
                .icon(IconName::Plus)
                .on_click(move |_, _, cx| {
                    state_new.update(cx, |s, cx| s.create_worklist(None, insert_idx, cx));
                }),
            )
            .item(
                MonoPopupMenuItem::new(
                    "menu-worklist-new-watched",
                    t(locale, "library.worklist.newWatched"),
                    theme,
                )
                .icon(IconName::FolderOpen)
                .on_click(move |_, _, cx| {
                    state_new_watched.update(cx, LibraryState::close_worklist_actions_menu);
                    host_new_watched.services().open_watched_folder_dialog(cx);
                }),
            );

        if is_watched && let Some(wid) = target_id {
            let state_refresh = state.clone();
            surface = surface.item(
                MonoPopupMenuItem::new(
                    "menu-worklist-refresh-watched",
                    t(locale, "library.watched.refreshNow"),
                    theme,
                )
                .icon(IconName::RefreshCw)
                .on_click(move |_, _, cx| {
                    state_refresh.update(cx, |s, cx| s.refresh_watched_folder(wid, cx));
                }),
            );
        }

        let state_rename = state.clone();
        let state_columns = state.clone();
        let host_columns = host.clone();
        surface = surface
            .separator()
            .item(
                MonoPopupMenuItem::new(
                    "menu-worklist-rename",
                    t(locale, "library.worklist.rename"),
                    theme,
                )
                .icon(IconName::Pencil)
                .disabled(target_id.is_none())
                .on_click(move |_, _, cx| {
                    if let Some(wid) = target_id {
                        state_rename.update(cx, |s, cx| s.start_rename_worklist(wid, cx));
                    }
                }),
            )
            .item(
                MonoPopupMenuItem::new(
                    "menu-worklist-columns",
                    t(locale, "library.worklist.columnSettings"),
                    theme,
                )
                .icon(IconName::Columns3)
                .on_click(move |_, _, cx| {
                    if let Some(wid) = target_id {
                        state_columns.update(cx, |s, cx| s.open_column_settings_dialog(wid, cx));
                    } else {
                        state_columns.update(cx, LibraryState::close_worklist_actions_menu);
                        host_columns.services().open_settings_page(
                            crate::ID,
                            crate::SETTINGS_PAGE_PRESETS,
                            cx,
                        );
                    }
                }),
            )
            .separator();

        let state_delete = state.clone();
        let delete_disabled = target_id.is_none() || only;
        let mut del_row = MonoPopupMenuItem::new(
            "menu-worklist-delete",
            t(locale, "library.worklist.delete"),
            theme,
        )
        .icon(IconName::Trash)
        .destructive(true)
        .disabled(delete_disabled)
        .on_click(move |_, _, cx| {
            if let Some(wid) = target_id {
                state_delete.update(cx, |s, cx| s.delete_worklist(wid, cx));
            }
        });
        if only && target_id.is_some() {
            del_row = del_row.aria_label(format!(
                "{} — {}",
                t(locale, "library.worklist.delete"),
                t(locale, "shell.worklists.lastListDisabled")
            ));
        }
        surface = surface.item(del_row);

        Some(surface.into_any_element())
    }
}

/// Per-worklist column display dialog opened from `列表列显示设置…`.
#[derive(Debug)]
pub(crate) struct WorklistColumnSettingsDialog;

impl WorklistColumnSettingsDialog {
    pub(crate) fn render(
        state: &Entity<LibraryState>,
        host: &PluginHost,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let worklist_id = state.read(cx).column_settings_worklist_id()?;
        let (worklist_name, presets, selected_preset_id, visible_cols, auto_size) = {
            let s = state.read(cx);
            let worklist = s.worklists().iter().find(|w| w.id == worklist_id)?;
            (
                worklist.name.clone(),
                s.column_presets().to_vec(),
                s.active_worklist_preset_id(),
                s.library_columns().to_vec(),
                s.auto_size_columns(),
            )
        };

        let theme = host.services().theme(cx);
        let locale = host.services().locale(cx);
        let title = t_args(
            locale,
            "library.worklist.columnModalTitle",
            &[("name", worklist_name.as_str())],
        );

        let current_preset_label = selected_preset_id
            .and_then(|pid| presets.iter().find(|p| p.id == pid))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| t(locale, "library.worklist.customOverride").to_owned());

        let preset_options: Vec<_> = presets
            .iter()
            .map(|preset| {
                SelectOption::new(
                    format!("worklist-col-modal-preset-{}", preset.id),
                    preset.name.clone(),
                    preset.id,
                    Some(preset.id) == selected_preset_id,
                )
            })
            .collect();

        let state_preset = state.clone();
        let preset_picker = MonoDropdownSelect::new(
            "worklist-col-modal-preset-trigger",
            current_preset_label,
            preset_options,
            theme,
        )
        .icon(IconName::Columns3)
        .on_select(move |preset_id, _, cx| {
            state_preset.update(cx, |s, cx| s.select_worklist_column_preset(preset_id, cx));
        });

        let state_width = state.clone();
        let width_tabs = MonoSegmentedTabs::new("worklist-col-modal-width-mode", theme)
            .size(ControlSize::Compact)
            .selected_index(usize::from(!auto_size))
            .tabs(vec![
                MonoSegmentedTab::new(t(locale, "library.presets.widthAdaptive")),
                MonoSegmentedTab::new(t(locale, "library.presets.widthFixed")),
            ])
            .on_select(move |index, _, cx| {
                state_width.update(cx, |s, cx| s.set_auto_size_columns(index == 0, cx));
            });

        let last_column = visible_cols.len() <= 1;
        let mut checkboxes = div()
            .id("worklist-col-modal-checklist")
            .w_full()
            .flex()
            .flex_wrap()
            .gap(metrics::SPACE_8);
        for &col in &ALL_COLUMN_IDS {
            let shown = visible_cols.contains(&col);
            let disabled = shown && last_column;
            let col_text = column_label(locale, col).to_owned();
            let state_toggle = state.clone();
            checkboxes = checkboxes.child(
                div().w(px(COLUMN_MODAL_CHECK_WIDTH_PX)).child(
                    MonoCheckbox::new(SharedString::from(format!(
                        "worklist-col-modal-chk-{}",
                        col.as_str()
                    )))
                    .small()
                    .checked(shown)
                    .disabled(disabled)
                    .accessibility_label(col_text.clone())
                    .child(observed_text(col_text))
                    .on_change(move |_, _, cx| {
                        state_toggle.update(cx, |s, cx| s.toggle_column(col, cx));
                    }),
                ),
            );
        }

        let state_close_hdr = state.clone();
        let state_close_backdrop = state.clone();
        let state_close_btn = state.clone();
        let state_manage = state.clone();
        let host_manage = host.clone();

        let header = ModalHeader::new(title, theme).close_button(
            "worklist-col-modal-close-x",
            t(locale, "shell.close"),
            move |_, cx| {
                state_close_hdr.update(cx, LibraryState::close_column_settings_dialog);
            },
        );

        let body = div()
            .id("worklist-col-modal-body")
            .max_h(px(COLUMN_MODAL_MAX_H_PX))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(
                SettingsCard::new("worklist-col-modal-settings", theme)
                    .flush_margin()
                    .field_row(
                        FieldRow::new(
                            "worklist-col-modal-preset-row",
                            t(locale, "library.worklist.followPreset"),
                            theme,
                        )
                        .control(preset_picker),
                    )
                    .field_row(
                        FieldRow::new(
                            "worklist-col-modal-width-row",
                            t(locale, "library.settings.widthMode"),
                            theme,
                        )
                        .control(width_tabs),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_8)
                    .child(FieldLabel::new(
                        t(locale, "library.presets.availableColumns"),
                        theme,
                    ))
                    .child(
                        SurfaceCard::subtle(theme)
                            .p(metrics::SPACE_12)
                            .child(checkboxes),
                    ),
            );

        let footer = ModalFooter::new()
            .justify_between()
            .child(
                MonoButton::new(
                    "worklist-col-modal-manage-presets",
                    t(locale, "library.worklist.managePresets"),
                )
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Default)
                .icon(IconName::SlidersHorizontal)
                .build(&theme, cx)
                .on_click(move |_, _, cx| {
                    state_manage.update(cx, LibraryState::close_column_settings_dialog);
                    host_manage.services().open_settings_page(
                        crate::ID,
                        crate::SETTINGS_PAGE_PRESETS,
                        cx,
                    );
                }),
            )
            .child(
                MonoButton::new("worklist-col-modal-done", t(locale, "shell.close"))
                    .variant(MonoButtonVariant::Primary)
                    .size(ControlSize::Default)
                    .build(&theme, cx)
                    .on_click(move |_, _, cx| {
                        state_close_btn.update(cx, LibraryState::close_column_settings_dialog);
                    }),
            );

        Some(
            ModalDialog::new("worklist-column-settings-dialog", theme)
                .open(true)
                .width(px(COLUMN_MODAL_WIDTH_PX))
                .header(header)
                .footer(footer)
                .on_close(move |_, cx| {
                    state_close_backdrop.update(cx, LibraryState::close_column_settings_dialog);
                })
                .child(body)
                .into_any_element(),
        )
    }
}

/// Modal confirmation dialog when clearing a worklist.
#[derive(Debug)]
pub(crate) struct ClearWorklistDialog;

impl ClearWorklistDialog {
    pub(crate) fn render(
        state: &Entity<LibraryState>,
        host: &PluginHost,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let id = state.read(cx).clear_confirm_worklist_id()?;
        let worklist = state
            .read(cx)
            .worklists()
            .iter()
            .find(|w| w.id == id)
            .cloned()?;

        let theme = host.services().theme(cx);
        let locale = host.services().locale(cx);
        let name = if worklist.name.trim().is_empty() {
            t(locale, "shell.worklists.defaultName").to_owned()
        } else {
            worklist.name
        };

        let title = t_args(
            locale,
            "shell.worklists.clearTitle",
            &[("name", name.as_str())],
        );
        let description = t(locale, "shell.worklists.clearBody").to_owned();
        let cancel_label = t(locale, "shell.worklists.clearCancel").to_owned();
        let confirm_label = t(locale, "shell.worklists.clearConfirm").to_owned();

        let state_confirm = state.clone();
        let state_cancel = state.clone();

        let dialog = ConfirmDialog {
            id: "worklist-clear-confirm-dialog",
            cancel_id: "worklist-clear-cancel",
            confirm_id: "worklist-clear-confirm",
            open: true,
            title,
            description,
            cancel_label,
            confirm_label,
            confirm_variant: MonoButtonVariant::Danger,
            theme,
            on_cancel: Rc::new(move |_, cx| {
                state_cancel.update(cx, LibraryState::cancel_clear_worklist);
            }),
            on_confirm: Rc::new(move |_, cx| {
                state_confirm.update(cx, |s, cx| s.confirm_clear_worklist(id, cx));
            }),
        };

        Some(dialog.into_any_element())
    }
}
