//! Reasoning-effort tables for Anthropic, OpenAI (including custom endpoints), and Google Gemini.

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

use ReasoningEffort as E;

const OPENAI_COMPATIBLE_EFFORTS: &[E] = &[E::Off, E::Low, E::Medium, E::High];
const OFF_HIGH: &[E] = &[E::Off, E::High];
const ONLY_MED: &[E] = &[E::Medium];
const ONLY_HIGH: &[E] = &[E::High];
const L_M_H: &[E] = &[E::Low, E::Medium, E::High];
const M_H_XH: &[E] = &[E::Medium, E::High, E::Xhigh];
const L_M_H_MAX: &[E] = &[E::Low, E::Medium, E::High, E::Max];
const MIN_L_M_H: &[E] = &[E::Minimal, E::Low, E::Medium, E::High];
const OFF_MIN_L_M_H: &[E] = &[E::Off, E::Minimal, E::Low, E::Medium, E::High];
const OFF_L_M_H_XH: &[E] = &[E::Off, E::Low, E::Medium, E::High, E::Xhigh];
const L_M_H_XH_MAX: &[E] = &[E::Low, E::Medium, E::High, E::Xhigh, E::Max];
const OFF_L_M_H_XH_MAX: &[E] = &[E::Off, E::Low, E::Medium, E::High, E::Xhigh, E::Max];

const ANTHROPIC_REASONING_BY_MODEL: &[(&str, &[E])] = &[
    ("claude-opus-4-6", L_M_H_MAX),
    ("claude-opus-4-5", L_M_H),
    ("claude-sonnet-4-6", L_M_H_MAX),
    ("claude-sonnet-4-5", OFF_MIN_L_M_H),
    ("claude-haiku-4-5", OFF_MIN_L_M_H),
    ("claude-opus-4-7", L_M_H_XH_MAX),
    ("claude-opus-4-8", L_M_H_XH_MAX),
    ("claude-fable-5", L_M_H_XH_MAX),
    ("claude-sonnet-5", OFF_L_M_H_XH_MAX),
    ("claude-opus-5", L_M_H_XH_MAX),
    ("claude-fable-5-1", L_M_H_XH_MAX),
    ("claude-opus-5-5", L_M_H_XH_MAX),
    ("claude-sonnet-5-5", L_M_H_XH_MAX),
    ("claude-haiku-5-5", OFF_L_M_H_XH_MAX),
];

const OPENAI_REASONING_BY_MODEL: &[(&str, &[E])] = &[
    ("gpt-5.2", OFF_L_M_H_XH),
    ("gpt-5.2-pro", M_H_XH),
    ("gpt-5.2-chat-latest", ONLY_MED),
    ("gpt-5.1", OPENAI_COMPATIBLE_EFFORTS),
    ("gpt-5.1-codex", L_M_H),
    ("gpt-5", MIN_L_M_H),
    ("gpt-5-mini", MIN_L_M_H),
    ("gpt-5-nano", MIN_L_M_H),
    ("gpt-5-pro", ONLY_HIGH),
    ("gpt-5-codex", L_M_H),
    ("gpt-5.1-codex-mini", L_M_H),
    ("o3", L_M_H),
    ("o3-pro", L_M_H),
    ("o4-mini", L_M_H),
    ("o1", L_M_H),
    ("o1-pro", L_M_H),
    ("o3-mini", L_M_H),
    ("gpt-5.4-mini", OFF_L_M_H_XH),
    ("gpt-5.4-nano", OFF_L_M_H_XH),
    ("gpt-5.4-image-2", OFF_L_M_H_XH),
    ("gpt-5.6-sol", OFF_L_M_H_XH_MAX),
    ("gpt-5.6-terra", OFF_L_M_H_XH_MAX),
    ("gpt-5.6-luna", OFF_L_M_H_XH_MAX),
    ("gpt-5.5", OFF_L_M_H_XH),
    ("gpt-5.5-pro", M_H_XH),
    ("gpt-chat-latest", L_M_H),
    ("gpt-5.6-luna-pro", OFF_L_M_H_XH_MAX),
    ("gpt-5.6-sol-pro", OFF_L_M_H_XH_MAX),
    ("gpt-5.6-terra-pro", OFF_L_M_H_XH_MAX),
    ("gpt-6-astra", L_M_H_XH_MAX),
    ("gpt-6-astra-pro", L_M_H_XH_MAX),
    ("gpt-6-luna", OFF_L_M_H_XH_MAX),
    ("gpt-6-luna-pro", OFF_L_M_H_XH_MAX),
    ("gpt-6-sol", OFF_L_M_H_XH_MAX),
    ("gpt-6-sol-pro", OFF_L_M_H_XH_MAX),
    ("gpt-6.1-sol", L_M_H_XH_MAX),
    ("gpt-6.1-sol-pro", L_M_H_XH_MAX),
];

