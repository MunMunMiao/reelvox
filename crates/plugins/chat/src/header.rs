//! Clean minimal AI Chat header built on `PaneHeader` + `OverflowMenuButton`.

use super::ChatView;
use super::history_menu::{delete_confirm_bar, history_trigger, rename_form};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, IntoElement, MouseButton, Window, div, px};
use rv_components::{
    ControlSize, IconName, MonoButton, MonoButtonVariant, MonoPopupMenuItem, OverflowMenuButton,
    PaneHeader,
};

const MORE_MENU_MIN_W: gpui_kit::Pixels = px(188.);

pub(crate) fn render_header(
    pane: &ChatView,
    window: &mut Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let theme = pane.theme(cx);
    let title = pane.display_title(cx);
    let history_label = pane.t(cx, "agent.header.history");
    let new_tip = pane.t(cx, "agent.header.newConversation");
    let more_tip = pane.t(cx, "agent.header.moreActions");
    let rename_label = pane.t(cx, "agent.menu.renameConversation");
    let export_label = pane.t(cx, "agent.menu.exportMarkdown");
    let delete_label = pane.t(cx, "agent.menu.deleteCurrent");
    let settings_label = pane.t(cx, "agent.menu.openSettings");

    let has_session = pane.chat.conversation_id.is_some();
    let can_export = pane.has_exportable_messages() && !pane.busy_action;
    let can_mutate_session = has_session && !pane.busy_action;
    let rename = pane.rename.clone();
    let pane_entity = cx.entity();

    let leading = if pane.rename_open {
        rename_form(pane, &rename, &theme, cx)
    } else {
        history_trigger(pane, &title, &history_label, &theme, window, cx)
    };

    let mut bar = PaneHeader::new("chat-header", theme).leading(leading);
    if !pane.rename_open {
        let more_button =
            OverflowMenuButton::new("chat-more-btn", more_tip, theme, move |menu, _, _| {
                let for_rename = pane_entity.clone();
                let for_export = pane_entity.clone();
                let for_delete = pane_entity.clone();
                let for_settings = pane_entity.clone();
                menu.min_w(MORE_MENU_MIN_W)
                    .item(
                        MonoPopupMenuItem::new("chat-menu-rename", rename_label.clone(), theme)
                            .icon(IconName::Pencil)
                            .disabled(!can_mutate_session)
                            .on_click(move |_, _, cx| {
                                for_rename.update(cx, |pane, cx| pane.begin_rename(cx));
                            }),
                    )
                    .item(
                        MonoPopupMenuItem::new(
                            "chat-menu-export-markdown",
                            export_label.clone(),
                            theme,
                        )
                        .icon(IconName::Download)
                        .disabled(!can_export)
                        .on_click(move |_, _, cx| {
                            for_export.update(cx, |pane, cx| pane.export_markdown(cx));
                        }),
                    )
                    .item(
                        MonoPopupMenuItem::new("chat-menu-delete", delete_label.clone(), theme)
                            .icon(IconName::Trash)
                            .destructive(true)
                            .disabled(!can_mutate_session)
                            .on_click(move |_, window, cx| {
                                for_delete.update(cx, |pane, cx| pane.arm_delete(window, cx));
                            }),
                    )
                    .separator()
                    .item(
                        MonoPopupMenuItem::new(
                            "chat-menu-open-settings",
                            settings_label.clone(),
                            theme,
                        )
                        .icon(IconName::Settings)
                        .on_click(move |_, _, cx| {
                            for_settings.update(cx, |pane, cx| {
                                pane.open_settings_tab("providers", cx);
                            });
                        }),
                    )
            });

        bar = bar
            .trailing(
                MonoButton::icon_only("chat-new-btn", IconName::Plus, new_tip)
                    .variant(MonoButtonVariant::Ghost)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .disabled(pane.busy_action)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|pane, _, _, cx| pane.new_chat(cx))),
            )
            .trailing(more_button);
    }

    if pane.delete_armed && has_session {
        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(bar)
            .child(delete_confirm_bar(pane, &theme, cx))
            .into_any_element()
    } else {
        bar.into_any_element()
    }
}
