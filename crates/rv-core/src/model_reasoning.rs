//! Reasoning-effort tables ported from `shared/contracts/model-reasoning.ts`.
use crate::ids::{ProviderKind, ReasoningEffort};
use regex::Regex;
use std::sync::LazyLock;

pub const ORDERED_REASONING_EFFORTS: &[ReasoningEffort] = &[
    ReasoningEffort::Off,
    ReasoningEffort::Minimal,
    ReasoningEffort::Low,
    ReasoningEffort::Medium,
    ReasoningEffort::High,
    ReasoningEffort::Xhigh,
    ReasoningEffort::Max,
];

const OPENAI_COMPATIBLE_EFFORTS: &[ReasoningEffort] = &[
    ReasoningEffort::Off,
    ReasoningEffort::Low,
    ReasoningEffort::Medium,
    ReasoningEffort::High,
];

const UNLISTED_OLLAMA: &[ReasoningEffort] = &[ReasoningEffort::Off, ReasoningEffort::High];

const ANTHROPIC_REASONING_BY_MODEL: &[(&str, &[ReasoningEffort])] = &[
    (
        "claude-opus-4-6",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Max,
        ],
    ),
    (
        "claude-opus-4-5",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "claude-sonnet-4-6",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Max,
        ],
    ),
    (
        "claude-sonnet-4-5",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "claude-haiku-4-5",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "claude-opus-4-7",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "claude-opus-4-8",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "claude-fable-5",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "claude-sonnet-5",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "claude-opus-5",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "claude-fable-5-1",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "claude-opus-5-5",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "claude-sonnet-5-5",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "claude-haiku-5-5",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
];
const OPENAI_REASONING_BY_MODEL: &[(&str, &[ReasoningEffort])] = &[
    (
        "gpt-5.2",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ],
    ),
    (
        "gpt-5.2-pro",
        &[
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ],
    ),
    ("gpt-5.2-chat-latest", &[ReasoningEffort::Medium]),
    (
        "gpt-5.1",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gpt-5.1-codex",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gpt-5",
        &[
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gpt-5-mini",
        &[
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gpt-5-nano",
        &[
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    ("gpt-5-pro", &[ReasoningEffort::High]),
    (
        "gpt-5-codex",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gpt-5.1-codex-mini",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "o3",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "o3-pro",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "o4-mini",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "o1",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "o1-pro",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "o3-mini",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gpt-5.4-mini",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ],
    ),
    (
        "gpt-5.4-nano",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ],
    ),
    (
        "gpt-5.4-image-2",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ],
    ),
    (
        "gpt-5.6-sol",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-5.6-terra",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-5.6-luna",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-5.5",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ],
    ),
    (
        "gpt-5.5-pro",
        &[
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ],
    ),
    (
        "gpt-chat-latest",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gpt-5.6-luna-pro",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-5.6-sol-pro",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-5.6-terra-pro",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-6-astra",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-6-astra-pro",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-6-luna",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-6-luna-pro",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-6-sol",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-6-sol-pro",
        &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-6.1-sol",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
    (
        "gpt-6.1-sol-pro",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    ),
];
const GEMINI_REASONING_BY_MODEL: &[(&str, &[ReasoningEffort])] = &[
    ("gemini-4-argon", &[]),
    (
        "gemini-3.8-flash",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gemini-3.7-flash",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gemini-3.6-flash",
        &[
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gemini-3.5-flash",
        &[
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gemini-3.5-flash-lite",
        &[
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gemini-3.1-pro-preview",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gemini-3-flash-preview",
        &[
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gemini-3.1-flash-lite",
        &[
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gemini-3.1-flash-lite-preview",
        &[
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gemini-2.5-pro",
        &[
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gemini-2.5-flash-lite",
        &[ReasoningEffort::Off, ReasoningEffort::High],
    ),
    (
        "gemini-2.5-flash",
        &[ReasoningEffort::Off, ReasoningEffort::High],
    ),
];
const OLLAMA_EXACT_REASONING_BY_MODEL: &[(&str, &[ReasoningEffort])] = &[
    (
        "gpt-oss:latest",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gpt-oss:20b",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
    (
        "gpt-oss:120b",
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    ),
];
const OLLAMA_REASONING_BY_FAMILY: &[(&str, &[ReasoningEffort])] = &[
    (
        "deepseek-r1",
        &[ReasoningEffort::Off, ReasoningEffort::High],
    ),
    (
        "deepseek-v3.1",
        &[ReasoningEffort::Off, ReasoningEffort::High],
    ),
    ("qwen3", &[ReasoningEffort::Off, ReasoningEffort::High]),
];

pub const OLLAMA_NON_REASONING_FAMILIES: &[&str] = &[
    "athene-v2",
    "aya",
    "codegemma",
    "codellama",
    "command-r",
    "command-r-plus",
    "command-r7b",
    "deepseek-coder-v2",
    "deepseek-ocr",
    "devstral",
    "dolphin3",
    "exaone3.5",
    "falcon2",
    "falcon3",
    "firefunction-v2",
    "gemma",
    "gemma2",
    "gemma3",
    "granite3-dense",
    "granite3-guardian",
    "granite3-moe",
    "granite3.1-dense",
    "granite3.1-moe",
    "llama-guard3",
    "llama2",
    "llama3",
    "llama3-chatqa",
    "llama3-gradient",
    "llama3.1",
    "llama3.2",
    "llama3.3",
    "llama4",
    "llava",
    "llava-llama3",
    "llava-phi3",
    "marco-o1",
    "mistral",
    "mistral-large",
    "mistral-nemo",
    "mistral-small",
    "mixtral",
    "moondream",
    "nemotron",
    "nemotron-mini",
    "olmo2",
    "opencoder",
    "openhermes",
    "phi3",
    "phi4",
    "qwen",
    "qwen2",
    "qwen2.5",
    "qwen2.5-coder",
    "qwq",
    "sailor2",
    "shieldgemma",
    "smalltinker",
    "smollm",
    "tinyllama",
    "tulu3",
];

pub const OLLAMA_NON_REASONING_PREFIXES: &[&str] = &[
    "llama",
    "qwen2",
    "mistral",
    "mixtral",
    "gemma",
    "phi",
    "codellama",
    "codegemma",
    "command-r",
    "qwq",
    "smollm",
    "tinyllama",
    "granite3",
    "llava",
    "dolphin3",
    "falcon",
    "nemotron",
    "olmo2",
    "opencoder",
    "openhermes",
    "devstral",
    "exaone",
    "firefunction",
    "moondream",
    "sailor2",
    "shieldgemma",
    "smalltinker",
    "tulu3",
    "athene",
    "aya",
    "deepseek-coder",
    "deepseek-ocr",
    "marco-o1",
];

pub const OPENAI_COMPAT_DEFAULT_REASONING_PATTERN: &str = r"(?:(?:^|[^a-z0-9])(?:reasoner|r1|thinking|o1|o3|o4)(?:$|[^a-z0-9])|gpt-5|gpt-6|claude-(?:(?:opus|sonnet|haiku|fable)-)?[45](?:[-.]|$)|qwen3|gemini-2\.5|gemini-3)";

fn compat_pattern() -> &'static Regex {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(OPENAI_COMPAT_DEFAULT_REASONING_PATTERN).expect("reasoning pattern")
    });
    &PATTERN
}

fn lookup<'a>(table: &'a [(&str, &[ReasoningEffort])], key: &str) -> Option<&'a [ReasoningEffort]> {
    table
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, efforts)| *efforts)
}

fn resolve_ollama(model: &str) -> &'static [ReasoningEffort] {
    if let Some(exact) = lookup(OLLAMA_EXACT_REASONING_BY_MODEL, model) {
        return exact;
    }
    let lower = model.to_lowercase();
    let family = match lower.find(':') {
        Some(index) => &lower[..index],
        None => lower.as_str(),
    };
    if let Some(known) = lookup(OLLAMA_REASONING_BY_FAMILY, family) {
        return known;
    }
    if OLLAMA_NON_REASONING_FAMILIES.contains(&family) {
        return &[];
    }
    if OLLAMA_NON_REASONING_PREFIXES
        .iter()
        .any(|prefix| family.starts_with(prefix))
    {
        return &[];
    }
    UNLISTED_OLLAMA
}

/// Whether `model` is in the supported Anthropic model catalog (exact match).
pub fn is_known_anthropic_model(model: &str) -> bool {
    ANTHROPIC_REASONING_BY_MODEL
        .iter()
        .any(|(name, _)| *name == model)
}

/// Whether `model` is in the supported Gemini model catalog (exact match).
pub fn is_known_gemini_model(model: &str) -> bool {
    GEMINI_REASONING_BY_MODEL
        .iter()
        .any(|(name, _)| *name == model)
}

pub fn resolve_supported_reasoning_efforts(
    kind: ProviderKind,
    model: &str,
) -> &'static [ReasoningEffort] {
    let trimmed = model.trim_matches(crate::is_ecmascript_whitespace);
    if trimmed.is_empty() {
        return &[];
    }
    match kind {
        ProviderKind::Anthropic => lookup(ANTHROPIC_REASONING_BY_MODEL, trimmed).unwrap_or(&[]),
        ProviderKind::Openai => lookup(OPENAI_REASONING_BY_MODEL, trimmed).unwrap_or(&[]),
        ProviderKind::Gemini => lookup(GEMINI_REASONING_BY_MODEL, trimmed).unwrap_or(&[]),
        ProviderKind::Ollama => resolve_ollama(trimmed),
        ProviderKind::OpenaiCompatible => OPENAI_COMPATIBLE_EFFORTS,
    }
}

