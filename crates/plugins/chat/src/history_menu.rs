//! Conversation history dropdown, inline delete confirmation, and rename controls.

use super::ChatView;
use gpui_kit::base::input::Enter;
use gpui_kit::base::{
    FocusTrapElement as _, LogicalStyledExt as _, TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, Focusable as _, FontWeight, IntoElement, MouseButton, Role,
    StyleRefinement, Window, div, px, rems,
};
use rv_components::{
    AnchoredPopover, ControlSize, Divider, Icon, IconName, InlineConfirm, InputState,
    InteractiveSurface, MonoButton, MonoButtonVariant, MonoInput, MonoMenuRow, is_ime_composing,
    mono_menu_section_label, move_menu_focus,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

/// Tallest the conversation history menu may grow before it scrolls.
const HISTORY_MENU_MAX_HEIGHT: gpui_kit::Pixels = px(320.);
/// History row height (`30px` at `16px` base rem).
const HISTORY_ROW_H: gpui_kit::Rems = rems(30. / rv_core::REM_BASE_PX);

pub(super) fn history_trigger(
    pane: &ChatView,
    title: &str,
    history_label: &str,
    theme: &MonoTheme,
    window: &mut Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let aria = format!("{history_label}: {title}");
    let popover_focus = window
        .use_keyed_state("chat-history-popover-focus", cx, |_, cx| {
            cx.focus_handle().tab_stop(false)
        })
        .read(cx)
        .clone();
    let trigger = InteractiveSurface::new("chat-header-history", *theme)
        .track_focus(&pane.history_focus)
        .h(metrics::CONTROL_H_SM)
        .max_w_full()
        .min_w_0()
        .px(metrics::SPACE_8)
        .rounded(metrics::RADIUS_MD)
        .flex_row_dir(cx)
        .items_center()
        .justify_start()
        .gap(metrics::SPACE_4)
        .text_size(metrics::FONT_SIZE_MD)
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.fg)
        .hover(|s| s.bg(theme.surface_menu_hover))
        .active(|s| s.bg(theme.surface_button_active))
        .accessibility_label(aria)
        .aria_expanded(pane.history_open)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
        .child(
            div().flex_shrink_0().child(
                Icon::new(IconName::ChevronDown)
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

fn history_menu_body(pane: &ChatView, theme: &MonoTheme, cx: &mut Context<ChatView>) -> AnyElement {
    let mut content = div()
        .id("chat-history-menu-body")
        .test_support()
        .tab_group()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_4)
        .capture_key_down(cx.listener(|pane, event, window, cx| {
            move_menu_focus(&pane.history_menu_focus, event, window, cx);
        }))
        .child(mono_menu_section_label(
            "chat-history-section-label",
            pane.t(cx, "agent.menu.conversations"),
            theme,
            cx,
        ));
    content = history_items(pane, theme, content, cx);
    content
        .focus_trap("chat-history-menu-trap", &pane.history_menu_focus)
        .into_any_element()
}

fn history_items<E: ParentElement>(
    pane: &ChatView,
    theme: &MonoTheme,
    mut menu: E,
    cx: &mut Context<ChatView>,
) -> E {
    let conversations = pane.history_conversations();
    if conversations.is_empty() {
        menu = menu.child(
            div()
                .px(metrics::SPACE_8)
                .py(metrics::SPACE_4)
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_3)
                .child(pane.t(cx, "agent.menu.conversationsEmpty")),
        );
    } else {
        let mut sessions = div()
            .id("chat-history-sessions")
            .role(Role::Group)
            .test_support()
            .aria_label(pane.t(cx, "agent.menu.conversations"))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(metrics::SPACE_4);
        for conversation in conversations {
            let id = conversation.id;
            let selected = pane.chat.conversation_id == Some(id);
            let label = conversation
                .title
                .clone()
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| pane.t(cx, "agent.tab.defaultTitle"));
            let row = format!("chat-history-item-{id}");
            let timestamp = short_timestamp(&conversation.created_at).to_owned();
            let item = MonoMenuRow::new(row, label, *theme)
                .h(HISTORY_ROW_H)
                .px(metrics::SPACE_10)
                .rounded(metrics::RADIUS_SM)
                .role(Role::MenuItemRadio)
                .icon(IconName::MessageSquare)
                .checked(selected)
                .selected(selected)
                .disabled(pane.busy_action)
                .scroll_into_view(&pane.history_scroll)
                .trailing(
                    div()
                        .text_size(metrics::FONT_SIZE_2XS)
                        .text_color(theme.fg_3)
                        .child(timestamp),
                )
                .on_click(cx.listener(move |pane, _, window, cx| {
                    pane.select_conversation(id, cx);
                    pane.history_focus.focus(window, cx);
                }));
            sessions = sessions.child(item);
        }
        menu = menu.child(sessions);
    }
    menu
}

pub(super) fn delete_confirm_bar(
    pane: &ChatView,
    theme: &MonoTheme,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    div()
        .id("chat-delete-bar")
        .test_support()
        .w_full()
        .bg(theme.surface_card_subtle)
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .px(metrics::SPACE_12)
                .py(metrics::SPACE_8)
                .child(
                    InlineConfirm::new(
                        "chat-delete",
                        pane.t(cx, "agent.menu.deleteBody"),
                        &pane.delete_cancel_focus,
                        *theme,
                    )
                    .label(pane.t(cx, "agent.menu.deleteTitle"))
                    .armed(true)
                    .compact()
                    .restore_focus(&pane.chat_focus)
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
                    })),
                ),
        )
        .child(Divider::horizontal(*theme))
        .into_any_element()
}

pub(super) fn rename_form(
    pane: &ChatView,
    rename: &Entity<InputState>,
    theme: &MonoTheme,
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
        .gap(metrics::SPACE_4)
        .key_context("Input")
        .capture_action(cx.listener(|pane, _: &Enter, window, cx| {
            if pane.rename.read(cx).focus_handle(cx).is_focused(window)
                && (is_ime_composing(&pane.rename, cx)
                    || pane
                        .rename_ime
                        .intercept_enter(cx.background_executor().now()))
            {
                cx.stop_propagation();
            }
        }))
        .child(
            div().flex_1().min_w_0().child(
                MonoInput::new(rename, *theme)
                    .size(ControlSize::Compact)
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
