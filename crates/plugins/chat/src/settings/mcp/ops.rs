//! Background operations and guarded UI completion.

use super::*;
use crate::settings::blocking_rpc;
use rv_plugin_api::tasks::{spawn_task, spawn_task_with_app};

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn reload(view: &mut McpPage, cx: &mut Context<McpPage>) {
    let app = view.host.services().app(cx);
    view.mcp.list_generation += 1;
    let generation = view.mcp.list_generation;
    view.mcp.loading = true;
    blocking_rpc(
        &view.host,
        cx,
        false,
        move || {
            Ok((
                app.mcp_list(),
                app.mcp_statuses(),
                app.mcp_tools(&McpToolsParams { id: None }),
            ))
        },
        move |view, result, cx| {
            if view.mcp.list_generation != generation {
                return;
            }
            view.mcp.loading = false;
            match result {
                Ok((servers, statuses, tools)) => {
                    view.mcp.list_error = None;
                    match servers {
                        Ok(servers) => view.mcp.servers = servers,
                        Err(error) => view.mcp.list_error = Some(error.to_string()),
                    }
                    match statuses {
                        Ok(statuses) => view.mcp.statuses = statuses,
                        Err(error) => view.mcp.list_error = Some(error.to_string()),
                    }
                    match tools {
                        Ok(tools) => view.mcp.tools = tools,
                        Err(error) => view.mcp.list_error = Some(error.to_string()),
                    }
                }
                Err(error) => view.mcp.list_error = Some(error.to_string()),
            }
            cx.notify();
        },
    );
}

pub(in crate::settings) fn update_server(
    view: &mut McpPage,
    input: UpdateMcpServerInput,
    cx: &mut Context<McpPage>,
) {
    if view.mcp.busy(input.id, cx) {
        return;
    }
    let app = view.host.services().app(cx);
    let generation = view.mcp.generation;
    view.mcp.saving = true;
    blocking_rpc(
        &view.host,
        cx,
        true,
        move || app.mcp_update(input),
        move |view, result, cx| {
            view.mcp.saving = false;
            if result.is_ok() {
                view.host.services().bump_ai_catalog(cx);
                reload(view, cx);
            }
            if view.mcp.generation == generation {
                view.mcp.card_error = result.err().map(|error| error.to_string());
            }
            cx.notify();
        },
    );
    cx.notify();
}

pub(super) fn set_tool_enabled(
    view: &mut McpPage,
    id: i64,
    tool: &str,
    enabled: bool,
    cx: &mut Context<McpPage>,
) {
    if view.mcp.selected != Some(id) || !view.mcp.tools_editable(id, cx) || view.mcp.busy(id, cx) {
        return;
    }
    let app = view.host.services().app(cx);
    let generation = view.mcp.generation;
    let tool = tool.to_owned();
    view.mcp.saving = true;
    blocking_rpc(
        &view.host,
        cx,
        true,
        move || {
            let servers = app.mcp_list()?;
            let Some(server) = servers.into_iter().find(|server| server.id == id) else {
                return Err(RpcErrorPayload::new(
                    rv_core::RpcErrorCode::NotFound,
                    "MCP server not found",
                    None,
                ));
            };
            let mut policy = server.tool_policy;
            policy.insert(tool, enabled);
            app.mcp_update(UpdateMcpServerInput {
                tool_policy: Some(policy),
                ..empty_update(id)
            })
        },
        move |view, result, cx| {
            view.mcp.saving = false;
            if result.is_ok() {
                view.host.services().bump_ai_catalog(cx);
                reload(view, cx);
            }
            if view.mcp.generation == generation {
                view.mcp.card_error = result.err().map(|error| {
                    if error.code == rv_core::RpcErrorCode::NotFound {
                        view.host.t("mcp.error.not-found", cx)
                    } else {
                        error.to_string()
                    }
                });
            }
            cx.notify();
        },
    );
    cx.notify();
}

