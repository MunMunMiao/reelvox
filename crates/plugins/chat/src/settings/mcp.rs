//! 4-level MCP settings page (visual-only network MCP): Level-3 list (`+ 新增 MCP`) and Level-4 tabbed detail (`连接配置 | 工具与权限`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::input::{Enter, InputState};
use gpui_kit::base::{IndexPath, LogicalStyledExt as _, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, EventEmitter, FocusHandle, Focusable, Global, IntoElement, Role,
    ScrollHandle, SharedString, Window, div, px,
};
use rv_components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
use rv_components::empty_state::EmptyDensity;
use rv_components::{
    CollectionCard, CollectionToolbar, ControlSize, DetailPageScaffold, Divider, EntityListRow,
    FieldLabel, FormField, Icon, InlineConfirm, LoadingRow, ModalDialog, ModalFooter, ModalHeader,
    MonoButton, MonoButtonVariant, MonoClipboard, MonoInput, MonoSelect, MonoSelectItem,
    MonoSwitch, Panel, SelectEvent, SelectState, StatusDot, ToastTone, UnderlineTab,
};
use rv_core::{
    CreateMcpServerInput, CustomProxyConfig, CustomProxyProtocol, IdParams, Locale, McpAuthKind,
    McpConnectionState, McpProxySetting, McpSecretInput, McpServerStatus, McpServerSummary,
    McpToolInfo, McpToolPolicy, McpToolsParams, RpcErrorPayload, SetMcpSecretParams,
    UpdateMcpServerInput,
};
use rv_i18n::t;
use rv_plugin_api::PluginHost;
use rv_plugin_api::settings::{
    entity_id_suffix, retry_banner, segmented_tabs_control, settings_empty_state,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

mod connection;
mod list;
mod ops;
pub(super) mod page;
mod permissions;

pub(in crate::settings) use list::render_add_mcp_modal;
#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Used by unit and integration tests")
)]
pub use ops::reload;
#[cfg(not(any(test, feature = "test-support")))]
pub(super) use ops::reload;
use ops::*;
use page::McpPage;

