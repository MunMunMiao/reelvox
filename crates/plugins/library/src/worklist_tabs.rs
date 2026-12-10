use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::LogicalStyledExt;
use gpui_kit::component::Disableable;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, Context, ElementId, Entity, FocusHandle, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Point, Render, ScrollHandle, SharedString, Styled, Subscription,
    Window, div, px,
};
use rv_core::{ALL_COLUMN_IDS, CORE_COLUMN_IDS, ColumnId, OPTIONAL_COLUMN_IDS, WorklistSummary};
use rv_i18n::{column_label, t, t_args};
use rv_plugin_api::PluginHost;
use rv_ui_kit::components::tabs::HorizontalTabStripState;
use rv_ui_kit::components::{
    AlertBanner, AlertTone, BlockSettingsCheckItem, BlockSettingsPopover, BlockSettingsRow,
    BlockSettingsSection, BlockSettingsSegment, ConfirmDialog, HorizontalTabStrip, MonoButton,
    MonoButtonSize, MonoButtonVariant, MonoInput, MonoInputSize, MonoMenu, MonoPopupMenuItem,
    SurfaceCard, strip_tab, tab_strip_bar,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::state::{LibraryState, WorklistDraft};

const RENAME_INPUT_WIDTH_PX: f32 = 128.;
const ACTIONS_MENU_WIDTH_PX: f32 = 200.;
const ACTIONS_MENU_FALLBACK_X_PX: f32 = 16.;
const ACTIONS_MENU_FALLBACK_Y_PX: f32 = 34.;
const POPUP_GAP_PX: f32 = 4.;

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
pub struct WorklistTabsBar {
    state: Entity<LibraryState>,
    host: PluginHost,
    strip: HorizontalTabStripState,
    focus: FocusHandle,
    tab_focus: HashMap<i64, FocusHandle>,
    draft_input: Option<(i64, Entity<InputState>)>,
    settings_open: bool,
    _draft_sub: Option<Subscription>,
    _state_sub: Subscription,
}

impl std::fmt::Debug for WorklistTabsBar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorklistTabsBar").finish_non_exhaustive()
    }
}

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
            settings_open: false,
            _draft_sub: None,
            _state_sub: state_sub,
        }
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
            .size(MonoButtonSize::Xs)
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
            .size(MonoButtonSize::Xs)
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
                        .size(MonoInputSize::Sm)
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

        strip_tab(
            tab_id,
            label.clone(),
            is_active,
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
            if mods.platform || mods.control {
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
                if alt {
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
    fn render_settings_popover(
        &self,
        locale: rv_core::Locale,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
    ) -> BlockSettingsPopover {
        let view = cx.entity();
        let state_reset = self.state.clone();
        let mut popover = BlockSettingsPopover::new(
            "library-config-popover",
            "library-config-btn",
            t(locale, "library.settings.open"),
            t(locale, "library.settings.title"),
            *theme,
        )
        .open(self.settings_open)
        .back_label(t(locale, "shell.blockSettings.back"))
        .reset(
            "library-config-reset",
            t(locale, "library.columns.resetDefaults"),
            move |_, cx| {
                state_reset.update(cx, LibraryState::reset_columns);
            },
        )
        .on_open_change(move |open, _, cx| {
            view.update(cx, |this, cx| {
                this.settings_open = open;
                cx.notify();
            });
        });

        if self.settings_open {
            let (auto_size, visible_cols) = {
                let s = self.state.read(cx);
                (s.auto_size_columns(), s.library_columns().to_vec())
            };
            let last_column = visible_cols.len() <= 1;
            let state_width = self.state.clone();
            let width_section =
                BlockSettingsSection::titled(t(locale, "library.settings.widthModeSection")).row(
                    BlockSettingsRow::segmented_with_hint(
                        "library-config-width-mode",
                        t(locale, "library.settings.widthMode"),
                        vec![
                            BlockSettingsSegment::new(
                                "library-config-width-auto",
                                t(locale, "library.settings.widthAuto"),
                            ),
                            BlockSettingsSegment::new(
                                "library-config-width-fixed",
                                t(locale, "library.settings.widthFixed"),
                            ),
                        ],
                        usize::from(!auto_size),
                        t(
                            locale,
                            if auto_size {
                                "library.settings.widthAutoHint"
                            } else {
                                "library.settings.widthFixedHint"
                            },
                        ),
                        move |ix, _, cx| {
                            let next_auto = ix == 0;
                            state_width.update(cx, |s, cx| {
                                s.set_auto_size_columns(next_auto, cx);
                            });
                        },
                    ),
                );

            let build_items = |cols: &[ColumnId]| -> Vec<BlockSettingsCheckItem> {
                cols.iter()
                    .copied()
                    .map(|col| {
                        let shown = visible_cols.contains(&col);
                        let disabled = shown && last_column;
                        let state_toggle = self.state.clone();
                        BlockSettingsCheckItem::new(
                            format!("library-config-col-{}", col.as_str()),
                            column_label(locale, col),
                            shown,
                            move |_, _, cx| {
                                state_toggle.update(cx, |s, cx| s.toggle_column(col, cx));
                            },
                        )
                        .disabled(disabled)
                        .tooltip(disabled.then(|| t(locale, "library.columns.keepOne").into()))
                    })
                    .collect()
            };

            let core_section =
                BlockSettingsSection::titled(t(locale, "library.columns.defaultGroup"))
                    .badge(format!("{}/{}", visible_cols.len(), ALL_COLUMN_IDS.len()))
                    .row(BlockSettingsRow::checklist_grid(
                        2,
                        build_items(&CORE_COLUMN_IDS),
                    ));

            let optional_section =
                BlockSettingsSection::titled(t(locale, "library.columns.optionalGroup")).row(
                    BlockSettingsRow::checklist_grid(2, build_items(&OPTIONAL_COLUMN_IDS)),
                );

            popover = popover
                .section(width_section)
                .section(core_section)
                .section(optional_section);
        }

        popover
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

        let state_bar_clear = self.state.clone();
        let mut bar = tab_strip_bar("worklist-tabs-bar", &theme, cx)
            .track_focus(&self.focus)
            .px(metrics::SPACE_6)
            .gap(metrics::SPACE_4)
            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                if ev.modifiers.shift
                    || ev.modifiers.platform
                    || ev.modifiers.control
                    || rv_ui_kit::components::has_active_popup(window, cx)
                    || rv_ui_kit::components::has_active_modal(window, cx)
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

        let settings_popover = self.render_settings_popover(locale, &theme, cx);
        bar = bar.child(div().flex_shrink_0().child(settings_popover));

        bar
    }
}

/// Overlay popup menu for creating, renaming, duplicating, clearing, or deleting a worklist.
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

        if menu.empty {
            let can_paste = state.read(cx).active_worklist_id().is_some()
                && state
                    .read(cx)
                    .track_clipboard()
                    .is_some_and(|c| !c.track_ids.is_empty());
            let state_new = state.clone();
            let state_paste = state.clone();
            surface = surface
                .item(
                    MonoPopupMenuItem::new(
                        "menu-worklist-new",
                        t(locale, "shell.worklists.action.newList"),
                        theme,
                    )
                    .icon(IconName::Plus)
                    .on_click(move |_, _, cx| {
                        state_new.update(cx, |s, cx| s.create_worklist(None, None, cx));
                    }),
                )
                .item(
                    MonoPopupMenuItem::new(
                        "menu-worklist-paste",
                        t(locale, "shell.worklists.action.pasteTracks"),
                        theme,
                    )
                    .icon(IconName::ClipboardPaste)
                    .disabled(!can_paste)
                    .on_click(move |_, _, cx| {
                        state_paste.update(cx, |s, cx| s.paste_tracks_after(None, cx));
                    }),
                );
        } else {
            let id = menu.worklist_id?;
            let worklists = state.read(cx).worklists();
            let worklist_idx = worklists.iter().position(|w| w.id == id)?;
            let worklist = &worklists[worklist_idx];
            let only = worklists.len() <= 1;
            let header = t_args(
                locale,
                "shell.worklists.actionsFor",
                &[("name", worklist.name.as_str())],
            );
            let insert_left_idx = worklist_idx as i64;
            let insert_right_idx = insert_left_idx + 1;

            let state_left = state.clone();
            let state_right = state.clone();
            let state_rename = state.clone();
            let state_dup = state.clone();
            let state_clear = state.clone();
            let state_del = state.clone();

            surface = surface
                .section_label("worklist-menu-header", header)
                .item(
                    MonoPopupMenuItem::new(
                        "menu-worklist-insert-left",
                        t(locale, "shell.worklists.action.insertLeft"),
                        theme,
                    )
                    .icon(IconName::Plus)
                    .on_click(move |_, _, cx| {
                        state_left.update(cx, |s, cx| {
                            s.create_worklist(None, Some(insert_left_idx), cx);
                        });
                    }),
                )
                .item(
                    MonoPopupMenuItem::new(
                        "menu-worklist-insert-right",
                        t(locale, "shell.worklists.action.insertRight"),
                        theme,
                    )
                    .icon(IconName::Plus)
                    .on_click(move |_, _, cx| {
                        state_right.update(cx, |s, cx| {
                            s.create_worklist(None, Some(insert_right_idx), cx);
                        });
                    }),
                )
                .separator()
                .item(
                    MonoPopupMenuItem::new(
                        "menu-worklist-rename",
                        t(locale, "shell.worklists.action.rename"),
                        theme,
                    )
                    .icon(IconName::Pencil)
                    .on_click(move |_, _, cx| {
                        state_rename.update(cx, |s, cx| s.start_rename_worklist(id, cx));
                    }),
                )
                .item(
                    MonoPopupMenuItem::new(
                        "menu-worklist-duplicate",
                        t(locale, "shell.worklists.action.duplicate"),
                        theme,
                    )
                    .icon(IconName::Copy)
                    .on_click(move |_, _, cx| {
                        state_dup.update(cx, |s, cx| s.duplicate_worklist(id, cx));
                    }),
                )
                .separator()
                .item(
                    MonoPopupMenuItem::new(
                        "menu-worklist-clear",
                        t(locale, "shell.worklists.action.clear"),
                        theme,
                    )
                    .icon(IconName::Eraser)
                    .destructive(true)
                    .on_click(move |_, _, cx| {
                        state_clear.update(cx, |s, cx| s.request_clear_worklist(id, cx));
                    }),
                )
                .item({
                    let mut row = MonoPopupMenuItem::new(
                        "menu-worklist-delete",
                        t(locale, "shell.worklists.action.delete"),
                        theme,
                    )
                    .icon(IconName::Trash)
                    .destructive(true)
                    .disabled(only)
                    .on_click(move |_, _, cx| {
                        state_del.update(cx, |s, cx| s.delete_worklist(id, cx));
                    });
                    if only {
                        row = row.aria_label(format!(
                            "{} — {}",
                            t(locale, "shell.worklists.action.delete"),
                            t(locale, "shell.worklists.lastListDisabled")
                        ));
                    }
                    row
                });
        }

        Some(surface.into_any_element())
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
