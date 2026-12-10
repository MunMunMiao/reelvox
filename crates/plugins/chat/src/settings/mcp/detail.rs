//! MCP server detail card, edit form, tool toggles, and JSON import modal.
use rv_ui_kit::components::MonoSwitch;
use rv_ui_kit::components::MonoTextarea;
use rv_ui_kit::components::{FieldLabel, InlineConfirm, MonoButton, Panel, SurfaceCard};

use super::*;
use rv_ui_kit::theme::metrics;

/// MCP JSON import dialog geometry.
const IMPORT_DIALOG_W: gpui_kit::Pixels = px(520.);
const IMPORT_DIALOG_MAX_H: gpui_kit::Pixels = px(460.);
const IMPORT_JSON_INPUT_H: gpui_kit::Rems = gpui_kit::rems(160. / rv_core::REM_BASE_PX);

pub(super) fn server_detail(
    view: &mut McpPage,
    server: &McpServerSummary,
    statuses: &[McpServerStatus],
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let id = server.id;
    let status = statuses.iter().find(|status| status.server_id == id);
    let connection = status_of(statuses, server);
    let connected = connection == McpConnectionState::Connected;
    let busy = view.mcp.busy(id, cx);
    let oauth_phase = view
        .mcp
        .oauth
        .read(cx)
        .pending
        .get(&id)
        .map(|request| &request.phase);
    let oauth_waiting = matches!(oauth_phase, Some(OAuthPhase::Waiting(_)));
    let editing = view.mcp.editing;
    let armed = view.mcp.delete_armed;
    let oauth = if oauth_waiting {
        Some("mcp.oauth.waiting")
    } else if matches!(oauth_phase, Some(OAuthPhase::Cancelling)) {
        Some("mcp.oauth.cancelled")
    } else {
        view.mcp.oauth_note
    };
    let error = view.mcp.card_error.clone();
    let tools: Vec<McpToolInfo> = view
        .mcp
        .tools
        .iter()
        .filter(|tool| tool.server_id == id)
        .cloned()
        .collect();
    let state = view.host.clone();
    let mut blocks: Vec<AnyElement> = Vec::new();
    if let Some(message) = status.and_then(|status| status.last_error.as_deref())
        && oauth != Some("mcp.oauth.cancelled")
        && message != "OAuth authorization cancelled"
    {
        blocks.push(banner("mcp-last-error", message, theme));
    }
    if let Some(message) = error {
        blocks.push(banner("mcp-card-error", &message, theme));
    }
    if let Some(message) = oauth {
        blocks.push(
            AlertBanner::new("mcp-oauth-note", AlertTone::Info, text(message), "", *theme)
                .compact()
                .into_any_element(),
        );
    }
    blocks.push(
        div()
            .flex_row_dir(cx)
            .flex_wrap()
            .gap_1()
            .when(connected, |this| {
                this.child(action_button(
                    "mcp-disconnect-btn",
                    text("mcp.disconnect"),
                    busy,
                    theme,
                    cx,
                    cx.listener(move |this, _event, _window, cx| run_connect(this, id, false, cx)),
                ))
                .child(action_button(
                    "mcp-refresh-btn",
                    mcp_helpers::refresh_tools_label(state.services().locale(cx)),
                    busy,
                    theme,
                    cx,
                    cx.listener(move |this, _, _, cx| run_connect(this, id, true, cx)),
                ))
            })
            .when(!connected, |this| {
                let label = if busy && !oauth_waiting {
                    text("mcp.connect.running")
                } else {
                    text("mcp.connect")
                };
                this.child(action_button(
                    "mcp-connect-btn",
                    label,
                    !server.enabled || busy,
                    theme,
                    cx,
                    cx.listener(move |this, _event, _window, cx| run_connect(this, id, true, cx)),
                ))
            })
            .when(server.auth_kind == McpAuthKind::Oauth, |this| {
                if oauth_waiting {
                    this.child(action_button(
                        "mcp-oauth-cancel-btn",
                        text("mcp.oauth.cancel"),
                        false,
                        theme,
                        cx,
                        cx.listener(move |this, _event, _window, cx| cancel_oauth(this, id, cx)),
                    ))
                } else {
                    this.child(action_button(
                        "mcp-oauth-start-btn",
                        text("mcp.oauth.start"),
                        busy,
                        theme,
                        cx,
                        cx.listener(move |this, _event, _window, cx| start_oauth(this, id, cx)),
                    ))
                }
            })
            .child(
                action_button(
                    "mcp-edit-btn",
                    text("mcp.edit"),
                    busy,
                    theme,
                    cx,
                    cx.listener(move |this, _event, window, cx| begin_edit(this, id, window, cx)),
                )
                .accessibility_label(format!("{} {}", text("mcp.edit"), server.name))
                .aria_expanded(editing),
            )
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
                .on_arm(cx.listener(|this, _event, _window, cx| {
                    this.mcp.delete_armed = true;
                    cx.notify();
                }))
                .on_confirm(
                    cx.listener(move |this, _event, window, cx| {
                        delete_server(this, id, window, cx)
                    }),
                )
                .on_cancel(cx.listener(|this, _event, _window, cx| {
                    this.mcp.delete_armed = false;
                    cx.notify();
                })),
            )
            .into_any_element(),
    );
    let enabled = server.enabled;
    blocks.insert(
        0,
        div()
            .flex_row_dir(cx)
            .flex_wrap()
            .gap_1()
            .child(
                StatusBadge::new(
                    format!("mcp-status-{id}"),
                    state_label(connection, text),
                    state_badge_variant(connection),
                    *theme,
                )
                .dot(true),
            )
            .child(StatusBadge::new(
                format!("mcp-detail-auth-{id}"),
                auth_kind_label(server.auth_kind, text),
                BadgeVariant::Neutral,
                *theme,
            ))
            .children(secret_status_badge(
                format!("mcp-detail-secret-{id}"),
                server,
                theme,
                text,
            ))
            .items_center()
            .child(
                MonoSwitch::new(
                    SharedString::from(format!("mcp-detail-enabled-{id}")),
                    *theme,
                )
                .checked(enabled)
                .disabled(busy)
                .label(text("mcp.form.enabled.label"))
                .accessibility_label(text("mcp.enabled.toggle"))
                .on_click(cx.listener(move |this, checked, _window, cx| {
                    set_enabled(this, id, *checked, cx);
                })),
            )
            .into_any_element(),
    );
    let mut metadata: Vec<AnyElement> = Vec::new();
    metadata
        .push(info_line(text("mcp.server.url"), server.url.clone(), theme, cx).into_any_element());
    metadata.push(
        info_line(
            text("mcp.server.auth"),
            auth_kind_label(server.auth_kind, text),
            theme,
            cx,
        )
        .into_any_element(),
    );
    let tool_prefix = if editing {
        prefix(&read_input(&view.mcp.edit_name, cx))
    } else {
        prefix(&server.name)
    };
    metadata.push(
        div()
            .id("mcp-tool-prefix")
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(theme.fg)
            .aria_label(SharedString::from(tool_prefix.clone()))
            .child(tool_prefix)
            .test_support()
            .into_any_element(),
    );
    if !server.header_names.is_empty() {
        let names = server.header_names.join(", ");
        metadata.push(
            div()
                .id("mcp-configured-headers")
                .aria_label(names.clone())
                .child(info_line(
                    text("mcp.form.headers.configured"),
                    names,
                    theme,
                    cx,
                ))
                .test_support()
                .into_any_element(),
        );
    }
    blocks.push(
        Panel::new(*theme)
            .flex_shrink_0()
            .children(metadata)
            .into_any_element(),
    );
    if editing {
        blocks.push(edit_form(view, server, theme, text, &state, cx));
    }
    blocks.push(tools_block(view, id, &tools, theme, text, cx));
    div()
        .id(SharedString::from(format!("mcp-server-detail-{id}")))
        .flex_1()
        .min_w(px(0.))
        .p(metrics::SPACE_24)
        .flex()
        .flex_col()
        .gap_3()
        .overflow_y_scroll()
        .child(
            div()
                .text_size(metrics::FONT_SIZE_2XL)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg)
                .child(server.name.clone()),
        )
        .children(blocks)
        .test_support()
        .into_any_element()
}

