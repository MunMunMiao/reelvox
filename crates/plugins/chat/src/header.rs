//! Compact 38px conversation header.

use super::history_menu::{history_trigger, rename_form};
use super::message_parts::format_context_budget;
use super::{CONTEXT_BUDGET, ChatView};
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, IntoElement, SharedString, div, px};
use rv_ui_kit::components::{MonoButton, MonoButtonVariant};
use rv_ui_kit::components::{MonoProgress, MonoProgressSize};
use rv_ui_kit::theme::metrics;
use rv_ui_kit::theme::{mono_font_family, tabular_font_features};

/// AI pane header bar height.
const HEADER_H: gpui_kit::Rems = gpui_kit::rems(38. / rv_core::REM_BASE_PX);

pub(crate) fn render_header(
    pane: &ChatView,
    window: &mut gpui_kit::Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let theme = pane.theme(cx);
    let title = pane.display_title(cx);
    let history_label = pane.t(cx, "agent.header.history");
    let compact_tip = pane.t(cx, "agent.compaction.action");
    let new_tip = pane.t(cx, "agent.header.newConversation");
    let streaming = pane.is_streaming();
    let busy = pane.busy_action || streaming;
    let can_compact = pane
        .chat
        .conversation_id
        .is_some_and(|id| !pane.running.contains(&id))
        && !busy;
    let rename = pane.rename.clone();

    div()
        .id("chat-header")
        .test_support()
        .h(HEADER_H)
        .w_full()
        .flex_shrink_0()
        .flex_row_dir(cx)
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .bg(theme.bg)
        .border_b(px(1.))
        .border_color(theme.border)
        .child(if pane.rename_open {
            rename_form(pane, &rename, &theme, cx)
        } else {
            history_trigger(pane, &title, &history_label, &theme, window, cx)
        })
        .when(!pane.rename_open, |this| {
            let show_budget = pane.chat.conversation_id.is_some() || streaming;
            this.child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .when(show_budget, |row| {
                        row.child(context_budget(pane, &theme, cx))
                    })
                    .child(
                        MonoButton::icon_only("chat-compact-btn", IconName::Minimize2, compact_tip)
                            .variant(MonoButtonVariant::Subtle)
                            .build_base(&theme)
                            .disabled(!can_compact)
                            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation()
                            })
                            .on_click(cx.listener(|pane, _, _, cx| pane.compact_active(cx))),
                    )
                    .child(
                        MonoButton::icon_only("chat-new-btn", IconName::Plus, new_tip)
                            .variant(MonoButtonVariant::Subtle)
                            .build_base(&theme)
                            .disabled(pane.busy_action)
                            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation()
                            })
                            .on_click(cx.listener(|pane, _, _, cx| pane.new_chat(cx))),
                    ),
            )
        })
        .into_any_element()
}

fn context_budget(
    pane: &ChatView,
    theme: &rv_ui_kit::theme::MonoTheme,
    cx: &gpui_kit::Context<ChatView>,
) -> impl IntoElement {
    let tokens = pane.context_tokens();
    let ratio = tokens as f32 / CONTEXT_BUDGET as f32;
    let short = format_context_budget(pane.locale(cx), tokens);
    let percent = format!("{:.0}%", ratio * 100.0);
    let full = format!(
        "{} · ~{tokens}/{CONTEXT_BUDGET} · {percent}",
        pane.t(cx, "agent.compaction.label")
    );
    let bar_color = if ratio >= 1.0 {
        theme.err
    } else if ratio >= 0.8 {
        theme.warn
    } else {
        theme.accent
    };
    div()
        .id("chat-context-budget")
        .test_support()
        .h(metrics::CONTROL_H_SM)
        .px_2()
        .flex()
        .flex_col()
        .justify_center()
        .gap(metrics::SPACE_2)
        .rounded(metrics::RADIUS_SM)
        .bg(theme.bg_subtle.opacity(0.5))
        .text_color(theme.fg_3)
        .text_size(metrics::FONT_SIZE_2XS)
        .line_height(metrics::LINE_HEIGHT_2XS)
        .font_family(mono_font_family(cx))
        .font_features(tabular_font_features())
        .aria_label(SharedString::from(full.clone()))
        .tooltip(move |_, cx| {
            cx.new(|_| gpui_kit::component::tooltip::Tooltip::new(full.clone()))
                .into()
        })
        .child(short.clone().test_text(short))
        .child(
            MonoProgress::new("chat-context-usage-bar", *theme)
                .value(ratio * 100.)
                .color(bar_color)
                .accessibility_label(pane.t(cx, "agent.compaction.label"))
                .w_full()
                .size(MonoProgressSize::Xs),
        )
}
