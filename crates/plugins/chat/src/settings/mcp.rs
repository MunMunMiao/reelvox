//! MCP server workbench, OAuth actions, tool policy, and JSON import.

use rv_ui_kit::components::MonoSwitch;
use rv_ui_kit::theme::metrics;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use gpui_kit::FontWeight;
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, SelectableText, TestSupportExt, TestTextExt};
use gpui_kit::component::Disableable;
use gpui_kit::component::input::{
    Enter, Escape, IndentInline, InputState, OutdentInline, TextareaState,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, EventEmitter, FocusHandle, Global, IntoElement, Role, SharedString,
    Window, div, px,
};
use rv_ai::normalize_mcp_prefix;
use rv_core::{
    CreateMcpServerInput, IdParams, Locale, McpAuthKind, McpConnectionState, McpSecretInput,
    McpServerStatus, McpServerSummary, McpToolInfo, McpToolsParams, RpcErrorPayload,
    SetMcpSecretParams, UpdateMcpServerInput,
};
use rv_i18n::t;
use rv_plugin_api::PluginHost;
use rv_ui_kit::components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
use rv_ui_kit::components::disclosure::Disclosure;
use rv_ui_kit::components::empty_state::EmptyDensity;
use rv_ui_kit::components::{FieldLabel, MonoButton, MonoButtonSize, MonoButtonVariant, ToastTone};
use rv_ui_kit::theme::MonoTheme;

pub(super) mod page;
use page::McpPage;
mod detail;
mod list;
use list::list_pane;
mod ops;
pub(in crate::settings) use detail::import_modal;
use detail::server_detail;
#[cfg(feature = "test-support")]
pub use ops::reload;
use ops::*;

use super::mcp_helpers::{
    self, AUTH_OPTIONS, auth_kind_label, client_id_placeholder, client_secret_placeholder,
    import_placeholder, import_title, imported_servers, parse_claude_cursor_mcp_json,
    state_badge_variant, state_label, validate_mcp_url_input,
};
use crate::settings::{
    clear_masked_input, debug_non_exhaustive, err_banner, form_field, input_field, input_text,
    master_detail_workbench, set_input_text, sync_input_placeholders,
};
use rv_plugin_api::settings::{
    entity_id_suffix, retry_banner, segmented_tabs_control, settings_empty_state,
    settings_loading_row,
};

/// MCP master-detail state. Secrets are write-only and start empty.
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
    pub editing: bool,
    open_tool: Option<String>,
    pub delete_armed: bool,
    pub(super) delete_focus: FocusHandle,
    pub auth: McpAuthKind,
    pub allow_insecure: bool,
    pub headers: Vec<(String, String)>,
    pub card_error: Option<String>,
    pub field_errors: [Option<String>; 2],
    pub list_error: Option<String>,
    oauth_note: Option<&'static str>,
    generation: u64,
    requests: HashMap<i64, u64>,
    #[cfg(feature = "test-support")]
    pub delete_gate: Option<futures::channel::oneshot::Receiver<()>>,
    oauth: Entity<OAuthRequests>,
    pub importing: bool,
    import_focus: FocusHandle,
    pub import_trigger: FocusHandle,
    pub import_cancel: FocusHandle,
    pub import_submit: FocusHandle,
    pub import_error: Option<String>,
    import_preview: Option<ImportPreview>,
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
    pub import_text: Entity<TextareaState>,
    placeholder_locale: Locale,
}

struct ImportPreview {
    text: String,
    locale: Locale,
    parsed: Result<(serde_json::Value, Vec<CreateMcpServerInput>), String>,
}

fn parsed_import(
    view: &mut McpPage,
    cx: &App,
) -> Result<(serde_json::Value, Vec<CreateMcpServerInput>), String> {
    let raw = view.mcp.import_text.read(cx).value();
    let locale = view.host.services().locale(cx);
    if view
        .mcp
        .import_preview
        .as_ref()
        .is_none_or(|preview| preview.text != raw || preview.locale != locale)
    {
        view.mcp.import_preview = Some(ImportPreview {
            text: raw.to_string(),
            locale,
            parsed: parse_claude_cursor_mcp_json(&raw, locale),
        });
    }
    view.mcp
        .import_preview
        .as_ref()
        .expect("import preview cached")
        .parsed
        .clone()
}

struct OAuthRequest {
    token: u64,
    phase: OAuthPhase,
}

enum OAuthPhase {
    Waiting(tokio::sync::oneshot::Sender<()>),
    Cancelling,
    Finishing,
}

#[derive(Default)]
struct OAuthRequests {
    pending: HashMap<i64, OAuthRequest>,
    generation: u64,
}

