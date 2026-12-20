//! Inline MCP tool approval card rendered inside the AI chat transcript.

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _, TestTextExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, IntoElement, Role, SharedString, StyleRefinement, div, px,
    rems,
};
use rv_components::{
    BadgeVariant, ControlSize, Disclosure, DisclosureChevron, InlineCodeChip, KeyValueTable,
    KeyValueTableRow, MonoButton, MonoButtonVariant, StatusBadge, SurfaceCard,
};
use rv_core::{ToolApprovalDecision, ToolApprovalRequestPayload};
use rv_ui_kit::theme::metrics;

use super::ChatView;
use super::message_parts::{ToolApprovalState, ToolApprovalStatus};

pub(crate) fn render_tool_approval_card(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    approval: &ToolApprovalState,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    let request = &approval.request;
    let call_id = &request.call_id;
    let status = pane
        .conversation
        .resolved_approvals
        .get(call_id)
        .copied()
        .map(ToolApprovalStatus::Resolved)
        .unwrap_or(approval.status);
    let is_read_only = pane.is_mcp_tool_read_only(request.server_id, &request.raw_name);
    let args_open = pane.conversation.approval_args_open.contains(call_id);

    let card_title = pane.t(cx, "mcp.approval.cardTitle");
    let display_title = if request.display_title.trim().is_empty() {
        request.raw_name.clone()
    } else {
        request.display_title.clone()
    };
    let access_label = if is_read_only {
        pane.t(cx, "mcp.group.readOnly")
    } else {
        pane.t(cx, "mcp.group.writeActions")
    };
    let access_variant = if is_read_only {
        BadgeVariant::Neutral
    } else {
        BadgeVariant::Warn
    };

    let header = div()
        .w_full()
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex_row_dir(cx)
                .flex_wrap()
                .items_center()
                .gap(metrics::SPACE_8)
                .child(StatusBadge::new(
                    format!("tool-approval-server-{call_id}"),
                    request.server_name.clone(),
                    BadgeVariant::Cue,
                    theme,
                ))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(metrics::FONT_SIZE_MD)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg)
                        .child(display_title.clone().test_text(display_title.clone())),
                )
                .when(
                    display_title != request.raw_name && !request.raw_name.is_empty(),
                    |this| this.child(InlineCodeChip::new(request.raw_name.clone(), theme)),
                ),
        )
        .child(StatusBadge::new(
            format!("tool-approval-access-{call_id}"),
            access_label,
            access_variant,
            theme,
        ));

    let args_disclosure = render_arguments_disclosure(pane_entity, pane, request, args_open, cx);
    let actions = render_approval_actions(pane_entity, pane, call_id, status, cx);

    SurfaceCard::elevated(theme)
        .id(SharedString::from(format!("tool-approval-card-{call_id}")))
        .role(Role::Group)
        .aria_label(SharedString::from(format!("{card_title}: {display_title}")))
        .w_full()
        .rounded(metrics::RADIUS_LG)
        .p(metrics::SPACE_12)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_10)
        .child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_3)
                .child(card_title),
        )
        .child(header)
        .child(args_disclosure)
        .child(actions)
        .into_any_element()
}

fn format_arg_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null".to_owned(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) => {
            if items.is_empty() {
                "[]".to_owned()
            } else {
                items
                    .iter()
                    .map(format_arg_value)
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                "{}".to_owned()
            } else {
                map.iter()
                    .map(|(k, v)| format!("{k}: {}", format_arg_value(v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }
    }
}

fn render_arguments_disclosure(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    request: &ToolApprovalRequestPayload,
    open: bool,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    let call_id = request.call_id.clone();
    let args_label = pane.t(cx, "agent.tool.arguments");
    let no_inputs_label = pane.t(cx, "mcp.tools.noInputs");
    let arguments: Vec<(String, String)> = request
        .arguments
        .iter()
        .map(|(key, val)| (key.clone(), format_arg_value(val)))
        .collect();
    let toggle_view = pane_entity.clone();
    let card_call_id = call_id.clone();

    Disclosure::new(
        format!("tool-approval-args-{call_id}"),
        format!("tool-approval-args-toggle-{call_id}"),
        theme,
    )
    .open(open)
    .chevron(DisclosureChevron::Trailing)
    .aria_label(args_label.clone())
    .trigger_style(
        StyleRefinement::default()
            .min_h(metrics::CONTROL_H_SM)
            .justify_flex_start()
            .gap(metrics::SPACE_4),
    )
    .trigger_content(
        div()
            .text_size(metrics::FONT_SIZE_XS)
            .text_color(theme.fg_2)
            .child(args_label.clone().test_text(args_label)),
    )
    .on_toggle(move |_, _, cx| {
        toggle_view.update(cx, |pane, cx| {
            pane.toggle_approval_args(&call_id, cx);
        });
    })
    .content_fn(move |_, _cx| {
        if arguments.is_empty() {
            return div()
                .id(SharedString::from(format!(
                    "tool-approval-args-list-{card_call_id}"
                )))
                .test_support()
                .mt(metrics::SPACE_6)
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_3)
                .child(no_inputs_label.clone().test_text(no_inputs_label.clone()))
                .into_any_element();
        }
        let mut table = KeyValueTable::new(
            SharedString::from(format!("tool-approval-args-list-{card_call_id}")),
            theme,
        )
        .key_col_width(rems(128.0 / rv_core::REM_BASE_PX));
        for (idx, (key, value)) in arguments.iter().enumerate() {
            table = table.row(KeyValueTableRow::new(
                SharedString::from(format!("tool-approval-arg-{card_call_id}-{idx}")),
                key.clone(),
                div()
                    .min_w(px(0.))
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_2)
                    .child(value.clone().test_text(value.clone())),
            ));
        }
        div()
            .mt(metrics::SPACE_6)
            .w_full()
            .child(table)
            .into_any_element()
    })
    .into_any_element()
}