fn action_button(
    id: &'static str,
    label: impl Into<SharedString>,
    disabled: bool,
    theme: &MonoTheme,
    cx: &App,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> rv_ui_kit::components::BuiltButton {
    MonoButton::new(id, label)
        .build(theme, cx)
        .disabled(disabled)
        .on_click(on_click)
}

pub(super) fn banner(id: &'static str, message: &str, theme: &MonoTheme) -> AnyElement {
    AlertBanner::new(id, AlertTone::Err, message.to_owned(), "", *theme)
        .compact()
        .into_any_element()
}

fn info_line(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    theme: &MonoTheme,
    cx: &App,
) -> impl IntoElement {
    let label = label.into();
    let value = value.into();
    div()
        .flex_row_dir(cx)
        .gap_2()
        .text_size(metrics::FONT_SIZE_SM)
        .child(div().text_color(theme.fg_2).child(label))
        .child(div().text_color(theme.fg).child(value))
}

pub(super) fn clear_masked_input(
    input: &Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<McpPage>,
) {
    input.update(cx, |input, cx| {
        input.set_value("", window, cx);
        input.set_masked(true, window, cx);
    });
}

fn begin_edit(view: &mut McpPage, id: i64, window: &mut Window, cx: &mut Context<McpPage>) {
    let Some(server) = view
        .mcp
        .servers
        .iter()
        .find(|server| server.id == id)
        .cloned()
    else {
        return;
    };
    view.mcp.editing = !view.mcp.editing;
    view.mcp.clear_form_errors();
    if view.mcp.editing {
        view.mcp.auth = server.auth_kind;
        view.mcp.allow_insecure = server.allow_insecure_http;
        view.mcp.headers.clear();
        write_input(&view.mcp.header_name, "", window, cx);
        write_input(&view.mcp.edit_name, &server.name, window, cx);
        write_input(&view.mcp.edit_url, &server.url, window, cx);
        write_input(
            &view.mcp.edit_client_id,
            server.client_id.as_deref().unwrap_or(""),
            window,
            cx,
        );
        for input in [
            &view.mcp.edit_token,
            &view.mcp.edit_client_secret,
            &view.mcp.header_value,
        ] {
            clear_masked_input(input, window, cx);
        }
    }
    cx.notify();
}

fn edit_form(
    view: &mut McpPage,
    server: &McpServerSummary,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    state: &PluginHost,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let id = server.id;
    let auth = view.mcp.auth;
    let allow = view.mcp.allow_insecure;
    let name = view.mcp.edit_name.clone();
    let url = view.mcp.edit_url.clone();
    let client_id = view.mcp.edit_client_id.clone();
    let token = view.mcp.edit_token.clone();
    let client_secret = view.mcp.edit_client_secret.clone();
    let state = state.clone();
    let save_state = state.clone();
    div()
        .id("mcp-edit-form")
        .role(Role::Form)
        .aria_label(text("mcp.form.editTitle"))
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                save_edit(this, &save_state, id, window, cx);
                cx.stop_propagation();
            }
        }))
        .flex()
        .flex_col()
        .gap_1()
        .child(form_field(
            "mcp-edit-name",
            text("mcp.form.name.label"),
            &name,
            false,
            None,
            theme,
        ))
        .children(
            view.mcp.field_errors[0]
                .as_deref()
                .map(|error| banner("mcp-edit-name-error", error, theme)),
        )
        .child(form_field(
            "mcp-edit-url",
            text("mcp.form.url.label"),
            &url,
            false,
            None,
            theme,
        ))
        .children(
            view.mcp.field_errors[1]
                .as_deref()
                .map(|error| banner("mcp-edit-url-error", error, theme)),
        )
        .child(FieldLabel::new(text("mcp.form.auth.label"), *theme).id("mcp-form-auth-label"))
        .child(auth_chips(auth, theme, text, cx))
        .child(
            MonoSwitch::new("mcp-edit-insecure", *theme)
                .checked(allow)
                .label(text("mcp.form.allowInsecureHttp"))
                .on_click(cx.listener(|this, checked, _window, cx| {
                    this.mcp.allow_insecure = *checked;
                    this.mcp.field_errors[1] = None;
                    this.mcp.card_error = None;
                    cx.notify();
                })),
        )
        .when(auth == McpAuthKind::Token, |this| {
            this.child(form_field(
                "mcp-edit-secret",
                text("mcp.form.token.label"),
                &token,
                true,
                Some(text("mcp.form.token.hintEdit")),
                theme,
            ))
        })
        .when(auth == McpAuthKind::Headers, |this| {
            this.child(headers_editor(view, true, theme, text, cx))
        })
        .when(auth == McpAuthKind::Oauth, |this| {
            this.child(form_field(
                "mcp-edit-client-id",
                text("mcp.form.oauth.clientId.label"),
                &client_id,
                false,
                Some(text("mcp.form.oauth.clientId.hint")),
                theme,
            ))
            .child(form_field(
                "mcp-edit-secret",
                text("mcp.form.oauth.clientSecret.label"),
                &client_secret,
                true,
                Some(text("mcp.form.oauth.clientSecret.hint")),
                theme,
            ))
        })
        .child(
            div()
                .flex_row_dir(cx)
                .gap_2()
                .child(
                    MonoButton::new(
                        "mcp-edit-save",
                        text(if view.mcp.saving {
                            "mcp.form.saving"
                        } else {
                            "mcp.form.save"
                        }),
                    )
                    .variant(MonoButtonVariant::Primary)
                    .build(theme, cx)
                    .disabled(view.mcp.busy(id, cx))
                    .on_click(cx.listener(move |this, _event, window, cx| {
                        save_edit(this, &state, id, window, cx);
                    })),
                )
                .child(
                    MonoButton::new("mcp-edit-cancel", text("mcp.cancel"))
                        .variant(MonoButtonVariant::Ghost)
                        .build(theme, cx)
                        .on_click(cx.listener(|this, _event, window, cx| {
                            this.mcp.editing = false;
                            this.mcp.clear_form_errors();
                            this.mcp.headers.clear();
                            write_input(&this.mcp.header_name, "", window, cx);
                            for input in [
                                &this.mcp.edit_token,
                                &this.mcp.edit_client_secret,
                                &this.mcp.header_value,
                            ] {
                                clear_masked_input(input, window, cx);
                            }
                            cx.notify();
                        })),
                ),
        )
        .test_support()
        .into_any_element()
}