struct OAuthFinished;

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
            editing: false,
            open_tool: None,
            delete_armed: false,
            delete_focus: cx.focus_handle(),
            auth: McpAuthKind::None,
            allow_insecure: false,
            headers: Vec::new(),
            card_error: None,
            field_errors: Default::default(),
            list_error: None,
            oauth_note: None,
            generation: 0,
            requests: HashMap::new(),
            #[cfg(feature = "test-support")]
            delete_gate: None,
            oauth: shared_oauth(cx),
            importing: false,
            import_focus: cx.focus_handle(),
            import_trigger: cx.focus_handle(),
            import_cancel: cx.focus_handle(),
            import_submit: cx.focus_handle(),
            import_error: None,
            import_preview: None,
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
            import_text: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(8)
                    .placeholder(import_placeholder(locale))
            }),
            placeholder_locale: locale,
        }
    }

    pub(super) fn sync_placeholders(&mut self, locale: Locale, window: &mut Window, cx: &mut App) {
        if self.placeholder_locale == locale {
            return;
        }
        self.placeholder_locale = locale;
        let text = |key| t(locale, key);
        sync_input_placeholders(
            [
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
            ],
            window,
            cx,
        );
        self.import_text.update(cx, |state, cx| {
            state.set_placeholder(import_placeholder(locale), window, cx);
        });
    }

    pub(super) fn reset_view(&mut self) {
        self.generation += 1;
        self.delete_armed = false;
        self.open_tool = None;
        self.oauth_note = None;
        self.clear_form_errors();
    }

    fn matches(&self, id: i64, generation: u64) -> bool {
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

    fn busy(&self, id: i64, cx: &App) -> bool {
        self.loading
            || self.saving
            || self.requests.contains_key(&id)
            || self.oauth.read(cx).pending.contains_key(&id)
            || self.statuses.iter().any(|status| {
                status.server_id == id && status.state == McpConnectionState::Connecting
            })
    }

    fn tools_editable(&self, id: i64, cx: &App) -> bool {
        !self.busy(id, cx)
            && self.statuses.iter().any(|status| {
                status.server_id == id && status.state == McpConnectionState::Connected
            })
    }

    fn clear_auth_feedback(&mut self) {
        self.card_error = None;
        self.oauth_note = None;
    }

    pub(super) fn clear_import_preview(&mut self) {
        self.import_preview = None;
    }

    pub(super) fn clear_form_errors(&mut self) {
        self.card_error = None;
        self.field_errors = Default::default();
    }
}

pub(super) fn open_add(view: &mut McpPage, window: &mut Window, cx: &mut Context<McpPage>) {
    view.navigation.clear_reveal();
    view.mcp.reset_view();
    view.mcp.adding = true;
    view.mcp.open_tool = None;
    view.mcp.selected = None;
    view.mcp.editing = false;
    view.mcp.clear_form_errors();
    view.mcp.auth = McpAuthKind::None;
    view.mcp.allow_insecure = false;
    view.mcp.headers.clear();
    for input in [
        &view.mcp.add_name,
        &view.mcp.add_url,
        &view.mcp.header_name,
        &view.mcp.client_id,
    ] {
        set_input_text(input, "", window, cx);
    }
    for input in [
        &view.mcp.add_token,
        &view.mcp.header_value,
        &view.mcp.client_secret,
    ] {
        clear_masked_input(input, window, cx);
    }
}

pub(super) fn open_import(view: &mut McpPage, window: &mut Window, cx: &mut Context<McpPage>) {
    view.mcp.importing = true;
    view.mcp.import_error = None;
    view.mcp
        .import_text
        .update(cx, |input, cx| input.focus(window, cx));
    cx.notify();
}

pub(super) fn close_import(view: &mut McpPage, window: &mut Window, cx: &mut Context<McpPage>) {
    view.mcp.importing = false;
    view.mcp.import_preview = None;
    view.mcp.import_error = None;
    view.mcp
        .import_text
        .update(cx, |input, cx| input.set_value("", window, cx));
    view.mcp.import_trigger.focus(window, cx);
    cx.notify();
}

