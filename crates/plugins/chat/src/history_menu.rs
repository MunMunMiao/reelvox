//! Conversation history, project badges, and rename controls.

use super::ChatView;
use gpui_kit::assets::IconName;
use gpui_kit::base::{FocusTrapElement as _, LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::input::{Enter, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Entity, EntityInputHandler, Focusable, IntoElement, Role, SharedString,
    StyleRefinement, div, px,
};
use rv_ui_kit::components::{
    AnchoredPopover, BadgeVariant, InlineConfirm, MonoButton, MonoButtonVariant, MonoMenuRow,
    StatusBadge, mono_menu_section_label, mono_menu_separator, move_menu_focus,
};
use rv_ui_kit::components::{MonoInput, MonoInputSize};
use rv_ui_kit::theme::metrics;

/// Tallest the conversation history menu may grow before it scrolls.
const HISTORY_MENU_MAX_HEIGHT: gpui_kit::Pixels = px(320.);
/// Worklist badge beside a conversation title truncates beyond this width.
const PROJECT_BADGE_MAX_W: gpui_kit::Pixels = px(84.);
/// History rows are 2 px taller than `CONTROL_H_MD` so the project badge never touches
/// the row edges.
const HISTORY_ROW_H: gpui_kit::Rems = gpui_kit::rems(30. / rv_core::REM_BASE_PX);

pub(super) fn history_trigger(
    pane: &ChatView,
    title: &str,
    history_label: &str,
    theme: &rv_ui_kit::theme::MonoTheme,
    window: &mut gpui_kit::Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let aria = format!("{history_label}: {title}");
    let project = pane
        .session_worklist()
        .and_then(|id| pane.worklist_label(id, cx));
    let popover_focus = window
        .use_keyed_state("chat-history-popover-focus", cx, |_, cx| {
            cx.focus_handle().tab_stop(false)
        })
        .read(cx)
        .clone();
    let trigger = MonoButton::bare("chat-header-history")
        .variant(MonoButtonVariant::Subtle)
        .build_base(theme)
        .track_focus(&pane.history_focus)
        .h(metrics::CONTROL_H_MD)
        .max_w_full()
        .min_w_0()
        .px(metrics::SPACE_8)
        .rounded(metrics::RADIUS_MD)
        .flex_row_dir(cx)
        .items_center()
        .justify_start()
        .gap_1()
        .text_size(metrics::FONT_SIZE_MD)
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(theme.fg)
        .accessibility_label(aria)
        .aria_expanded(pane.history_open)
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation()
        })
        .on_click(cx.listener(|pane, _, window, cx| {
            cx.stop_propagation();
            pane.toggle_history(window, cx);
        }))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(title.to_owned().test_text(title.to_owned())),
        )
        .when_some(project, |this, name| {
            this.child(project_badge("chat-active-project".into(), name, theme))
        })
        .child(
            div().flex_shrink_0().child(
                gpui_kit::component::Icon::new(IconName::ChevronDown)
                    .size(metrics::ICON_SIZE_SM)
                    .text_color(theme.fg_3),
            ),
        );

    let width = if pane.history_open {
        pane.clamped_popover_width(288.0, 16.0, window, cx)
    } else {
        288.0
    };
    let view = cx.entity();
    let mut popover = AnchoredPopover::new("chat-history-menu", *theme)
        .open(pane.history_open)
        .trigger(trigger)
        .trigger_style(StyleRefinement::default().max_w_full().min_w_0())
        .prefer_above(false)
        .max_height(HISTORY_MENU_MAX_HEIGHT)
        .w(px(width))
        .role(Role::Menu)
        .accessibility_label(pane.t(cx, "agent.header.history"))
        .scroll_handle(pane.history_scroll.clone())
        .focus_handle(popover_focus)
        .initial_focus(pane.history_menu_focus.clone())
        .trap_tab(false)
        .on_close(move |_, cx| {
            view.update(cx, |pane, cx| pane.close_popovers_without_focus(cx));
        });

    if pane.history_open {
        popover = popover.child(history_menu_body(pane, theme, cx));
    }

    div()
        .flex_1()
        .min_w_0()
        .flex_row_dir(cx)
        .items_center()
        .child(popover)
        .into_any_element()
}

