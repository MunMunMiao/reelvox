//! Rig completion models for the three supported provider protocols:
//! `Anthropic` (Messages), `Openai` (Responses & Chat Completions), and `Google` (Gemini).

use rig::Agent;
use rig::agent::AgentBuilder;
use rig::completion::{Effort, GenerationOptions, OnUnsupported, Reasoning};
use rig::providers::{anthropic, gemini, openai};
use rig::tool::DynamicTool;
use rv_core::{
    OpenaiApiMode, ProviderKind, ProviderSummary, ReasoningEffort, clamp_reasoning_effort,
    resolve_default_reasoning_effort, resolve_supported_reasoning_efforts,
};
use serde_json::{Value, json};

use crate::error::{ServiceError, ServiceResult};
use crate::loopback::{is_loopback_url, loopback_reqwest_client};
use crate::providers::openai_mode_from_options;

pub use rv_core::{is_known_anthropic_model, is_known_gemini_model};

/// The effective non-off effort, when the model supports reasoning.
pub fn effective_reasoning_effort(
    kind: ProviderKind,
    model: &str,
    requested: Option<ReasoningEffort>,
) -> Option<ReasoningEffort> {
    resolved_effort(kind, model, None, requested).filter(|effort| *effort != ReasoningEffort::Off)
}

fn resolved_effort(
    kind: ProviderKind,
    model: &str,
    configured_supported: Option<&[ReasoningEffort]>,
    requested: Option<ReasoningEffort>,
) -> Option<ReasoningEffort> {
    let supported =
        configured_supported.unwrap_or_else(|| resolve_supported_reasoning_efforts(kind, model));
    if supported.is_empty() {
        return None;
    }
    match requested {
        Some(effort) => clamp_reasoning_effort(supported, Some(effort)),
        None => {
            if let Some(default_effort) = resolve_default_reasoning_effort(kind, model) {
                clamp_reasoning_effort(supported, Some(default_effort))
            } else if configured_supported.is_some() && !supported.contains(&ReasoningEffort::Off) {
                clamp_reasoning_effort(supported, Some(ReasoningEffort::Medium))
            } else {
                None
            }
        }
    }
}

pub fn generation_options(
    kind: ProviderKind,
    model: &str,
    requested: Option<ReasoningEffort>,
) -> GenerationOptions {
    let mut options = GenerationOptions::default().on_unsupported(OnUnsupported::Ignore);
    if let Some(effort) = effective_reasoning_effort(kind, model, requested) {
        options = options.reasoning(Reasoning::Effort(to_rig_effort(effort)));
    }
    options
}

fn wire_extras(
    kind: ProviderKind,
    bare_model: &str,
    has_custom_api_url: bool,
    responses: bool,
    effort: Option<ReasoningEffort>,
) -> Option<Value> {
    let effort = effort?;
    let off = effort == ReasoningEffort::Off;
    let level = effort.as_str();
    Some(match kind {
        ProviderKind::Openai if !responses && off && has_custom_api_url => return None,
        ProviderKind::Openai if responses && !off => {
            json!({"reasoning": {"effort": level, "summary": "auto"}})
        }
        ProviderKind::Openai if responses => json!({"reasoning": {"effort": "none"}}),
        ProviderKind::Openai => {
            json!({"reasoning_effort": if off { "none" } else { level }})
        }
        ProviderKind::Anthropic if off => json!({"thinking": {"type": "disabled"}}),
        ProviderKind::Anthropic if bare_model == "claude-opus-4-5" => {
            json!({"output_config": {"effort": level}})
        }
        ProviderKind::Anthropic => match anthropic_budget(effort, bare_model) {
            Some(budget) => json!({"thinking": {"type": "enabled", "budget_tokens": budget}}),
            None => json!({
                "thinking": {"type": "adaptive", "display": "summarized"},
                "output_config": {"effort": level},
            }),
        },
        ProviderKind::Google => {
            let config = if off {
                json!({"thinkingBudget": 0})
            } else if bare_model.starts_with("gemini-2.5-") {
                let budget = match effort {
                    ReasoningEffort::Minimal if bare_model.ends_with("-lite") => 512,
                    ReasoningEffort::Minimal => 128,
                    ReasoningEffort::Low => 2_048,
                    ReasoningEffort::Medium => 8_192,
                    _ if bare_model == "gemini-2.5-pro" => 32_768,
                    _ => 24_576,
                };
                json!({"thinkingBudget": budget, "includeThoughts": true})
            } else {
                let gemini_level = match effort {
                    ReasoningEffort::Minimal => "MINIMAL",
                    ReasoningEffort::Low => "LOW",
                    ReasoningEffort::Medium => "MEDIUM",
                    ReasoningEffort::High | ReasoningEffort::Xhigh | ReasoningEffort::Max => "HIGH",
                    ReasoningEffort::Off => "MINIMAL",
                };
                json!({"thinkingLevel": gemini_level, "includeThoughts": true})
            };
            json!({"generationConfig": {"thinkingConfig": config}})
        }
    })
}

