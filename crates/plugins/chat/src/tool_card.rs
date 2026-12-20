//! Compact tool calls and selectable request/response details.
use super::ChatView;
use super::message_parts::{ToolCallState, ToolStatus, format_json_text, resolve_tool_label};
use gpui_kit::base::{LogicalStyledExt, SelectableText, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Entity, Hsla, IntoElement, SharedString, StyleRefinement, div};
use rv_components::{Disclosure, DisclosureChevron, StatusDot, SurfaceCard};
use rv_ui_kit::theme::metrics;
use rv_ui_kit::theme::mono_font_family;

pub(super) fn render_tool_row(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    call: &ToolCallState,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    let locale = pane.locale(cx);
    let open = pane.conversation.tool_open.contains(&call.id);
    let label = resolve_tool_label(locale, &call.name);
    let dot = status_color(call.status, &theme);
    let toggle_id = format!("tool-row-toggle-{}", call.id);
    let card_id = format!("tool-card-{}-{}", call.name, call.id);
    let call_id = call.id.clone();
    let status = pane.t(cx, call.status.label_key());
    let summary = call
        .arguments
        .chars()
        .take(96)
        .collect::<String>()
        .replace(['\r', '\n', '\t'], " ");
    let trigger_body = div()
        .flex_1()
        .min_w_0()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_8)
        .child(
            StatusDot::new(SharedString::from(format!("tool-row-dot-{}", call.id)), dot)
                .pulse(call.status.is_active()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_start(cx)
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg)
                .child(label.clone().test_text(label.clone())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg_3)
                .child(summary),
        )
        .when(call.status == ToolStatus::Error, |this| {
            this.child(
                div()
                    .flex_shrink_0()
                    .text_size(metrics::FONT_SIZE_2XS)
                    .text_color(theme.err)
                    .child(pane.t(cx, "agent.tool.status.failed")),
            )
        });
    let view = pane_entity.clone();
    let body_entity = pane_entity.clone();
    let body_call = call.clone();
    let disclosure = Disclosure::new(card_id, toggle_id, theme)
        .open(open)
        .chevron(DisclosureChevron::Trailing)
        .aria_label(label)
        .aria_description(status)
        .trigger_style(
            StyleRefinement::default()
                .min_h(metrics::CONTROL_H_MD)
                .bg(gpui_kit::transparent_black())
                .gap(metrics::SPACE_8)
                .justify_between(),
        )
        .trigger_content(trigger_body)
        .on_toggle(move |_, _, cx| {
            view.update(cx, |pane, cx| pane.toggle_tool_row(&call_id, cx));
        })
        .content_fn(move |_, cx| {
            let pane = body_entity.read(cx);
            json_details(pane, &body_call, cx)
        });
    SurfaceCard::subtle(theme)
        .id(format!("tool-card-shell-{}", call.id))
        .child(disclosure)
        .into_any_element()
}

pub(crate) fn json_details(pane: &ChatView, call: &ToolCallState, cx: &App) -> AnyElement {
    let theme = pane.theme(cx);
    let args = if call.arguments.trim().is_empty() {
        "{}".to_owned()
    } else {
        format_json_text(&call.arguments)
    };
    let show_result = !call.status.is_active() || call.result_content.is_some();
    let result = call
        .result_content
        .as_deref()
        .map(format_json_text)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| pane.t(cx, "agent.tool.noOutput"));
    let mut body = div()
        .id(SharedString::from(format!("tool-details-{}", call.id)))
        .test_support()
        .w_full()
        .min_w_0()
        .mt(metrics::SPACE_4)
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(theme.fg_2)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .min_w_0()
                .p(metrics::SPACE_10)
                .flex()
                .flex_col()
                .gap(metrics::SPACE_8)
                .child(
                    div()
                        .text_color(theme.fg_3)
                        .child(pane.t(cx, "agent.tool.arguments")),
                )
                .child(selectable_mono(
                    cx,
                    &format!("tool-json-{}-args", call.id),
                    &args,
                    theme.fg_2,
                )),
        );
    if show_result {
        let failed = call.status == ToolStatus::Error;
        let color = if failed { theme.err } else { theme.fg_2 };
        body = body.child(
            div()
                .min_w_0()
                .p(metrics::SPACE_10)
                .flex()
                .flex_col()
                .gap(metrics::SPACE_8)
                .child(div().text_color(color).child(pane.t(
                    cx,
                    if failed {
                        "agent.tool.status.failed"
                    } else {
                        "agent.tool.result"
                    },
                )))
                .child(selectable_mono(
                    cx,
                    &format!("tool-json-{}-result", call.id),
                    &result,
                    color,
                )),
        );
    }
    body.into_any_element()
}

pub(super) fn selectable_mono(cx: &gpui_kit::App, id: &str, text: &str, color: Hsla) -> AnyElement {
    SelectableText::new(SharedString::from(id.to_owned()), text.to_owned())
        .text_style(gpui_kit::TextStyleRefinement {
            font_family: Some(mono_font_family(cx)),
            font_size: Some(metrics::FONT_SIZE_XS.into()),
            color: Some(color),
            white_space: Some(gpui_kit::WhiteSpace::Normal),
            ..Default::default()
        })
        .into_any_element()
}

fn status_color(status: ToolStatus, theme: &rv_ui_kit::theme::MonoTheme) -> Hsla {
    match status {
        ToolStatus::Complete => theme.ok,
        ToolStatus::Error => theme.err,
        ToolStatus::Pending | ToolStatus::Running | ToolStatus::Stopped => theme.fg_3,
    }
}