fn project_badge(
    id: SharedString,
    label: String,
    theme: &rv_ui_kit::theme::MonoTheme,
) -> AnyElement {
    div()
        .flex_shrink_0()
        .max_w(PROJECT_BADGE_MAX_W)
        .child(StatusBadge::new(id, label, BadgeVariant::Neutral, *theme))
        .into_any_element()
}

fn history_menu_body(
    pane: &ChatView,
    theme: &rv_ui_kit::theme::MonoTheme,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let mut content = div()
        .id("chat-history-menu-body")
        .test_support()
        .tab_group()
        .w_full()
        .flex()
        .flex_col()
        .gap_1()
        .capture_key_down(cx.listener(|pane, event, window, cx| {
            move_menu_focus(&pane.history_menu_focus, event, window, cx);
        }))
        .child(mono_menu_section_label(
            "chat-history-section-label",
            pane.t(cx, "agent.menu.conversations"),
            theme,
            cx,
        ));
    if pane.delete_armed {
        content = content.child(delete_confirmation(pane, theme, cx));
    } else {
        content = history_items(pane, theme, content, cx);
    }
    content
        .focus_trap("chat-history-menu-trap", &pane.history_menu_focus)
        .into_any_element()
}

fn history_items<E: ParentElement>(
    pane: &ChatView,
    theme: &rv_ui_kit::theme::MonoTheme,
    mut menu: E,
    cx: &mut Context<ChatView>,
) -> E {
    let conversations = pane.history_conversations();
    if conversations.is_empty() {
        menu = menu.child(
            div()
                .px_2()
                .py_1()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_3)
                .child(pane.t(cx, "agent.menu.conversationsEmpty")),
        );
    } else {
        let projects: std::collections::HashMap<_, _> = pane
            .host
            .services()
            .worklists(cx)
            .into_iter()
            .map(|list| (list.id, list.name))
            .collect();
        let mut sessions = div()
            .id("chat-history-sessions")
            .role(Role::Group)
            .test_support()
            .aria_label(pane.t(cx, "agent.menu.conversations"))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_1();
        for conversation in conversations {
            let id = conversation.id;
            let selected = pane.chat.conversation_id == Some(id);
            let label = conversation
                .title
                .clone()
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| pane.t(cx, "agent.tab.defaultTitle"));
            let project = conversation
                .worklist_id
                .and_then(|id| projects.get(&id).cloned());
            let row = format!("chat-history-item-{id}");
            let mut item = MonoMenuRow::new(row, label, *theme)
                .h(HISTORY_ROW_H)
                .px(metrics::SPACE_10)
                .rounded(metrics::RADIUS_SM)
                .role(Role::MenuItemRadio)
                .icon(if project.is_some() {
                    IconName::Folder
                } else {
                    IconName::MessageSquare
                })
                .checked(selected)
                .selected(selected)
                .disabled(pane.busy_action)
                .scroll_into_view(&pane.history_scroll)
                .on_click(cx.listener(move |pane, _, window, cx| {
                    pane.select_conversation(id, cx);
                    pane.history_focus.focus(window, cx);
                }));
            let timestamp = short_timestamp(&conversation.created_at).to_owned();
            item = item.trailing(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_2()
                    .when_some(project, |this, name| {
                        this.child(project_badge(
                            format!("chat-history-project-{id}").into(),
                            name,
                            theme,
                        ))
                    })
                    .child(
                        div()
                            .text_size(metrics::FONT_SIZE_2XS)
                            .text_color(theme.fg_3)
                            .child(timestamp),
                    ),
            );
            sessions = sessions.child(item);
        }
        menu = menu.child(sessions);
    }
    if pane.chat.conversation_id.is_some() {
        let busy = pane.busy_action;
        let streaming = pane.is_streaming();
        menu = menu
            .child(mono_menu_separator(theme))
            .child(
                MonoMenuRow::new(
                    "chat-history-rename",
                    pane.t(cx, "agent.menu.rename"),
                    *theme,
                )
                .icon(IconName::Pencil)
                .disabled(busy)
                .scroll_into_view(&pane.history_scroll)
                .on_click(cx.listener(|pane, _, _, cx| pane.begin_rename(cx))),
            )
            .child(
                MonoMenuRow::new(
                    "chat-history-compact",
                    pane.t(cx, "agent.compaction.action"),
                    *theme,
                )
                .icon(IconName::Minimize2)
                .disabled(
                    busy || streaming
                        || pane
                            .chat
                            .conversation_id
                            .is_some_and(|id| pane.running.contains(&id)),
                )
                .scroll_into_view(&pane.history_scroll)
                .on_click(cx.listener(|pane, _, window, cx| {
                    pane.dismiss_popovers(window, cx);
                    pane.compact_active(cx);
                })),
            )
            .child(
                MonoMenuRow::new(
                    "chat-history-delete",
                    pane.t(cx, "agent.menu.delete"),
                    *theme,
                )
                .icon(IconName::Trash)
                .destructive(true)
                .disabled(busy)
                .scroll_into_view(&pane.history_scroll)
                .on_click(cx.listener(|pane, _, window, cx| {
                    pane.delete_armed = true;
                    pane.delete_cancel_focus.focus(window, cx);
                    cx.notify();
                })),
            );
    }
    menu
}

