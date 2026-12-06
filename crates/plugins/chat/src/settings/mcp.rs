//! MCP server workbench, OAuth actions, tool policy, and JSON import.

use rv_ui_kit::components::MonoSwitch;
use rv_ui_kit::components::{MonoInput, MonoInputSize};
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
use detail::{banner, clear_masked_input, server_detail};
#[cfg(feature = "test-support")]
pub use ops::reload;
use ops::*;

use super::mcp_helpers::{
    self, AUTH_OPTIONS, auth_kind_label, client_id_placeholder, client_secret_placeholder,
    import_placeholder, import_title, imported_servers, parse_claude_cursor_mcp_json,
    state_badge_variant, state_label, validate_mcp_url_input,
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

impl std::fmt::Debug for McpPane {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpPane").finish_non_exhaustive()
    }
}

impl McpPane {
    pub(super) fn new(locale: Locale, window: &mut Window, cx: &mut Context<McpPage>) -> Self {
        let field = |placeholder, masked, window: &mut Window, cx: &mut Context<McpPage>| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(masked)
            })
        };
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
            add_name: field(text("mcp.form.name.placeholder"), false, window, cx),
            add_url: field(text("mcp.form.url.placeholder"), false, window, cx),
            add_token: field(text("mcp.form.token.placeholder"), true, window, cx),
            header_name: field(text("mcp.form.headers.name"), false, window, cx),
            header_value: field(text("mcp.form.headers.value"), true, window, cx),
            client_id: field(client_id_placeholder(locale), false, window, cx),
            client_secret: field(client_secret_placeholder(locale), true, window, cx),
            edit_name: field(text("mcp.form.name.placeholder"), false, window, cx),
            edit_url: field(text("mcp.form.url.placeholder"), false, window, cx),
            edit_client_id: field(client_id_placeholder(locale), false, window, cx),
            edit_token: field(text("mcp.form.token.placeholder"), true, window, cx),
            edit_client_secret: field(client_secret_placeholder(locale), true, window, cx),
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
        for (input, prompt) in [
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
        ] {
            input.update(cx, |state, cx| state.set_placeholder(prompt, window, cx));
        }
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

fn read_input(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().to_string()
}

