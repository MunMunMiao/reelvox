//! Background RPC operations for the 4-level MCP settings page (zero JSON import).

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

pub(in crate::settings) fn validate_add_url(view: &mut McpPage, cx: &mut Context<McpPage>) {
    let locale = view.host.services().locale(cx);
    let url = input_text(&view.mcp.add_url, cx);
    view.mcp.field_errors[1] = validate_mcp_url_input(&url, view.mcp.allow_insecure, |key| {
        rv_i18n::t(locale, key).to_owned()
    });
}

fn validate_server_form(
    view: &mut McpPage,
    name: &str,
    url: &str,
    cx: &mut Context<McpPage>,
) -> bool {
    let locale = view.host.services().locale(cx);
    let text = |key: &str| rv_i18n::t(locale, key).to_owned();
    view.mcp.card_error = None;
    view.mcp.field_errors[0] = name.is_empty().then(|| text("mcp.form.name.required"));
    view.mcp.field_errors[1] = validate_mcp_url_input(url, view.mcp.allow_insecure, text);
    if view.mcp.field_errors.iter().any(Option::is_some) {
        cx.notify();
        return false;
    }
    true
}

fn run_mcp_blocking<T: Send + 'static>(
    view: &mut McpPage,
    work: impl FnOnce() -> Result<T, RpcErrorPayload> + Send + 'static,
    on_err: impl FnOnce(&mut McpPage, &RpcErrorPayload, &mut Context<McpPage>) -> String + 'static,
    cx: &mut Context<McpPage>,
) {
    let generation = view.mcp.generation;
    view.mcp.saving = true;
    blocking_rpc(&view.host, cx, true, work, move |view, result, cx| {
        view.mcp.saving = false;
        if result.is_ok() {
            view.host.services().bump_ai_catalog(cx);
            reload(view, cx);
        }
        if view.mcp.generation == generation {
            view.mcp.card_error = result.err().map(|error| on_err(view, &error, cx));
        }
        cx.notify();
    });
    cx.notify();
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
    run_mcp_blocking(
        view,
        move || app.mcp_update(input),
        |_, error, _| error.to_string(),
        cx,
    );
}

pub(in crate::settings) fn set_tool_policy(
    view: &mut McpPage,
    server_id: i64,
    tool_name: String,
    policy: McpToolPolicy,
    cx: &mut Context<McpPage>,
) {
    if view.mcp.busy(server_id, cx) {
        return;
    }
    let app = view.host.services().app(cx);
    run_mcp_blocking(
        view,
        move || app.set_mcp_tool_policy_blocking(server_id, &tool_name, policy),
        |view, error, cx| {
            if error.code == rv_core::RpcErrorCode::NotFound {
                view.host.t("mcp.error.not-found", cx)
            } else {
                error.to_string()
            }
        },
        cx,
    );
}

pub(in crate::settings) fn set_group_policy(
    view: &mut McpPage,
    server_id: i64,
    is_read_only: bool,
    policy: McpToolPolicy,
    cx: &mut Context<McpPage>,
) {
    if view.mcp.busy(server_id, cx) {
        return;
    }
    let app = view.host.services().app(cx);
    run_mcp_blocking(
        view,
        move || app.set_mcp_group_policy_blocking(server_id, is_read_only, policy),
        |view, error, cx| {
            if error.code == rv_core::RpcErrorCode::NotFound {
                view.host.t("mcp.error.not-found", cx)
            } else {
                error.to_string()
            }
        },
        cx,
    );
}

fn build_secret_input(
    auth: McpAuthKind,
    token: String,
    client_secret: String,
    headers: &[(String, String)],
    proxy_password: Option<String>,
) -> Option<McpSecretInput> {
    let mut secret = McpSecretInput {
        token: None,
        headers: None,
        client_secret: None,
        proxy_password: proxy_password.filter(|p| !p.is_empty()),
    };
    match auth {
        McpAuthKind::Token if !token.is_empty() => secret.token = Some(token),
        McpAuthKind::Headers if !headers.is_empty() => {
            secret.headers = Some(headers.iter().cloned().collect::<BTreeMap<_, _>>());
        }
        McpAuthKind::Oauth if !client_secret.is_empty() => {
            secret.client_secret = Some(client_secret);
        }
        _ => {}
    }
    if secret.token.is_some()
        || secret.headers.is_some()
        || secret.client_secret.is_some()
        || secret.proxy_password.is_some()
    {
        Some(secret)
    } else {
        None
    }
}

fn build_proxy_setting(view: &McpPage, cx: &App) -> Result<McpProxySetting, String> {
    match view.mcp.proxy_mode {
        McpProxyMode::FollowGlobal => Ok(McpProxySetting::FollowGlobal),
        McpProxyMode::Direct => Ok(McpProxySetting::Direct),
        McpProxyMode::System => Ok(McpProxySetting::System),
        McpProxyMode::Custom => {
            let host = input_text(&view.mcp.proxy_host, cx).trim().to_owned();
            let port_str = input_text(&view.mcp.proxy_port, cx).trim().to_owned();
            let port = port_str
                .parse::<u16>()
                .ok()
                .filter(|&p| p > 0)
                .ok_or_else(|| view.host.t("mcp.form.url.invalid", cx))?;
            if host.is_empty() {
                return Err(view.host.t("mcp.form.url.invalid", cx));
            }
            let username = input_text(&view.mcp.proxy_username, cx).trim().to_owned();
            let typed_password = !input_text(&view.mcp.proxy_password, cx).trim().is_empty();
            let bypass_list = input_text(&view.mcp.proxy_bypass, cx).trim().to_owned();
            Ok(McpProxySetting::Custom(CustomProxyConfig {
                protocol: view.mcp.proxy_protocol,
                host,
                port,
                auth_enabled: view.mcp.proxy_auth_enabled,
                username: if view.mcp.proxy_auth_enabled {
                    username
                } else {
                    String::new()
                },
                has_password: view.mcp.proxy_auth_enabled
                    && (typed_password || view.mcp.proxy_has_saved_password),
                bypass_list,
            }))
        }
    }
}