fn anthropic_budget(effort: ReasoningEffort, model: &str) -> Option<u64> {
    if !matches!(model, "claude-sonnet-4-5" | "claude-haiku-4-5") {
        return None;
    }
    match effort {
        ReasoningEffort::Off => None,
        ReasoningEffort::Minimal => Some(1_024),
        ReasoningEffort::Low => Some(2_048),
        ReasoningEffort::Medium => Some(8_192),
        ReasoningEffort::High | ReasoningEffort::Xhigh | ReasoningEffort::Max => Some(16_384),
    }
}

fn to_rig_effort(effort: ReasoningEffort) -> Effort {
    match effort {
        ReasoningEffort::Minimal => Effort::Minimal,
        ReasoningEffort::Low => Effort::Low,
        ReasoningEffort::Medium => Effort::Medium,
        ReasoningEffort::High => Effort::High,
        ReasoningEffort::Xhigh => Effort::XHigh,
        ReasoningEffort::Max => Effort::Max,
        ReasoningEffort::Off => Effort::Minimal,
    }
}

pub fn require_model(model: &str) -> ServiceResult<String> {
    let model = model.trim().to_owned();
    if model.is_empty() {
        return Err(ServiceError::invalid_arg("Model name must be non-empty"));
    }
    Ok(model)
}

pub(crate) fn effective_openai_mode(provider: &ProviderSummary) -> OpenaiApiMode {
    if provider.openai_api_mode == OpenaiApiMode::ChatCompletions {
        OpenaiApiMode::ChatCompletions
    } else if let Some(from_opt) = openai_mode_from_options(&provider.options) {
        from_opt
    } else {
        provider.openai_api_mode
    }
}

macro_rules! connect_rig {
    ($config:expr, $target_url:expr, $http_client:expr) => {{
        let config = $config;
        if let Some(client) = $http_client.clone() {
            config.connect(rig::http_client::ReqwestClient::from(client))
        } else if is_loopback_url($target_url) {
            config.connect(rig::http_client::ReqwestClient::from(
                loopback_reqwest_client(),
            ))
        } else {
            config.client()
        }
    }};
}

/// Build a tool-capable agent for one provider call using the default HTTP client policy.
pub fn build_agent(
    provider: &ProviderSummary,
    api_key: &str,
    model: &str,
    requested_effort: Option<ReasoningEffort>,
    preamble: &str,
    tools: Vec<DynamicTool>,
    max_tokens: Option<u64>,
) -> ServiceResult<Agent> {
    build_agent_with_client(
        provider,
        api_key,
        model,
        requested_effort,
        preamble,
        tools,
        max_tokens,
        None,
    )
}

