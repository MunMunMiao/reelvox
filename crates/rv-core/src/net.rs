//! Loopback host policy and network proxy configuration contracts.

use serde::{Deserialize, Serialize};

/// `true` only for `localhost`, `127.0.0.1`, `::1` and `[::1]` (ASCII case-insensitive).
///
/// Pass the host exactly as `url::Url::host_str` returns it: IPv4 is already canonical
/// (`127.1` becomes `127.0.0.1`) and IPv6 keeps its brackets. This is deliberately the
/// strictest policy any caller used: other `127.0.0.0/8` addresses, `0.0.0.0`, a
/// trailing-dot `localhost.`, and hosts with surrounding whitespace are not loopback.
pub fn is_loopback_host(host: &str) -> bool {
    ["localhost", "127.0.0.1", "::1", "[::1]"]
        .iter()
        .any(|candidate| host.eq_ignore_ascii_case(candidate))
}

/// Custom proxy wire protocol (`HTTP / HTTPS / SOCKS5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CustomProxyProtocol {
    #[default]
    Http,
    Https,
    #[serde(alias = "socket", alias = "socks")]
    Socks5,
}

impl CustomProxyProtocol {
    pub const ALL: [Self; 3] = [Self::Http, Self::Https, Self::Socks5];

    /// URL scheme used when constructing `reqwest::Proxy` (`socks5h` resolves DNS via proxy).
    pub const fn url_scheme(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
            Self::Socks5 => "socks5h",
        }
    }
}

const fn default_proxy_port() -> u16 {
    7890
}

/// User-defined HTTP / HTTPS / SOCKS5 proxy endpoint configuration.
///
/// Plaintext passwords are never stored in `settings`; `has_password` indicates that a
/// corresponding credential is stored in `encrypted_secrets` (`namespace = "proxy"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomProxyConfig {
    #[serde(default)]
    pub protocol: CustomProxyProtocol,
    pub host: String,
    #[serde(default = "default_proxy_port")]
    pub port: u16,
    #[serde(default)]
    pub auth_enabled: bool,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub has_password: bool,
    /// Comma-separated host/CIDR bypass rules (e.g. `"localhost, 127.0.0.1, ::1, *.local"`).
    #[serde(default)]
    pub bypass_list: String,
}

impl Default for CustomProxyConfig {
    fn default() -> Self {
        Self {
            protocol: CustomProxyProtocol::Http,
            host: "127.0.0.1".to_owned(),
            port: default_proxy_port(),
            auth_enabled: false,
            username: String::new(),
            has_password: false,
            bypass_list: "localhost, 127.0.0.1, ::1".to_owned(),
        }
    }
}

impl CustomProxyConfig {
    /// Builds the base proxy URL (`<scheme>://<host>:<port>`), validating non-empty host and non-zero port.
    pub fn proxy_url(&self) -> Result<String, &'static str> {
        let host = self.host.trim();
        if host.is_empty() {
            return Err("proxy host must not be empty");
        }
        if self.port == 0 {
            return Err("proxy port must be between 1 and 65535");
        }
        let formatted_host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        Ok(format!(
            "{}://{formatted_host}:{}",
            self.protocol.url_scheme(),
            self.port
        ))
    }
}

/// Global network proxy mode persisted in `AppSettings.proxy`.
///
/// Defaults to [`NetworkProxySettings::System`] (automatic OS network proxy inheritance).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum NetworkProxySettings {
    /// Mode 1: `不使用代理` (force direct connection, bypassing OS proxy variables).
    Direct,
    /// Mode 2: `系统默认` (default — automatically follow OS proxy settings).
    #[default]
    System,
    /// Mode 3: `自定义代理` (`HTTP / HTTPS / SOCKS5` custom proxy server).
    Custom(CustomProxyConfig),
}

/// Per-MCP-server proxy override persisted in `mcp_servers.proxy_setting_json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum McpProxySetting {
    /// Follow the global `AppSettings.proxy` configuration (default).
    #[default]
    FollowGlobal,
    /// Force direct connection for this MCP server.
    Direct,
    /// Force OS system proxy for this MCP server.
    System,
    /// Use a dedicated custom proxy for this MCP server.
    Custom(CustomProxyConfig),
}

impl McpProxySetting {
    /// Resolves the effective [`NetworkProxySettings`] given the global app proxy configuration.
    pub fn resolve<'a>(&'a self, global: &'a NetworkProxySettings) -> CowProxy<'a> {
        match self {
            Self::FollowGlobal => match global {
                NetworkProxySettings::Direct => CowProxy::Direct,
                NetworkProxySettings::System => CowProxy::System,
                NetworkProxySettings::Custom(cfg) => CowProxy::Custom(cfg),
            },
            Self::Direct => CowProxy::Direct,
            Self::System => CowProxy::System,
            Self::Custom(cfg) => CowProxy::Custom(cfg),
        }
    }
}

/// Borrowed resolved proxy mode ready for `build_http_client`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CowProxy<'a> {
    Direct,
    System,
    Custom(&'a CustomProxyConfig),
}

/// Result returned by the proxy connectivity probe in `偏好设置 > 系统设置 > 代理`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyTestResult {
    pub ok: bool,
    pub latency_ms: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_policy_table() {
        for (host, loopback) in [
            ("localhost", true),
            ("LOCALHOST", true),
            ("LocalHost", true),
            ("127.0.0.1", true),
            ("::1", true),
            ("[::1]", true),
            ("localhost.", false),
            ("127.0.0.2", false),
            ("127.1", false),
            ("0.0.0.0", false),
            ("[::]", false),
            ("[0:0:0:0:0:0:0:1]", false),
            ("[::ffff:127.0.0.1]", false),
            (" localhost", false),
            ("localhost.example.com", false),
            ("example.com", false),
            ("", false),
        ] {
            assert_eq!(is_loopback_host(host), loopback, "{host:?}");
        }
    }

    #[test]
    fn proxy_settings_default_to_system_and_format_custom_urls() {
        assert_eq!(
            NetworkProxySettings::default(),
            NetworkProxySettings::System
        );
        assert_eq!(McpProxySetting::default(), McpProxySetting::FollowGlobal);

        let socks = CustomProxyConfig {
            protocol: CustomProxyProtocol::Socks5,
            host: "127.0.0.1".to_owned(),
            port: 1080,
            ..CustomProxyConfig::default()
        };
        assert_eq!(socks.proxy_url().unwrap(), "socks5h://127.0.0.1:1080");

        let ipv6 = CustomProxyConfig {
            protocol: CustomProxyProtocol::Http,
            host: "::1".to_owned(),
            port: 7890,
            ..CustomProxyConfig::default()
        };
        assert_eq!(ipv6.proxy_url().unwrap(), "http://[::1]:7890");

        let empty_host = CustomProxyConfig {
            host: "  ".to_owned(),
            ..CustomProxyConfig::default()
        };
        assert!(empty_host.proxy_url().is_err());
    }
}