pub(in crate::settings) fn save_server(
    view: &mut McpPage,
    state: &PluginHost,
    window: &mut Window,
    cx: &mut Context<McpPage>,
) {
    if !view.mcp.adding || view.mcp.importing || view.mcp.saving {
        return;
    }
    let name = read_input(&view.mcp.add_name, cx).trim().to_owned();
    let url = read_input(&view.mcp.add_url, cx);
    if !validate_server_form(view, &name, &url, cx) {
        return;
    }
    if view.mcp.auth == McpAuthKind::Headers && !flush_header(view, window, cx) {
        return;
    }
    let client_id = read_input(&view.mcp.client_id, cx).trim().to_owned();
    let client_secret = read_input(&view.mcp.client_secret, cx).trim().to_owned();
    if view.mcp.auth == McpAuthKind::Oauth && !client_secret.is_empty() && client_id.is_empty() {
        view.mcp.card_error = Some(state.t("mcp.form.oauth.clientSecret.invalid", cx));
        cx.notify();
        return;
    }
    let token = read_input(&view.mcp.add_token, cx).trim().to_owned();
    let headers = if view.mcp.headers.is_empty() {
        None
    } else {
        Some(view.mcp.headers.iter().cloned().collect::<BTreeMap<_, _>>())
    };
    let secret = match view.mcp.auth {
        McpAuthKind::Token if !token.is_empty() => Some(McpSecretInput {
            token: Some(token),
            headers: None,
            client_secret: None,
        }),
        McpAuthKind::Headers if headers.is_some() => Some(McpSecretInput {
            token: None,
            headers,
            client_secret: None,
        }),
        McpAuthKind::Oauth if !client_secret.is_empty() => Some(McpSecretInput {
            token: None,
            headers: None,
            client_secret: Some(client_secret),
        }),
        _ => None,
    };
    let input = CreateMcpServerInput {
        name,
        url: url.trim().to_owned(),
        enabled: Some(true),
        tool_policy: None,
        auth_kind: Some(view.mcp.auth),
        client_id: if client_id.is_empty() {
            None
        } else {
            Some(client_id)
        },
        allow_insecure_http: Some(view.mcp.allow_insecure),
        secret,
    };
    let app = view.host.services().app(cx);
    let state = view.host.clone();
    let generation = view.mcp.generation;
    view.mcp.saving = true;
    crate::settings::blocking_rpc_in(
        &view.host,
        window,
        cx,
        move || app.mcp_create(input),
        move |view, result, window, cx| {
            view.mcp.saving = false;
            if view.mcp.generation != generation {
                if result.is_ok() {
                    view.host.services().bump_ai_catalog(cx);
                    reload(view, cx);
                }
                cx.notify();
                return;
            }
            match result {
                Ok(created) => {
                    write_input(&view.mcp.add_token, "", window, cx);
                    write_input(&view.mcp.client_secret, "", window, cx);
                    write_input(&view.mcp.header_name, "", window, cx);
                    clear_masked_input(&view.mcp.header_value, window, cx);
                    view.mcp.headers.clear();
                    view.mcp.adding = false;
                    view.mcp.card_error = None;
                    view.mcp.selected = Some(created.id);
                    reload(view, cx);
                    let message = state.t("mcp.saved", cx);
                    state.services().bump_ai_catalog(cx);
                    state.services().push_toast(message, ToastTone::Ok, cx);
                }
                Err(error) => view.mcp.card_error = Some(error.to_string()),
            }
            cx.notify();
        },
    );
    cx.notify();
}

