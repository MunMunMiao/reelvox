//! Collapsible thinking trace and read-only tool rows.

use rv_ui_kit::theme::metrics;

use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::shimmer::ShimmerText;
use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, Entity, IntoElement, SharedString,
    StyleRefinement, div,
};

use rv_ui_kit::components::{Disclosure, DisclosureChevron, SurfaceCard};

use super::ChatView;
use super::message_parts::{ActivityItem, ActivityKind, ToolCallState, ToolStatus, trace_summary};
use super::tool_card::{render_tool_row, selectable_mono};

pub(crate) fn render_activity(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    message_id: &str,
    id: &str,
    items: &[ActivityItem],
    streaming: bool,
    is_tail: bool,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    let locale = pane.locale(cx);
    let has_running_tool = items
        .iter()
        .any(|item| matches!(&item.kind, ActivityKind::Tool(call) if call.status.is_active()));
    let has_failed = items.iter().any(|item| {
        matches!(
            item.kind,
            ActivityKind::Tool(ToolCallState {
                status: ToolStatus::Error,
                ..
            })
        )
    });
    let visible: Vec<ActivityItem> = items
        .iter()
        .filter(|item| match &item.kind {
            ActivityKind::Thinking { content, redacted } => !content.trim().is_empty() || *redacted,
            ActivityKind::Tool(_) | ActivityKind::Snapshot { .. } => true,
        })
        .cloned()
        .collect();
    let thinking_count = visible
        .iter()
        .filter(|item| matches!(&item.kind, ActivityKind::Thinking { .. }))
        .count();
    let tool_count = visible
        .iter()
        .filter(|item| matches!(item.kind, ActivityKind::Tool(_)))
        .count();
    let is_active = streaming
        && pane.is_streaming()
        && (has_running_tool || (is_tail && !has_failed && !items.is_empty()));
    if !is_active && thinking_count == 0 && tool_count == 0 {
        return div().into_any_element();
    }
    let summary = trace_summary(
        locale,
        has_failed,
        is_active,
        thinking_count > 0,
        tool_count,
    );
    let trace_key = format!("{message_id}-{id}");
    let open = pane
        .conversation
        .trace_open
        .get(message_id)
        .is_some_and(|groups| groups.contains(id));
    let group_id = id.to_owned();
    let message_id = message_id.to_owned();
    let toggle_id = format!("thinking-trace-toggle-{trace_key}");
    let card_id = format!("thinking-trace-{trace_key}");
    let show_active = is_active && !has_failed;
    let summary_color = if has_failed { theme.err } else { theme.fg_2 };
    let trigger_body = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .flex_row_dir(cx)
        .items_center()
        .gap_1()
        .when(show_active, |this| {
            this.child(
                div()
                    .id(SharedString::from(format!(
                        "thinking-trace-active-{trace_key}"
                    )))
                    .test_support()
                    .size(metrics::ICON_SIZE_3XS)
                    .rounded_full()
                    .bg(theme.fg_2)
                    .with_animation(
                        SharedString::from(format!("trace-pulse-{trace_key}")),
                        Animation::new(rv_ui_kit::motion::dur_pulse()).repeat(),
                        |this, delta| {
                            let wave = 1.0 - (delta * 2.0 - 1.0).abs();
                            this.opacity(0.35 + wave * 0.65)
                        },
                    ),
            )
        })
        .when(has_failed, |this| {
            this.child(
                div()
                    .size(metrics::ICON_SIZE_3XS)
                    .rounded_full()
                    .bg(theme.err),
            )
        })
        .child(if show_active {
            div()
                .id(SharedString::from(format!(
                    "thinking-trace-status-{trace_key}"
                )))
                .test_support()
                .aria_label(summary.clone())
                .child(
                    ShimmerText::new(summary.clone())
                        .duration(rv_ui_kit::motion::dur_shimmer())
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(summary_color),
                )
                .into_any_element()
        } else {
            div()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(summary_color)
                .when(has_failed, |this| {
                    this.font_weight(gpui_kit::FontWeight::MEDIUM)
                })
                .child(summary.clone().test_text(summary.clone()))
                .into_any_element()
        });
    let view = pane_entity.clone();
    let body_entity = pane_entity.clone();
    let body_id = format!("thinking-trace-body-{trace_key}");
    Disclosure::new(card_id, toggle_id, theme)
        .open(open)
        .chevron(DisclosureChevron::Trailing)
        .aria_label(summary)
        .py(metrics::SPACE_2)
        .trigger_style(StyleRefinement::default().justify_flex_start())
        .trigger_content(trigger_body)
        .on_toggle(move |_, _, cx| {
            view.update(cx, |pane, cx| {
                pane.toggle_trace(&message_id, &group_id, cx);
            });
        })
        .content_fn(move |_, cx| {
            let pane = body_entity.read(cx);
            let mut body = SurfaceCard::code(theme)
                .id(body_id)
                .rounded(metrics::RADIUS_MD)
                .mt(metrics::SPACE_6)
                .p(metrics::SPACE_14)
                .flex()
                .flex_col()
                .gap_2();
            for (index, item) in visible.into_iter().enumerate() {
                body = body.child(
                    div()
                        .id(("chat-trace-step", index))
                        .test_support()
                        .child(render_activity_item(&body_entity, pane, &item, cx)),
                );
            }
            body.into_any_element()
        })
        .into_any_element()
}

fn render_activity_item(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    item: &ActivityItem,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    match &item.kind {
        ActivityKind::Thinking { content, redacted } => {
            let label = pane.t(cx, "agent.trace.thinkingLabel");
            let shown = if *redacted {
                pane.t(cx, "agent.reasoning.label")
            } else {
                content.clone()
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(theme.fg_3)
                        .child(label),
                )
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_SM)
                        .line_height(metrics::LINE_HEIGHT_SM)
                        .text_color(theme.fg_2)
                        .child(shown.clone().test_text(shown)),
                )
                .into_any_element()
        }
        ActivityKind::Snapshot { id, kind, content } => div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_SM)
                    .text_color(theme.fg_3)
                    .child(kind.clone()),
            )
            .child(selectable_mono(cx, id, &content.to_string(), theme.fg_2))
            .into_any_element(),
        ActivityKind::Tool(call) => render_tool_row(pane_entity, pane, call, cx),
    }
}