fn write_input(input: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut App) {
    input.update(cx, |input, cx| input.set_value(value, window, cx));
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
        &view.mcp.add_token,
        &view.mcp.header_name,
        &view.mcp.header_value,
        &view.mcp.client_id,
        &view.mcp.client_secret,
    ] {
        write_input(input, "", window, cx);
    }
    for input in [
        &view.mcp.add_token,
        &view.mcp.header_value,
        &view.mcp.client_secret,
    ] {
        input.update(cx, |input, cx| input.set_masked(true, window, cx));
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
        write_input(&view.mcp.edit_token, "", window, cx);
        write_input(&view.mcp.edit_client_secret, "", window, cx);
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
    div()
        .id("mcp-workbench")
        .flex_row_dir(cx)
        .flex_1()
        .min_h(px(0.))
        .when(!narrow || !detail, |body| {
            body.child(list_pane(view, &theme, &text, cx, narrow || !detail))
        })
        .when(detail, |body| {
            body.child(detail_pane(view, &theme, &text, &state, cx))
        })
        .test_support()
        .into_any_element()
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

fn form_field(
    id: &'static str,
    label: String,
    input: &Entity<InputState>,
    masked: bool,
    hint: Option<String>,
    theme: &MonoTheme,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .min_w(px(0.))
        .gap_1()
        .child(FieldLabel::new(label.clone(), *theme).id(format!("{id}-label")))
        .child(
            MonoInput::new(input, *theme)
                .size(MonoInputSize::Lg)
                .id(id)
                .aria_label(label)
                .when(masked, MonoInput::mask_toggle),
        )
        .children(hint.map(|hint| FieldLabel::new(hint, *theme).id(format!("{id}-hint"))))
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
    let raw_name = read_input(&view.mcp.header_name, cx);
    let name = raw_name.trim();
    let value = read_input(&view.mcp.header_value, cx);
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
    write_input(&view.mcp.header_name, "", window, cx);
    clear_masked_input(&view.mcp.header_value, window, cx);
    view.mcp.card_error = None;
    true
}

fn add_form(
    view: &mut McpPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    state: &PluginHost,
    cx: &mut Context<McpPage>,
) -> AnyElement {
    let auth = view.mcp.auth;
    let allow = view.mcp.allow_insecure;
    let error = view.mcp.card_error.clone();
    let name = view.mcp.add_name.clone();
    let url = view.mcp.add_url.clone();
    let token = view.mcp.add_token.clone();
    let client_id = view.mcp.client_id.clone();
    let client_secret = view.mcp.client_secret.clone();
    let draft_name = read_input(&name, cx);
    let prefix_preview = (!draft_name.trim().is_empty()).then(|| prefix(&draft_name));
    let state = state.clone();
    let save_state = state.clone();
    div()
        .id("mcp-add-form")
        .role(Role::Form)
        .aria_label(text("mcp.form.addTitle"))
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                save_server(this, &save_state, window, cx);
                cx.stop_propagation();
            }
        }))
        .flex_1()
        .min_w(px(0.))
        .p(metrics::SPACE_24)
        .flex()
        .flex_col()
        .gap_2()
        .overflow_y_scroll()
        .child(
            div()
                .text_size(metrics::FONT_SIZE_LG)
                .text_color(theme.fg)
                .child(text("mcp.form.addTitle")),
        )
        .child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(text("mcp.form.description")),
        )
        .child(form_field(
            "mcp-add-name",
            text("mcp.form.name.label"),
            &name,
            false,
            None,
            theme,
        ))
        .children(
            view.mcp.field_errors[0]
                .as_deref()
                .map(|error| banner("mcp-add-name-error", error, theme)),
        )
        .child(form_field(
            "mcp-add-url",
            text("mcp.form.url.label"),
            &url,
            false,
            None,
            theme,
        ))
        .children(
            view.mcp.field_errors[1]
                .as_deref()
                .map(|error| banner("mcp-add-url-error", error, theme)),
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
            MonoSwitch::new("mcp-add-insecure", *theme)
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
                "mcp-add-token",
                text("mcp.form.token.label"),
                &token,
                true,
                Some(text("mcp.form.token.hintAdd")),
                theme,
            ))
        })
        .when(auth == McpAuthKind::Headers, |this| {
            this.child(headers_editor(view, false, theme, text, cx))
        })
        .when(auth == McpAuthKind::Oauth, |this| {
            this.child(form_field(
                "mcp-client-id",
                text("mcp.form.oauth.clientId.label"),
                &client_id,
                false,
                Some(text("mcp.form.oauth.clientId.hint")),
                theme,
            ))
            .child(form_field(
                "mcp-client-secret",
                text("mcp.form.oauth.clientSecret.label"),
                &client_secret,
                true,
                Some(text("mcp.form.oauth.clientSecret.hint")),
                theme,
            ))
        })
        .children(error.map(|error| banner("mcp-add-error", &error, theme)))
        .child(
            div()
                .flex_row_dir(cx)
                .gap_2()
                .child(
                    MonoButton::new(
                        "mcp-add-save",
                        text(if view.mcp.saving {
                            "mcp.form.saving"
                        } else {
                            "mcp.form.save"
                        }),
                    )
                    .variant(MonoButtonVariant::Primary)
                    .build(theme, cx)
                    .disabled(view.mcp.saving)
                    .on_click(cx.listener(move |this, _event, window, cx| {
                        save_server(this, &state, window, cx)
                    })),
                )
                .child(
                    MonoButton::new("mcp-add-cancel", text("mcp.cancel"))
                        .variant(MonoButtonVariant::Ghost)
                        .build(theme, cx)
                        .on_click(cx.listener(|this, _event, _window, cx| {
                            this.mcp.adding = false;
                            this.mcp.clear_form_errors();
                            cx.notify();
                        })),
                ),
        )
        .test_support()
        .into_any_element()
}

pub(super) fn validate_add_url(view: &mut McpPage, cx: &Context<McpPage>) {
    let locale = view.host.services().locale(cx);
    view.mcp.field_errors[1] = validate_mcp_url_input(
        &read_input(&view.mcp.add_url, cx),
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
