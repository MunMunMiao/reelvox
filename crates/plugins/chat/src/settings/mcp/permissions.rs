//! Level-4 MCP `工具与权限` tab: `CollapsibleCard` tool groups with batch 3-state `MonoDropdownSelect`,
//! compact `38px` rows with far-right RTL-mirrored disclosure chevrons, subtle full-description band,
//! and `InlineCodeChip` parameter details (strictly zero raw JSON schema `CodeCard`).

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _, TestTextExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, FontWeight, IntoElement, Rems, Role, SharedString, div, px, rems,
};
use rv_components::badges::{BadgeVariant, InlineCodeChip, StatusBadge};
use rv_components::empty_state::EmptyDensity;
use rv_components::{
    CollapsibleCard, ControlSize, Divider, Icon, InteractiveSurface, MonoButton, MonoButtonVariant,
    MonoDropdownSelect, MonoInput, SelectOption, disclosure_chevron,
};
use rv_core::{McpServerStatus, McpServerSummary, McpToolInfo, McpToolPolicy};
use rv_plugin_api::settings::{entity_id_suffix, settings_empty_state};
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family};

use super::ops::{run_connect, set_group_policy, set_tool_policy};
use super::page::McpPage;
use super::policy_label;

const TOOL_ROW_H: Rems = rems(38. / rv_core::REM_BASE_PX);
const POLICY_MENU_MAX: gpui_kit::Pixels = px(240.);
const DETAIL_NAME_COL_W: gpui_kit::Pixels = px(180.);

const POLICY_OPTIONS: [McpToolPolicy; 3] = [
    McpToolPolicy::AlwaysAllow,
    McpToolPolicy::NeedsApproval,
    McpToolPolicy::Disabled,
];

fn policy_icon(policy: Option<McpToolPolicy>) -> IconName {
    match policy {
        Some(McpToolPolicy::AlwaysAllow) => IconName::Check,
        Some(McpToolPolicy::NeedsApproval) => IconName::Hand,
        Some(McpToolPolicy::Disabled) => IconName::Ban,
        None => IconName::SlidersHorizontal,
    }
}

fn render_policy_dropdown(
    trigger_id: String,
    trigger_label: String,
    trigger_a11y: String,
    trigger_icon: IconName,
    disabled: bool,
    options: Vec<(String, String, McpToolPolicy, bool)>,
    theme: MonoTheme,
    on_select: impl Fn(McpToolPolicy, &mut App) + 'static,
) -> AnyElement {
    let select_options: Vec<SelectOption<McpToolPolicy>> = options
        .into_iter()
        .map(|(id, label, value, selected)| {
            SelectOption::new(id, label, value, selected).icon(policy_icon(Some(value)))
        })
        .collect();
    MonoDropdownSelect::new(trigger_id, trigger_label, select_options, theme)
        .variant(MonoButtonVariant::Field)
        .size(ControlSize::Default)
        .icon(trigger_icon)
        .aria_label(trigger_a11y)
        .align_end()
        .max_menu_width(POLICY_MENU_MAX)
        .max_menu_height(POLICY_MENU_MAX)
        .disabled(disabled)
        .on_select(move |value, _, cx| on_select(value, cx))
        .into_any_element()
}