fn tools_block(
    view: &McpPage,
    id: i64,
    tools: &[McpToolInfo],
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let count = tools.len().to_string();
    let heading = view
        .host
        .t_args("mcp.tools.toggle", &[("count", count.as_str())], cx);
    div()
        .id("mcp-tools")
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg)
                .child(heading),
        )
        .child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(text("mcp.tools.hint")),
        )
        .children(if tools.is_empty() {
            vec![
                div()
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_2)
                    .child(text("mcp.tools.empty"))
                    .into_any_element(),
            ]
        } else {
            let rtl = view.host.services().is_rtl(cx);
            tools
                .iter()
                .map(|tool| {
                    let qualified = tool.qualified_name.clone();
                    let raw_name = tool.raw_name.clone();
                    let enabled = tool.enabled;
                    let description = tool.description.clone();
                    let open = view.mcp.open_tool.as_deref() == Some(&qualified);
                    let tool_id = entity_id_suffix(&qualified);
                    let toggled = qualified.clone();
                    let disclosure = Disclosure::new(
                        format!("mcp-tool-disclosure-{id}-{tool_id}"),
                        format!("mcp-tool-details-{id}-{tool_id}"),
                        *theme,
                    )
                    .flex_1()
                    .min_w(px(0.))
                    .open(open)
                    .aria_label(qualified.clone())
                    .trigger_content(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .when(rtl, |this| this.items_end())
                            .when(!rtl, |this| this.items_start())
                            .gap_1()
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .text_color(theme.fg)
                                    .child(qualified.clone()),
                            )
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg_2)
                                    .child(description),
                            ),
                    )
                    .on_toggle({
                        let view = cx.entity();
                        let toggled = toggled.clone();
                        move |next, _, cx| {
                            let toggled = toggled.clone();
                            view.update(cx, |view, cx| {
                                view.mcp.open_tool = next.then_some(toggled);
                                cx.notify();
                            });
                        }
                    })
                    .content_fn({
                        let schema_value = tool.input_schema.clone();
                        let schema_tool_id = tool_id.clone();
                        let card_theme = *theme;
                        move |_, app_cx| {
                            let schema =
                                serde_json::to_string_pretty(&schema_value).unwrap_or_default();
                            SurfaceCard::code(card_theme)
                                .id(SharedString::from(format!(
                                    "mcp-tool-schema-{id}-{schema_tool_id}"
                                )))
                                .mt_1()
                                .p_2()
                                .rounded(metrics::RADIUS_MD)
                                .font_family(rv_ui_kit::theme::mono_font_family(app_cx))
                                .text_color(card_theme.fg_2)
                                .text_size(metrics::FONT_SIZE_XS)
                                .child(
                                    SelectableText::new("mcp-tool-schema-text", schema.clone())
                                        .test_text(schema),
                                )
                                .into_any_element()
                        }
                    });
                    div()
                        .id(SharedString::from(format!("mcp-tool-row-{id}-{tool_id}")))
                        .test_support()
                        .py(metrics::SPACE_10)
                        .border_b(px(1.))
                        .border_color(theme.border)
                        .flex_row_dir(cx)
                        .items_start()
                        .justify_between()
                        .gap_2()
                        .child(disclosure)
                        .child(
                            MonoSwitch::new(
                                SharedString::from(format!(
                                    "mcp-tool-{id}-{}",
                                    entity_id_suffix(&qualified)
                                )),
                                *theme,
                            )
                            .checked(enabled)
                            .disabled(!view.mcp.tools_editable(id, cx))
                            .accessibility_label(qualified)
                            .on_click(cx.listener(
                                move |this, checked, _window, cx| {
                                    set_tool_enabled(this, id, &raw_name, *checked, cx);
                                },
                            )),
                        )
                        .into_any_element()
                })
                .collect()
        })
        .test_support()
        .into_any_element()
}