pub(in crate::settings) fn save_edit(
    view: &mut McpPage,
    state: &PluginHost,
    id: i64,
    window: &mut Window,
    cx: &mut Context<McpPage>,
) {
    if !view.mcp.editing
        || view.mcp.selected != Some(id)
        || view.mcp.busy(id, cx)
        || view.mcp.importing
    {
        return;
    }
    let locale = state.services().locale(cx);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let name = read_input(&view.mcp.edit_name, cx).trim().to_owned();
    let url = read_input(&view.mcp.edit_url, cx);
    if !validate_server_form(view, &name, &url, cx) {
        return;
    }
    if view.mcp.auth == McpAuthKind::Headers && !flush_header(view, window, cx) {
        return;
    }
    let client_id = read_input(&view.mcp.edit_client_id, cx).trim().to_owned();
    let token = read_input(&view.mcp.edit_token, cx).trim().to_owned();
    let client_secret = read_input(&view.mcp.edit_client_secret, cx)
        .trim()
        .to_owned();
    if !client_secret.is_empty() && view.mcp.auth == McpAuthKind::Oauth && client_id.is_empty() {
        view.mcp.card_error = Some(state.t("mcp.form.oauth.clientSecret.invalid", cx));
        cx.notify();
        return;
    }
    let input = UpdateMcpServerInput {
        id,
        name: Some(name),
        url: Some(url.trim().to_owned()),
        enabled: None,
        tool_policy: None,
        auth_kind: Some(view.mcp.auth),
        client_id: Some(if client_id.is_empty() {
            None
        } else {
            Some(client_id)
        }),
        allow_insecure_http: Some(view.mcp.allow_insecure),
    };
    let headers = (view.mcp.auth == McpAuthKind::Headers && !view.mcp.headers.is_empty())
        .then(|| view.mcp.headers.iter().cloned().collect::<BTreeMap<_, _>>());
    let payload = match view.mcp.auth {
        McpAuthKind::Headers if headers.is_some() => Some(McpSecretInput {
            token: None,
            headers,
            client_secret: None,
        }),
        McpAuthKind::Token if !token.is_empty() => Some(McpSecretInput {
            token: Some(token),
            headers: None,
            client_secret: None,
        }),
        McpAuthKind::Oauth if !client_secret.is_empty() => Some(McpSecretInput {
            token: None,
            headers: None,
            client_secret: Some(client_secret),
        }),
        _ => None,
    };
    let saved_secret = payload.is_some();
    let app = state.services().app(cx);
    let generation = view.mcp.generation;
    view.mcp.saving = true;
    crate::settings::blocking_rpc_in(
        &view.host,
        window,
        cx,
        move || {
            app.mcp_update(input)?;
            Ok(payload.map(|secret| app.mcp_set_secret(&SetMcpSecretParams { id, secret })))
        },
        move |view, result, window, cx| {
            view.mcp.saving = false;
            reload(view, cx);
            view.host.services().bump_ai_catalog(cx);
            if !view.mcp.matches(id, generation) {
                cx.notify();
                return;
            }
            match result {
                Ok(Some(Err(error))) => {
                    view.mcp.card_error = Some(format!("{} {error}", text("mcp.form.secretError")))
                }
                Ok(_) => {
                    write_input(&view.mcp.header_name, "", window, cx);
                    for input in [
                        &view.mcp.edit_token,
                        &view.mcp.edit_client_secret,
                        &view.mcp.header_value,
                    ] {
                        clear_masked_input(input, window, cx);
                    }
                    view.mcp.headers.clear();
                    view.mcp.editing = false;
                    view.mcp.card_error = None;
                    let message = view.host.t(
                        if saved_secret {
                            "mcp.secretSaved"
                        } else {
                            "mcp.saved"
                        },
                        cx,
                    );
                    view.host.services().push_toast(message, ToastTone::Ok, cx);
                }
                Err(error) => view.mcp.card_error = Some(error.to_string()),
            }
            cx.notify();
        },
    );
    cx.notify();
}

pub(in crate::settings) fn delete_server(
    view: &mut McpPage,
    id: i64,
    window: &mut Window,
    cx: &mut Context<McpPage>,
) {
    if view.mcp.busy(id, cx) || view.mcp.selected != Some(id) || !view.mcp.delete_armed {
        return;
    }
    let app = view.host.services().app(cx);
    let generation = view.mcp.generation;
    view.mcp.requests.insert(id, generation);
    #[cfg(feature = "test-support")]
    let gate = view.mcp.delete_gate.take();
    view.navigation.focus.focus(window, cx);
    crate::settings::catalog_task(
        &view.host,
        cx,
        async move {
            #[cfg(feature = "test-support")]
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            app.mcp_delete(&IdParams { id }).await
        },
        move |view, result, cx| {
            if view.mcp.requests.get(&id) != Some(&generation) {
                return;
            }
            view.mcp.requests.remove(&id);
            let current = view.mcp.matches(id, generation);
            match result {
                Ok(_) => {
                    if view.mcp.selected == Some(id) {
                        view.mcp.selected = None;
                        view.mcp.editing = false;
                        view.mcp.reset_view();
                    }
                    reload(view, cx);
                    let message = view.host.t("mcp.deleted", cx);
                    view.host.services().bump_ai_catalog(cx);
                    if current {
                        view.host.services().push_toast(message, ToastTone::Ok, cx);
                    }
                }
                Err(error) if current => view.mcp.card_error = Some(error.to_string()),
                Err(_) => {}
            }
            cx.notify();
        },
    );
    cx.notify();
}