pub(in crate::settings) fn save_server(
    view: &mut McpPage,
    state: &PluginHost,
    window: &mut Window,
    cx: &mut Context<McpPage>,
) {
    if !view.mcp.adding || view.mcp.saving {
        return;
    }
    let name = input_text(&view.mcp.add_name, cx).trim().to_owned();
    let url = input_text(&view.mcp.add_url, cx);
    if !validate_server_form(view, &name, &url, cx) {
        return;
    }
    if view.mcp.auth == McpAuthKind::Headers && !flush_header(view, window, cx) {
        return;
    }
    let client_id = input_text(&view.mcp.client_id, cx).trim().to_owned();
    let client_secret = input_text(&view.mcp.client_secret, cx).trim().to_owned();
    if view.mcp.auth == McpAuthKind::Oauth && !client_secret.is_empty() && client_id.is_empty() {
        view.mcp.card_error = Some(state.t("mcp.form.oauth.clientSecret.invalid", cx));
        cx.notify();
        return;
    }
    let token = input_text(&view.mcp.add_token, cx).trim().to_owned();
    let secret = build_secret_input(view.mcp.auth, token, client_secret, &view.mcp.headers, None);
    let input = CreateMcpServerInput {
        name,
        url: url.trim().to_owned(),
        enabled: Some(true),
        tool_policy: None,
        auth_kind: Some(view.mcp.auth),
        client_id: (!client_id.is_empty()).then_some(client_id),
        allow_insecure_http: Some(view.mcp.allow_insecure),
        proxy_override: Some(McpProxySetting::FollowGlobal),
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
                    clear_masked_inputs(
                        [
                            &view.mcp.add_token,
                            &view.mcp.client_secret,
                            &view.mcp.header_value,
                        ],
                        window,
                        cx,
                    );
                    set_input_text(&view.mcp.header_name, "", window, cx);
                    view.mcp.headers.clear();
                    view.mcp.adding = false;
                    view.mcp.card_error = None;
                    view.mcp.detail_tab = McpDetailTab::Connection;
                    view.mcp.selected = Some(created.id);
                    seed_connection_fields(&mut view.mcp, &created, window, cx);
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

pub(in crate::settings) fn save_connection(
    view: &mut McpPage,
    state: &PluginHost,
    id: i64,
    window: &mut Window,
    cx: &mut Context<McpPage>,
) {
    if view.mcp.selected != Some(id) || view.mcp.busy(id, cx) {
        return;
    }
    let locale = state.services().locale(cx);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let name = input_text(&view.mcp.edit_name, cx).trim().to_owned();
    let url = input_text(&view.mcp.edit_url, cx);
    if !validate_server_form(view, &name, &url, cx) {
        return;
    }
    if view.mcp.auth == McpAuthKind::Headers && !flush_header(view, window, cx) {
        return;
    }
    let proxy_setting = match build_proxy_setting(view, cx) {
        Ok(proxy) => proxy,
        Err(err) => {
            view.mcp.card_error = Some(err);
            cx.notify();
            return;
        }
    };
    let client_id = input_text(&view.mcp.edit_client_id, cx).trim().to_owned();
    let token = input_text(&view.mcp.edit_token, cx).trim().to_owned();
    let client_secret = input_text(&view.mcp.edit_client_secret, cx)
        .trim()
        .to_owned();
    if !client_secret.is_empty() && view.mcp.auth == McpAuthKind::Oauth && client_id.is_empty() {
        view.mcp.card_error = Some(state.t("mcp.form.oauth.clientSecret.invalid", cx));
        cx.notify();
        return;
    }
    let proxy_password =
        if view.mcp.proxy_mode == McpProxyMode::Custom && view.mcp.proxy_auth_enabled {
            let pw = input_text(&view.mcp.proxy_password, cx).trim().to_owned();
            (!pw.is_empty()).then_some(pw)
        } else {
            None
        };
    let input = UpdateMcpServerInput {
        id,
        name: Some(name),
        url: Some(url.trim().to_owned()),
        enabled: None,
        tool_policy: None,
        auth_kind: Some(view.mcp.auth),
        client_id: Some((!client_id.is_empty()).then_some(client_id)),
        allow_insecure_http: Some(view.mcp.allow_insecure),
        proxy_override: Some(proxy_setting),
    };
    let payload = build_secret_input(
        view.mcp.auth,
        token,
        client_secret,
        &view.mcp.headers,
        proxy_password,
    );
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
                    view.mcp.card_error = Some(format!("{} {error}", text("mcp.form.secretError")));
                }
                Ok(_) => {
                    set_input_text(&view.mcp.header_name, "", window, cx);
                    clear_masked_inputs(
                        [
                            &view.mcp.edit_token,
                            &view.mcp.edit_client_secret,
                            &view.mcp.header_value,
                            &view.mcp.proxy_password,
                        ],
                        window,
                        cx,
                    );
                    view.mcp.headers.clear();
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
            if view.mcp.matches(id, generation) {
                view.mcp.card_error = result.err().map(|error| error.to_string());
            }
            reload(view, cx);
            cx.notify();
        },
    );
    cx.notify();
}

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
