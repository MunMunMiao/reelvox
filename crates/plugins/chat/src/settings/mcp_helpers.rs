//! MCP auth options, URL checks, and Claude/Cursor JSON import messages.
//!
//! `rv-ai` owns the URL policy and the import parser; this module maps their typed errors
//! to catalog copy.

use rv_ai::{McpImportError, UrlProblem};
use rv_core::{CreateMcpServerInput, Locale, McpAuthKind, McpConnectionState};
use rv_i18n::{t, t_args};
use serde_json::Value;

use rv_ui_kit::components::BadgeVariant;

/// Authentication choices in form order.
pub(super) const AUTH_OPTIONS: [McpAuthKind; 4] = [
    McpAuthKind::None,
    McpAuthKind::Token,
    McpAuthKind::Headers,
    McpAuthKind::Oauth,
];

pub(super) fn refresh_tools_label(locale: Locale) -> &'static str {
    t(locale, "mcp.tools.refresh")
}

/// Catalog key for an auth kind.
pub(super) fn auth_kind_key(kind: McpAuthKind) -> &'static str {
    match kind {
        McpAuthKind::None => "mcp.auth.none",
        McpAuthKind::Token => "mcp.auth.token",
        McpAuthKind::Headers => "mcp.auth.headers",
        McpAuthKind::Oauth => "mcp.auth.oauth",
    }
}

/// Localized auth label.
pub(super) fn auth_kind_label(kind: McpAuthKind, text: impl Fn(&str) -> String) -> String {
    text(auth_kind_key(kind))
}

/// Localized MCP URL error.
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn validate_mcp_url_input(
    raw_url: &str,
    allow_insecure_http: bool,
    text: impl Fn(&str) -> String,
) -> Option<String> {
    let problem = rv_ai::mcp_url_problem(raw_url, allow_insecure_http)?;
    Some(text(url_problem_key(problem)))
}

/// Catalog key for a connection state.
pub(super) fn state_label_key(state: McpConnectionState) -> &'static str {
    match state {
        McpConnectionState::Disconnected => "mcp.status.disconnected",
        McpConnectionState::Connecting => "mcp.status.connecting",
        McpConnectionState::Connected => "mcp.status.connected",
        McpConnectionState::AuthRequired => "mcp.status.auth-required",
        McpConnectionState::Error => "mcp.status.error",
        McpConnectionState::Disabled => "mcp.status.disabled",
    }
}

/// Localized connection label.
pub(super) fn state_label(state: McpConnectionState, text: impl Fn(&str) -> String) -> String {
    text(state_label_key(state))
}

/// Badge color for a connection state.
pub(super) fn state_badge_variant(state: McpConnectionState) -> BadgeVariant {
    match state {
        McpConnectionState::Connected => BadgeVariant::Ok,
        McpConnectionState::Connecting => BadgeVariant::Cue,
        McpConnectionState::AuthRequired => BadgeVariant::Warn,
        McpConnectionState::Error => BadgeVariant::Err,
        McpConnectionState::Disconnected | McpConnectionState::Disabled => BadgeVariant::Neutral,
    }
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn import_action(locale: Locale) -> &'static str {
    t(locale, "mcp.import.action")
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn import_title(locale: Locale) -> &'static str {
    t(locale, "mcp.import.title")
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn import_placeholder(locale: Locale) -> &'static str {
    t(locale, "mcp.import.placeholder")
}

pub(super) fn imported_servers(locale: Locale, count: usize) -> String {
    t_args(
        locale,
        "mcp.import.success",
        &[("count", &count.to_string())],
    )
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn client_id_placeholder(locale: Locale) -> &'static str {
    t(locale, "mcp.form.oauth.clientId.placeholder")
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn client_secret_placeholder(locale: Locale) -> &'static str {
    t(locale, "mcp.form.oauth.clientSecret.placeholder")
}

fn url_problem_key(problem: UrlProblem) -> &'static str {
    match problem {
        UrlProblem::Required => "mcp.form.url.required",
        UrlProblem::Invalid => "mcp.form.url.invalid",
        UrlProblem::Insecure => "mcp.form.url.insecure",
    }
}

/// Localized text for an import rejected by [`rv_ai::parse_mcp_import_json`].
pub(super) fn import_error_text(error: &McpImportError, locale: Locale) -> String {
    let prefixed = |server: &str, key: &str| format!("{server}: {}", t(locale, key));
    match error {
        McpImportError::Empty => import_placeholder(locale).to_owned(),
        McpImportError::InvalidJson { line, column } => format!(
            "{} ({line}:{column})",
            t(locale, "mcp.import.error.invalidJson")
        ),
        McpImportError::NotAnObject { field } => t_args(
            locale,
            "mcp.import.error.objectRequired",
            &[("field", field)],
        ),
        McpImportError::UnsupportedShape => {
            t(locale, "mcp.import.error.unsupportedShape").to_owned()
        }
        McpImportError::NoServers => t(locale, "mcp.empty.title").to_owned(),
        McpImportError::NameRequired => t(locale, "mcp.form.name.required").to_owned(),
        McpImportError::Url { server, problem } => prefixed(server, url_problem_key(*problem)),
        McpImportError::HeaderName { name } => prefixed(name, "mcp.form.headers.invalid"),
        McpImportError::HeaderValue { name } => t_args(
            locale,
            "mcp.import.error.headerNotString",
            &[("name", name)],
        ),
        McpImportError::HeaderValueInvalid { name } => t_args(
            locale,
            "mcp.import.error.headerValueInvalid",
            &[("name", name)],
        ),
        McpImportError::ToolPolicyValue { name } => t_args(
            locale,
            "mcp.import.error.toolPolicyNotBoolean",
            &[("name", name)],
        ),
        McpImportError::ClientSecretWithoutClientId { server } => {
            prefixed(server, "mcp.form.oauth.clientSecret.invalid")
        }
        McpImportError::UnknownAuthKind { server } => {
            prefixed(server, "mcp.import.error.unknownAuthKind")
        }
    }
}

/// Parse Claude Desktop / Cursor MCP JSON into the pasted document and create inputs,
/// with a localized error.
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn parse_claude_cursor_mcp_json(
    raw: &str,
    locale: Locale,
) -> Result<(Value, Vec<CreateMcpServerInput>), String> {
    rv_ai::parse_mcp_import_json(raw)
        .map(|import| (import.document, import.servers))
        .map_err(|error| import_error_text(&error, locale))
}