use super::mcp_helpers::{
    AUTH_OPTIONS, McpProxyMode, PROXY_MODE_OPTIONS, PROXY_PROTOCOLS, auth_kind_label,
    client_id_placeholder, client_secret_placeholder, policy_label, proxy_mode_label,
    proxy_protocol_label, state_badge_variant, state_label, validate_mcp_url_input,
};
use crate::settings::{
    clear_inputs, clear_masked_input, clear_masked_inputs, debug_non_exhaustive, err_banner,
    form_field, full_width_list_shell, info_line, input_field, input_text, labeled_input_required,
    set_input_text, sync_input_placeholders,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub enum McpDetailTab {
    #[default]
    Connection,
    Permissions,
}

pub(super) struct OAuthRequest {
    pub(super) token: u64,
    pub(super) phase: OAuthPhase,
}

pub(super) enum OAuthPhase {
    Waiting(tokio::sync::oneshot::Sender<()>),
    Cancelling,
    Finishing,
}

#[derive(Default)]
pub(super) struct OAuthRequests {
    pub(super) pending: HashMap<i64, OAuthRequest>,
    pub(super) generation: u64,
}

pub(super) struct OAuthFinished;

impl EventEmitter<OAuthFinished> for OAuthRequests {}

struct SharedOAuth(Entity<OAuthRequests>);

impl Global for SharedOAuth {}

fn shared_oauth(cx: &mut App) -> Entity<OAuthRequests> {
    if let Some(oauth) = cx.try_global::<SharedOAuth>() {
        return oauth.0.clone();
    }
    let requests = cx.new(|_| OAuthRequests::default());
    cx.set_global(SharedOAuth(requests.clone()));
    requests
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub struct McpPane {
    pub servers: Vec<McpServerSummary>,
    pub statuses: Vec<McpServerStatus>,
    pub tools: Vec<McpToolInfo>,
    pub loading: bool,
    pub saving: bool,
    list_generation: u64,
    pub adding: bool,
    pub selected: Option<i64>,
    pub detail_tab: McpDetailTab,
    pub read_group_open: bool,
    pub write_group_open: bool,
    pub expanded_tools: HashSet<String>,
    pub delete_armed: bool,
    pub(super) delete_focus: FocusHandle,
    pub(super) add_modal_focus: FocusHandle,
    detail_scroll: ScrollHandle,
    pub auth: McpAuthKind,
    pub auth_select: Entity<SelectState<Vec<MonoSelectItem<McpAuthKind>>>>,
    pub allow_insecure: bool,
    pub headers: Vec<(String, String)>,
    pub proxy_mode: McpProxyMode,
    pub proxy_protocol: CustomProxyProtocol,
    pub proxy_auth_enabled: bool,
    pub proxy_has_saved_password: bool,
    pub card_error: Option<String>,
    pub field_errors: [Option<String>; 2],
    pub list_error: Option<String>,
    oauth_note: Option<&'static str>,
    generation: u64,
    requests: HashMap<i64, u64>,
    #[cfg(feature = "test-support")]
    pub delete_gate: Option<futures::channel::oneshot::Receiver<()>>,
    pub(super) oauth: Entity<OAuthRequests>,
    pub search: Entity<InputState>,
    pub tool_search: Entity<InputState>,
    pub add_name: Entity<InputState>,
    pub add_url: Entity<InputState>,
    pub add_token: Entity<InputState>,
    pub header_name: Entity<InputState>,
    pub header_value: Entity<InputState>,
    pub client_id: Entity<InputState>,
    pub client_secret: Entity<InputState>,
    pub edit_name: Entity<InputState>,
    pub edit_url: Entity<InputState>,
    pub edit_client_id: Entity<InputState>,
    pub edit_token: Entity<InputState>,
    pub edit_client_secret: Entity<InputState>,
    pub proxy_host: Entity<InputState>,
    pub proxy_port: Entity<InputState>,
    pub proxy_username: Entity<InputState>,
    pub proxy_password: Entity<InputState>,
    pub proxy_bypass: Entity<InputState>,
    placeholder_locale: Locale,
}

debug_non_exhaustive!(McpPane);

impl McpPane {
    pub(super) fn new(locale: Locale, window: &mut Window, cx: &mut Context<McpPage>) -> Self {
        let text = |key| t(locale, key);
        Self {
            servers: Vec::new(),
            statuses: Vec::new(),
            tools: Vec::new(),
            loading: false,
            saving: false,
            list_generation: 0,
            adding: false,
            selected: None,
            detail_tab: McpDetailTab::Connection,
            read_group_open: true,
            write_group_open: true,
            expanded_tools: HashSet::new(),
            delete_armed: false,
            delete_focus: cx.focus_handle(),
            add_modal_focus: cx.focus_handle(),
            detail_scroll: ScrollHandle::new(),
            auth: McpAuthKind::Auto,
            auth_select: cx.new(|cx| {
                SelectState::new(
                    build_auth_select_items(locale),
                    Some(IndexPath::new(0)),
                    window,
                    cx,
                )
            }),
            allow_insecure: false,
            headers: Vec::new(),
            proxy_mode: McpProxyMode::FollowGlobal,
            proxy_protocol: CustomProxyProtocol::Http,
            proxy_auth_enabled: false,
            proxy_has_saved_password: false,
            card_error: None,
            field_errors: Default::default(),
            list_error: None,
            oauth_note: None,
            generation: 0,
            requests: HashMap::new(),
            #[cfg(feature = "test-support")]
            delete_gate: None,
            oauth: shared_oauth(cx),
            search: input_field(text("mcp.search.placeholder"), false, window, cx),
            tool_search: input_field(text("mcp.tools.searchPlaceholder"), false, window, cx),
            add_name: input_field(text("mcp.form.name.placeholder"), false, window, cx),
            add_url: input_field(text("mcp.form.url.placeholder"), false, window, cx),
            add_token: input_field(text("mcp.form.token.placeholder"), true, window, cx),
            header_name: input_field(text("mcp.form.headers.name"), false, window, cx),
            header_value: input_field(text("mcp.form.headers.value"), true, window, cx),
            client_id: input_field(client_id_placeholder(locale), false, window, cx),
            client_secret: input_field(client_secret_placeholder(locale), true, window, cx),
            edit_name: input_field(text("mcp.form.name.placeholder"), false, window, cx),
            edit_url: input_field(text("mcp.form.url.placeholder"), false, window, cx),
            edit_client_id: input_field(client_id_placeholder(locale), false, window, cx),
            edit_token: input_field(text("mcp.form.token.placeholder"), true, window, cx),
            edit_client_secret: input_field(client_secret_placeholder(locale), true, window, cx),
            proxy_host: input_field("127.0.0.1", false, window, cx),
            proxy_port: input_field("7890", false, window, cx),
            proxy_username: input_field(text("mcp.proxy.username"), false, window, cx),
            proxy_password: input_field(text("mcp.proxy.password"), true, window, cx),
            proxy_bypass: input_field("localhost, 127.0.0.1", false, window, cx),
            placeholder_locale: locale,
        }
    }

    pub(super) fn sync_placeholders(&mut self, locale: Locale, window: &mut Window, cx: &mut App) {
        if self.auth_select.read(cx).selected_value() != Some(&self.auth) {
            let auth = self.auth;
            self.auth_select.update(cx, |select, cx| {
                select.set_selected_value(&auth, window, cx);
            });
        }
        if self.placeholder_locale == locale {
            return;
        }
        self.placeholder_locale = locale;
        let auth = self.auth;
        self.auth_select.update(cx, |select, cx| {
            select.set_items(build_auth_select_items(locale), window, cx);
            select.set_selected_value(&auth, window, cx);
        });
        let text = |key| t(locale, key);
        sync_input_placeholders(
            [
                (&self.search, text("mcp.search.placeholder")),
                (&self.tool_search, text("mcp.tools.searchPlaceholder")),
                (&self.add_name, text("mcp.form.name.placeholder")),
                (&self.add_url, text("mcp.form.url.placeholder")),
                (&self.add_token, text("mcp.form.token.placeholder")),
                (&self.header_name, text("mcp.form.headers.name")),
                (&self.header_value, text("mcp.form.headers.value")),
                (&self.client_id, client_id_placeholder(locale)),
                (&self.client_secret, client_secret_placeholder(locale)),
                (&self.edit_name, text("mcp.form.name.placeholder")),
                (&self.edit_url, text("mcp.form.url.placeholder")),
                (&self.edit_token, text("mcp.form.token.placeholder")),
                (&self.edit_client_id, client_id_placeholder(locale)),
                (&self.edit_client_secret, client_secret_placeholder(locale)),
                (&self.proxy_username, text("mcp.proxy.username")),
                (&self.proxy_password, text("mcp.proxy.password")),
            ],
            window,
            cx,
        );
    }

    pub(super) fn reset_view(&mut self) {
        self.generation += 1;
        self.delete_armed = false;
        self.expanded_tools.clear();
        self.oauth_note = None;
        self.clear_form_errors();
    }

    pub(super) fn matches(&self, id: i64, generation: u64) -> bool {
        self.selected == Some(id) && self.generation == generation
    }

    #[cfg(feature = "test-support")]
    pub fn hold_finished_oauth_for_test(&mut self, id: i64, cx: &mut App) {
        let (cancel, receiver) = tokio::sync::oneshot::channel();
        drop(receiver);
        self.oauth.update(cx, |oauth, cx| {
            oauth.pending.insert(
                id,
                OAuthRequest {
                    token: oauth.generation,
                    phase: OAuthPhase::Waiting(cancel),
                },
            );
            cx.notify();
        });
    }

    pub(super) fn busy(&self, id: i64, cx: &App) -> bool {
        self.loading
            || self.saving
            || self.requests.contains_key(&id)
            || self.oauth.read(cx).pending.contains_key(&id)
            || self.statuses.iter().any(|status| {
                status.server_id == id && status.state == McpConnectionState::Connecting
            })
    }

    pub(super) fn clear_auth_feedback(&mut self) {
        self.card_error = None;
        self.oauth_note = None;
    }

    pub(super) fn clear_form_errors(&mut self) {
        self.card_error = None;
        self.field_errors = Default::default();
    }
}

pub(super) fn open_add_modal(view: &mut McpPage, window: &mut Window, cx: &mut Context<McpPage>) {
    view.mcp.adding = true;
    view.mcp.clear_form_errors();
    view.mcp.auth = McpAuthKind::Auto;
    view.mcp.allow_insecure = false;
    view.mcp.headers.clear();
    clear_inputs(
        [
            &view.mcp.add_name,
            &view.mcp.add_url,
            &view.mcp.header_name,
            &view.mcp.client_id,
        ],
        window,
        cx,
    );
    clear_masked_inputs(
        [
            &view.mcp.add_token,
            &view.mcp.header_value,
            &view.mcp.client_secret,
        ],
        window,
        cx,
    );
    view.mcp
        .add_name
        .update(cx, |input, cx| input.focus(window, cx));
    cx.notify();
}

pub(super) fn close_add_modal(view: &mut McpPage, window: &mut Window, cx: &mut Context<McpPage>) {
    view.mcp.adding = false;
    view.mcp.clear_form_errors();
    clear_masked_inputs(
        [
            &view.mcp.add_token,
            &view.mcp.header_value,
            &view.mcp.client_secret,
        ],
        window,
        cx,
    );
    view.navigation.focus.focus(window, cx);
    cx.notify();
}

pub(super) fn seed_connection_fields(
    pane: &mut McpPane,
    server: &McpServerSummary,
    window: &mut Window,
    cx: &mut App,
) {
    pane.auth = server.auth_kind;
    pane.allow_insecure = server.allow_insecure_http;
    pane.headers.clear();
    set_input_text(&pane.edit_name, &server.name, window, cx);
    set_input_text(&pane.edit_url, &server.url, window, cx);
    set_input_text(
        &pane.edit_client_id,
        server.client_id.as_deref().unwrap_or(""),
        window,
        cx,
    );
    set_input_text(&pane.header_name, "", window, cx);
    clear_masked_inputs(
        [
            &pane.edit_token,
            &pane.edit_client_secret,
            &pane.header_value,
            &pane.proxy_password,
        ],
        window,
        cx,
    );
    match &server.proxy_override {
        McpProxySetting::FollowGlobal => {
            pane.proxy_mode = McpProxyMode::FollowGlobal;
            pane.proxy_protocol = CustomProxyProtocol::Http;
            pane.proxy_auth_enabled = false;
            pane.proxy_has_saved_password = false;
            clear_inputs(
                [
                    &pane.proxy_host,
                    &pane.proxy_port,
                    &pane.proxy_username,
                    &pane.proxy_bypass,
                ],
                window,
                cx,
            );
        }
        McpProxySetting::Direct => {
            pane.proxy_mode = McpProxyMode::Direct;
            pane.proxy_auth_enabled = false;
            pane.proxy_has_saved_password = false;
        }
        McpProxySetting::System => {
            pane.proxy_mode = McpProxyMode::System;
            pane.proxy_auth_enabled = false;
            pane.proxy_has_saved_password = false;
        }
        McpProxySetting::Custom(cfg) => {
            pane.proxy_mode = McpProxyMode::Custom;
            pane.proxy_protocol = cfg.protocol;
            pane.proxy_auth_enabled = cfg.auth_enabled;
            pane.proxy_has_saved_password = cfg.has_password;
            set_input_text(&pane.proxy_host, &cfg.host, window, cx);
            set_input_text(
                &pane.proxy_port,
                &if cfg.port > 0 {
                    cfg.port.to_string()
                } else {
                    String::new()
                },
                window,
                cx,
            );
            set_input_text(&pane.proxy_username, &cfg.username, window, cx);
            set_input_text(&pane.proxy_bypass, &cfg.bypass_list, window, cx);
        }
    }
}

pub(super) fn focus_server(
    view: &mut McpPage,
    id: i64,
    window: &mut Window,
    cx: &mut Context<McpPage>,
) {
    view.navigation.clear_reveal();
    let changed = view.mcp.selected != Some(id);
    view.mcp.adding = false;
    if changed {
        view.mcp.reset_view();
        view.mcp.detail_tab = McpDetailTab::Connection;
        view.mcp.read_group_open = true;
        view.mcp.write_group_open = true;
        view.mcp
            .detail_scroll
            .set_offset(gpui_kit::Point::default());
        set_input_text(&view.mcp.tool_search, "", window, cx);
        if let Some(server) = view.mcp.servers.iter().find(|s| s.id == id).cloned() {
            seed_connection_fields(&mut view.mcp, &server, window, cx);
        }
    }
    view.mcp.selected = Some(id);
    view.mcp.clear_auth_feedback();
}

pub(super) fn exit_server_detail(
    view: &mut McpPage,
    window: &mut Window,
    cx: &mut Context<McpPage>,
) {
    view.mcp.reset_view();
    view.mcp.selected = None;
    set_input_text(&view.mcp.tool_search, "", window, cx);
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
    view.navigation.focus.focus(window, cx);
    cx.notify();
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn status_of(statuses: &[McpServerStatus], server: &McpServerSummary) -> McpConnectionState {
    statuses
        .iter()
        .find(|status| status.server_id == server.id)
        .map(|status| status.state)
        .unwrap_or(if server.enabled {
            McpConnectionState::Disconnected
        } else {
            McpConnectionState::Disabled
        })
}

pub(super) fn empty_update(id: i64) -> UpdateMcpServerInput {
    UpdateMcpServerInput {
        id,
        name: None,
        url: None,
        enabled: None,
        tool_policy: None,
        auth_kind: None,
        client_id: None,
        allow_insecure_http: None,
        proxy_override: None,
    }
}

pub(super) fn set_enabled(view: &mut McpPage, id: i64, enabled: bool, cx: &mut Context<McpPage>) {
    update_server(
        view,
        UpdateMcpServerInput {
            enabled: Some(enabled),
            ..empty_update(id)
        },
        cx,
    );
}

pub(super) fn flush_header(
    view: &mut McpPage,
    window: &mut Window,
    cx: &mut Context<McpPage>,
) -> bool {
    let raw_name = input_text(&view.mcp.header_name, cx);
    let name = raw_name.trim();
    let value = input_text(&view.mcp.header_value, cx);
    if name.is_empty() && value.is_empty() {
        return true;
    }
    if !rv_ai::is_valid_mcp_header_name(name) {
        view.mcp.card_error = Some(view.host.t("mcp.form.headers.invalid", cx));
        cx.notify();
        return false;
    }
    if !value.is_empty() {
        view.mcp
            .headers
            .retain(|(key, _)| !key.eq_ignore_ascii_case(name));
        view.mcp.headers.push((name.to_owned(), value));
    }
    set_input_text(&view.mcp.header_name, "", window, cx);
    clear_masked_input(&view.mcp.header_value, window, cx);
    view.mcp.card_error = None;
    true
}

pub(super) fn build_auth_select_items(locale: Locale) -> Vec<MonoSelectItem<McpAuthKind>> {
    let text = |key: &str| t(locale, key).to_owned();
    AUTH_OPTIONS
        .into_iter()
        .map(|kind| {
            let item_id = match kind {
                McpAuthKind::Auto => "mcp-auth-auto",
                McpAuthKind::None => "mcp-auth-none",
                McpAuthKind::Oauth => "mcp-auth-oauth",
                McpAuthKind::Token => "mcp-auth-token",
                McpAuthKind::Headers => "mcp-auth-headers",
            };
            MonoSelectItem::new(item_id, auth_kind_label(kind, text), kind)
        })
        .collect()
}

pub(super) fn auth_select_control(
    view: &McpPage,
    id: &'static str,
    disabled: bool,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
) -> AnyElement {
    MonoSelect::new(&view.mcp.auth_select, *theme)
        .id(id)
        .size(ControlSize::Default)
        .disabled(disabled)
        .accessibility_label(text("mcp.form.auth.label"))
        .into_any_element()
}

pub(super) fn server_status_pill_label(
    connection: McpConnectionState,
    tool_count: usize,
    locale: Locale,
    text: &impl Fn(&str) -> String,
) -> String {
    let state = state_label(connection, text);
    if connection == McpConnectionState::Connected {
        rv_i18n::t_args(
            locale,
            "mcp.connectedToolsCount",
            &[
                ("state", state.as_str()),
                ("count", &tool_count.to_string()),
            ],
        )
    } else {
        state
    }
}

pub(super) fn headers_editor(
    view: &McpPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    div()
        .id("mcp-headers-editor")
        .test_support()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .flex_row_dir(cx)
                .items_end()
                .gap(metrics::SPACE_8)
                .child(div().flex_1().min_w(px(0.)).child(form_field(
                    "mcp-header-name",
                    text("mcp.form.headers.name"),
                    &view.mcp.header_name,
                    false,
                    theme,
                )))
                .child(div().flex_1().min_w(px(0.)).child(form_field(
                    "mcp-header-value",
                    text("mcp.form.headers.value"),
                    &view.mcp.header_value,
                    true,
                    theme,
                )))
                .child(
                    MonoButton::new("mcp-header-add", text("mcp.form.headers.add"))
                        .variant(MonoButtonVariant::Secondary)
                        .size(ControlSize::Default)
                        .build(theme, cx)
                        .on_click(cx.listener(|this, _event, window, cx| {
                            flush_header(this, window, cx);
                            cx.notify();
                        })),
                ),
        )
        .children(view.mcp.headers.iter().map(|(name, _)| {
            let name = name.clone();
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_4)
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(name.clone())
                .child(
                    MonoButton::icon_only(
                        format!("mcp-header-remove-{}", entity_id_suffix(&name)),
                        IconName::X,
                        text("mcp.form.headers.remove"),
                    )
                    .variant(MonoButtonVariant::DangerGhost)
                    .size(ControlSize::Compact)
                    .build(theme, cx)
                    .accessibility_label(format!("{} {name}", text("mcp.form.headers.remove")))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.mcp.headers.retain(|(key, _)| key != &name);
                        cx.notify();
                    })),
                )
        }))
        .into_any_element()
}

pub(super) fn render(view: &mut McpPage, cx: &mut Context<McpPage>) -> AnyElement {
    let state = view.host.clone();
    let theme = state.services().theme(cx);
    let locale = state.services().locale(cx);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();

    if let Some(selected_id) = view.mcp.selected {
        let Some(server) = view
            .mcp
            .servers
            .iter()
            .find(|s| s.id == selected_id)
            .cloned()
        else {
            return settings_empty_state(
                "mcp-detail-empty",
                IconName::Plug,
                text("mcp.description"),
                "",
                EmptyDensity::Panel,
                theme,
            );
        };
        let statuses = view.mcp.statuses.clone();
        connection::render_server_detail(view, &server, &statuses, &theme, &text, cx)
    } else {
        list::render_mcp_list(view, &theme, &text, cx)
    }
}
