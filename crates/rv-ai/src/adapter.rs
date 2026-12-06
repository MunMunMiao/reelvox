//! Rig completion models for each provider kind.
//!
//! Model capabilities determine the provider's reasoning fields.

use rig::Agent;
use rig::agent::AgentBuilder;
use rig::completion::{Effort, GenerationOptions, OnUnsupported, Reasoning};
use rig::providers::{anthropic, gemini, ollama, openai};
use rig::tool::DynamicTool;
use rv_core::{
    ProviderKind, ProviderSummary, ReasoningEffort, RpcErrorCode, clamp_reasoning_effort,
    resolve_default_reasoning_effort, resolve_supported_reasoning_efforts,
};
use serde_json::{Value, json};

use crate::error::{ServiceError, ServiceResult};
use crate::loopback::{is_loopback_url, loopback_reqwest_client};
use crate::providers::compat_api;

pub use rv_core::{is_known_anthropic_model, is_known_gemini_model};

/// The effective non-off effort, when the model supports reasoning.
pub fn effective_reasoning_effort(
    kind: ProviderKind,
    model: &str,
    requested: Option<ReasoningEffort>,
) -> Option<ReasoningEffort> {
    resolved_effort(kind, model, requested).filter(|effort| *effort != ReasoningEffort::Off)
}

