//! 34px worklist tab strip. Actions live in an unclipped overlay.

use crate::state::WorkbenchState;
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt};
use gpui_kit::component::Disableable;
use gpui_kit::component::input::{Escape, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, DismissEvent, Entity, Focusable, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Render, RenderOnce, SharedString, Styled, Subscription, WeakFocusHandle, Window,
    div, point, px,
};
use rv_ui_kit::components::{
    AlertBanner, AlertTone, BadgeVariant, ConfirmDialog, ContextPopup, HorizontalTabStrip,
    HorizontalTabStripState, MonoPopupMenuItem, StatusBadge, mono_popup_menu_header, strip_tab,
    tab_strip_bar,
};
use rv_ui_kit::components::{MonoButton, MonoButtonSize, MonoButtonVariant};
use rv_ui_kit::components::{MonoInput, MonoInputSize};
use rv_ui_kit::theme::metrics;
use std::rc::Rc;
use std::sync::Arc;

/// Worklist tabs never shrink below this width; the inline rename input is fixed-width.
const TAB_MIN_W: gpui_kit::Pixels = px(96.);
const RENAME_INPUT_W: gpui_kit::Pixels = px(128.);
/// Where a keyboard-invoked worklist context menu opens without a pointer position.
const CONTEXT_MENU_FALLBACK_ANCHOR: gpui_kit::Point<gpui_kit::Pixels> = point(px(12.), px(78.));
/// Inline rename-error pill inside the 34 px tab strip.
const ERROR_PILL_MAX_W: gpui_kit::Pixels = px(256.);
const TAB_MENU_MIN_W: gpui_kit::Pixels = px(200.);

/// Payload dropped onto a worklist tab to add or move tracks.
#[derive(Clone, Debug)]
pub struct TrackDragPayload {
    pub track_ids: Arc<[i64]>,
    pub from_worklist_id: Option<i64>,
}

/// Payload for reordering worklist tabs.
#[derive(Clone, Debug)]
pub struct WorklistTabDragPayload {
    pub worklist_id: i64,
}

struct DragGhost {
    label: SharedString,
    theme: rv_ui_kit::theme::MonoTheme,
}

impl Render for DragGhost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .bg(theme.bg_elev)
            .border_1()
            .border_color(theme.border_strong)
            .rounded(px(theme.radius_sm))
            .shadow_md()
            .text_color(theme.fg)
            .text_size(metrics::FONT_SIZE_SM)
            .flex_row_dir(cx)
            .px_2()
            .py_1()
            .child(self.label.clone())
    }
}

/// Horizontal worklist tabs.
#[derive(Debug)]
pub struct ProjectTabsBar {
    state: Entity<WorkbenchState>,
    rename: Entity<InputState>,
    renaming: Option<i64>,
    tabs_strip: HorizontalTabStripState,
    _sub: Subscription,
}

impl ProjectTabsBar {
    pub fn new(state: Entity<WorkbenchState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rename = cx.new(|cx| InputState::new(window, cx));
        let _sub = cx.subscribe(&rename, |this, input, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => this.submit_rename(&input, cx),
            InputEvent::Focus => {
                this.state
                    .update(cx, |state, _cx| state.note_text_editing(true));
            }
            InputEvent::Blur => {
                this.state
                    .update(cx, |state, _cx| state.note_text_editing(false));
            }
            InputEvent::Change => cx.notify(),
        });
        Self {
            state,
            rename,
            renaming: None,
            tabs_strip: HorizontalTabStripState::new(),
            _sub,
        }
    }

    fn submit_rename(&mut self, input: &Entity<InputState>, cx: &mut Context<Self>) {
        let Some(id) = self.renaming else {
            return;
        };
        let name = input.read(cx).value().to_string();
        if !name.trim().is_empty() {
            self.state
                .update(cx, |state, cx| state.rename_worklist(id, name, cx));
        }
    }

    fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.renaming = None;
        self.state
            .update(cx, |state, cx| state.clear_worklist_draft_request(cx));
    }
}