/// Build a tool-capable agent for one provider call with an explicit proxy-configured `reqwest::Client`.
pub fn build_agent_with_client(
    provider: &ProviderSummary,
    api_key: &str,
    model: &str,
    requested_effort: Option<ReasoningEffort>,
    preamble: &str,
    tools: Vec<DynamicTool>,
    max_tokens: Option<u64>,
    http_client: Option<reqwest::Client>,
) -> ServiceResult<Agent> {
    let model = require_model(model)?;
    let bare_model = if provider.kind == ProviderKind::Google {
        model.strip_prefix("models/").unwrap_or(&model).to_owned()
    } else {
        model.clone()
    };
    validate_catalog(provider, &bare_model)?;

    let catalog_entry = provider
        .models
        .iter()
        .find(|entry| entry.id == bare_model || entry.id == model);
    let configured_efforts =
        catalog_entry.map(|entry| entry.supported_reasoning_efforts.as_slice());

    let effort = resolved_effort(
        provider.kind,
        &bare_model,
        configured_efforts,
        requested_effort,
    );
    let responses = effective_openai_mode(provider) == OpenaiApiMode::Responses;
    let custom_base = provider
        .api_url
        .as_deref()
        .map(|s| s.trim().trim_end_matches('/'))
        .filter(|s| !s.is_empty());
    let extras = wire_extras(
        provider.kind,
        &bare_model,
        custom_base.is_some(),
        responses,
        effort,
    );
    let max_tokens = if provider.kind == ProviderKind::Anthropic {
        let cap = max_tokens.unwrap_or(match bare_model.as_str() {
            "claude-opus-4-5" => 32_000,
            "claude-sonnet-4-5" | "claude-sonnet-4-6" | "claude-haiku-4-5" => 64_000,
            _ => 128_000,
        });
        let budget = effort.and_then(|effort| anthropic_budget(effort, &bare_model));
        Some(budget.map_or(cap, |budget| cap.max(budget + 1)))
    } else {
        max_tokens
    };
    let finish = |builder: AgentBuilder| {
        let mut builder = builder
            .preamble(preamble)
            .default_max_turns(12)
            .dynamic_tools(tools);
        if let Some(max_tokens) = max_tokens {
            builder = builder.max_tokens(max_tokens);
        }
        if let Some(extras) = extras {
            builder = builder.additional_params(extras);
        }
        builder.build()
    };

    let target_url = custom_base.unwrap_or_else(|| provider.kind.default_api_url());
    match provider.kind {
        ProviderKind::Openai => {
            let key = if api_key.is_empty() { "local" } else { api_key };
            let mut config = openai::OpenAIConfig::new(key);
            if let Some(base) = custom_base {
                config = config.with_base_url(base);
            }
            let client = connect_rig!(config, target_url, http_client);
            if responses {
                Ok(finish(AgentBuilder::new(client.responses(bare_model))))
            } else {
                Ok(finish(AgentBuilder::new(client.chat(bare_model))))
            }
        }
        ProviderKind::Anthropic => {
            let mut config = anthropic::AnthropicConfig::new(api_key);
            if let Some(base) = custom_base {
                config = config.with_base_url(base);
            }
            Ok(finish(AgentBuilder::new(
                connect_rig!(config, target_url, http_client).completion(bare_model),
            )))
        }
        ProviderKind::Google => {
            let mut config = gemini::GeminiConfig::new(api_key);
            if let Some(base) = custom_base {
                config = config.with_base_url(base);
            }
            Ok(finish(AgentBuilder::new(
                connect_rig!(config, target_url, http_client).completion(bare_model),
            )))
        }
    }
}

fn validate_catalog(provider: &ProviderSummary, bare_model: &str) -> ServiceResult<()> {
    // Any model explicitly registered on this provider (via fetch_provider_models or manual CRUD)
    // is valid to invoke, even if it is newer than the built-in static reasoning table.
    if provider
        .models
        .iter()
        .any(|entry| entry.id == bare_model || entry.id.strip_prefix("models/") == Some(bare_model))
    {
        return Ok(());
    }
    match provider.kind {
        ProviderKind::Anthropic if !is_known_anthropic_model(bare_model) => {
            Err(ServiceError::invalid_arg(format!(
                "Model \"{bare_model}\" is not in Anthropic supported models catalog; add it to provider models first"
            )))
        }
        ProviderKind::Google if !is_known_gemini_model(bare_model) => {
            Err(ServiceError::invalid_arg(format!(
                "Model \"{bare_model}\" is not in Google Gemini supported models catalog; add it to provider models first"
            )))
        }
        _ => Ok(()),
    }
}