fn resolved_effort(
    kind: ProviderKind,
    model: &str,
    requested: Option<ReasoningEffort>,
) -> Option<ReasoningEffort> {
    match requested {
        Some(effort) => clamp_reasoning_effort(
            resolve_supported_reasoning_efforts(kind, model),
            Some(effort),
        ),
        None => resolve_default_reasoning_effort(kind, model),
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
    model: &str,
    responses: bool,
    effort: Option<ReasoningEffort>,
) -> Option<Value> {
    let effort = effort?;
    let off = effort == ReasoningEffort::Off;
    let level = effort.as_str();
    Some(match kind {
        ProviderKind::OpenaiCompatible if off => return None,
        ProviderKind::Openai | ProviderKind::OpenaiCompatible if responses && !off => {
            json!({"reasoning": {"effort": level, "summary": "auto"}})
        }
        ProviderKind::Openai if responses => json!({"reasoning": {"effort": "none"}}),
        ProviderKind::Openai | ProviderKind::OpenaiCompatible => {
            json!({"reasoning_effort": if off { "none" } else { level }})
        }
        ProviderKind::Anthropic if off => json!({"thinking": {"type": "disabled"}}),
        ProviderKind::Anthropic if model == "claude-opus-4-5" => {
            json!({"output_config": {"effort": level}})
        }
        ProviderKind::Anthropic => match anthropic_budget(effort, model) {
            Some(budget) => json!({"thinking": {"type": "enabled", "budget_tokens": budget}}),
            None => json!({
                "thinking": {"type": "adaptive", "display": "summarized"},
                "output_config": {"effort": level},
            }),
        },
        ProviderKind::Gemini => {
            let config = if off {
                json!({"thinkingBudget": 0})
            } else if model.starts_with("gemini-2.5-") {
                let budget = match effort {
                    ReasoningEffort::Minimal if model.ends_with("-lite") => 512,
                    ReasoningEffort::Minimal => 128,
                    ReasoningEffort::Low => 2048,
                    ReasoningEffort::Medium => 8192,
                    _ if model == "gemini-2.5-pro" => 32_768,
                    _ => 24_576,
                };
                json!({"thinkingBudget": budget, "includeThoughts": true})
            } else {
                json!({"thinkingLevel": level.to_ascii_uppercase(), "includeThoughts": true})
            };
            json!({"generationConfig": {"thinkingConfig": config}})
        }
        ProviderKind::Ollama
            if matches!(model, "gpt-oss:latest" | "gpt-oss:20b" | "gpt-oss:120b") =>
        {
            json!({"think": level})
        }
        ProviderKind::Ollama => json!({"think": !off}),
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
        return Err(ServiceError::new(
            RpcErrorCode::InvalidArgument,
            "Model name must be non-empty",
        ));
    }
    Ok(model)
}

fn normalized_base(base_url: &str, fallback: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/').to_owned();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed
    }
}

/// Loopback base URLs use a `.no_proxy()` reqwest client. External URLs keep
/// Rig's shared client so the user's proxy still applies.
macro_rules! connect_rig {
    ($config:expr, $base:expr) => {{
        let config = $config;
        if is_loopback_url($base) {
            config.connect(rig::http_client::ReqwestClient::from(
                loopback_reqwest_client(),
            ))
        } else {
            config.client()
        }
    }};
}

/// Build a tool-capable agent for one provider call.
pub fn build_agent(
    provider: &ProviderSummary,
    api_key: &str,
    model: &str,
    requested_effort: Option<ReasoningEffort>,
    preamble: &str,
    tools: Vec<DynamicTool>,
    max_tokens: Option<u64>,
) -> ServiceResult<Agent> {
    let model = require_model(model)?;
    validate_catalog(provider.kind, &model)?;
    let effort = resolved_effort(provider.kind, &model, requested_effort);
    let responses = compat_api(&provider.options) == "responses";
    let extras = wire_extras(provider.kind, &model, responses, effort);
    let max_tokens = if provider.kind == ProviderKind::Anthropic {
        let cap = max_tokens.unwrap_or(match model.as_str() {
            "claude-opus-4-5" => 32_000,
            "claude-sonnet-4-5" | "claude-sonnet-4-6" | "claude-haiku-4-5" => 64_000,
            _ => 128_000,
        });
        let budget = effort.and_then(|effort| anthropic_budget(effort, &model));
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
    match provider.kind {
        ProviderKind::Openai => {
            let base = provider.base_url.trim().trim_end_matches('/').to_owned();
            let mut config = openai::OpenAIConfig::new(api_key);
            if !base.is_empty() {
                config = config.with_base_url(&base);
            }
            let client = connect_rig!(config, &base);
            if responses {
                Ok(finish(AgentBuilder::new(client.responses(model))))
            } else {
                Ok(finish(AgentBuilder::new(client.chat(model))))
            }
        }
        ProviderKind::OpenaiCompatible => {
            let key = if api_key.is_empty() { "local" } else { api_key };
            let base = normalized_base(&provider.base_url, "https://api.openai.com/v1");
            let client = connect_rig!(openai::OpenAIConfig::new(key).with_base_url(&base), &base);
            if responses {
                Ok(finish(AgentBuilder::new(client.responses(model))))
            } else {
                Ok(finish(AgentBuilder::new(client.chat(model))))
            }
        }
        ProviderKind::Anthropic => {
            let base = provider.base_url.trim().trim_end_matches('/').to_owned();
            let mut config = anthropic::AnthropicConfig::new(api_key);
            if !base.is_empty() {
                config = config.with_base_url(&base);
            }
            Ok(finish(AgentBuilder::new(
                connect_rig!(config, &base).completion(model),
            )))
        }
        ProviderKind::Gemini => {
            let base = provider.base_url.trim().trim_end_matches('/').to_owned();
            let mut config = gemini::GeminiConfig::new(api_key);
            if !base.is_empty() {
                config = config.with_base_url(&base);
            }
            Ok(finish(AgentBuilder::new(
                connect_rig!(config, &base).completion(model),
            )))
        }
        ProviderKind::Ollama => {
            let base = normalized_base(&provider.base_url, "http://127.0.0.1:11434");
            let base = base.strip_suffix("/api").unwrap_or(&base);
            let config = ollama::OllamaConfig::new()
                .with_base_url(base)
                .with_api_key(api_key);
            Ok(finish(AgentBuilder::new(
                connect_rig!(config, base).native_completion(model),
            )))
        }
    }
}

fn validate_catalog(kind: ProviderKind, model: &str) -> ServiceResult<()> {
    match kind {
        ProviderKind::Anthropic if !is_known_anthropic_model(model) => Err(ServiceError::new(
            RpcErrorCode::InvalidArgument,
            format!(
                "Model \"{model}\" is not in Anthropic supported models catalog; use openai-compatible for custom proxies"
            ),
        )),
        ProviderKind::Gemini if !is_known_gemini_model(model) => Err(ServiceError::new(
            RpcErrorCode::InvalidArgument,
            format!("Model \"{model}\" is not in Gemini supported models catalog"),
        )),
        _ => Ok(()),
    }
}