impl Render for ProjectTabsBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, worklists, active, draft, create_label) = {
            let snapshot = self.state.read(cx);
            (
                snapshot.mono_theme(),
                snapshot.worklists().to_vec(),
                snapshot.active_worklist_id(),
                snapshot.worklist_draft_request(),
                snapshot.t("shell.worklists.create"),
            )
        };
        if let Some(request) = draft {
            if self.renaming != Some(request.worklist_id) && !self.state.read(cx).dialog_open() {
                self.renaming = Some(request.worklist_id);
                if let Some(worklist) = worklists.iter().find(|item| item.id == request.worklist_id)
                {
                    let name = worklist.name.clone();
                    self.rename.update(cx, |input, cx| {
                        input.set_value(name, window, cx);
                        input.focus(window, cx);
                        input.select_all(window, cx);
                    });
                }
            }
        } else {
            self.renaming = None;
        }
        let state = self.state.clone();
        let renaming = self.renaming;
        let rename_valid = !self.rename.read(cx).value().trim().is_empty();
        let rtl = state.read(cx).is_rtl();
        let attention = state.read(cx).view_counts().needs_attention;
        let strip_label = state.read(cx).t("shell.tabs.label");
        let tabs = HorizontalTabStrip::new(
            "worklist-tabs",
            Some(strip_label.into()),
            self.tabs_strip.clone(),
            theme,
        )
        .on_background_right_click({
            let state = state.clone();
            move |event, _, cx| {
                state.update(cx, |state, cx| {
                    if state.allows_modal(crate::state::Modal::WorklistMenu) {
                        state.open_worklist_actions(None, event.position, cx);
                    }
                });
            }
        })
        .children(worklists.iter().map(|worklist| {
            let id = worklist.id;
            let name = worklist.name.clone();
            let selected = active == Some(id);
            let state = state.clone();
            let editing = renaming == Some(id);
            // A chip hosting the rename field is not a tab and takes no focus.
            let focus = (!editing).then(|| {
                window
                    .use_keyed_state(("worklist-tab-focus", id as usize), cx, |_, cx| {
                        cx.focus_handle()
                    })
                    .read(cx)
                    .clone()
            });
            strip_tab(
                SharedString::from(format!("worklist-tab-{id}")),
                name.clone(),
                selected,
                focus.as_ref(),
                &theme,
                cx,
            )
            .min_w(TAB_MIN_W)
            .px_3()
            .justify_center()
            .flex_shrink_0()
            .when(!editing, |this| {
                this.on_click({
                    let state = state.clone();
                    move |event, _window, cx| {
                        state.update(cx, |state, cx| {
                            state.select_worklist(id, cx);
                            if event.click_count() >= 2 {
                                state.request_worklist_rename(id, cx);
                            }
                        });
                    }
                })
            })
            .on_mouse_down(MouseButton::Right, {
                let state = state.clone();
                move |event: &MouseDownEvent, _window, cx| {
                    let at = event.position;
                    state.update(cx, |state, cx| {
                        state.open_worklist_actions(Some(id), at, cx);
                    });
                    cx.stop_propagation();
                }
            })
            .on_drag(WorklistTabDragPayload { worklist_id: id }, {
                let name = name.clone();
                move |_payload, _offset, _window, cx| {
                    cx.new(|_| DragGhost {
                        label: name.clone().into(),
                        theme,
                    })
                }
            })
            .drag_over::<TrackDragPayload>({
                let hover = theme.bg_hover;
                move |style, _payload, _window, _cx| style.bg(hover)
            })
            .drag_over::<WorklistTabDragPayload>({
                let hover = theme.accent_soft;
                move |style, _payload, _window, _cx| style.bg(hover)
            })
            .on_drop({
                let state = state.clone();
                move |payload: &TrackDragPayload, window, cx| {
                    let alt = window.modifiers().alt;
                    let payload = payload.clone();
                    state.update(cx, |state, cx| {
                        let target_name = state
                            .worklists()
                            .iter()
                            .find(|worklist| worklist.id == id)
                            .map(|worklist| worklist.name.clone())
                            .unwrap_or_default();
                        let copied = state.t_args(
                            "library.contextMenu.copiedToWorklist",
                            &[("name", target_name.as_str())],
                        );
                        let moved = state.t_args(
                            "library.contextMenu.movedToWorklist",
                            &[("name", target_name.as_str())],
                        );
                        if alt {
                            state.add_tracks_to_worklist_with_toast(
                                id,
                                payload.track_ids.to_vec(),
                                Some(copied),
                                cx,
                            );
                            return;
                        }
                        if payload.from_worklist_id == Some(id) {
                            return;
                        }
                        if let Some(from) = payload.from_worklist_id {
                            state.move_tracks_between_worklists_with_toast(
                                from,
                                id,
                                payload.track_ids.to_vec(),
                                Some(moved),
                                cx,
                            );
                        } else {
                            state.add_tracks_to_worklist_with_toast(
                                id,
                                payload.track_ids.to_vec(),
                                Some(copied),
                                cx,
                            );
                        }
                    });
                }
            })
            .on_drop({
                let state = state.clone();
                move |payload: &WorklistTabDragPayload, _window, cx| {
                    let dragged = payload.worklist_id;
                    if dragged == id {
                        return;
                    }
                    state.update(cx, |state, cx| {
                        let mut ids = state
                            .worklists()
                            .iter()
                            .map(|worklist| worklist.id)
                            .collect::<Vec<_>>();
                        if let (Some(from), Some(to)) = (
                            ids.iter().position(|item| *item == dragged),
                            ids.iter().position(|item| *item == id),
                        ) {
                            ids.remove(from);
                            ids.insert(to, dragged);
                            state.reorder_worklists(ids, cx);
                        }
                    });
                }
            })
            .child(if editing {
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_1()
                    .key_context("Input")
                    .on_key_down(cx.listener(
                        |this, event: &gpui_kit::KeyDownEvent, _window, cx| {
                            if event.keystroke.key.as_str() == "escape" {
                                this.cancel_rename(cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .child(
                        MonoInput::new(&self.rename, theme)
                            .size(MonoInputSize::Sm)
                            .id(SharedString::from(format!("worklist-rename-{id}")))
                            .aria_label(self.state.read(cx).t("shell.worklists.renameLabel"))
                            .w(RENAME_INPUT_W),
                    )
                    .child({
                        let rename = self.rename.clone();
                        let state = state.clone();
                        MonoButton::icon_only(
                            SharedString::from(format!("worklist-draft-confirm-{id}")),
                            IconName::Check,
                            self.state.read(cx).t("shell.confirm"),
                        )
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Xs)
                        .build(&theme, cx)
                        .disabled(!rename_valid)
                        .on_click(move |_event, _window, cx| {
                            cx.stop_propagation();
                            let name = rename.read(cx).value().to_string();
                            state.update(cx, |state, cx| {
                                state.rename_worklist(id, name, cx);
                            });
                        })
                    })
                    .child({
                        let state = state.clone();
                        MonoButton::icon_only(
                            SharedString::from(format!("worklist-draft-cancel-{id}")),
                            IconName::X,
                            self.state.read(cx).t("shell.worklists.clearCancel"),
                        )
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Xs)
                        .build(&theme, cx)
                        .on_click(move |_event, _window, cx| {
                            cx.stop_propagation();
                            state.update(cx, |state, cx| {
                                state.clear_worklist_draft_request(cx);
                            });
                        })
                    })
                    .into_any_element()
            } else {
                div()
                    .id(SharedString::from(format!("worklist-name-{id}")))
                    .test_support()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .aria_label(SharedString::from(name.clone()))
                    .child(name)
                    .into_any_element()
            })
            .when(selected && !editing && attention > 0, |this| {
                this.child(
                    StatusBadge::new(
                        "worklist-attention",
                        attention.to_string(),
                        BadgeVariant::Warn,
                        theme,
                    )
                    .mono(true),
                )
            })
            .when(!editing, |this| {
                this.tab_stop(true)
                    .key_context("WorklistTab")
                    .capture_any_mouse_down(|event: &MouseDownEvent, window, _cx| {
                        if event.button == MouseButton::Left {
                            window.prevent_default();
                        }
                    })
                    .on_key_down({
                        let state = state.clone();
                        move |event, _, cx| {
                            let key = event.keystroke.key.as_str();
                            if event.keystroke.modifiers.platform
                                || event.keystroke.modifiers.control
                            {
                                return;
                            }
                            let alt = event.keystroke.modifiers.alt;
                            let shift = event.keystroke.modifiers.shift;
                            match (key, alt, shift) {
                                ("enter" | "space", false, false) => {
                                    state.update(cx, |state, cx| state.select_worklist(id, cx))
                                }
                                ("f2", false, false) => state.update(cx, |state, cx| {
                                    state.request_worklist_rename(id, cx);
                                }),
                                ("f10", false, true) => state.update(cx, |state, cx| {
                                    state.open_worklist_actions(
                                        Some(id),
                                        CONTEXT_MENU_FALLBACK_ANCHOR,
                                        cx,
                                    );
                                }),
                                ("left" | "right", true, false) => {
                                    let delta = if (key == "right") != rtl { 1 } else { -1 };
                                    state.update(cx, |state, cx| {
                                        let mut ids = state
                                            .worklists()
                                            .iter()
                                            .map(|worklist| worklist.id)
                                            .collect::<Vec<_>>();
                                        if let Some(from) = ids.iter().position(|item| *item == id)
                                            && let Some(to) = from
                                                .checked_add_signed(delta)
                                                .filter(|to| *to < ids.len())
                                        {
                                            ids.swap(from, to);
                                            state.reorder_worklists(ids, cx);
                                        }
                                    });
                                }
                                _ => return,
                            }
                            cx.stop_propagation();
                        }
                    })
            })
        }));
        let error = state.read(cx).worklist_error().map(str::to_owned);
        tab_strip_bar("project-tabs-bar", &theme, cx)
            .w_full()
            .flex_shrink_0()
            .gap_2()
            .px_2()
            .on_action(cx.listener(|this, _: &Escape, _window, cx| {
                if this.renaming.is_some() {
                    this.cancel_rename(cx);
                    cx.stop_propagation();
                }
            }))
            .on_drag_move::<TrackDragPayload>(cx.listener(
                |this, event: &gpui_kit::DragMoveEvent<TrackDragPayload>, _, cx| {
                    let viewport = this.tabs_strip.scroll_handle().bounds();
                    if viewport.contains(&event.event.position) {
                        this.tabs_strip.edge_auto_scroll(
                            event.event.position.x,
                            viewport,
                            this.state.read(cx).is_rtl(),
                        );
                        cx.notify();
                    }
                },
            ))
            .on_drag_move::<WorklistTabDragPayload>(cx.listener(
                |this, event: &gpui_kit::DragMoveEvent<WorklistTabDragPayload>, _, cx| {
                    let viewport = this.tabs_strip.scroll_handle().bounds();
                    if viewport.contains(&event.event.position) {
                        this.tabs_strip.edge_auto_scroll(
                            event.event.position.x,
                            viewport,
                            this.state.read(cx).is_rtl(),
                        );
                        cx.notify();
                    }
                },
            ))
            .child(tabs)
            .child(
                MonoButton::icon_only("worklist-create", IconName::Plus, create_label)
                    .variant(MonoButtonVariant::Ghost)
                    .size(MonoButtonSize::Xs)
                    .build(&theme, cx)
                    .on_click({
                        let state = state.clone();
                        move |_event, _window, cx| {
                            state.update(cx, |state, cx| {
                                state.create_worklist(None, None, cx);
                            });
                        }
                    }),
            )
            .when_some(error, |this, error| {
                this.child(
                    AlertBanner::new("worklist-inline-error", AlertTone::Err, "", error, theme)
                        .inline()
                        .dismissible(
                            "worklist-inline-error-dismiss",
                            state.read(cx).t("shell.close"),
                            move |_, _, cx| {
                                state.update(cx, WorkbenchState::dismiss_worklist_error);
                            },
                        )
                        .max_w(ERROR_PILL_MAX_W),
                )
            })
    }
}

/// Actions menu drawn in the root overlay so the 34px bar cannot clip it.
#[derive(Debug, IntoElement)]
pub struct WorklistActionsMenu {
    state: Entity<WorkbenchState>,
}

impl WorklistActionsMenu {
    pub fn new(state: Entity<WorkbenchState>) -> Self {
        Self { state }
    }
}

impl RenderOnce for WorklistActionsMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let snapshot = self.state.read(cx);
        let open = snapshot.worklist_menu_open()
            && snapshot.allows_modal(crate::state::Modal::WorklistMenu);
        let id = snapshot.worklist_actions_for();
        let empty = snapshot.worklist_actions_empty();
        let at = snapshot
            .worklist_actions_at()
            .unwrap_or(CONTEXT_MENU_FALLBACK_ANCHOR);
        let theme = snapshot.mono_theme();
        let cached = window.use_keyed_state("worklist-popup", cx, |_, _| {
            None::<(
                Option<i64>,
                bool,
                Entity<PopupMenu>,
                Option<WeakFocusHandle>,
            )>
        });
        if !open {
            let previous = cached.update(cx, |entry, _| entry.take());
            if let Some((_, _, menu, Some(origin))) = previous {
                let dismissed = window.focused(cx);
                if (dismissed.is_none() || menu.focus_handle(cx).contains_focused(window, cx))
                    && let Some(origin) = origin.upgrade()
                {
                    window.defer(cx, move |window, cx| {
                        let current = window.focused(cx);
                        if (current.is_none() || current == dismissed) && origin.is_rendered(window)
                        {
                            origin.focus(window, cx);
                        }
                    });
                }
            }
            return div()
                .id("worklist-actions-closed")
                .child(
                    ContextPopup::new("worklist-actions", at, theme)
                        .auto_focus(false)
                        .open(false),
                )
                .into_any_element();
        }
        let hit = cached
            .read(cx)
            .as_ref()
            .filter(|(old_id, old_empty, _, _)| *old_id == id && *old_empty == empty)
            .map(|(_, _, menu, weak_origin)| (menu.clone(), weak_origin.clone()));
        let (menu, weak_origin) = if let Some(hit) = hit {
            hit
        } else {
            let origin = window.focused(cx);
            let weak_origin = origin.as_ref().map(|handle| handle.downgrade());
            let menu = PopupMenu::build(window, cx, |menu, _, cx| {
                worklist_menu(menu, self.state.clone(), id, empty, cx)
                    .when_some(origin, |menu, origin| menu.action_context(origin))
            });
            let state = self.state.clone();
            cx.subscribe(&menu, move |_, _: &DismissEvent, cx| {
                state.update(cx, |state, cx| state.set_worklist_actions_for(None, cx));
            })
            .detach();
            menu.focus_handle(cx).focus(window, cx);
            cached.update(cx, |cached, _| {
                *cached = Some((id, empty, menu.clone(), weak_origin.clone()));
            });
            (menu, weak_origin)
        };
        let close_state = self.state.clone();
        let close_menu = menu.clone();
        ContextPopup::popup_menu("worklist-actions", at, menu, theme)
            .on_close(move |window, cx| {
                if (close_menu.focus_handle(cx).contains_focused(window, cx)
                    || window.focused(cx).is_none())
                    && let Some(origin) = weak_origin.as_ref().and_then(WeakFocusHandle::upgrade)
                    && origin.is_rendered(window)
                {
                    origin.focus(window, cx);
                }
                close_state.update(cx, |state, cx| state.set_worklist_actions_for(None, cx));
            })
            .into_any_element()
    }
}