const GEMINI_REASONING_BY_MODEL: &[(&str, &[E])] = &[
    ("gemini-4-argon", &[]),
    ("gemini-3.8-flash", L_M_H),
    ("gemini-3.7-flash", L_M_H),
    ("gemini-3.6-flash", MIN_L_M_H),
    ("gemini-3.5-flash", MIN_L_M_H),
    ("gemini-3.5-flash-lite", MIN_L_M_H),
    ("gemini-3.1-pro-preview", L_M_H),
    ("gemini-3-flash-preview", MIN_L_M_H),
    ("gemini-3.1-flash-lite", MIN_L_M_H),
    ("gemini-3.1-flash-lite-preview", MIN_L_M_H),
    ("gemini-2.5-pro", MIN_L_M_H),
    ("gemini-2.5-flash-lite", OFF_HIGH),
    ("gemini-2.5-flash", OFF_HIGH),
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

/// Whether `model` is in the known Anthropic model catalog (exact match).
pub fn is_known_anthropic_model(model: &str) -> bool {
    ANTHROPIC_REASONING_BY_MODEL
        .iter()
        .any(|(name, _)| *name == model)
}

/// Whether `model` is in the known Google Gemini model catalog (exact match).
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
    let bare = trimmed.strip_prefix("models/").unwrap_or(trimmed);
    match kind {
        ProviderKind::Anthropic => lookup(ANTHROPIC_REASONING_BY_MODEL, bare).unwrap_or(&[]),
        ProviderKind::Openai => {
            if let Some(exact) = lookup(OPENAI_REASONING_BY_MODEL, bare) {
                exact
            } else {
                let lower = bare.to_ascii_lowercase();
                if compat_pattern().is_match(&lower) {
                    OPENAI_COMPATIBLE_EFFORTS
                } else {
                    &[]
                }
            }
        }
        ProviderKind::Google => {
            if let Some(exact) = lookup(GEMINI_REASONING_BY_MODEL, bare) {
                exact
            } else {
                let lower = bare.to_ascii_lowercase();
                if lower.starts_with("gemini-2.5") || lower.starts_with("gemini-3") {
                    MIN_L_M_H
                } else {
                    &[]
                }
            }
        }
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
    clamp_reasoning_effort(supported, Some(ReasoningEffort::Medium))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn efforts(kind: ProviderKind, model: &str) -> Vec<&'static str> {
        resolve_supported_reasoning_efforts(kind, model)
            .iter()
            .map(|e| e.as_str())
            .collect()
    }

    #[test]
    fn resolves_three_provider_protocols_and_custom_models() {
        assert_eq!(
            efforts(ProviderKind::Anthropic, "claude-sonnet-4-6"),
            vec!["low", "medium", "high", "max"]
        );
        assert_eq!(
            efforts(ProviderKind::Openai, "gpt-5.6-sol-pro"),
            vec!["off", "low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            efforts(ProviderKind::Openai, "deepseek-reasoner"),
            vec!["off", "low", "medium", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::Openai, "gpt-4o-mini"),
            Vec::<&str>::new()
        );
        assert_eq!(
            efforts(ProviderKind::Google, "models/gemini-2.5-pro"),
            vec!["minimal", "low", "medium", "high"]
        );
        assert_eq!(
            efforts(ProviderKind::Google, "gemini-2.5-flash"),
            vec!["off", "high"]
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::Anthropic, "claude-sonnet-4-6"),
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            resolve_default_reasoning_effort(ProviderKind::Google, "gemini-2.5-flash"),
            Some(ReasoningEffort::High)
        );
    }
}