pub(in crate::settings) fn submit_import(
    view: &mut McpPage,
    state: &PluginHost,
    window: &mut Window,
    cx: &mut Context<McpPage>,
) {
    let locale = state.services().locale(cx);
    if view.mcp.saving {
        return;
    }
    let (document, servers) = match parsed_import(view, cx) {
        Ok(servers) => servers,
        Err(error) => {
            view.mcp.import_error = Some(error);
            cx.notify();
            return;
        }
    };
    let app = state.services().app(cx);
    let state = state.clone();
    let generation = view.mcp.generation;
    view.mcp.saving = true;
    crate::settings::blocking_rpc_in(
        &view.host,
        window,
        cx,
        move || {
            let mut failures = Vec::new();
            let mut failed_rows = Vec::new();
            let mut created = 0usize;
            for server in servers {
                let name = server.name.clone();
                let result = app.mcp_create(server);
                failed_rows.push(result.is_err());
                match result {
                    Ok(_) => created += 1,
                    Err(error) => failures.push(format!("{name}: {error}")),
                }
            }
            Ok((document, failures, failed_rows, created))
        },
        move |view, result, window, cx| {
            view.mcp.saving = false;
            let (mut document, failures, failed_rows, created) = match result {
                Ok(result) => result,
                Err(error) => {
                    view.mcp.import_error = Some(error.to_string());
                    cx.notify();
                    return;
                }
            };
            if view.mcp.generation != generation || !view.mcp.importing {
                if created > 0 {
                    view.host.services().bump_ai_catalog(cx);
                }
                reload(view, cx);
                cx.notify();
                return;
            }
            reload(view, cx);
            let mut message = imported_servers(locale, created);
            if !failures.is_empty() {
                message.push('\n');
                message.push_str(&failures.join("\n"));
            }
            if created > 0 {
                state.services().bump_ai_catalog(cx);
            }
            state.services().push_toast(
                message,
                if failures.is_empty() {
                    ToastTone::Ok
                } else {
                    ToastTone::Warn
                },
                cx,
            );
            if failures.is_empty() {
                close_import(view, window, cx);
            } else {
                if created > 0 {
                    let mut failed = failed_rows.into_iter();
                    if let Some(items) = document.as_array_mut() {
                        items.retain(|_| failed.next() == Some(true));
                    } else {
                        let key = if document.get("mcpServers").is_some() {
                            "mcpServers"
                        } else {
                            "mcp_servers"
                        };
                        if let Some(items) = document
                            .get_mut(key)
                            .and_then(serde_json::Value::as_object_mut)
                        {
                            items.retain(|_, _| failed.next() == Some(true));
                        }
                    }
                    let retry =
                        serde_json::to_string_pretty(&document).expect("JSON import document");
                    view.mcp
                        .import_text
                        .update(cx, |input, cx| input.set_value(retry, window, cx));
                }
                view.mcp.import_error = Some(failures.join("\n"));
            }
            cx.notify();
        },
    );
    cx.notify();
}