pub(super) fn render_permissions_tab(
    view: &mut McpPage,
    server: &McpServerSummary,
    _statuses: &[McpServerStatus],
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let server_id = server.id;
    let busy = view.mcp.busy(server_id, cx);
    let query = view.mcp.tool_search.read(cx).value().trim().to_lowercase();

    let server_tools: Vec<McpToolInfo> = view
        .mcp
        .tools
        .iter()
        .filter(|tool| tool.server_id == server_id)
        .filter(|tool| {
            query.is_empty()
                || tool.display_title.to_lowercase().contains(&query)
                || tool.raw_name.to_lowercase().contains(&query)
                || tool.description.to_lowercase().contains(&query)
        })
        .cloned()
        .collect();

    let read_only_tools: Vec<McpToolInfo> = server_tools
        .iter()
        .filter(|t| t.is_read_only)
        .cloned()
        .collect();
    let write_tools: Vec<McpToolInfo> = server_tools
        .iter()
        .filter(|t| !t.is_read_only)
        .cloned()
        .collect();

    let search_input = view.mcp.tool_search.clone();
    let toolbar = div()
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .gap(metrics::SPACE_8)
        .child(
            div().flex_1().min_w(px(0.)).child(
                MonoInput::new(&search_input, *theme)
                    .size(ControlSize::Default)
                    .prefix(
                        Icon::new(IconName::Search)
                            .size(metrics::ICON_SIZE_SM)
                            .text_color(theme.fg_3),
                    )
                    .id("mcp-tools-search")
                    .aria_label(text("mcp.tools.searchPlaceholder")),
            ),
        )
        .child(
            MonoButton::new("mcp-refresh-tools-btn", text("mcp.tools.refresh"))
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Default)
                .icon(IconName::RefreshCw)
                .build(theme, cx)
                .disabled(!server.enabled || busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    run_connect(this, server_id, true, cx);
                })),
        );

    let mut content = div()
        .id("mcp-permissions-tab")
        .test_support()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_12)
        .child(toolbar);

    if let Some(err) = view.mcp.card_error.clone() {
        content = content.child(crate::settings::err_banner(
            "mcp-permissions-error",
            err,
            theme,
        ));
    }

    if server_tools.is_empty() {
        content = content.child(settings_empty_state(
            "mcp-tools-empty",
            IconName::Plug,
            text("mcp.tools.empty"),
            "",
            EmptyDensity::Compact,
            *theme,
        ));
        return content.into_any_element();
    }

    content = content
        .child(render_policy_group(
            view,
            server_id,
            true,
            &read_only_tools,
            busy,
            theme,
            text,
            cx,
        ))
        .child(render_policy_group(
            view,
            server_id,
            false,
            &write_tools,
            busy,
            theme,
            text,
            cx,
        ));

    content.into_any_element()
}

fn render_policy_group(
    view: &McpPage,
    server_id: i64,
    is_read_only: bool,
    tools: &[McpToolInfo],
    busy: bool,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let open = if is_read_only {
        view.mcp.read_group_open
    } else {
        view.mcp.write_group_open
    };
    let group_slug = if is_read_only { "readonly" } else { "write" };
    let heading_base = if is_read_only {
        text("mcp.group.readOnly")
    } else {
        text("mcp.group.writeActions")
    };
    let heading = format!("{heading_base} ({})", tools.len());

    let uniform_policy = tools.first().and_then(|first| {
        tools
            .iter()
            .all(|t| t.policy == first.policy)
            .then_some(first.policy)
    });
    let effective_icon_policy = match uniform_policy {
        Some(policy) => Some(policy),
        None if tools.is_empty() => Some(McpToolPolicy::default_for_read_only(is_read_only)),
        None => None,
    };
    let batch_display = match uniform_policy {
        Some(policy) => policy_label(policy, text),
        None if tools.is_empty() => {
            policy_label(McpToolPolicy::default_for_read_only(is_read_only), text)
        }
        None => text("mcp.policy.mixed"),
    };
    let option_items: Vec<(String, String, McpToolPolicy, bool)> = POLICY_OPTIONS
        .into_iter()
        .map(|p| {
            let id = match p {
                McpToolPolicy::AlwaysAllow => format!("mcp-group-opt-{group_slug}-allow"),
                McpToolPolicy::NeedsApproval => format!("mcp-group-opt-{group_slug}-ask"),
                McpToolPolicy::Disabled => format!("mcp-group-opt-{group_slug}-deny"),
            };
            (id, policy_label(p, text), p, uniform_policy == Some(p))
        })
        .collect();

    let batch_entity = cx.entity();
    let batch_select = render_policy_dropdown(
        format!("mcp-group-policy-{group_slug}"),
        batch_display,
        heading_base,
        policy_icon(effective_icon_policy),
        busy || tools.is_empty(),
        option_items,
        *theme,
        move |policy, cx| {
            batch_entity.update(cx, |this, cx| {
                set_group_policy(this, server_id, is_read_only, policy, cx);
            });
        },
    );

    let tool_rows: Vec<AnyElement> = tools
        .iter()
        .map(|tool| render_tool_permission_row(view, server_id, tool, busy, theme, text, cx))
        .collect();

    let toggle_entity = cx.entity();
    CollapsibleCard::new(
        SharedString::from(format!("mcp-group-{group_slug}")),
        SharedString::from(format!("mcp-group-toggle-{group_slug}")),
        heading,
        open,
        *theme,
    )
    .padded_rows(false)
    .header_trailing(batch_select)
    .on_toggle(move |next_open, _, cx| {
        toggle_entity.update(cx, |this, cx| {
            if is_read_only {
                this.mcp.read_group_open = next_open;
            } else {
                this.mcp.write_group_open = next_open;
            }
            cx.notify();
        });
    })
    .rows(tool_rows)
    .into_any_element()
}

