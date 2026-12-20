//! Level-3 collection list for MCP Servers (`MCP 服务`) and Add MCP modal (visual-only, zero JSON import).

use super::*;

const ADD_MODAL_W: gpui_kit::Pixels = px(500.);
const ADD_MODAL_MAX_H: gpui_kit::Pixels = px(560.);
const MCP_SEARCH_W: gpui_kit::Pixels = px(220.);

fn connection_dot_color(state: McpConnectionState, theme: &MonoTheme) -> gpui_kit::Hsla {
    match state {
        McpConnectionState::Connected => theme.ok,
        McpConnectionState::Connecting | McpConnectionState::AuthRequired => theme.warn,
        McpConnectionState::Error => theme.err,
        McpConnectionState::Disconnected | McpConnectionState::Disabled => theme.fg_3,
    }
}

pub(super) fn render_mcp_list(
    view: &mut McpPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let locale = view.host.services().locale(cx);
    let query = view.mcp.search.read(cx).value().trim().to_lowercase();
    let servers: Vec<McpServerSummary> = view
        .mcp
        .servers
        .iter()
        .filter(|server| {
            query.is_empty()
                || server.name.to_lowercase().contains(&query)
                || server.url.to_lowercase().contains(&query)
        })
        .cloned()
        .collect();
    let statuses = view.mcp.statuses.clone();

    let mut rows: Vec<AnyElement> = Vec::new();
    let search = view.mcp.search.clone();
    let search_slot = div().w(MCP_SEARCH_W).min_w(px(0.)).flex_shrink_1().child(
        MonoInput::new(&search, *theme)
            .size(ControlSize::Default)
            .prefix(
                Icon::new(IconName::Search)
                    .size(metrics::ICON_SIZE_SM)
                    .text_color(theme.fg_3),
            )
            .id("mcp-search-input")
            .aria_label(text("mcp.search.placeholder")),
    );
    let refresh_btn = MonoButton::icon_only(
        "mcp-refresh-btn",
        IconName::RefreshCw,
        text("mcp.tools.refresh"),
    )
    .variant(MonoButtonVariant::Ghost)
    .size(ControlSize::Default)
    .build(theme, cx)
    .flex_shrink_0()
    .disabled(view.mcp.loading)
    .on_click(cx.listener(|this, _, _, cx| {
        reload(this, cx);
        cx.notify();
    }));

    let add_entity = cx.entity();
    rows.push(
        CollectionToolbar::new(
            "mcp-toolbar",
            "mcp-primary-add",
            text("mcp.addPrimary"),
            *theme,
        )
        .trailing(search_slot)
        .trailing(refresh_btn)
        .on_add(move |_, window, cx| {
            add_entity.update(cx, |this, cx| open_add_modal(this, window, cx));
        })
        .into_any_element(),
    );

    if let Some(error) = view.mcp.list_error.clone() {
        rows.push(
            div()
                .w_full()
                .px(metrics::SPACE_24)
                .pb(metrics::SPACE_12)
                .child(retry_banner(
                    "mcp-list-error",
                    text("mcp.section"),
                    error,
                    text("settings.retry"),
                    theme,
                    cx,
                    cx.listener(|this, _, _, cx| {
                        reload(this, cx);
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        );
    }

    if view.mcp.loading && view.mcp.servers.is_empty() {
        rows.push(LoadingRow::new("mcp-loading", text("mcp.loading"), *theme).into_any_element());
    } else if servers.is_empty() && !view.mcp.loading {
        rows.push(
            div()
                .w_full()
                .px(metrics::SPACE_24)
                .child(settings_empty_state(
                    "mcp-empty",
                    IconName::Plug,
                    text("mcp.empty.title"),
                    "",
                    EmptyDensity::Compact,
                    *theme,
                ))
                .into_any_element(),
        );
    } else {
        let mut card = CollectionCard::new("mcp-collection", *theme);
        for server in &servers {
            let id = server.id;
            let connection = status_of(&statuses, server);
            let tool_count = statuses
                .iter()
                .find(|s| s.server_id == id)
                .map(|s| usize::try_from(s.tool_count.max(0)).unwrap_or(0))
                .unwrap_or_else(|| view.mcp.tools.iter().filter(|t| t.server_id == id).count());
            let busy = view.mcp.busy(id, cx);
            let pill_label = server_status_pill_label(connection, tool_count, locale, text);
            let badge = StatusBadge::new(
                format!("mcp-row-status-{id}"),
                pill_label,
                state_badge_variant(connection),
                *theme,
            )
            .dot(true);
            let switch = MonoSwitch::new(SharedString::from(format!("mcp-toggle-{id}")), *theme)
                .checked(server.enabled)
                .disabled(busy)
                .accessibility_label(format!("{} {}", text("mcp.enabled.toggle"), server.name))
                .on_click(cx.listener(move |this, checked, _, cx| {
                    set_enabled(this, id, *checked, cx);
                }));
            let dot = StatusDot::new(
                SharedString::from(format!("mcp-dot-{id}")),
                connection_dot_color(connection, theme),
            )
            .pulse(connection == McpConnectionState::Connecting);
            let click_entity = cx.entity();
            card = card.row(
                EntityListRow::new(format!("mcp-row-{id}"), server.name.clone(), *theme)
                    .icon(IconName::Plug)
                    .title_indicator(dot)
                    .subtitle(server.url.clone())
                    .trailing(badge)
                    .trailing(switch)
                    .on_click(move |_, window, cx| {
                        click_entity.update(cx, |this, cx| {
                            focus_server(this, id, window, cx);
                            cx.notify();
                        });
                    }),
            );
        }
        rows.push(card.into_any_element());
    }

    div()
        .id("mcp-workbench")
        .test_support()
        .flex_1()
        .w_full()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .child(full_width_list_shell(
            "mcp-list",
            text("mcp.list.label"),
            &view.navigation.scroll,
            rows,
        ))
        .into_any_element()
}

pub(in crate::settings) fn render_add_mcp_modal(
    view: &mut McpPage,
    theme: &MonoTheme,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let locale = view.host.services().locale(cx);
    let text = |key: &str| rv_i18n::t(locale, key).to_owned();
    let title = text("mcp.form.addTitle");
    let auth = view.mcp.auth;
    let allow = view.mcp.allow_insecure;
    let saving = view.mcp.saving;
    let error = view.mcp.card_error.clone();
    let name_input = view.mcp.add_name.clone();
    let url_input = view.mcp.add_url.clone();
    let token_input = view.mcp.add_token.clone();
    let client_id_input = view.mcp.client_id.clone();
    let client_secret_input = view.mcp.client_secret.clone();
    let state = view.host.clone();
    let save_state = state.clone();
    let enter_state = state;
    let close_entity = cx.entity();

    let mut body = div()
        .id("mcp-add-form")
        .test_support()
        .role(Role::Form)
        .aria_label(title.clone())
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                save_server(this, &enter_state, window, cx);
                cx.stop_propagation();
            }
        }))
        .flex()
        .flex_col()
        .gap(metrics::SPACE_12)
        .overflow_y_scroll()
        .child(labeled_input_required(
            "mcp-add-name",
            text("mcp.form.name.label"),
            &name_input,
            false,
            true,
            Some(("mcp-add-name-error", &view.mcp.field_errors[0])),
            theme,
        ))
        .child(labeled_input_required(
            "mcp-add-url",
            text("mcp.form.url.label"),
            &url_input,
            false,
            true,
            Some(("mcp-add-url-error", &view.mcp.field_errors[1])),
            theme,
        ))
        .child(
            MonoSwitch::new("mcp-add-insecure", *theme)
                .checked(allow)
                .disabled(saving)
                .label(text("mcp.form.allowInsecureHttp"))
                .on_click(cx.listener(|this, checked, _, cx| {
                    this.mcp.allow_insecure = *checked;
                    this.mcp.field_errors[1] = None;
                    cx.notify();
                })),
        )
        .child(
            FormField::new(text("mcp.form.auth.label"), *theme)
                .id("mcp-add-auth-field")
                .control(auth_select_control(
                    view,
                    "mcp-add-auth-options",
                    saving,
                    theme,
                    &text,
                )),
        );

    match auth {
        McpAuthKind::Auto | McpAuthKind::None => {}
        McpAuthKind::Token => {
            body = body.child(form_field(
                "mcp-add-token",
                text("mcp.form.token.label"),
                &token_input,
                true,
                theme,
            ));
        }
        McpAuthKind::Headers => {
            body = body.child(headers_editor(view, theme, &text, cx));
        }
        McpAuthKind::Oauth => {
            body = body
                .child(form_field(
                    "mcp-client-id",
                    text("mcp.form.oauth.clientId.label"),
                    &client_id_input,
                    false,
                    theme,
                ))
                .child(form_field(
                    "mcp-client-secret",
                    text("mcp.form.oauth.clientSecret.label"),
                    &client_secret_input,
                    true,
                    theme,
                ));
        }
    }

    if let Some(err) = error {
        body = body.child(err_banner("mcp-add-error", err, theme));
    }

    let required_empty = input_text(&name_input, cx).trim().is_empty()
        || input_text(&url_input, cx).trim().is_empty();
    let footer = ModalFooter::new()
        .child(
            MonoButton::new("mcp-add-cancel", text("mcp.cancel"))
                .variant(MonoButtonVariant::Ghost)
                .build(theme, cx)
                .on_click(cx.listener(|this, _, window, cx| close_add_modal(this, window, cx))),
        )
        .child(
            MonoButton::new(
                "mcp-add-save",
                text(if saving {
                    "mcp.form.saving"
                } else {
                    "mcp.form.save"
                }),
            )
            .variant(MonoButtonVariant::Primary)
            .build(theme, cx)
            .disabled(saving || required_empty)
            .on_click(cx.listener(move |this, _, window, cx| {
                save_server(this, &save_state, window, cx);
            })),
        );

    let initial_focus = name_input.read(cx).focus_handle(cx);
    ModalDialog::new("mcp-add-modal", *theme)
        .open(true)
        .stacked(true)
        .width(ADD_MODAL_W)
        .max_width(gpui_kit::relative(1.0))
        .max_height(ADD_MODAL_MAX_H)
        .focus_handle(view.mcp.add_modal_focus.clone())
        .initial_focus(initial_focus)
        .accessibility_label(title.clone())
        .header(ModalHeader::new(title, *theme))
        .footer(footer)
        .on_close(move |window, cx| {
            close_entity.update(cx, |this, cx| close_add_modal(this, window, cx));
        })
        .child(body)
        .into_any_element()
}
