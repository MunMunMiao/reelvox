use super::*;
use rv_ui_kit::components::MonoSwitch;

/// Width of the MCP server list pane.
const LIST_PANE_W: gpui_kit::Pixels = px(280.);

pub(super) fn list_pane(
    view: &McpPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
    narrow: bool,
) -> AnyElement {
    let servers = view.mcp.servers.clone();
    let statuses = view.mcp.statuses.clone();
    let selected = view.mcp.selected;
    let mut rows: Vec<AnyElement> = Vec::new();
    if view.mcp.selected.is_none() && !view.mcp.adding {
        rows.push(
            div()
                .flex_shrink_0()
                .border_b(px(1.))
                .border_color(theme.border)
                .child(rv_plugin_api::settings::settings_list_intro(
                    "mcp",
                    text("mcp.description"),
                    text("mcp.add"),
                    theme,
                    cx,
                    cx.listener(|view, _, window, cx| {
                        open_add(view, window, cx);
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        );
    }
    if let Some(error) = view.mcp.list_error.as_ref().or_else(|| {
        if selected.is_none() && !view.mcp.adding {
            view.mcp.card_error.as_ref()
        } else {
            None
        }
    }) {
        rows.push(
            retry_banner(
                "mcp-list-error",
                text("mcp.section"),
                error.clone(),
                text("settings.retry"),
                theme,
                cx,
                cx.listener(|view, _, _, cx| {
                    view.mcp.card_error = None;
                    reload(view, cx);
                    cx.notify();
                }),
            )
            .into_any_element(),
        );
    }
    if view.mcp.loading {
        rows.push(settings_loading_row(
            "mcp-loading",
            text("mcp.loading"),
            theme,
            cx,
        ));
    }
    if servers.is_empty() && !view.mcp.loading {
        rows.push(settings_empty_state(
            "mcp-empty",
            IconName::Network,
            text("mcp.empty.title"),
            text("mcp.empty.body"),
            EmptyDensity::Compact,
            *theme,
        ));
    }
    for server in servers {
        let id = server.id;
        view.navigation.reveal_row(selected == Some(id), rows.len());
        let enabled = server.enabled;
        let connection = status_of(&statuses, &server);
        let badges = div()
            .flex_row_dir(cx)
            .flex_wrap()
            .gap_1()
            .child(
                StatusBadge::new(
                    if selected == Some(id) {
                        format!("mcp-list-status-{id}")
                    } else {
                        format!("mcp-status-{id}")
                    },
                    state_label(connection, text),
                    state_badge_variant(connection),
                    *theme,
                )
                .dot(true),
            )
            .child(StatusBadge::new(
                format!("mcp-auth-{id}"),
                auth_kind_label(server.auth_kind, text),
                BadgeVariant::Neutral,
                *theme,
            ))
            .children(secret_status_badge(
                format!("mcp-secret-{id}"),
                &server,
                theme,
                text,
            ));
        rows.push(
            rv_plugin_api::settings::settings_entity_row(
                rv_plugin_api::settings::EntityRow {
                    id: format!("mcp-server-row-{id}").into(),
                    title: server.name.clone().into(),
                    subtitle: server.url.clone().into(),
                    selected: selected == Some(id),
                    icon: Some(IconName::Plug),
                },
                theme,
                cx,
                badges,
                MonoSwitch::new(SharedString::from(format!("mcp-toggle-{id}")), *theme)
                    .checked(enabled)
                    .disabled(view.mcp.busy(id, cx))
                    .accessibility_label(format!("{} {}", text("mcp.enabled.toggle"), server.name))
                    .on_click(cx.listener(move |this, checked, _window, cx| {
                        set_enabled(this, id, *checked, cx);
                    })),
                cx.listener(move |this, _event, window, cx| {
                    focus_server(this, id, window, cx);
                    cx.notify();
                }),
            )
            .into_any_element(),
        );
    }
    div()
        .id("mcp-server-list")
        .min_w(px(0.))
        .role(Role::Group)
        .aria_label(text("mcp.list.label"))
        .when(narrow, |list| list.flex_1())
        .when(!narrow, |list| {
            list.w(LIST_PANE_W).flex_shrink_0().border_e(px(1.), cx)
        })
        .h_full()
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .track_scroll(&view.navigation.scroll)
        .border_color(theme.border)
        .children(rows)
        .test_support()
        .into_any_element()
}