pub(in crate::settings) fn import_modal(
    view: &mut McpPage,
    theme: &MonoTheme,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    use gpui_kit::component::dialog::DialogFooter;
    use gpui_kit::{EntityInputHandler, Focusable};
    use rv_ui_kit::components::modal_dialog::{ModalDialog, ModalHeader};

    let locale = view.host.services().locale(cx);
    let text = |key: &str| t(locale, key).to_owned();
    let parsed = parsed_import(view, cx);
    let preview = match &parsed {
        Ok((_, servers)) => servers
            .iter()
            .map(|server| {
                format!(
                    "{} · {} · {}",
                    server.name,
                    server.url,
                    auth_kind_label(server.auth_kind.unwrap_or(McpAuthKind::None), text)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Err(error) => error.clone(),
    };
    let import_text = view.mcp.import_text.clone();
    let state = view.host.clone();
    let can_import = parsed.is_ok();
    let title = import_title(locale);
    let editor_focus = view.mcp.import_text.read(cx).focus_handle(cx);
    let host = cx.entity();
    let cancel_btn = MonoButton::new("mcp-import-cancel", text("mcp.cancel"))
        .variant(MonoButtonVariant::Ghost)
        .build(theme, cx)
        .track_focus(&view.mcp.import_cancel)
        .on_click(cx.listener(|this, _event, window, cx| close_import(this, window, cx)));
    let submit_btn = MonoButton::new(
        "mcp-import-submit",
        text(if view.mcp.saving {
            "mcp.form.saving"
        } else {
            "mcp.form.save"
        }),
    )
    .variant(MonoButtonVariant::Primary)
    .build(theme, cx)
    .track_focus(&view.mcp.import_submit)
    .disabled(!can_import || view.mcp.saving)
    .on_click(cx.listener(move |this, _event, window, cx| submit_import(this, &state, window, cx)));

    ModalDialog::new("mcp-import-card", *theme)
        .open(true)
        .stacked(true)
        .width(IMPORT_DIALOG_W)
        .max_width(gpui_kit::relative(1.0))
        .max_height(IMPORT_DIALOG_MAX_H)
        .focus_handle(view.mcp.import_focus.clone())
        .initial_focus(editor_focus)
        .restore_focus_on_close(false)
        .close_on_escape(false)
        .close_on_backdrop_press(true)
        .accessibility_label(title)
        .header(ModalHeader::new(title, *theme))
        .on_close(move |window, cx| {
            host.update(cx, |this, cx| close_import(this, window, cx));
        })
        .on_key_down(
            cx.listener(|view, event: &gpui_kit::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && !view
                        .mcp
                        .import_text
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                {
                    close_import(view, window, cx);
                    cx.stop_propagation();
                }
            }),
        )
        .p_3()
        .gap_2()
        .child(
            div()
                .id("mcp-import-body")
                .p_1()
                .flex()
                .flex_col()
                .gap_2()
                .min_h(px(0.))
                .overflow_y_scroll()
                .capture_action(cx.listener(|view, _: &Escape, window, cx| {
                    let composing = view.mcp.import_text.update(cx, |input, cx| {
                        input.marked_text_range(window, cx).is_some()
                    });
                    if !composing {
                        close_import(view, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(|view, _: &IndentInline, window, cx| {
                    view.mcp.import_cancel.focus(window, cx);
                    cx.stop_propagation();
                }))
                .capture_action(cx.listener(move |view, _: &OutdentInline, window, cx| {
                    let focus = if can_import {
                        &view.mcp.import_submit
                    } else {
                        &view.mcp.import_cancel
                    };
                    focus.focus(window, cx);
                    cx.stop_propagation();
                }))
                .child(
                    div()
                        .id("mcp-import-textarea")
                        .aria_label(title)
                        .child(
                            MonoTextarea::new(&import_text, *theme)
                                .id("mcp-import-json-input")
                                .aria_label(import_title(locale))
                                .height(IMPORT_JSON_INPUT_H),
                        )
                        .test_support(),
                )
                .child(
                    div()
                        .id("mcp-import-preview")
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(if can_import { theme.fg } else { theme.err })
                        .aria_label(SharedString::from(preview.clone()))
                        .child(preview)
                        .test_support(),
                )
                .children(
                    view.mcp
                        .import_error
                        .as_deref()
                        .map(|error| banner("mcp-import-error", error, theme)),
                ),
        )
        .footer(DialogFooter::new().child(cancel_btn).child(submit_btn))
        .into_any_element()
}