fn worklist_menu(
    mut menu: PopupMenu,
    state: Entity<WorkbenchState>,
    id: Option<i64>,
    empty: bool,
    cx: &App,
) -> PopupMenu {
    let theme = state.read(cx).mono_theme();
    menu = menu.min_w(TAB_MENU_MIN_W);
    if empty {
        let snapshot = state.read(cx);
        let can_paste = snapshot.active_worklist_id().is_some()
            && snapshot
                .track_clipboard()
                .is_some_and(|clipboard| !clipboard.track_ids.is_empty());
        return menu
            .item(worklist_menu_item(
                state.clone(),
                "worklist-menu-new",
                "shell.worklists.action.newList",
                IconName::Plus,
                false,
                false,
                theme,
                cx,
                |state, cx| {
                    state.create_worklist(None, None, cx);
                },
            ))
            .item(worklist_menu_item(
                state,
                "worklist-menu-paste",
                "shell.worklists.action.pasteTracks",
                IconName::ClipboardPaste,
                !can_paste,
                false,
                theme,
                cx,
                |state, cx| {
                    if let Some(id) = state.active_worklist_id() {
                        state.paste_tracks_from_clipboard(id, None, cx);
                    }
                },
            ));
    }
    let Some(id) = id else {
        return menu;
    };
    let snapshot = state.read(cx);
    let name = snapshot
        .worklists()
        .iter()
        .find(|list| list.id == id)
        .map(|list| list.name.as_str())
        .unwrap_or_default();
    let title = snapshot.t_args("shell.worklists.actionsFor", &[("name", name)]);
    let only = snapshot.worklists().len() <= 1;
    menu = menu.item(mono_popup_menu_header("worklist-menu-header", title, theme));
    for (item_id, key, icon, disabled, destructive) in [
        (
            "worklist-menu-insert-left",
            "shell.worklists.action.insertLeft",
            IconName::Plus,
            false,
            false,
        ),
        (
            "worklist-menu-insert-right",
            "shell.worklists.action.insertRight",
            IconName::Plus,
            false,
            false,
        ),
        (
            "worklist-menu-rename",
            "shell.worklists.action.rename",
            IconName::Pencil,
            false,
            false,
        ),
        (
            "worklist-menu-duplicate",
            "shell.worklists.action.duplicate",
            IconName::Copy,
            false,
            false,
        ),
        (
            "worklist-menu-clear",
            "shell.worklists.action.clear",
            IconName::Eraser,
            false,
            true,
        ),
        (
            "worklist-menu-delete",
            "shell.worklists.action.delete",
            IconName::Trash,
            only,
            true,
        ),
    ] {
        if matches!(
            key,
            "shell.worklists.action.rename" | "shell.worklists.action.delete"
        ) {
            menu = menu.separator();
        }
        menu = menu.item(worklist_menu_item(
            state.clone(),
            item_id,
            key,
            icon,
            disabled,
            destructive,
            theme,
            cx,
            move |state, cx| match key {
                "shell.worklists.action.insertLeft" | "shell.worklists.action.insertRight" => {
                    let index = state
                        .worklists()
                        .iter()
                        .position(|list| list.id == id)
                        .map(|index| index as i64 + i64::from(key.ends_with("Right")));
                    state.create_worklist(None, index, cx);
                }
                "shell.worklists.action.rename" => state.request_worklist_rename(id, cx),
                "shell.worklists.action.duplicate" => {
                    let name = state
                        .worklists()
                        .iter()
                        .find(|list| list.id == id)
                        .map(|list| list.name.as_str())
                        .unwrap_or_default();
                    let name = state.t_args("shell.worklists.duplicateName", &[("name", name)]);
                    state.duplicate_worklist(id, name, cx);
                }
                "shell.worklists.action.clear" => state.request_clear_worklist(id, cx),
                _ => state.delete_worklist(id, cx),
            },
        ));
    }
    menu
}