fn render_tool_permission_row(
    view: &McpPage,
    server_id: i64,
    tool: &McpToolInfo,
    busy: bool,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let raw_name = tool.raw_name.clone();
    let slug = entity_id_suffix(&tool.qualified_name);
    let expanded = view.mcp.expanded_tools.contains(&tool.qualified_name);
    let title = if tool.display_title.trim().is_empty() {
        tool.raw_name.clone()
    } else {
        tool.display_title.clone()
    };

    let option_items: Vec<(String, String, McpToolPolicy, bool)> = POLICY_OPTIONS
        .into_iter()
        .map(|p| {
            let opt_id = match p {
                McpToolPolicy::AlwaysAllow => format!("mcp-tool-opt-{server_id}-{slug}-allow"),
                McpToolPolicy::NeedsApproval => format!("mcp-tool-opt-{server_id}-{slug}-ask"),
                McpToolPolicy::Disabled => format!("mcp-tool-opt-{server_id}-{slug}-deny"),
            };
            (opt_id, policy_label(p, text), p, tool.policy == p)
        })
        .collect();

    let policy_entity = cx.entity();
    let policy_raw_name = raw_name;
    let policy_select = render_policy_dropdown(
        format!("mcp-tool-policy-{server_id}-{slug}"),
        policy_label(tool.policy, text),
        title.clone(),
        policy_icon(Some(tool.policy)),
        busy,
        option_items,
        *theme,
        move |next_policy, cx| {
            let tool_name = policy_raw_name.clone();
            policy_entity.update(cx, |this, cx| {
                set_tool_policy(this, server_id, tool_name, next_policy, cx);
            });
        },
    );

    let toggle_key = tool.qualified_name.clone();
    let chevron_toggle_key = tool.qualified_name.clone();
    let single_line = div()
        .w_full()
        .min_h(TOOL_ROW_H)
        .px(metrics::SPACE_10)
        .flex_row_dir(cx)
        .items_center()
        .justify_between()
        .gap(metrics::SPACE_8)
        .child(
            InteractiveSurface::new(format!("mcp-tool-expand-{server_id}-{slug}"), *theme)
                .accessibility_label(title.clone())
                .aria_expanded(expanded)
                .rounded(metrics::RADIUS_SM)
                .hover(|s| s.bg(theme.surface_menu_hover))
                .active(|s| s.bg(theme.surface_button_active))
                .flex_1()
                .min_w(px(0.))
                .flex_row_dir(cx)
                .items_center()
                .justify_start()
                .gap(metrics::SPACE_8)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.mcp.expanded_tools.remove(&toggle_key) {
                        this.mcp.expanded_tools.insert(toggle_key.clone());
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(metrics::FONT_SIZE_SM)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg)
                        .child(title.clone().test_text(title.clone())),
                )
                .when(!tool.description.trim().is_empty(), |this| {
                    this.child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_start(cx)
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_3)
                            .child(tool.description.clone()),
                    )
                }),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_8)
                .child(policy_select)
                .child(
                    MonoButton::icon_only(
                        format!("mcp-tool-chevron-{server_id}-{slug}"),
                        disclosure_chevron(expanded, cx),
                        title,
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(ControlSize::Compact)
                    .tooltip(false)
                    .build(theme, cx)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.mcp.expanded_tools.remove(&chevron_toggle_key) {
                            this.mcp.expanded_tools.insert(chevron_toggle_key.clone());
                        }
                        cx.notify();
                    })),
                ),
        );

    let mut row = div()
        .id(SharedString::from(format!(
            "mcp-tool-row-{server_id}-{slug}"
        )))
        .test_support()
        .role(Role::ListItem)
        .flex()
        .flex_col()
        .child(single_line);

    if expanded {
        row = row.child(render_expanded_tool_details(
            server_id, &slug, tool, theme, text, cx,
        ));
    }

    row.into_any_element()
}

