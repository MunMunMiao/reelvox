//! Unified HTTP client construction honoring global `NetworkProxySettings` and per-MCP-server
//! `McpProxySetting` overrides, plus proxy connectivity probing.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

use rv_core::{
    CowProxy, CustomProxyConfig, McpProxySetting, NetworkProxySettings, ProxyTestResult,
    is_loopback_host,
};
use rv_db::{LibraryDatabase, SettingsService};
use rv_secrets::SecretStore;
use url::Url;

use crate::error::{ServiceError, ServiceResult};

/// `SecretStore` namespace for the global custom proxy password.
pub const GLOBAL_PROXY_SECRET_NAMESPACE: &str = "proxy";
/// `SecretStore` key for the global custom proxy password.
pub const GLOBAL_PROXY_SECRET_KEY: &str = "global";
/// `SecretStore` namespace for per-MCP-server custom proxy passwords (`key = "<server_id>"`).
pub const MCP_PROXY_SECRET_NAMESPACE: &str = "mcp-proxy";

/// Default lightweight HTTPS endpoint probed by [`test_proxy_connectivity`] when no custom URL is passed.
pub const DEFAULT_PROXY_PROBE_URL: &str = "https://www.gstatic.com/generate_204";

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Where to load the basic-auth password for a [`CustomProxyConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxySecretScope<'a> {
    /// Load from `("proxy", "global")`.
    Global,
    /// Load from `("mcp-proxy", "<server_id>")`.
    McpServer(i64),
    /// Use an explicit password if `Some`, otherwise fall back to `("proxy", "global")`.
    InlineOrGlobal(Option<&'a str>),
    /// Do not look up any secret.
    None,
}

/// Reads the persisted global [`NetworkProxySettings`] from `rv-db`'s [`SettingsService`].
pub fn load_global_proxy_settings(db: &LibraryDatabase) -> ServiceResult<NetworkProxySettings> {
    Ok(SettingsService::new(db.clone()).get()?.proxy)
}

/// Stores or clears (when `password` is empty) the global proxy password in `("proxy", "global")`.
pub fn set_global_proxy_password(secrets: &SecretStore, password: &str) -> ServiceResult<()> {
    if password.is_empty() {
        secrets.delete_secret(GLOBAL_PROXY_SECRET_NAMESPACE, GLOBAL_PROXY_SECRET_KEY)?;
    } else {
        secrets.set_secret(
            GLOBAL_PROXY_SECRET_NAMESPACE,
            GLOBAL_PROXY_SECRET_KEY,
            password,
        )?;
    }
    Ok(())
}

/// Clears the global proxy password in `("proxy", "global")`.
pub fn clear_global_proxy_password(secrets: &SecretStore) -> ServiceResult<()> {
    secrets.delete_secret(GLOBAL_PROXY_SECRET_NAMESPACE, GLOBAL_PROXY_SECRET_KEY)?;
    Ok(())
}

/// Whether a global proxy password is stored in `("proxy", "global")`.
pub fn has_global_proxy_password(secrets: &SecretStore) -> ServiceResult<bool> {
    Ok(secrets.has_secret(GLOBAL_PROXY_SECRET_NAMESPACE, GLOBAL_PROXY_SECRET_KEY)?)
}

/// Returns `true` if `url` should bypass a configured proxy:
/// - Loopback destinations ([`rv_core::is_loopback_host`]) always bypass the proxy.
/// - Comma- or semicolon-separated host, wildcard (`*.example.com`, `.example.com`), `<local>`,
///   `host:port`, and IPv4/IPv6 CIDR rules in `bypass_list` bypass the proxy.
pub fn should_bypass_proxy(url: &Url, bypass_list: &str) -> bool {
    should_bypass_proxy_inner(url, bypass_list, true)
}

fn should_bypass_proxy_inner(url: &Url, bypass_list: &str, exclude_loopback: bool) -> bool {
    let Some(raw_host) = url.host_str() else {
        return false;
    };
    if exclude_loopback && is_loopback_host(raw_host) {
        return true;
    }
    let bare_host = strip_ipv6_brackets(raw_host);
    let target_ip = bare_host.parse::<IpAddr>().ok();
    let target_port = url.port_or_known_default();

    for raw_rule in bypass_list.split([',', ';']) {
        let rule = raw_rule.trim();
        if rule.is_empty() {
            continue;
        }
        if rule == "*" {
            return true;
        }
        if rule.eq_ignore_ascii_case("<local>") {
            if target_ip.is_none() && !bare_host.contains('.') {
                return true;
            }
            continue;
        }
        if let Some(ip) = target_ip
            && let Some((net_str, prefix_str)) = rule.split_once('/')
            && let Ok(prefix) = prefix_str.trim().parse::<u8>()
            && cidr_matches(ip, strip_ipv6_brackets(net_str.trim()), prefix)
        {
            return true;
        }
        let (host_pattern, port_pattern) = split_rule_host_port(rule);
        if let Some(expected_port) = port_pattern
            && target_port != Some(expected_port)
        {
            continue;
        }
        let host_pattern = strip_ipv6_brackets(host_pattern);
        if let Some(suffix) = host_pattern.strip_prefix("*.") {
            if host_has_subdomain_suffix(bare_host, suffix) {
                return true;
            }
        } else if let Some(suffix) = host_pattern.strip_prefix('.') {
            if bare_host.eq_ignore_ascii_case(suffix)
                || host_has_subdomain_suffix(bare_host, suffix)
            {
                return true;
            }
        } else if bare_host.eq_ignore_ascii_case(host_pattern) {
            return true;
        }
    }
    false
}

fn strip_ipv6_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
}

fn host_has_subdomain_suffix(host: &str, domain: &str) -> bool {
    !domain.is_empty()
        && host.len() > domain.len()
        && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
        && host[host.len() - domain.len()..].eq_ignore_ascii_case(domain)
}

fn split_rule_host_port(rule: &str) -> (&str, Option<u16>) {
    if let Some(rest) = rule.strip_prefix('[')
        && let Some(end_bracket) = rest.find(']')
    {
        let host_part = &rule[..=end_bracket + 1];
        let after = &rest[end_bracket + 1..];
        let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        return (host_part, port);
    }
    // Non-bracketed IPv6 literals have multiple colons and no `:port`.
    if rule.bytes().filter(|&b| b == b':').count() == 1
        && let Some((h, p)) = rule.rsplit_once(':')
        && let Ok(port) = p.parse::<u16>()
    {
        return (h, Some(port));
    }
    (rule, None)
}

fn cidr_matches(ip: IpAddr, net_str: &str, prefix: u8) -> bool {
    match (ip, net_str.parse::<IpAddr>()) {
        (IpAddr::V4(addr), Ok(IpAddr::V4(net))) if prefix <= 32 => {
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - prefix)
            };
            (u32::from(addr) & mask) == (u32::from(net) & mask)
        }
        (IpAddr::V6(addr), Ok(IpAddr::V6(net))) if prefix <= 128 => {
            let mask = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - prefix)
            };
            (u128::from(addr) & mask) == (u128::from(net) & mask)
        }
        (IpAddr::V4(addr), _) => {
            let _ = Ipv4Addr::from(u32::from(addr));
            false
        }
        (IpAddr::V6(addr), _) => {
            let _ = Ipv6Addr::from(u128::from(addr));
            false
        }
    }
}

fn resolve_proxy_password(
    cfg: &CustomProxyConfig,
    secrets: Option<&SecretStore>,
    scope: ProxySecretScope<'_>,
) -> ServiceResult<Option<String>> {
    if !cfg.auth_enabled {
        return Ok(None);
    }
    match scope {
        ProxySecretScope::InlineOrGlobal(Some(pw)) => Ok(Some(pw.to_owned())),
        ProxySecretScope::Global | ProxySecretScope::InlineOrGlobal(None) => {
            let Some(secrets) = secrets else {
                return Ok(None);
            };
            Ok(secrets.get_secret(GLOBAL_PROXY_SECRET_NAMESPACE, GLOBAL_PROXY_SECRET_KEY)?)
        }
        ProxySecretScope::McpServer(server_id) => {
            let Some(secrets) = secrets else {
                return Ok(None);
            };
            Ok(secrets.get_secret(MCP_PROXY_SECRET_NAMESPACE, &server_id.to_string())?)
        }
        ProxySecretScope::None => Ok(None),
    }
}

/// Builds a `reqwest::Client` honoring a resolved [`CowProxy`] policy.
pub fn build_client_for_resolved_proxy(
    resolved: CowProxy<'_>,
    secrets: Option<&SecretStore>,
    secret_scope: ProxySecretScope<'_>,
    target_url: Option<&str>,
    redirect: reqwest::redirect::Policy,
    timeout: Option<Duration>,
) -> ServiceResult<reqwest::Client> {
    build_client_inner(
        resolved,
        secrets,
        secret_scope,
        target_url,
        redirect,
        timeout,
        true,
    )
}

fn build_client_inner(
    resolved: CowProxy<'_>,
    secrets: Option<&SecretStore>,
    secret_scope: ProxySecretScope<'_>,
    target_url: Option<&str>,
    redirect: reqwest::redirect::Policy,
    timeout: Option<Duration>,
    exclude_loopback: bool,
) -> ServiceResult<reqwest::Client> {
    let connect_timeout =
        timeout.map_or(DEFAULT_CONNECT_TIMEOUT, |t| t.min(DEFAULT_CONNECT_TIMEOUT));
    let mut builder = reqwest::Client::builder()
        .redirect(redirect)
        .tcp_nodelay(true)
        .connect_timeout(connect_timeout);
    if let Some(timeout) = timeout {
        builder = builder.timeout(timeout);
    }

    match resolved {
        CowProxy::Direct => {
            builder = builder.no_proxy();
        }
        CowProxy::System => {
            if exclude_loopback && target_url.is_some_and(crate::loopback::is_loopback_url) {
                builder = builder.no_proxy();
            }
        }
        CowProxy::Custom(cfg) => {
            let proxy_url_str = cfg.proxy_url().map_err(ServiceError::invalid_arg)?;
            let parsed_proxy_url = reqwest::Url::parse(&proxy_url_str).map_err(|err| {
                ServiceError::invalid_arg(format!("Invalid custom proxy URL: {err}"))
            })?;
            let password = resolve_proxy_password(cfg, secrets, secret_scope)?;
            let target_bypassed = target_url
                .and_then(|raw| Url::parse(raw.trim()).ok())
                .is_some_and(|u| should_bypass_proxy_inner(&u, &cfg.bypass_list, exclude_loopback));
            if target_bypassed {
                builder = builder.no_proxy();
            } else {
                let bypass_owned = cfg.bypass_list.clone();
                let mut proxy = reqwest::Proxy::custom(move |url| {
                    if should_bypass_proxy_inner(url, &bypass_owned, exclude_loopback) {
                        None
                    } else {
                        Some(parsed_proxy_url.clone())
                    }
                });
                if cfg.auth_enabled {
                    proxy =
                        proxy.basic_auth(cfg.username.trim(), password.as_deref().unwrap_or(""));
                }
                // Clear automatic OS system proxy first so bypassed hosts connect direct
                // rather than falling through to the OS system proxy.
                builder = builder.no_proxy().proxy(proxy);
            }
        }
    }

    builder
        .build()
        .map_err(|err| ServiceError::network_error(format!("Failed to build HTTP client: {err}")))
}

/// Builds a `reqwest::Client` honoring the global [`NetworkProxySettings`].
pub fn build_global_http_client(
    global: &NetworkProxySettings,
    secrets: Option<&SecretStore>,
    target_url: Option<&str>,
    redirect: reqwest::redirect::Policy,
    timeout: Option<Duration>,
) -> ServiceResult<reqwest::Client> {
    let resolved = match global {
        NetworkProxySettings::Direct => CowProxy::Direct,
        NetworkProxySettings::System => CowProxy::System,
        NetworkProxySettings::Custom(cfg) => CowProxy::Custom(cfg),
    };
    build_client_for_resolved_proxy(
        resolved,
        secrets,
        ProxySecretScope::Global,
        target_url,
        redirect,
        timeout,
    )
}

/// Builds a `reqwest::Client` honoring a per-MCP-server [`McpProxySetting`] and global fallback.
pub fn build_mcp_http_client(
    server_id: i64,
    mcp_proxy: &McpProxySetting,
    global: &NetworkProxySettings,
    secrets: Option<&SecretStore>,
    target_url: Option<&str>,
    redirect: reqwest::redirect::Policy,
    timeout: Option<Duration>,
) -> ServiceResult<reqwest::Client> {
    let resolved = mcp_proxy.resolve(global);
    let scope = match mcp_proxy {
        McpProxySetting::Custom(_) => ProxySecretScope::McpServer(server_id),
        McpProxySetting::FollowGlobal => ProxySecretScope::Global,
        McpProxySetting::Direct | McpProxySetting::System => ProxySecretScope::None,
    };
    build_client_for_resolved_proxy(resolved, secrets, scope, target_url, redirect, timeout)
}

/// Probes network connectivity through `proxy`, measuring round-trip latency in milliseconds
/// and capturing any transport, proxy-auth (`407`), or HTTP status failure cleanly.
///
/// Invalid proxy configuration (e.g. empty host or port `0`) or secret-store decryption errors
/// return `Err(ServiceError)`; actual network/proxy probe failures return
/// `Ok(ProxyTestResult { ok: false, latency_ms, error_message: Some(...) })`.
pub async fn test_proxy_connectivity(
    proxy: &NetworkProxySettings,
    secrets: Option<&SecretStore>,
    password_override: Option<&str>,
    probe_url: Option<&str>,
    timeout: Duration,
) -> ServiceResult<ProxyTestResult> {
    let url = probe_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PROXY_PROBE_URL);
    let parsed_probe = Url::parse(url).map_err(|err| {
        ServiceError::invalid_arg(format!("Invalid proxy connectivity probe URL: {err}"))
    })?;
    if !matches!(parsed_probe.scheme(), "http" | "https") {
        return Err(ServiceError::invalid_arg(
            "Proxy connectivity probe URL must use http or https",
        ));
    }

    let resolved = match proxy {
        NetworkProxySettings::Direct => CowProxy::Direct,
        NetworkProxySettings::System => CowProxy::System,
        NetworkProxySettings::Custom(cfg) => CowProxy::Custom(cfg),
    };
    // When testing an explicit custom proxy against a loopback test target (with an explicit
    // empty bypass_list), honor `cfg.bypass_list` rather than unconditionally skipping the proxy
    // under test; default `CustomProxyConfig::bypass_list` already lists `localhost, 127.0.0.1, ::1`.
    let exclude_loopback =
        !matches!(proxy, NetworkProxySettings::Custom(cfg) if cfg.bypass_list.trim().is_empty());
    let client = build_client_inner(
        resolved,
        secrets,
        ProxySecretScope::InlineOrGlobal(password_override),
        Some(url),
        reqwest::redirect::Policy::limited(5),
        Some(timeout),
        exclude_loopback,
    )?;

    let started = Instant::now();
    let result = client.get(url).send().await;
    let latency_ms = (started.elapsed().as_secs_f64() * 1000.0).round().max(1.0);

    match result {
        Ok(response) => {
            let status = response.status();
            if status.is_success() || status.is_redirection() {
                Ok(ProxyTestResult {
                    ok: true,
                    latency_ms,
                    error_message: None,
                })
            } else {
                Ok(ProxyTestResult {
                    ok: false,
                    latency_ms,
                    error_message: Some(format!("HTTP {status}")),
                })
            }
        }
        Err(err) => Ok(ProxyTestResult {
            ok: false,
            latency_ms,
            error_message: Some(rv_secrets::redact_sensitive_text(&err.to_string())),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use rv_core::CustomProxyProtocol;
    use rv_secrets::AesGcmCipher;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_secrets() -> SecretStore {
        let db = LibraryDatabase::open_in_memory().unwrap();
        SecretStore::new(db.connection().clone(), Arc::new(AesGcmCipher::generate()))
    }

    #[test]
    fn bypass_matcher_handles_loopback_wildcards_ports_local_and_cidrs() {
        let bypass = "*.corp.local, .internal.example.com, 192.168.0.0/16, 10.0.0.0/8, fd00::/8, api.partner.io:8443, <local>";

        // Loopback always bypasses even if omitted from bypass_list.
        assert!(should_bypass_proxy(
            &Url::parse("http://localhost:11434/v1").unwrap(),
            ""
        ));
        assert!(should_bypass_proxy(
            &Url::parse("http://127.0.0.1:8080/mcp").unwrap(),
            ""
        ));
        assert!(should_bypass_proxy(
            &Url::parse("http://[::1]:8080/mcp").unwrap(),
            ""
        ));

        // Wildcards & leading-dot domains.
        assert!(should_bypass_proxy(
            &Url::parse("https://git.corp.local/api").unwrap(),
            bypass
        ));
        assert!(!should_bypass_proxy(
            &Url::parse("https://corp.local/api").unwrap(),
            bypass
        ));
        assert!(should_bypass_proxy(
            &Url::parse("https://internal.example.com/v1").unwrap(),
            bypass
        ));
        assert!(should_bypass_proxy(
            &Url::parse("https://a.b.internal.example.com/v1").unwrap(),
            bypass
        ));

        // CIDRs (IPv4 + IPv6).
        assert!(should_bypass_proxy(
            &Url::parse("http://192.168.1.50:9000").unwrap(),
            bypass
        ));
        assert!(should_bypass_proxy(
            &Url::parse("http://10.42.0.1/mcp").unwrap(),
            bypass
        ));
        assert!(!should_bypass_proxy(
            &Url::parse("http://172.16.0.1/mcp").unwrap(),
            bypass
        ));
        assert!(should_bypass_proxy(
            &Url::parse("http://[fd12:3456::1]:8080/mcp").unwrap(),
            bypass
        ));

        // Host:port & <local>.
        assert!(should_bypass_proxy(
            &Url::parse("https://api.partner.io:8443/v1").unwrap(),
            bypass
        ));
        assert!(!should_bypass_proxy(
            &Url::parse("https://api.partner.io:443/v1").unwrap(),
            bypass
        ));
        assert!(should_bypass_proxy(
            &Url::parse("http://intranet/status").unwrap(),
            bypass
        ));
        assert!(!should_bypass_proxy(
            &Url::parse("https://api.openai.com/v1").unwrap(),
            bypass
        ));
    }

    #[tokio::test]
    async fn custom_http_proxy_forwards_basic_auth_from_secret_store_and_measures_connectivity() {
        let secrets = test_secrets();
        set_global_proxy_password(&secrets, "s3cr3t-pass").unwrap();
        assert!(has_global_proxy_password(&secrets).unwrap());

        let expected_auth = format!("Basic {}", STANDARD.encode("alice:s3cr3t-pass"));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = listener.local_addr().unwrap().port();
        let saw_proxy_auth = Arc::new(Mutex::new(false));
        let saw_clone = Arc::clone(&saw_proxy_auth);

        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let expected = expected_auth.clone();
                let saw = Arc::clone(&saw_clone);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let authed = req.lines().any(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower.starts_with("proxy-authorization:")
                            && line.trim_end().ends_with(&expected)
                    });
                    if authed {
                        *saw.lock().unwrap() = true;
                        let _ = socket
                            .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    } else {
                        let _ = socket
                            .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"proxy\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                });
            }
        });

        let custom = NetworkProxySettings::Custom(CustomProxyConfig {
            protocol: CustomProxyProtocol::Http,
            host: "127.0.0.1".to_owned(),
            port: proxy_port,
            auth_enabled: true,
            username: "alice".to_owned(),
            has_password: true,
            bypass_list: String::new(),
        });

        // Probe with plain HTTP URL so reqwest sends an HTTP proxy request with Proxy-Authorization.
        let ok_res = test_proxy_connectivity(
            &custom,
            Some(&secrets),
            None,
            Some("http://example.com/generate_204"),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert!(ok_res.ok, "{ok_res:?}");
        assert!(ok_res.latency_ms >= 1.0);
        assert_eq!(ok_res.error_message, None);
        assert!(*saw_proxy_auth.lock().unwrap());

        // Wrong inline password yields 407 failure cleanly in ProxyTestResult.
        let bad_res = test_proxy_connectivity(
            &custom,
            Some(&secrets),
            Some("wrong-pass"),
            Some("http://example.com/generate_204"),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert!(!bad_res.ok);
        assert!(
            bad_res
                .error_message
                .as_deref()
                .is_some_and(|msg| msg.contains("407")),
            "{bad_res:?}"
        );

        // Invalid host returns ServiceError::InvalidArgument.
        let invalid_cfg = NetworkProxySettings::Custom(CustomProxyConfig {
            host: "   ".to_owned(),
            ..CustomProxyConfig::default()
        });
        let err = test_proxy_connectivity(
            &invalid_cfg,
            Some(&secrets),
            None,
            Some("http://example.com/generate_204"),
            Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, rv_core::RpcErrorCode::InvalidArgument);
    }
}