fn delete_confirmation(
    pane: &ChatView,
    theme: &rv_ui_kit::theme::MonoTheme,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    InlineConfirm::new(
        "chat-delete",
        pane.t(cx, "agent.menu.deleteBody"),
        &pane.delete_cancel_focus,
        *theme,
    )
    .label(pane.t(cx, "agent.menu.deleteTitle"))
    .armed(true)
    .compact()
    .restore_focus(&pane.history_menu_focus)
    .confirm_button(
        "chat-delete-confirm",
        pane.t(cx, "agent.menu.deleteConfirm"),
        None,
    )
    .cancel_button("chat-delete-cancel", pane.t(cx, "agent.menu.deleteCancel"))
    .on_confirm(cx.listener(|pane, _, _, cx| pane.delete_active(cx)))
    .on_cancel(cx.listener(|pane, _, _, cx| {
        pane.delete_armed = false;
        cx.notify();
    }))
    .into_any_element()
}

pub(super) fn rename_form(
    pane: &ChatView,
    rename: &Entity<InputState>,
    theme: &rv_ui_kit::theme::MonoTheme,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let save = pane.t(
        cx,
        if pane.busy_action {
            "agent.menu.renameSaving"
        } else {
            "agent.menu.renameSave"
        },
    );
    let cancel = pane.t(cx, "agent.menu.renameCancel");
    let label = pane.t(cx, "agent.menu.renameLabel");
    let can_save = !pane.busy_action && !pane.rename.read(cx).value().trim().is_empty();
    div()
        .id("chat-rename-form")
        .test_support()
        .track_focus(&pane.rename_form_focus)
        .flex_1()
        .min_w_0()
        .flex_row_dir(cx)
        .items_center()
        .gap_1()
        .key_context("Input")
        .capture_action(cx.listener(|pane, _: &Enter, window, cx| {
            if pane.rename.read(cx).focus_handle(cx).is_focused(window)
                && (pane.rename.update(cx, |input, cx| {
                    input.marked_text_range(window, cx).is_some()
                }) || pane
                    .rename_ime
                    .intercept_enter(cx.background_executor().now()))
            {
                cx.stop_propagation();
            }
        }))
        .child(
            div().flex_1().min_w_0().child(
                MonoInput::new(rename, *theme)
                    .size(MonoInputSize::Sm)
                    .id("chat-rename-input")
                    .aria_label(label),
            ),
        )
        .child(
            MonoButton::new("chat-rename-save", save)
                .variant(MonoButtonVariant::Primary)
                .build(theme, cx)
                .disabled(!can_save)
                .on_click(cx.listener(|pane, _, _, cx| pane.commit_rename(cx))),
        )
        .child(
            MonoButton::new("chat-rename-cancel", cancel)
                .build(theme, cx)
                .on_click(cx.listener(|pane, _, _, cx| pane.cancel_rename(cx))),
        )
        .into_any_element()
}

// Only show a date when storage supplied an ISO-like timestamp.
fn short_timestamp(value: &str) -> &str {
    value
        .get(..10)
        .filter(|date| {
            date.bytes().enumerate().all(|(index, byte)| {
                if index == 4 || index == 7 {
                    byte == b'-'
                } else {
                    byte.is_ascii_digit()
                }
            })
        })
        .unwrap_or("")
}

#[test]
fn history_dates_ignore_malformed_or_multibyte_timestamps() {
    assert_eq!(short_timestamp("2026-11-30T12:34:56Z"), "2026-11-30");
    for value in ["", "2026-11", "xxxxxxxxxx", "你好你好你好"] {
        assert_eq!(short_timestamp(value), "");
    }
}