pub(super) fn focus_server(
    view: &mut McpPage,
    id: i64,
    window: &mut Window,
    cx: &mut Context<McpPage>,
) {
    view.navigation.clear_reveal();
    view.mcp.adding = false;
    view.mcp.editing = false;
    view.mcp.reset_view();
    if view.mcp.selected != Some(id) {
        set_input_text(&view.mcp.edit_token, "", window, cx);
        set_input_text(&view.mcp.edit_client_secret, "", window, cx);
    }
    for input in [
        &view.mcp.edit_token,
        &view.mcp.edit_client_secret,
        &view.mcp.header_value,
    ] {
        input.update(cx, |input, cx| input.set_masked(true, window, cx));
    }
    view.mcp.selected = Some(id);
    view.mcp.clear_auth_feedback();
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

fn prefix(name: &str) -> String {
    format!("mcp_{}__", normalize_mcp_prefix(name))
}

/// Master-detail body for the MCP tab.
pub(super) fn render(view: &mut McpPage, cx: &mut Context<McpPage>, narrow: bool) -> AnyElement {
    let state = view.host.clone();
    let theme = state.services().theme(cx);
    let locale = state.services().locale(cx);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let detail = view.mcp.adding || view.mcp.selected.is_some();
    let list_el =
        (!narrow || !detail).then(|| list_pane(view, &theme, &text, cx, narrow || !detail));
    let detail_el = detail.then(|| detail_pane(view, &theme, &text, &state, cx));
    master_detail_workbench(
        "mcp-workbench",
        narrow,
        detail,
        |_| list_el.expect("list pane"),
        || detail_el.expect("detail pane"),
        cx,
    )
}

fn secret_status_badge(
    id: impl Into<SharedString>,
    server: &McpServerSummary,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
) -> Option<AnyElement> {
    if server.auth_kind == McpAuthKind::None {
        return None;
    }
    let (key, variant) = if server.secret_configured {
        ("providers.key.configured", BadgeVariant::Ok)
    } else {
        ("providers.key.missing", BadgeVariant::Warn)
    };
    Some(StatusBadge::new(id, text(key), variant, *theme).into_any_element())
}

fn empty_update(id: i64) -> UpdateMcpServerInput {
    UpdateMcpServerInput {
        id,
        name: None,
        url: None,
        enabled: None,
        tool_policy: None,
        auth_kind: None,
        client_id: None,
        allow_insecure_http: None,
    }
}

fn set_enabled(view: &mut McpPage, id: i64, enabled: bool, cx: &mut Context<McpPage>) {
    update_server(
        view,
        UpdateMcpServerInput {
            enabled: Some(enabled),
            ..empty_update(id)
        },
        cx,
    );
}

fn detail_pane(
    view: &mut McpPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    state: &PluginHost,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let servers = view.mcp.servers.clone();
    let statuses = view.mcp.statuses.clone();
    let adding = view.mcp.adding;
    let selected = view.mcp.selected;
    if adding {
        return add_form(view, theme, text, state, cx);
    }
    let Some(server) =
        selected.and_then(|id| servers.iter().find(|server| server.id == id).cloned())
    else {
        return settings_empty_state(
            "mcp-detail-empty",
            IconName::Network,
            text("mcp.description"),
            "",
            EmptyDensity::Panel,
            *theme,
        );
    };
    server_detail(view, &server, &statuses, theme, text, cx)
}

fn auth_chips(
    current: McpAuthKind,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let entity = cx.entity().clone();
    segmented_tabs_control(
        ("mcp-auth-options", text("mcp.form.auth.label")),
        AUTH_OPTIONS.map(|kind| {
            (
                match kind {
                    McpAuthKind::None => "mcp-auth-none",
                    McpAuthKind::Token => "mcp-auth-token",
                    McpAuthKind::Headers => "mcp-auth-headers",
                    McpAuthKind::Oauth => "mcp-auth-oauth",
                },
                auth_kind_label(kind, text),
                kind,
            )
        }),
        current,
        theme,
        move |kind, cx| {
            entity.update(cx, |this, cx| {
                if this.mcp.auth != kind {
                    this.mcp.generation += 1;
                    this.mcp.auth = kind;
                    this.mcp.clear_auth_feedback();
                    cx.notify();
                }
            })
        },
    )
}

fn headers_editor(
    view: &McpPage,
    editing: bool,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    div()
        .id("mcp-headers-editor")
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex_row_dir(cx)
                .items_end()
                .gap_1()
                .child(div().flex_1().min_w(px(0.)).child(form_field(
                    "mcp-header-name",
                    text("mcp.form.headers.name"),
                    &view.mcp.header_name,
                    false,
                    None,
                    theme,
                )))
                .child(div().flex_1().min_w(px(0.)).child(form_field(
                    "mcp-header-value",
                    text("mcp.form.headers.value"),
                    &view.mcp.header_value,
                    true,
                    None,
                    theme,
                )))
                .child(
                    MonoButton::new("mcp-header-add", text("mcp.form.headers.add"))
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Xs)
                        .build(theme, cx)
                        .on_click(cx.listener(|this, _event, window, cx| {
                            flush_header(this, window, cx);
                            cx.notify();
                        })),
                ),
        )
        .when(editing, |this| {
            this.child(
                FieldLabel::new(text("mcp.form.headers.hint"), *theme).id("mcp-headers-hint"),
            )
        })
        .children(view.mcp.headers.iter().map(|(name, _)| {
            let name = name.clone();
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap_1()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(name.clone())
                .child(
                    MonoButton::icon_only(
                        format!("mcp-header-remove-{name}"),
                        IconName::X,
                        text("mcp.form.headers.remove"),
                    )
                    .variant(MonoButtonVariant::DangerGhost)
                    .size(MonoButtonSize::Xs)
                    .build(theme, cx)
                    .accessibility_label(format!("{} {name}", text("mcp.form.headers.remove")))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.mcp.headers.retain(|(key, _)| key != &name);
                        cx.notify();
                    })),
                )
        }))
        .test_support()
        .into_any_element()
}