fn render_expanded_tool_details(
    server_id: i64,
    slug: &str,
    tool: &McpToolInfo,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let tool_name_label = text("mcp.tools.toolName");
    let inputs_label = text("mcp.tools.inputs");
    let no_inputs_label = text("mcp.tools.noInputs");
    let required_label = text("mcp.tools.required");
    let optional_label = text("mcp.tools.optional");

    let inputs_section = if tool.inputs.is_empty() {
        div()
            .text_size(metrics::FONT_SIZE_XS)
            .text_color(theme.fg_3)
            .child(no_inputs_label)
            .into_any_element()
    } else {
        let mut fields = div().flex().flex_col().gap(metrics::SPACE_8);
        for field in &tool.inputs {
            let req_text = if field.required {
                required_label.clone()
            } else {
                optional_label.clone()
            };
            let req_variant = if field.required {
                BadgeVariant::Warn
            } else {
                BadgeVariant::Neutral
            };
            fields = fields.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_2)
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .flex_wrap()
                            .items_center()
                            .gap(metrics::SPACE_8)
                            .child(InlineCodeChip::new(field.name.clone(), *theme))
                            .child(
                                div()
                                    .font_family(mono_font_family(cx))
                                    .text_size(metrics::FONT_SIZE_2XS)
                                    .text_color(theme.fg_3)
                                    .child(field.type_label.clone()),
                            )
                            .child(StatusBadge::new(
                                format!(
                                    "mcp-tool-input-req-{server_id}-{slug}-{}",
                                    entity_id_suffix(&field.name)
                                ),
                                req_text,
                                req_variant,
                                *theme,
                            )),
                    )
                    .when(!field.description.trim().is_empty(), |this| {
                        this.child(
                            div()
                                .text_size(metrics::FONT_SIZE_XS)
                                .text_color(theme.fg_2)
                                .child(field.description.clone()),
                        )
                    }),
            );
        }
        fields.into_any_element()
    };

    div()
        .id(SharedString::from(format!(
            "mcp-tool-details-{server_id}-{slug}"
        )))
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .child(Divider::horizontal(*theme))
        .when(!tool.description.trim().is_empty(), |this| {
            this.child(
                div()
                    .w_full()
                    .px(metrics::SPACE_16)
                    .py(metrics::SPACE_8)
                    .bg(theme.surface_card_subtle)
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_2)
                    .child(tool.description.clone()),
            )
            .child(Divider::horizontal(*theme))
        })
        .child(
            div()
                .w_full()
                .px(metrics::SPACE_16)
                .py(metrics::SPACE_10)
                .flex_row_dir(cx)
                .items_start()
                .gap(metrics::SPACE_24)
                .child(
                    div()
                        .w(DETAIL_NAME_COL_W)
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_4)
                        .child(
                            div()
                                .text_size(metrics::FONT_SIZE_XS)
                                .text_color(theme.fg_3)
                                .child(tool_name_label),
                        )
                        .child(InlineCodeChip::new(tool.raw_name.clone(), *theme)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_4)
                        .child(
                            div()
                                .text_size(metrics::FONT_SIZE_XS)
                                .text_color(theme.fg_3)
                                .child(inputs_label),
                        )
                        .child(inputs_section),
                ),
        )
        .into_any_element()
}
