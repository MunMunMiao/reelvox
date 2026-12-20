//! Level-4 MCP detail (`DetailPageScaffold` + `UnderlineTabs`) and `连接配置` tab (5-mode `MonoSelect` auth + per-server proxy).

use super::*;

pub(super) fn render_server_detail(
    view: &mut McpPage,
    server: &McpServerSummary,
    statuses: &[McpServerStatus],
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let id = server.id;
    let locale = view.host.services().locale(cx);
    let busy = view.mcp.busy(id, cx);
    let connection = status_of(statuses, server);
    let tool_count = statuses
        .iter()
        .find(|s| s.server_id == id)
        .map(|s| usize::try_from(s.tool_count.max(0)).unwrap_or(0))
        .unwrap_or_else(|| view.mcp.tools.iter().filter(|t| t.server_id == id).count());
    let status_pill_label = server_status_pill_label(connection, tool_count, locale, text);
    let tab = view.mcp.detail_tab;
    let selected_ix = match tab {
        McpDetailTab::Connection => 0,
        McpDetailTab::Permissions => 1,
    };
    let entity_for_tabs = cx.entity();
    let back_entity = cx.entity();

    let body = match tab {
        McpDetailTab::Connection => render_connection_tab(view, server, statuses, theme, text, cx),
        McpDetailTab::Permissions => {
            permissions::render_permissions_tab(view, server, statuses, theme, text, cx)
        }
    };

    DetailPageScaffold::new(
        SharedString::from(format!("mcp-server-detail-{id}")),
        "mcp-detail-back",
        text("mcp.back"),
        server.name.clone(),
        "mcp-detail-scroll",
        view.mcp.detail_scroll.clone(),
        *theme,
    )
    .icon(IconName::Plug)
    .subtitle(server.url.clone())
    .on_back(move |_, window, cx| {
        back_entity.update(cx, |this, cx| exit_server_detail(this, window, cx));
    })
    .header_action(
        StatusBadge::new(
            format!("mcp-status-{id}"),
            status_pill_label,
            state_badge_variant(connection),
            *theme,
        )
        .dot(true),
    )
    .header_action(
        MonoSwitch::new(
            SharedString::from(format!("mcp-detail-enabled-{id}")),
            *theme,
        )
        .checked(server.enabled)
        .disabled(busy)
        .accessibility_label(format!("{} {}", text("mcp.enabled.toggle"), server.name))
        .on_click(cx.listener(move |this, checked, _, cx| {
            set_enabled(this, id, *checked, cx);
        })),
    )
    .tabs(
        "mcp-detail-tabs",
        vec![
            UnderlineTab::new("mcp-tab-connection", text("mcp.tabs.connection")),
            UnderlineTab::new("mcp-tab-permissions", text("mcp.tabs.permissions")),
        ],
        selected_ix,
        move |ix, _, cx| {
            entity_for_tabs.update(cx, |this, cx| {
                this.mcp.detail_tab = if ix == 0 {
                    McpDetailTab::Connection
                } else {
                    McpDetailTab::Permissions
                };
                cx.notify();
            });
        },
    )
    .body_child(body)
    .into_any_element()
}