pub(in crate::settings) fn run_connect(
    view: &mut McpPage,
    id: i64,
    connect: bool,
    cx: &mut Context<McpPage>,
) {
    if view.mcp.busy(id, cx) || view.mcp.selected != Some(id) {
        return;
    }
    let generation = view.mcp.generation;
    view.mcp.requests.insert(id, generation);
    view.mcp.clear_auth_feedback();
    let app = view.host.services().app(cx);
    spawn_task(
        &view.host,
        cx,
        async move {
            if connect {
                app.mcp_connect(&IdParams { id }).await
            } else {
                app.mcp_disconnect(&IdParams { id }).await
            }
        },
        move |view, result, cx| {
            if view.mcp.requests.get(&id) != Some(&generation) {
                return;
            }
            view.mcp.requests.remove(&id);
            if result.is_ok() {
                view.host.services().bump_ai_catalog(cx);
            }
            {
                if view.mcp.matches(id, generation) {
                    view.mcp.card_error = result.err().map(|error| error.to_string());
                }
                reload(view, cx);
            }
            cx.notify();
        },
    );
    cx.notify();
}

/// The chat plugin holds the active OAuth request so any MCP settings session can cancel it.
pub(in crate::settings) fn start_oauth(view: &mut McpPage, id: i64, cx: &mut Context<McpPage>) {
    if view.mcp.busy(id, cx) || view.mcp.selected != Some(id) {
        return;
    }
    let app = view.host.services().app(cx);
    let generation = view.mcp.generation;
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    let requests = view.mcp.oauth.clone();
    let token = requests.update(cx, |oauth, cx| {
        oauth.generation += 1;
        let token = oauth.generation;
        oauth.pending.insert(
            id,
            OAuthRequest {
                token,
                phase: OAuthPhase::Waiting(cancel),
            },
        );
        cx.notify();
        token
    });
    view.mcp.clear_auth_feedback();
    let host = view.host.clone();
    spawn_task_with_app(
        &view.host,
        cx,
        async move {
            let params = IdParams { id };
            let mut flow = std::pin::pin!(app.mcp_oauth_start(&params));
            tokio::select! {
                result = &mut flow => result,
                Ok(()) = cancelled => {
                    // The service registers its cancellation handle after disconnecting.
                    loop {
                        app.mcp_oauth_cancel(&params);
                        tokio::select! {
                            result = &mut flow => break result,
                            () = tokio::time::sleep(Duration::from_millis(50)) => {}
                        }
                    }
                }
            }
        },
        move |view, result, cx| {
            let request = requests.update(cx, |oauth, cx| {
                if oauth
                    .pending
                    .get(&id)
                    .is_some_and(|request| request.token == token)
                {
                    cx.notify();
                    cx.emit(OAuthFinished);
                    oauth.pending.remove(&id)
                } else {
                    None
                }
            });
            let Some(request) = request else { return };
            let result = result.unwrap_or_else(|error| {
                Err(RpcErrorPayload::new(
                    rv_core::RpcErrorCode::Internal,
                    error.to_string(),
                    None,
                ))
            });
            if result.is_ok() {
                host.services().bump_ai_catalog(cx);
            }
            let _ = view.update(cx, |view, cx| {
                if view.mcp.matches(id, generation)
                    && !matches!(request.phase, OAuthPhase::Cancelling)
                {
                    match result {
                        Ok(status) if status.state == McpConnectionState::Connected => {
                            view.mcp.oauth_note = Some("mcp.oauth.connected");
                        }
                        Ok(_) => {}
                        Err(error) => view.mcp.card_error = Some(error.to_string()),
                    }
                }
                cx.notify();
            });
        },
    );
    cx.notify();
}

pub(in crate::settings) fn cancel_oauth(view: &mut McpPage, id: i64, cx: &mut Context<McpPage>) {
    let cancelled = view.mcp.oauth.update(cx, |oauth, cx| {
        let Some(request) = oauth.pending.get_mut(&id) else {
            return false;
        };
        match std::mem::replace(&mut request.phase, OAuthPhase::Finishing) {
            OAuthPhase::Waiting(cancel) => {
                let cancelled = cancel.send(()).is_ok();
                if cancelled {
                    request.phase = OAuthPhase::Cancelling;
                }
                cx.notify();
                cancelled
            }
            phase => {
                request.phase = phase;
                false
            }
        }
    });
    if cancelled {
        view.mcp.oauth_note = Some("mcp.oauth.cancelled");
        view.mcp.card_error = None;
        cx.notify();
    }
}
