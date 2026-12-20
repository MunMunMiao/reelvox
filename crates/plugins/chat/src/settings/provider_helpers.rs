//! Provider protocol labels, default URL placeholders, URL validation, and reasoning helpers.

use rv_core::{
    Locale, OpenaiApiMode, ProviderKind, ProviderSummary, RpcErrorCode, RpcErrorPayload,
};
#[cfg(any(test, feature = "test-support"))]
use rv_core::{
    ReasoningEffort, resolve_default_reasoning_effort, resolve_supported_reasoning_efforts,
};
use rv_i18n::{t, t_args};

pub(super) use rv_ai::UrlProblem;

pub(super) fn kind_label(kind: ProviderKind, locale: Locale) -> &'static str {
    match kind {
        ProviderKind::Anthropic => t(locale, "providers.protocol.anthropic"),
        ProviderKind::Openai => t(locale, "providers.protocol.openai"),
        ProviderKind::Google => t(locale, "providers.protocol.google"),
    }
}

pub(super) fn openai_mode_label(mode: OpenaiApiMode, locale: Locale) -> &'static str {
    match mode {
        OpenaiApiMode::Responses => t(locale, "providers.openaiMode.responses"),
        OpenaiApiMode::ChatCompletions => t(locale, "providers.openaiMode.chat"),
    }
}

pub(super) fn effective_endpoint(provider: &ProviderSummary) -> &str {
    provider
        .api_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| provider.kind.default_api_url())
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn base_url_placeholder(kind: ProviderKind, _locale: Locale) -> &'static str {
    kind.default_api_url()
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn models_url_placeholder(kind: ProviderKind, custom_api_url: Option<&str>) -> String {
    let trimmed = custom_api_url.map(str::trim).filter(|url| !url.is_empty());
    kind.default_models_url(trimmed)
}

pub(super) fn model_count_label(locale: Locale, count: impl ToString) -> String {
    t_args(
        locale,
        "providers.models.count",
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
pub fn base_url_problem(
    kind: ProviderKind,
    raw_url: &str,
    allow_insecure_http: bool,
) -> Option<UrlProblem> {
    rv_ai::provider_base_url_problem(kind, raw_url, allow_insecure_http)
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn validate_base_url_input(
    kind: ProviderKind,
    raw_url: &str,
    allow_insecure_http: bool,
    text: impl Fn(&str) -> String,
) -> Option<String> {
    if raw_url.trim().is_empty() {
        return None;
    }
    let problem = base_url_problem(kind, raw_url, allow_insecure_http)?;
    let key = match problem {
        UrlProblem::Required => "providers.form.baseUrl.required",
        UrlProblem::Invalid => "providers.form.baseUrl.invalid",
        UrlProblem::Insecure => "providers.form.baseUrl.insecure",
    };
    Some(text(key))
}

pub(super) fn format_provider_error(
    error: &RpcErrorPayload,
    text: impl Fn(&str) -> String,
) -> String {
    let key = match error.code {
        RpcErrorCode::AlreadyExists => "providers.error.already-exists",
        RpcErrorCode::KeyringError => "providers.error.keyring-error",
        RpcErrorCode::SecretMissing => "providers.error.secret-missing",
        RpcErrorCode::AuthFailed => "providers.error.auth-failed",
        RpcErrorCode::RateLimited => "providers.error.rate-limited",
        RpcErrorCode::ProviderError => "providers.error.provider-error",
        RpcErrorCode::NetworkError => "providers.error.network-error",
        RpcErrorCode::Timeout => "providers.error.timeout",
        RpcErrorCode::InvalidArgument => "providers.error.invalid-argument",
        RpcErrorCode::NotFound => "providers.error.not-found",
        RpcErrorCode::Internal => "providers.error.internal",
        _ => "providers.error.unknown",
    };
    let localized = text(key);
    let message = error.message.trim();
    let detail = error.detail.as_deref().unwrap_or("").trim();
    let details = [message, detail]
        .into_iter()
        .filter(|part| !part.is_empty() && *part != localized)
        .collect::<Vec<_>>();
    if details.is_empty() {
        localized
    } else {
        format!("{localized} ({})", details.join(" · "))
    }
}

pub(super) fn key_badge_key(provider: &ProviderSummary) -> &'static str {
    if provider.has_api_key {
        "providers.key.configured"
    } else {
        "providers.key.missing"
    }
}

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        dead_code,
        reason = "Integration tests inspect settings behavior"
    )
)]
#[derive(Debug)]
pub struct ReasoningPreview {
    pub supported: &'static [ReasoningEffort],
    pub default_effort: Option<ReasoningEffort>,
}

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        dead_code,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn reasoning_preview(kind: ProviderKind, model: &str) -> ReasoningPreview {
    let supported = resolve_supported_reasoning_efforts(kind, model);
    ReasoningPreview {
        supported,
        default_effort: resolve_default_reasoning_effort(kind, model),
    }
}