fn render_approval_actions(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    call_id: &str,
    status: ToolApprovalStatus,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    match status {
        ToolApprovalStatus::Pending => {
            let allow_once_label = pane.t(cx, "mcp.approval.allowOnce");
            let always_allow_label = pane.t(cx, "mcp.approval.alwaysAllow");
            let reject_label = pane.t(cx, "mcp.approval.reject");

            let once_id = call_id.to_owned();
            let once_view = pane_entity.clone();
            let always_id = call_id.to_owned();
            let always_view = pane_entity.clone();
            let reject_id = call_id.to_owned();
            let reject_view = pane_entity.clone();

            div()
                .id(SharedString::from(format!(
                    "tool-approval-actions-{call_id}"
                )))
                .test_support()
                .flex_row_dir(cx)
                .flex_wrap()
                .items_center()
                .gap(metrics::SPACE_8)
                .child(
                    MonoButton::new(
                        format!("tool-approval-allow-once-{call_id}"),
                        allow_once_label,
                    )
                    .variant(MonoButtonVariant::Primary)
                    .size(ControlSize::Default)
                    .build(&theme, cx)
                    .on_click(move |_, _, cx| {
                        once_view.update(cx, |pane, cx| {
                            pane.resolve_tool_approval(
                                once_id.clone(),
                                ToolApprovalDecision::AllowOnce,
                                cx,
                            );
                        });
                    }),
                )
                .child(
                    MonoButton::new(
                        format!("tool-approval-always-allow-{call_id}"),
                        always_allow_label,
                    )
                    .variant(MonoButtonVariant::Secondary)
                    .size(ControlSize::Default)
                    .build(&theme, cx)
                    .on_click(move |_, _, cx| {
                        always_view.update(cx, |pane, cx| {
                            pane.resolve_tool_approval(
                                always_id.clone(),
                                ToolApprovalDecision::AlwaysAllow,
                                cx,
                            );
                        });
                    }),
                )
                .child(
                    MonoButton::new(format!("tool-approval-reject-{call_id}"), reject_label)
                        .variant(MonoButtonVariant::DangerSoft)
                        .size(ControlSize::Default)
                        .build(&theme, cx)
                        .on_click(move |_, _, cx| {
                            reject_view.update(cx, |pane, cx| {
                                pane.resolve_tool_approval(
                                    reject_id.clone(),
                                    ToolApprovalDecision::Reject,
                                    cx,
                                );
                            });
                        }),
                )
                .into_any_element()
        }
        ToolApprovalStatus::Resolved(decision) => {
            let (label_key, variant) = match decision {
                ToolApprovalDecision::AllowOnce => {
                    ("agent.approval.resolvedAllowOnce", BadgeVariant::Ok)
                }
                ToolApprovalDecision::AlwaysAllow => {
                    ("agent.approval.resolvedAlwaysAllow", BadgeVariant::Ok)
                }
                ToolApprovalDecision::Reject => {
                    ("agent.approval.resolvedReject", BadgeVariant::Err)
                }
            };
            div()
                .flex_row_dir(cx)
                .items_center()
                .child(
                    StatusBadge::new(
                        format!("tool-approval-resolved-{call_id}"),
                        pane.t(cx, label_key),
                        variant,
                        theme,
                    )
                    .dot(true),
                )
                .into_any_element()
        }
        ToolApprovalStatus::Cancelled => div()
            .flex_row_dir(cx)
            .items_center()
            .child(StatusBadge::new(
                format!("tool-approval-cancelled-{call_id}"),
                pane.t(cx, "agent.tool.status.cancelled"),
                BadgeVariant::Neutral,
                theme,
            ))
            .into_any_element(),
    }
}