#[expect(
    clippy::too_many_arguments,
    reason = "one menu row: its id, copy key, icon, state flags, theme and action"
)]
fn worklist_menu_item(
    state: Entity<WorkbenchState>,
    id: &'static str,
    key: &'static str,
    icon: IconName,
    disabled: bool,
    destructive: bool,
    theme: rv_ui_kit::theme::MonoTheme,
    cx: &App,
    apply: impl Fn(&mut WorkbenchState, &mut Context<WorkbenchState>) + 'static,
) -> MonoPopupMenuItem {
    MonoPopupMenuItem::new(id, state.read(cx).t(key), theme)
        .icon(icon)
        .disabled(disabled)
        .destructive(destructive)
        .on_click(move |_, _, cx| {
            state.update(cx, |state, cx| {
                state.set_worklist_actions_for(None, cx);
                apply(state, cx);
            });
        })
}

/// Clear confirmation centered on the window, outside the tab strip.
#[derive(Debug, IntoElement)]
pub struct ClearWorklistDialog {
    state: Entity<WorkbenchState>,
}

impl ClearWorklistDialog {
    pub fn new(state: Entity<WorkbenchState>) -> Self {
        Self { state }
    }
}

impl RenderOnce for ClearWorklistDialog {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let allowed = self
            .state
            .read(cx)
            .allows_modal(crate::state::Modal::ClearWorklist);
        let id = self.state.read(cx).clear_confirm_worklist_id();
        let theme = self.state.read(cx).mono_theme();
        let Some(id) = id.filter(|_| allowed) else {
            let closed_id = if allowed {
                "worklist-clear-closed"
            } else {
                "worklist-clear-covered"
            };
            return div()
                .id(closed_id)
                .child(ConfirmDialog {
                    id: "worklist-clear-dialog",
                    cancel_id: "worklist-clear-cancel",
                    confirm_id: "worklist-clear-confirm",
                    open: false,
                    title: String::new(),
                    description: String::new(),
                    cancel_label: String::new(),
                    confirm_label: String::new(),
                    confirm_variant: MonoButtonVariant::Danger,
                    theme,
                    on_cancel: Rc::new(|_, _| {}),
                    on_confirm: Rc::new(|_, _| {}),
                })
                .into_any_element();
        };
        let name = self
            .state
            .read(cx)
            .worklists()
            .iter()
            .find(|worklist| worklist.id == id)
            .map(|worklist| worklist.name.clone())
            .unwrap_or_default();
        let title = self
            .state
            .read(cx)
            .t_args("shell.worklists.clearTitle", &[("name", name.as_str())]);
        let body = self.state.read(cx).t("shell.worklists.clearBody");
        let confirm = self.state.read(cx).t("shell.worklists.clearConfirm");
        let cancel = self.state.read(cx).t("shell.worklists.clearCancel");
        let cancel_state = self.state.clone();
        let confirm_state = self.state;
        div()
            .id("clear-confirm-dialog")
            .test_support()
            .absolute()
            .inset_0()
            .child(ConfirmDialog {
                id: "worklist-clear-dialog",
                cancel_id: "worklist-clear-cancel",
                confirm_id: "worklist-clear-confirm",
                open: true,
                title,
                description: body,
                cancel_label: cancel,
                confirm_label: confirm,
                confirm_variant: MonoButtonVariant::Danger,
                theme,
                on_cancel: Rc::new(move |_, cx| {
                    cancel_state.update(cx, |state, cx| state.cancel_clear_worklist(cx));
                }),
                on_confirm: Rc::new(move |_, cx| {
                    confirm_state.update(cx, |state, cx| state.clear_worklist(id, cx));
                }),
            })
            .into_any_element()
    }
}