fn flush_header(view: &mut McpPage, window: &mut Window, cx: &mut Context<McpPage>) -> bool {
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

pub(super) struct ServerFormIds {
    pub(super) form: &'static str,
    pub(super) name: &'static str,
    pub(super) name_err: &'static str,
    pub(super) url: &'static str,
    pub(super) url_err: &'static str,
    pub(super) insecure: &'static str,
    pub(super) token: &'static str,
    pub(super) token_hint: &'static str,
    pub(super) client_id: &'static str,
    pub(super) client_secret: &'static str,
    pub(super) save: &'static str,
    pub(super) cancel: &'static str,
}

pub(super) fn server_form(
    view: &mut McpPage,
    edit_id: Option<i64>,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    state: &PluginHost,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let editing = edit_id.is_some();
    let (ids, name, url, token, client_id, client_secret) = if editing {
        (
            ServerFormIds {
                form: "mcp-edit-form",
                name: "mcp-edit-name",
                name_err: "mcp-edit-name-error",
                url: "mcp-edit-url",
                url_err: "mcp-edit-url-error",
                insecure: "mcp-edit-insecure",
                token: "mcp-edit-secret",
                token_hint: "mcp.form.token.hintEdit",
                client_id: "mcp-edit-client-id",
                client_secret: "mcp-edit-secret",
                save: "mcp-edit-save",
                cancel: "mcp-edit-cancel",
            },
            view.mcp.edit_name.clone(),
            view.mcp.edit_url.clone(),
            view.mcp.edit_token.clone(),
            view.mcp.edit_client_id.clone(),
            view.mcp.edit_client_secret.clone(),
        )
    } else {
        (
            ServerFormIds {
                form: "mcp-add-form",
                name: "mcp-add-name",
                name_err: "mcp-add-name-error",
                url: "mcp-add-url",
                url_err: "mcp-add-url-error",
                insecure: "mcp-add-insecure",
                token: "mcp-add-token",
                token_hint: "mcp.form.token.hintAdd",
                client_id: "mcp-client-id",
                client_secret: "mcp-client-secret",
                save: "mcp-add-save",
                cancel: "mcp-add-cancel",
            },
            view.mcp.add_name.clone(),
            view.mcp.add_url.clone(),
            view.mcp.add_token.clone(),
            view.mcp.client_id.clone(),
            view.mcp.client_secret.clone(),
        )
    };
    let auth = view.mcp.auth;
    let allow = view.mcp.allow_insecure;
    let error = (!editing).then(|| view.mcp.card_error.clone()).flatten();
    let prefix_preview = (!editing)
        .then(|| {
            let draft = input_text(&name, cx);
            (!draft.trim().is_empty()).then(|| prefix(&draft))
        })
        .flatten();
    let save_disabled = match edit_id {
        Some(id) => view.mcp.busy(id, cx),
        None => view.mcp.saving,
    };
    let state = state.clone();
    let save_state = state.clone();
    let title = text(if editing {
        "mcp.form.editTitle"
    } else {
        "mcp.form.addTitle"
    });
    div()
        .id(ids.form)
        .role(Role::Form)
        .aria_label(title.clone())
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                match edit_id {
                    Some(id) => save_edit(this, &save_state, id, window, cx),
                    None => save_server(this, &save_state, window, cx),
                }
                cx.stop_propagation();
            }
        }))
        .flex()
        .flex_col()
        .when(!editing, |this| {
            this.flex_1()
                .min_w(px(0.))
                .p(metrics::SPACE_24)
                .gap_2()
                .overflow_y_scroll()
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_LG)
                        .text_color(theme.fg)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg_2)
                        .child(text("mcp.form.description")),
                )
        })
        .when(editing, |this| this.gap_1())
        .child(form_field(
            ids.name,
            text("mcp.form.name.label"),
            &name,
            false,
            None,
            theme,
        ))
        .children(
            view.mcp.field_errors[0]
                .as_deref()
                .map(|error| err_banner(ids.name_err, error.to_owned(), theme)),
        )
        .child(form_field(
            ids.url,
            text("mcp.form.url.label"),
            &url,
            false,
            None,
            theme,
        ))
        .children(
            view.mcp.field_errors[1]
                .as_deref()
                .map(|error| err_banner(ids.url_err, error.to_owned(), theme)),
        )
        .children(prefix_preview.map(|prefix_preview| {
            div()
                .id("mcp-prefix-preview")
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .aria_label(prefix_preview.clone())
                .test_text(prefix_preview.clone())
                .child(prefix_preview)
                .test_support()
        }))
        .child(FieldLabel::new(text("mcp.form.auth.label"), *theme).id("mcp-form-auth-label"))
        .child(auth_chips(auth, theme, text, cx))
        .child(
            MonoSwitch::new(ids.insecure, *theme)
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
                ids.token,
                text("mcp.form.token.label"),
                &token,
                true,
                Some(text(ids.token_hint)),
                theme,
            ))
        })
        .when(auth == McpAuthKind::Headers, |this| {
            this.child(headers_editor(view, editing, theme, text, cx))
        })
        .when(auth == McpAuthKind::Oauth, |this| {
            this.child(form_field(
                ids.client_id,
                text("mcp.form.oauth.clientId.label"),
                &client_id,
                false,
                Some(text("mcp.form.oauth.clientId.hint")),
                theme,
            ))
            .child(form_field(
                ids.client_secret,
                text("mcp.form.oauth.clientSecret.label"),
                &client_secret,
                true,
                Some(text("mcp.form.oauth.clientSecret.hint")),
                theme,
            ))
        })
        .children(error.map(|error| err_banner("mcp-add-error", error, theme)))
        .child(
            div()
                .flex_row_dir(cx)
                .gap_2()
                .child(
                    MonoButton::new(
                        ids.save,
                        text(if view.mcp.saving {
                            "mcp.form.saving"
                        } else {
                            "mcp.form.save"
                        }),
                    )
                    .variant(MonoButtonVariant::Primary)
                    .build(theme, cx)
                    .disabled(save_disabled)
                    .on_click(cx.listener(move |this, _event, window, cx| match edit_id {
                        Some(id) => save_edit(this, &state, id, window, cx),
                        None => save_server(this, &state, window, cx),
                    })),
                )
                .child(
                    MonoButton::new(ids.cancel, text("mcp.cancel"))
                        .variant(MonoButtonVariant::Ghost)
                        .build(theme, cx)
                        .on_click(cx.listener(move |this, _event, window, cx| {
                            this.mcp.clear_form_errors();
                            if editing {
                                this.mcp.editing = false;
                                this.mcp.headers.clear();
                                set_input_text(&this.mcp.header_name, "", window, cx);
                                for input in [
                                    &this.mcp.edit_token,
                                    &this.mcp.edit_client_secret,
                                    &this.mcp.header_value,
                                ] {
                                    clear_masked_input(input, window, cx);
                                }
                            } else {
                                this.mcp.adding = false;
                            }
                            cx.notify();
                        })),
                ),
        )
        .test_support()
        .into_any_element()
}

fn add_form(
    view: &mut McpPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    state: &PluginHost,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    server_form(view, None, theme, text, state, cx)
}

pub(super) fn validate_add_url(view: &mut McpPage, cx: &Context<McpPage>) {
    let locale = view.host.services().locale(cx);
    view.mcp.field_errors[1] = validate_mcp_url_input(
        &input_text(&view.mcp.add_url, cx),
        view.mcp.allow_insecure,
        |key| t(locale, key).to_owned(),
    );
}

fn validate_server_form(
    view: &mut McpPage,
    name: &str,
    url: &str,
    cx: &mut Context<McpPage>,
) -> bool {
    let locale = view.host.services().locale(cx);
    let text = |key: &str| t(locale, key).to_owned();
    view.mcp.clear_form_errors();
    view.mcp.field_errors = [
        name.is_empty().then(|| text("mcp.form.name.required")),
        validate_mcp_url_input(url, view.mcp.allow_insecure, text),
    ];
    let valid = view.mcp.field_errors.iter().all(Option::is_none);
    if !valid {
        cx.notify();
    }
    valid
}
