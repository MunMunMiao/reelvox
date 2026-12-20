//! Which provider API/models URLs, remote skill URLs, and MCP server URLs may be saved.
//!
//! The settings forms show these problems inline; [`crate::validate_provider_url`] and
//! [`crate::validate_mcp_url`] enforce the same rules when the service saves the value.

use rv_core::{ProviderKind, is_loopback_host};
use url::Url;

/// Why a provider URL, remote skill URL, or MCP server URL cannot be saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlProblem {
    /// The URL is empty where one is required.
    Required,
    /// The text is not an absolute `http` or `https` URL.
    Invalid,
    /// Plain HTTP to a non-loopback host without `allowInsecureHttp`.
    Insecure,
}

/// `None` when `raw` can be saved as an optional `api_url` or `models_url` of a `kind` provider.
///
/// Surrounding whitespace and trailing `/` are ignored. All three protocols
/// (`Anthropic`, `Openai`, `Google`) fall back to their official upstream endpoints when empty.
pub fn provider_base_url_problem(
    _kind: ProviderKind,
    raw: &str,
    allow_insecure_http: bool,
) -> Option<UrlProblem> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    http_url_problem(trimmed, allow_insecure_http)
}

/// `None` when an optional provider URL (`api_url` or `models_url`) is valid.
pub fn provider_optional_url_problem(
    raw: Option<&str>,
    allow_insecure_http: bool,
) -> Option<UrlProblem> {
    let raw = raw?;
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    http_url_problem(trimmed, allow_insecure_http)
}

/// `None` when `raw` can be saved as an MCP server URL.
pub fn mcp_url_problem(raw: &str, allow_insecure_http: bool) -> Option<UrlProblem> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(UrlProblem::Required);
    }
    http_url_problem(trimmed, allow_insecure_http)
}

/// `None` when `raw` is a valid remote skill URL (`https://`, or `http://` to a loopback host).
pub fn remote_skill_url_problem(raw: &str) -> Option<UrlProblem> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(UrlProblem::Required);
    }
    http_url_problem(trimmed, false)
}

fn http_url_problem(trimmed: &str, allow_insecure_http: bool) -> Option<UrlProblem> {
    let Ok(parsed) = Url::parse(trimmed) else {
        return Some(UrlProblem::Invalid);
    };
    if parsed.host_str().is_none() {
        return Some(UrlProblem::Invalid);
    }
    match parsed.scheme() {
        "https" => None,
        "http" if allow_insecure_http || parsed.host_str().is_some_and(is_loopback_host) => None,
        "http" => Some(UrlProblem::Insecure),
        _ => Some(UrlProblem::Invalid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_skill_and_mcp_urls_reject_public_http_and_accept_loopback() {
        for kind in ProviderKind::ALL {
            assert_eq!(provider_base_url_problem(kind, "", false), None);
            assert_eq!(provider_base_url_problem(kind, "   ", false), None);
        }
        assert_eq!(
            provider_base_url_problem(ProviderKind::Openai, "notaurl", false),
            Some(UrlProblem::Invalid)
        );
        assert_eq!(
            provider_base_url_problem(ProviderKind::Openai, "http://127.0.0.1:11434/v1", false),
            None
        );
        assert_eq!(
            provider_base_url_problem(ProviderKind::Openai, "http://example.com/v1", false),
            Some(UrlProblem::Insecure)
        );
        assert_eq!(
            provider_base_url_problem(ProviderKind::Openai, "http://example.com/v1", true),
            None
        );
        assert_eq!(
            provider_optional_url_problem(Some("https://models.example.com/v1/models"), false),
            None
        );
        assert_eq!(
            remote_skill_url_problem("https://example.com/SKILL.md"),
            None
        );
        assert_eq!(
            remote_skill_url_problem("http://127.0.0.1:8080/SKILL.md"),
            None
        );
        assert_eq!(
            remote_skill_url_problem("http://example.com/SKILL.md"),
            Some(UrlProblem::Insecure)
        );
        assert_eq!(mcp_url_problem("http://localhost/mcp", false), None);
        assert_eq!(mcp_url_problem("http://[::1]:9/mcp", false), None);
        assert_eq!(
            mcp_url_problem("http://127.0.0.2/mcp", false),
            Some(UrlProblem::Insecure)
        );
        assert_eq!(
            mcp_url_problem("stdio://local-bin", true),
            Some(UrlProblem::Invalid)
        );
        assert_eq!(
            mcp_url_problem("ftp://example.com", true),
            Some(UrlProblem::Invalid)
        );
        assert_eq!(mcp_url_problem("  ", true), Some(UrlProblem::Required));
    }
}