fn render_connection_tab(
    view: &mut McpPage,
    server: &McpServerSummary,
    statuses: &[McpServerStatus],
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let id = server.id;
    let status = statuses.iter().find(|s| s.server_id == id);
    let connection = status_of(statuses, server);
    let connected = connection == McpConnectionState::Connected;
    let busy = view.mcp.busy(id, cx);
    let oauth_phase = view
        .mcp
        .oauth
        .read(cx)
        .pending
        .get(&id)
        .map(|req| &req.phase);
    let oauth_waiting = matches!(oauth_phase, Some(OAuthPhase::Waiting(_)));
    let oauth_note = if oauth_waiting {
        Some("mcp.oauth.waiting")
    } else if matches!(oauth_phase, Some(OAuthPhase::Cancelling)) {
        Some("mcp.oauth.cancelled")
    } else {
        view.mcp.oauth_note
    };

    let auth = view.mcp.auth;
    let allow = view.mcp.allow_insecure;
    let armed = view.mcp.delete_armed;
    let error = view.mcp.card_error.clone();
    let edit_name = view.mcp.edit_name.clone();
    let edit_url = view.mcp.edit_url.clone();
    let edit_token = view.mcp.edit_token.clone();
    let edit_client_id = view.mcp.edit_client_id.clone();
    let edit_client_secret = view.mcp.edit_client_secret.clone();
    let state = view.host.clone();
    let save_state = state.clone();
    let enter_state = state;
    let copy_auth_label = format!(
        "{} {}",
        view.host.t("agent.code.copy", cx),
        text("mcp.server.url")
    );
    let copy_auth_url = server.url.clone();

    let status_bar = Panel::new(*theme)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .flex_row_dir(cx)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_8)
                .child(
                    div()
                        .flex_row_dir(cx)
                        .flex_wrap()
                        .items_center()
                        .gap(metrics::SPACE_8)
                        .child(StatusBadge::new(
                            format!("mcp-detail-auth-{id}"),
                            auth_kind_label(server.auth_kind, text),
                            BadgeVariant::Neutral,
                            *theme,
                        ))
                        .when(
                            !matches!(server.auth_kind, McpAuthKind::None | McpAuthKind::Auto),
                            |this| {
                                let (key, variant) = if server.secret_configured {
                                    ("providers.key.configured", BadgeVariant::Ok)
                                } else {
                                    ("providers.key.missing", BadgeVariant::Warn)
                                };
                                this.child(StatusBadge::new(
                                    format!("mcp-detail-secret-{id}"),
                                    text(key),
                                    variant,
                                    *theme,
                                ))
                            },
                        ),
                )
                .child(
                    div()
                        .flex_row_dir(cx)
                        .flex_wrap()
                        .items_center()
                        .gap(metrics::SPACE_8)
                        .when(connected, |this| {
                            this.child(
                                MonoButton::new("mcp-reconnect-btn", text("mcp.reconnect"))
                                    .variant(MonoButtonVariant::Secondary)
                                    .size(ControlSize::Default)
                                    .build(theme, cx)
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        run_connect(this, id, true, cx);
                                    })),
                            )
                            .child(
                                MonoButton::new("mcp-disconnect-btn", text("mcp.disconnect"))
                                    .variant(MonoButtonVariant::Ghost)
                                    .size(ControlSize::Default)
                                    .build(theme, cx)
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        run_connect(this, id, false, cx);
                                    })),
                            )
                        })
                        .when(!connected, |this| {
                            let label = if busy && !oauth_waiting {
                                text("mcp.connect.running")
                            } else {
                                text("mcp.connect")
                            };
                            this.child(
                                MonoButton::new("mcp-connect-btn", label)
                                    .variant(MonoButtonVariant::Secondary)
                                    .size(ControlSize::Default)
                                    .build(theme, cx)
                                    .disabled(!server.enabled || busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        run_connect(this, id, true, cx);
                                    })),
                            )
                        })
                        .when(
                            auth == McpAuthKind::Oauth
                                || server.auth_kind == McpAuthKind::Oauth
                                || connection == McpConnectionState::AuthRequired,
                            |this| {
                                if oauth_waiting {
                                    this.child(
                                        MonoClipboard::new("mcp-oauth-copy-url", *theme)
                                            .size(ControlSize::Default)
                                            .label(copy_auth_label.clone())
                                            .value(copy_auth_url.clone()),
                                    )
                                    .child(
                                        MonoButton::new(
                                            "mcp-oauth-cancel-btn",
                                            text("mcp.oauth.cancel"),
                                        )
                                        .variant(MonoButtonVariant::Ghost)
                                        .size(ControlSize::Default)
                                        .build(theme, cx)
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cancel_oauth(this, id, cx);
                                            }),
                                        ),
                                    )
                                } else {
                                    this.child(
                                        MonoButton::new(
                                            "mcp-oauth-start-btn",
                                            text("mcp.oauth.start"),
                                        )
                                        .variant(MonoButtonVariant::Primary)
                                        .size(ControlSize::Default)
                                        .build(theme, cx)
                                        .disabled(busy)
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                start_oauth(this, id, cx);
                                            }),
                                        ),
                                    )
                                }
                            },
                        ),
                ),
        )
        .when(!server.header_names.is_empty(), |this| {
            this.child(info_line(
                text("mcp.form.headers.configured"),
                server.header_names.join(", "),
                theme,
                cx,
            ))
        });

    let mut form = div()
        .id("mcp-connection-form")
        .test_support()
        .role(Role::Form)
        .aria_label(server.name.clone())
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                save_connection(this, &enter_state, id, window, cx);
                cx.stop_propagation();
            }
        }))
        .flex()
        .flex_col()
        .gap(metrics::SPACE_16)
        .child(status_bar);

    if let Some(last_err) = status.and_then(|s| s.last_error.as_deref())
        && oauth_note != Some("mcp.oauth.cancelled")
        && last_err != "OAuth authorization cancelled"
    {
        form = form.child(err_banner("mcp-last-error", last_err.to_owned(), theme));
    }
    if let Some(err) = error {
        form = form.child(err_banner("mcp-card-error", err, theme));
    }
    if let Some(note_key) = oauth_note {
        let mut banner = AlertBanner::new(
            "mcp-oauth-note",
            AlertTone::Info,
            text(note_key),
            "",
            *theme,
        )
        .compact();
        if oauth_waiting {
            banner = banner.action(
                MonoClipboard::new("mcp-oauth-note-copy-url", *theme)
                    .size(ControlSize::Compact)
                    .label(copy_auth_label)
                    .value(copy_auth_url),
            );
        }
        form = form.child(banner.into_any_element());
    }

    form = form
        .child(labeled_input_required(
            "mcp-edit-name",
            text("mcp.form.name.label"),
            &edit_name,
            false,
            true,
            Some(("mcp-edit-name-error", &view.mcp.field_errors[0])),
            theme,
        ))
        .child(labeled_input_required(
            "mcp-edit-url",
            text("mcp.form.url.label"),
            &edit_url,
            false,
            true,
            Some(("mcp-edit-url-error", &view.mcp.field_errors[1])),
            theme,
        ))
        .child(
            MonoSwitch::new("mcp-edit-insecure", *theme)
                .checked(allow)
                .disabled(busy)
                .label(text("mcp.form.allowInsecureHttp"))
                .on_click(cx.listener(|this, checked, _, cx| {
                    this.mcp.allow_insecure = *checked;
                    this.mcp.field_errors[1] = None;
                    cx.notify();
                })),
        )
        .child(
            FormField::new(text("mcp.form.auth.label"), *theme)
                .id("mcp-auth-field")
                .control(auth_select_control(
                    view,
                    "mcp-auth-options",
                    busy,
                    theme,
                    text,
                )),
        );

    match auth {
        McpAuthKind::Auto | McpAuthKind::None => {}
        McpAuthKind::Token => {
            form = form.child(form_field(
                "mcp-edit-secret",
                text("mcp.form.token.label"),
                &edit_token,
                true,
                theme,
            ));
        }
        McpAuthKind::Headers => {
            form = form.child(headers_editor(view, theme, text, cx));
        }
        McpAuthKind::Oauth => {
            form = form
                .child(form_field(
                    "mcp-edit-client-id",
                    text("mcp.form.oauth.clientId.label"),
                    &edit_client_id,
                    false,
                    theme,
                ))
                .child(form_field(
                    "mcp-edit-secret",
                    text("mcp.form.oauth.clientSecret.label"),
                    &edit_client_secret,
                    true,
                    theme,
                ));
        }
    }

    form = form.child(render_proxy_section(view, busy, theme, text, cx));

    let save_label = text(if view.mcp.saving {
        "mcp.form.saving"
    } else {
        "mcp.form.save"
    });
    form = form
        .child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_8)
                .child(
                    MonoButton::new("mcp-connection-save", save_label)
                        .variant(MonoButtonVariant::Primary)
                        .build(theme, cx)
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            save_connection(this, &save_state, id, window, cx);
                        })),
                ),
        )
        .child(Divider::horizontal(*theme))
        .child(
            InlineConfirm::new(
                "mcp-delete-btn",
                text("mcp.delete.body"),
                &view.mcp.delete_focus,
                *theme,
            )
            .armed(armed)
            .disabled(busy)
            .trigger(
                text("mcp.delete"),
                Some(format!("{} {}", text("mcp.delete"), server.name).into()),
            )
            .confirm_button(
                "mcp-delete-confirm",
                text("mcp.delete.action"),
                Some(format!("{} {}", text("mcp.delete.action"), server.name).into()),
            )
            .cancel_button("mcp-delete-cancel", text("mcp.cancel"))
            .on_arm(cx.listener(|this, _, _, cx| {
                this.mcp.delete_armed = true;
                cx.notify();
            }))
            .on_confirm(cx.listener(move |this, _, window, cx| {
                delete_server(this, id, window, cx);
            }))
            .on_cancel(cx.listener(|this, _, _, cx| {
                this.mcp.delete_armed = false;
                cx.notify();
            })),
        );

    form.into_any_element()
}

