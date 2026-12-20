//! MCP auth options (5-mode), proxy mode labels, URL validation, and status badges.

use rv_ai::UrlProblem;
use rv_components::BadgeVariant;
use rv_core::{CustomProxyProtocol, Locale, McpAuthKind, McpConnectionState, McpToolPolicy};
use rv_i18n::t;

/// 5-mode MCP authentication choices (`Auto` is the default).
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub const AUTH_OPTIONS: [McpAuthKind; 5] = [
    McpAuthKind::Auto,
    McpAuthKind::None,
    McpAuthKind::Oauth,
    McpAuthKind::Token,
    McpAuthKind::Headers,
];

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed on McpPane for integration tests")
)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum McpProxyMode {
    #[default]
    FollowGlobal,
    Direct,
    System,
    Custom,
}

pub(super) const PROXY_MODE_OPTIONS: [McpProxyMode; 4] = [
    McpProxyMode::FollowGlobal,
    McpProxyMode::Direct,
    McpProxyMode::System,
    McpProxyMode::Custom,
];

pub(super) const PROXY_PROTOCOLS: [CustomProxyProtocol; 3] = [
    CustomProxyProtocol::Http,
    CustomProxyProtocol::Https,
    CustomProxyProtocol::Socks5,
];

pub(super) fn auth_kind_key(kind: McpAuthKind) -> &'static str {
    match kind {
        McpAuthKind::Auto => "mcp.auth.auto",
        McpAuthKind::None => "mcp.auth.none",
        McpAuthKind::Token => "mcp.auth.token",
        McpAuthKind::Headers => "mcp.auth.headers",
        McpAuthKind::Oauth => "mcp.auth.oauth",
    }
}

pub(super) fn auth_kind_label(kind: McpAuthKind, text: impl Fn(&str) -> String) -> String {
    text(auth_kind_key(kind))
}

pub(super) fn proxy_mode_label(mode: McpProxyMode, text: impl Fn(&str) -> String) -> String {
    let key = match mode {
        McpProxyMode::FollowGlobal => "mcp.proxy.followGlobal",
        McpProxyMode::Direct => "mcp.proxy.direct",
        McpProxyMode::System => "mcp.proxy.system",
        McpProxyMode::Custom => "mcp.proxy.custom",
    };
    text(key)
}

pub(super) fn proxy_protocol_label(protocol: CustomProxyProtocol) -> &'static str {
    match protocol {
        CustomProxyProtocol::Http => "HTTP",
        CustomProxyProtocol::Https => "HTTPS",
        CustomProxyProtocol::Socks5 => "SOCKS5",
    }
}

pub(super) fn policy_label(policy: McpToolPolicy, text: impl Fn(&str) -> String) -> String {
    let key = match policy {
        McpToolPolicy::AlwaysAllow => "mcp.policy.alwaysAllow",
        McpToolPolicy::NeedsApproval => "mcp.policy.needsApproval",
        McpToolPolicy::Disabled => "mcp.policy.denyShort",
    };
    text(key)
}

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
    let key = match problem {
        UrlProblem::Required => "mcp.form.url.required",
        UrlProblem::Invalid => "mcp.form.url.invalid",
        UrlProblem::Insecure => "mcp.form.url.insecure",
    };
    Some(text(key))
}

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

pub(super) fn state_label(state: McpConnectionState, text: impl Fn(&str) -> String) -> String {
    text(state_label_key(state))
}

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