pub fn clamp_reasoning_effort(
    supported: &[ReasoningEffort],
    requested: Option<ReasoningEffort>,
) -> Option<ReasoningEffort> {
    if supported.is_empty() {
        return None;
    }
    let requested = requested?;
    if supported.contains(&requested) {
        return Some(requested);
    }
    let index = ORDERED_REASONING_EFFORTS
        .iter()
        .position(|effort| *effort == requested)
        .unwrap_or(0);
    if let Some(above) = ORDERED_REASONING_EFFORTS[index + 1..]
        .iter()
        .copied()
        .find(|candidate| supported.contains(candidate))
    {
        return Some(above);
    }
    if let Some(below) = ORDERED_REASONING_EFFORTS[..index]
        .iter()
        .rev()
        .copied()
        .find(|candidate| supported.contains(candidate))
    {
        return Some(below);
    }
    supported.first().copied()
}

pub fn resolve_default_reasoning_effort(
    kind: ProviderKind,
    model: &str,
) -> Option<ReasoningEffort> {
    let supported = resolve_supported_reasoning_efforts(kind, model);
    if supported.is_empty() {
        return None;
    }
    if kind == ProviderKind::OpenaiCompatible {
        let model = model
            .trim_matches(crate::is_ecmascript_whitespace)
            .to_ascii_lowercase();
        return Some(if compat_pattern().is_match(&model) {
            ReasoningEffort::Medium
        } else {
            ReasoningEffort::Off
        });
    }
    clamp_reasoning_effort(supported, Some(ReasoningEffort::Medium))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_model_names_use_javascript_whitespace_and_ascii_case_matching() {
        assert!(
            !resolve_supported_reasoning_efforts(ProviderKind::Openai, "\u{feff}gpt-5\u{feff}")
                .is_empty()
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "GPT-5"),
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "reaſoner"),
            Some(ReasoningEffort::Off)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "Ko1"),
            Some(ReasoningEffort::Medium)
        );
    }
    fn efforts(kind: ProviderKind, model: &str) -> Vec<&'static str> {
        resolve_supported_reasoning_efforts(kind, model)
            .iter()
            .map(|e| e.as_str())
            .collect()
    }
    #[test]
    fn mirrors_tanstack_cases() {
        assert_eq!(
            ORDERED_REASONING_EFFORTS
                .iter()
                .map(|e| e.as_str())
                .collect::<Vec<_>>(),
            vec!["off", "minimal", "low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            efforts(ProviderKind::Anthropic, "claude-sonnet-4-6"),
            vec!["low", "medium", "high", "max"]
        );
        assert_eq!(
            efforts(ProviderKind::Anthropic, "claude-sonnet-4-5"),
            vec!["off", "minimal", "low", "medium", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::Anthropic, "claude-opus-5-5"),
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            efforts(ProviderKind::Openai, "gpt-5.6-sol-pro"),
            vec!["off", "low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            efforts(ProviderKind::Openai, "gpt-4o-mini"),
            Vec::<&str>::new()
        );
        assert_eq!(
            efforts(ProviderKind::Gemini, "gemini-2.5-flash"),
            vec!["off", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::Gemini, "gemini-2.5-pro"),
            vec!["minimal", "low", "medium", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::Ollama, "qwen3:14b"),
            vec!["off", "high"]
        );
        assert_eq!(efforts(ProviderKind::Ollama, "qwen3"), vec!["off", "high"]);
        assert_eq!(
            efforts(ProviderKind::Ollama, "deepseek-r1"),
            vec!["off", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::Ollama, "deepseek-v3.1"),
            vec!["off", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::Ollama, "gpt-oss:latest"),
            vec!["low", "medium", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::Ollama, "gpt-oss:20b"),
            vec!["low", "medium", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::Ollama, "gpt-oss:120b"),
            vec!["low", "medium", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::Ollama, "gpt-oss"),
            vec!["off", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::Ollama, "gpt-oss:32b"),
            vec!["off", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::Ollama, "llama3.2"),
            Vec::<&str>::new()
        );
        assert_eq!(
            efforts(ProviderKind::Ollama, "qwen2.5:14b"),
            Vec::<&str>::new()
        );
        assert_eq!(
            efforts(ProviderKind::Ollama, "mistral:7b"),
            Vec::<&str>::new()
        );
        assert_eq!(
            efforts(ProviderKind::Ollama, "gemma3:4b"),
            Vec::<&str>::new()
        );
        assert_eq!(efforts(ProviderKind::Ollama, "phi4"), Vec::<&str>::new());
        assert_eq!(efforts(ProviderKind::Ollama, "qwq:32b"), Vec::<&str>::new());
        assert_eq!(
            efforts(ProviderKind::Ollama, "custom-think:latest"),
            vec!["off", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::OpenaiCompatible, "deepseek-chat"),
            vec!["off", "low", "medium", "high"]
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "deepseek-chat"),
            Some(ReasoningEffort::Off)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "deepseek-reasoner"),
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "qwen3-32b"),
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "gpt-4o-mini"),
            Some(ReasoningEffort::Off)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "claude-3-5-sonnet"),
            Some(ReasoningEffort::Off)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "claude-3.5-sonnet"),
            Some(ReasoningEffort::Off)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "claude-sonnet-4-6"),
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "claude-opus-4-6"),
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "claude-4"),
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::OpenaiCompatible, "claude-sonnet-5"),
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::Ollama, "qwen3:14b"),
            Some(ReasoningEffort::High)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::Gemini, "gemini-2.5-flash"),
            Some(ReasoningEffort::High)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::Openai, "gpt-5-pro"),
            Some(ReasoningEffort::High)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::Anthropic, "claude-sonnet-4-6"),
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::Openai, "gpt-4o-mini"),
            None
        );
        assert_eq!(
            clamp_reasoning_effort(
                &[ReasoningEffort::Off, ReasoningEffort::High],
                Some(ReasoningEffort::Medium)
            ),
            Some(ReasoningEffort::High)
        );
        assert_eq!(
            clamp_reasoning_effort(
                &[
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High
                ],
                Some(ReasoningEffort::Off)
            ),
            Some(ReasoningEffort::Low)
        );
        assert_eq!(
            clamp_reasoning_effort(
                &[
                    ReasoningEffort::Off,
                    ReasoningEffort::Minimal,
                    ReasoningEffort::Low
                ],
                Some(ReasoningEffort::Max)
            ),
            Some(ReasoningEffort::Low)
        );
        assert_eq!(
            clamp_reasoning_effort(&[ReasoningEffort::Low, ReasoningEffort::High], None),
            None
        );
        assert_eq!(
            clamp_reasoning_effort(&[], Some(ReasoningEffort::High)),
            None
        );
        assert_eq!(ANTHROPIC_REASONING_BY_MODEL.len(), 14);
        assert_eq!(OPENAI_REASONING_BY_MODEL.len(), 37);
        assert_eq!(GEMINI_REASONING_BY_MODEL.len(), 13);
        assert_eq!(
            GEMINI_REASONING_BY_MODEL
                .iter()
                .filter(|(_, efforts)| !efforts.is_empty())
                .count(),
            12
        );
        assert!(is_known_anthropic_model("claude-opus-4-6"));
        assert!(!is_known_anthropic_model(" claude-opus-4-6 "));
        assert!(!is_known_anthropic_model("claude-3-5-sonnet-latest"));
        assert!(is_known_gemini_model("gemini-4-argon"));
        assert!(efforts(ProviderKind::Gemini, "gemini-4-argon").is_empty());
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::Gemini, "gemini-4-argon"),
            None
        );
        assert!(!is_known_gemini_model("gemini-2.0-flash"));
        assert!(!is_known_gemini_model(" gemini-2.5-flash "));
        assert_eq!(OLLAMA_EXACT_REASONING_BY_MODEL.len(), 3);
        assert_eq!(OLLAMA_REASONING_BY_FAMILY.len(), 3);
        assert_eq!(OLLAMA_NON_REASONING_FAMILIES.len(), 60);
        assert_eq!(OLLAMA_NON_REASONING_PREFIXES.len(), 33);
    }
}