fn render_proxy_section(
    view: &McpPage,
    busy: bool,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let mode = view.mcp.proxy_mode;
    let protocol = view.mcp.proxy_protocol;
    let auth_enabled = view.mcp.proxy_auth_enabled;
    let host_input = view.mcp.proxy_host.clone();
    let port_input = view.mcp.proxy_port.clone();
    let user_input = view.mcp.proxy_username.clone();
    let pass_input = view.mcp.proxy_password.clone();
    let bypass_input = view.mcp.proxy_bypass.clone();

    let mode_entity = cx.entity();
    let mode_tabs = segmented_tabs_control(
        ("mcp-proxy-mode-options", text("mcp.proxy.label")),
        PROXY_MODE_OPTIONS.map(|m| {
            let tab_id = match m {
                McpProxyMode::FollowGlobal => "mcp-proxy-follow-global",
                McpProxyMode::Direct => "mcp-proxy-direct",
                McpProxyMode::System => "mcp-proxy-system",
                McpProxyMode::Custom => "mcp-proxy-custom",
            };
            (tab_id, proxy_mode_label(m, text), m)
        }),
        mode,
        theme,
        move |next_mode, cx| {
            mode_entity.update(cx, |this, cx| {
                this.mcp.proxy_mode = next_mode;
                cx.notify();
            });
        },
    );

    let mut section = Panel::new(*theme)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_12)
        .child(FieldLabel::new(text("mcp.proxy.label"), *theme))
        .child(mode_tabs);

    if mode == McpProxyMode::Custom {
        let proto_entity = cx.entity();
        let proto_tabs = segmented_tabs_control(
            ("mcp-proxy-protocol-options", text("mcp.proxy.protocol")),
            PROXY_PROTOCOLS.map(|p| {
                let tab_id = match p {
                    CustomProxyProtocol::Http => "mcp-proxy-proto-http",
                    CustomProxyProtocol::Https => "mcp-proxy-proto-https",
                    CustomProxyProtocol::Socks5 => "mcp-proxy-proto-socks5",
                };
                (tab_id, proxy_protocol_label(p).to_owned(), p)
            }),
            protocol,
            theme,
            move |next_proto, cx| {
                proto_entity.update(cx, |this, cx| {
                    this.mcp.proxy_protocol = next_proto;
                    cx.notify();
                });
            },
        );

        section = section
            .child(
                FormField::new(text("mcp.proxy.protocol"), *theme)
                    .id("mcp-proxy-protocol-field")
                    .control(proto_tabs),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_8)
                    .child(div().flex_1().min_w(px(0.)).child(form_field(
                        "mcp-proxy-host",
                        text("mcp.proxy.host"),
                        &host_input,
                        false,
                        theme,
                    )))
                    .child(div().flex_1().min_w(px(0.)).child(form_field(
                        "mcp-proxy-port",
                        text("mcp.proxy.port"),
                        &port_input,
                        false,
                        theme,
                    ))),
            )
            .child(
                MonoSwitch::new("mcp-proxy-auth-toggle", *theme)
                    .checked(auth_enabled)
                    .disabled(busy)
                    .label(text("mcp.proxy.auth"))
                    .on_click(cx.listener(|this, checked, _, cx| {
                        this.mcp.proxy_auth_enabled = *checked;
                        cx.notify();
                    })),
            )
            .when(auth_enabled, |this| {
                this.child(
                    div()
                        .flex_row_dir(cx)
                        .gap(metrics::SPACE_8)
                        .child(div().flex_1().min_w(px(0.)).child(form_field(
                            "mcp-proxy-username",
                            text("mcp.proxy.username"),
                            &user_input,
                            false,
                            theme,
                        )))
                        .child(div().flex_1().min_w(px(0.)).child(form_field(
                            "mcp-proxy-password",
                            text("mcp.proxy.password"),
                            &pass_input,
                            true,
                            theme,
                        ))),
                )
            })
            .child(form_field(
                "mcp-proxy-bypass",
                text("mcp.proxy.bypass"),
                &bypass_input,
                false,
                theme,
            ));
    }

    section.into_any_element()
}
