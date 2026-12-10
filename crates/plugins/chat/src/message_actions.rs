//! Transcript, Scheme A markdown, and the usage footer.

use super::ChatView;
use super::message_list::AssistantBits;
use super::message_parts::format_tokens_per_second;
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, SelectableText, TestSupportExt, TestTextExt};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::bubble::{Bubble, BubbleContent, BubbleVariant};
use gpui_kit::component::message::MessageAlignment;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Entity, IntoElement, SharedString, div, px};
use rv_ui_kit::components::{
    AlertBanner, AlertTone, MonoButton, MonoButtonSize, MonoButtonVariant, MonoClipboard,
    RevealActions,
};
use rv_ui_kit::theme::metrics;
use rv_ui_kit::theme::{mono_font_family, tabular_font_features};

/// Feeds one message's pointer-hover flag into the keyed state its action bar reads.
pub(super) fn track_actions_hover(
    hover: Entity<bool>,
) -> impl Fn(&bool, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static {
    move |hovered, _, cx| {
        let next = *hovered;
        hover.update(cx, |value, cx| {
            if *value != next {
                *value = next;
                cx.notify();
            }
        });
    }
}

pub(super) fn user_bubble(
    pane_entity: &Entity<ChatView>,
    index: usize,
    content: &SharedString,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) -> AnyElement {
    let copy_id = format!("user-{index}");
    let (theme, copied, copy_label) = {
        let pane = pane_entity.read(cx);
        let theme = pane.theme(cx);
        let copied = pane.copied_user.as_deref() == Some(copy_id.as_str());
        let copy_label = if copied {
            pane.t(cx, "agent.message.copied")
        } else {
            pane.t(cx, "agent.message.copyReply")
        };
        (theme, copied, copy_label)
    };
    let actions_hover = window.use_keyed_state(
        SharedString::from(format!("chat-user-actions-hover-{index}")),
        cx,
        |_, _| false,
    );
    let actions_hovered = *actions_hover.read(cx);
    let actions_focus = window
        .use_keyed_state(
            SharedString::from(format!("chat-user-actions-focus-{index}")),
            cx,
            |_, cx| cx.focus_handle(),
        )
        .read(cx)
        .clone();
    let actions_focused = actions_focus.contains_focused(window, cx);
    let content_owned = content.clone();
    div()
        .w_full()
        .flex_row_dir(cx)
        .justify_flex_end()
        .child(
            div()
                .id(SharedString::from(format!("agent-message-user-{index}")))
                .on_hover(track_actions_hover(actions_hover))
                .test_support()
                .w_full()
                .aria_label(content_owned.clone())
                .flex()
                .flex_col()
                .gap(metrics::SPACE_4)
                .child(
                    Bubble::new()
                        .alignment(MessageAlignment::End)
                        .with_variant(BubbleVariant::Secondary)
                        .max_w(gpui_kit::relative(0.84))
                        .content(
                            BubbleContent::new()
                                .rounded(metrics::RADIUS_LG)
                                .border_0()
                                .px(metrics::SPACE_16)
                                .py(metrics::SPACE_12)
                                .bg(theme.surface_bubble)
                                .text_color(theme.fg)
                                .text_size(metrics::FONT_SIZE_READING)
                                .line_height(metrics::LINE_HEIGHT_MD)
                                .child(
                                    SelectableText::new(
                                        SharedString::from(format!(
                                            "agent-message-user-text-{index}"
                                        )),
                                        content_owned.clone(),
                                    )
                                    .text_style(
                                        gpui_kit::TextStyleRefinement {
                                            font_size: Some(metrics::FONT_SIZE_READING.into()),
                                            color: Some(theme.fg),
                                            white_space: Some(gpui_kit::WhiteSpace::Normal),
                                            ..Default::default()
                                        },
                                    ),
                                ),
                        ),
                )
                .child(
                    RevealActions::new(
                        SharedString::from(format!("chat-user-actions-{index}")),
                        actions_hovered,
                    )
                    .immediate(copied || actions_focused)
                    .track_focus(&actions_focus)
                    .justify_flex_end()
                    .child(
                        MonoClipboard::new(
                            SharedString::from(format!("chat-copy-user-{index}")),
                            theme,
                        )
                        .value(content_owned)
                        .accessibility_label(copy_label.clone())
                        .tooltip(copy_label)
                        .on_copied({
                            let entity = pane_entity.clone();
                            move |_, _, cx| {
                                entity.update(cx, |pane, cx| pane.note_user_copied(&copy_id, cx))
                            }
                        }),
                    ),
                ),
        )
        .into_any_element()
}

pub(super) fn assistant_footer(
    pane_entity: &Entity<ChatView>,
    message: AssistantBits<'_>,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) -> AnyElement {
    let AssistantBits {
        id,
        plain_text,
        usage,
        latency_ms,
        tps,
        is_last,
        ..
    } = message;
    let message_id = id.to_owned();
    let actions_hover = window.use_keyed_state(
        SharedString::from(format!("chat-reply-actions-hover-{id}")),
        cx,
        |_, _| false,
    );
    let actions_hovered = *actions_hover.read(cx);
    let actions_focus = window
        .use_keyed_state(
            SharedString::from(format!("chat-reply-actions-focus-{id}")),
            cx,
            |_, cx| cx.focus_handle(),
        )
        .read(cx)
        .clone();
    let actions_focused = actions_focus.contains_focused(window, cx);
    let pane = pane_entity.read(cx);
    let theme = pane.theme(cx);
    let copied = pane.copied_reply.as_deref() == Some(id);
    let copy_label = if copied {
        pane.t(cx, "agent.message.copied")
    } else {
        pane.t(cx, "agent.message.copyReply")
    };
    let mut row = div()
        .w_full()
        .min_w_0()
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2();
    if !plain_text.is_empty() || is_last {
        let mut actions = RevealActions::new(
            SharedString::from(format!("chat-reply-actions-{id}")),
            actions_hovered,
        )
        .immediate(copied || actions_focused)
        .track_focus(&actions_focus)
        .items_center()
        .gap_2();
        if !plain_text.is_empty() {
            let entity = pane_entity.clone();
            actions = actions.child(
                MonoClipboard::new(SharedString::from(format!("chat-copy-reply-{id}")), theme)
                    .value(plain_text)
                    .accessibility_label(copy_label.clone())
                    .tooltip(copy_label)
                    .on_copied(move |_, _, cx| {
                        entity.update(cx, |pane, cx| pane.note_reply_copied(&message_id, cx))
                    }),
            );
        }
        if is_last {
            let retry_view = pane_entity.clone();
            actions = actions.child(
                MonoButton::icon_only(
                    "chat-retry-last",
                    IconName::RefreshCw,
                    pane.t(cx, "agent.retry"),
                )
                .variant(MonoButtonVariant::Ghost)
                .size(MonoButtonSize::Xs)
                .build(&theme, cx)
                .disabled(pane.is_streaming())
                .on_click(move |_, _, cx| retry_view.update(cx, |pane, cx| pane.retry_last(cx))),
            );
        }
        row = row.child(actions);
    }
    if let Some(usage) = usage {
        let usage_text = pane.t_args(
            cx,
            "agent.usage",
            &[
                ("input", &usage.input_tokens.to_string()),
                ("output", &usage.output_tokens.to_string()),
            ],
        );
        let mut metrics = usage_text
            .split(" · ")
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if let Some(reasoning) = usage.reasoning_tokens {
            metrics.push(format!(
                "+{reasoning} {}",
                pane.t(cx, "agent.reasoning.label")
            ));
        }
        if let Some(ms) = latency_ms
            && ms > 0
        {
            metrics.push(pane.t_args(cx, "agent.tool.duration", &[("ms", &ms.to_string())]));
            if ms >= 50
                && let Some(tps) =
                    tps.filter(|tps| tps.is_finite() && *tps > 0.0 && *tps <= 10_000.0)
            {
                metrics.push(format_tokens_per_second(pane.locale(cx), tps));
            }
        }
        let label = metrics.join(" · ");
        let mut stat_row = div()
            .id(SharedString::from(format!("chat-usage-{id}")))
            .test_support()
            .min_w(px(0.))
            .max_w_full()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .gap_x_1()
            .font_family(mono_font_family(cx))
            .font_features(tabular_font_features())
            .text_size(metrics::FONT_SIZE_XS)
            .text_color(theme.fg_3.opacity(0.85))
            .aria_label(SharedString::from(label));
        for (idx, metric) in metrics.into_iter().enumerate() {
            if idx > 0 {
                stat_row = stat_row.child(div().text_color(theme.fg_3.opacity(0.6)).child("·"));
            }
            stat_row = stat_row.child(
                div()
                    .whitespace_nowrap()
                    .test_text(metric.clone())
                    .child(metric),
            );
        }
        row = row.child(stat_row);
    }
    row.into_any_element()
}

pub(super) fn error_banner(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    let Some(error) = pane.conversation.visible_error.clone() else {
        return div().into_any_element();
    };
    let title = pane.t(cx, "agent.errorRow.label");
    let dismiss_view = pane_entity.clone();
    let details_view = pane_entity.clone();
    let copy_view = pane_entity.clone();
    let retry_view = pane_entity.clone();
    let mut footer = div().w_full().flex().flex_col().gap_2().child(
        div()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                MonoButton::new(
                    "chat-error-details-toggle",
                    pane.t(cx, "agent.errorRow.details"),
                )
                .size(MonoButtonSize::Xs)
                .build_base(&theme)
                .aria_expanded(pane.conversation.error_details_open)
                .on_click(move |_, _, cx| {
                    details_view.update(cx, |pane, cx| pane.toggle_error_details(cx))
                }),
            )
            .child(
                MonoClipboard::new("chat-error-copy", theme)
                    .value(error.details.clone())
                    .label(if pane.error_copied {
                        pane.t(cx, "agent.errorRow.copied")
                    } else {
                        pane.t(cx, "agent.errorRow.copy")
                    })
                    .on_copied(move |_, _, cx| {
                        copy_view.update(cx, |pane, cx| pane.note_error_copied(cx))
                    }),
            )
            .child(
                MonoButton::new("chat-error-retry", pane.t(cx, "agent.retry"))
                    .size(MonoButtonSize::Xs)
                    .build_base(&theme)
                    .on_click(move |_, _, cx| {
                        retry_view.update(cx, |pane, cx| pane.retry_last(cx))
                    }),
            ),
    );
    if pane.conversation.error_details_open {
        let details = error.details.clone();
        footer = footer.child(
            div()
                .id("chat-error-details")
                .test_support()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .aria_label(SharedString::from(details.clone()))
                .child(
                    SelectableText::new("chat-error-details-text", details).text_style(
                        gpui_kit::TextStyleRefinement {
                            font_family: Some(mono_font_family(cx)),
                            font_size: Some(metrics::FONT_SIZE_XS.into()),
                            color: Some(theme.fg_2),
                            white_space: Some(gpui_kit::WhiteSpace::Normal),
                            ..Default::default()
                        },
                    ),
                ),
        );
    }
    AlertBanner::new(
        "chat-error-banner",
        AlertTone::Err,
        title,
        error.message.clone(),
        theme,
    )
    .compact()
    .dismissible(
        "chat-error-dismiss",
        pane.t(cx, "agent.composer.dismissError"),
        move |_, _, cx| {
            dismiss_view.update(cx, |pane, cx| pane.dismiss_error(cx));
        },
    )
    .footer(footer)
    .into_any_element()
}
