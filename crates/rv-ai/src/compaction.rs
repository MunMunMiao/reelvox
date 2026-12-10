//! Context compaction aligned with `@tanstack/ai-compaction`.
//!
//! Tool-call turns stay atomic: an assistant message that contains tool calls
//! and the tool-result messages that answer it are one group. A prompt that is
//! itself a tool result keeps the trailing assistant tool-call message.
//!
//! Smart preservation invariants:
//! - Active `<skill_content>` blocks and `load_skill` / `read_skill_resource`
//!   outputs are never wiped by tool pruning or dropped during summarization/eviction.
//! - Recent undoable write-batch IDs (`batchId` from `update_tags` / `set_cover`
//!   not yet undone via `undo_edit`) are preserved so the user can always undo.
//! - User intent is preserved across summarization and fallback eviction.
//! - Bulky historical `search_tracks` / `get_tracks` / `album_tracks` JSON
//!   payloads are compactly summarized before summarization or when still over budget.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::sync::Arc;

use rig::completion::message::{AssistantContent, Message, ToolResultContent, UserContent};
use rig::message::ToolResult;
use rv_core::{ProviderKind, ProviderSummary};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::adapter::build_agent;
use crate::error::{ServiceError, ServiceResult};
use crate::persistence::{
    ChatPersistence, StoredMessage, estimate_json_object_tokens, estimate_json_tokens,
    estimate_message_tokens_cjk, estimate_text_tokens_cjk, message_text_cow,
};
use crate::tool_name;

/// First line of the user message that carries a compaction summary.
pub const COMPACTION_SUMMARY_HEADING: &str = "Summary of earlier conversation:";
/// [`COMPACTION_SUMMARY_HEADING`] and the newline that precedes the summary text.
pub const COMPACTION_SUMMARY_PREFIX: &str = "Summary of earlier conversation:\n";

/// Estimated tokens of the context the next turn sends: the newest compaction summary
/// (a `user` or `system` message starting with [`COMPACTION_SUMMARY_PREFIX`]) and every
/// message after it, or all of `messages` when nothing was compacted.
pub fn estimate_active_context_tokens(messages: &[StoredMessage]) -> i64 {
    let start = messages
        .iter()
        .rposition(|message| {
            matches!(message.role.as_str(), "user" | "system")
                && message_text_cow(message).starts_with(COMPACTION_SUMMARY_PREFIX)
        })
        .unwrap_or(0);
    messages[start..]
        .iter()
        .map(estimate_message_tokens_cjk)
        .sum()
}

const TOOL_STUB: &str = "[Tool result cleared during compaction]";
const BULKY_JSON_CHAR_THRESHOLD: usize = 900;
const MAX_PRESERVED_SKILL_CHARS: usize = 4_000;
const MAX_RECENT_UNDO_BATCHES: usize = 12;

#[cfg(test)]
mod snapshot_tests;

pub(crate) const CHECKPOINT_NAMESPACE: &str = "reelvox:context-compaction";
pub(crate) const TS_CHECKPOINT_NAMESPACE: &str = "@tanstack/ai-compaction";

/// The stored portable (`@tanstack/ai-compaction`) checkpoint as a context meter reads it:
/// the first `source_message_count` stored messages are replaced by `compacted_messages`.
#[derive(Debug, Clone, PartialEq)]
pub struct PortableCheckpoint {
    pub source_message_count: usize,
    pub compacted_messages: Vec<StoredMessage>,
}

/// A portable checkpoint is stored but cannot stand in for the conversation's messages:
/// it is unreadable, has another schema or strategy, or its source messages changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the stored compaction checkpoint does not describe this conversation")]
pub struct StaleCompactionCheckpoint;

/// The strategy key the agent stores with a portable checkpoint for `provider`/`model` at a
/// context budget of `budget` tokens.
pub fn compaction_strategy_key(provider: &ProviderSummary, model: &str, budget: i64) -> String {
    TsCheckpoint::strategy_key(provider, model, budget)
}

/// The `@tanstack/ai-compaction` source hash of `messages` (SHA-256 of their stable JSON).
pub fn compaction_history_hash(messages: &[StoredMessage]) -> Option<String> {
    ts_history_hash(messages)
}

/// The portable checkpoint stored for `conversation_id` when it still describes `messages`
/// under `strategy_key`. `Ok(None)` when none is stored.
pub fn load_portable_checkpoint(
    persistence: &ChatPersistence,
    conversation_id: i64,
    strategy_key: &str,
    messages: &[StoredMessage],
) -> Result<Option<PortableCheckpoint>, StaleCompactionCheckpoint> {
    let Some(value) = persistence
        .meta_get(TS_CHECKPOINT_NAMESPACE, &conversation_id.to_string())
        .map_err(|_| StaleCompactionCheckpoint)?
    else {
        return Ok(None);
    };
    let checkpoint: TsCheckpoint =
        serde_json::from_value(value).map_err(|_| StaleCompactionCheckpoint)?;
    if !checkpoint.describes(messages, strategy_key) {
        return Err(StaleCompactionCheckpoint);
    }
    Ok(Some(PortableCheckpoint {
        source_message_count: checkpoint.source_message_count,
        compacted_messages: checkpoint.compacted_messages,
    }))
}

#[cfg(test)]
#[test]
fn ts_checkpoint_key_matches_the_pinned_adapter_and_model() {
    let mut provider = ProviderSummary {
        id: 1,
        kind: ProviderKind::Anthropic,
        name: "Fixture".into(),
        base_url: String::new(),
        default_model: "model-a".into(),
        visible_models: vec![],
        options: Default::default(),
        enabled: true,
        is_default: false,
        has_api_key: false,
        created_at: None,
    };
    for (kind, api, native) in [
        (ProviderKind::Anthropic, "chat-completions", true),
        (ProviderKind::Openai, "responses", true),
        (ProviderKind::OpenaiCompatible, "responses", true),
        (ProviderKind::Openai, "chat-completions", false),
        (ProviderKind::OpenaiCompatible, "chat-completions", false),
        (ProviderKind::Gemini, "chat-completions", false),
        (ProviderKind::Ollama, "chat-completions", false),
    ] {
        provider.kind = kind;
        provider.options.insert("api".to_owned(), json!(api));
        assert_eq!(
            TsCheckpoint::strategy_key(&provider, "model-a", 400),
            if native {
                "reelvox:compaction:v2-cjk:model-a:maxTokens=400"
            } else {
                "reelvox:compaction:v2-cjk:maxTokens=400"
            },
            "{kind:?}/{api}"
        );
        assert_eq!(
            TsCheckpoint::strategy_key(&provider, "model-a", 400)
                != TsCheckpoint::strategy_key(&provider, "model-b", 400),
            native,
        );
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TsCheckpoint {
    schema_version: u32,
    source_message_count: usize,
    source_hash: String,
    strategy_key: String,
    compacted_messages: Vec<StoredMessage>,
    // Finalization can refresh retained rows from this run without changing the portable schema.
    #[serde(skip)]
    source_rows: Vec<Option<usize>>,
}

impl TsCheckpoint {
    pub(crate) fn strategy_key(provider: &ProviderSummary, model: &str, budget: i64) -> String {
        // TanStack 1.1.0 appends the model when the adapter implements compact().
        let native = provider.kind == ProviderKind::Anthropic
            || (matches!(
                provider.kind,
                ProviderKind::Openai | ProviderKind::OpenaiCompatible
            ) && provider.options.get("api").and_then(Value::as_str) == Some("responses"));
        if native {
            format!("reelvox:compaction:v2-cjk:{model}:maxTokens={budget}")
        } else {
            format!("reelvox:compaction:v2-cjk:maxTokens={budget}")
        }
    }

    pub(crate) fn new(
        source: &[StoredMessage],
        history: &[Arc<Message>],
        prompt: &Message,
        compacted: &[Arc<Message>],
        strategy_key: String,
    ) -> Option<Self> {
        let mut offset = 0;
        let mut stored_history = Vec::with_capacity(history.len());
        for message in history {
            let rows = ts_source_rows(&source[offset..], message)?;
            let end = offset + rows.len();
            stored_history.push(offset..end);
            offset = end;
        }
        let remaining = &source[offset..];
        if ts_source_rows(remaining, prompt)?.len() != remaining.len() {
            return None;
        }
        let mut compacted_messages = Vec::with_capacity(compacted.len() + (source.len() - offset));
        let ptr_to_index: HashMap<usize, usize> = history
            .iter()
            .enumerate()
            .map(|(i, original)| (Arc::as_ptr(original) as usize, i))
            .collect();
        let retained_row = |index: usize| (source[index].clone(), Some(index));
        for message in compacted {
            let index = if let Some(&index) = ptr_to_index.get(&(Arc::as_ptr(message) as usize)) {
                Some(index)
            } else {
                let mut equal = history
                    .iter()
                    .enumerate()
                    .filter(|(_, original)| *original == message);
                let index = equal.next().map(|(index, _)| index);
                if equal.next().is_some() {
                    // An older native checkpoint may lack the retained row's source offset.
                    return None;
                }
                index
            };
            if let Some(index) = index {
                compacted_messages.extend(stored_history[index].clone().map(retained_row));
                continue;
            }
            let Message::User { content } = message.as_ref() else {
                return None;
            };
            if let [UserContent::Text(text)] = content.as_slice() {
                compacted_messages.push((
                    StoredMessage {
                        role: "user".to_owned(),
                        content: Value::String(text.text.clone()),
                        id: None,
                        name: None,
                        tool_call_id: None,
                        tool_calls: None,
                        thinking: None,
                        block_order: None,
                        error: None,
                        mid_conversation_change: None,
                        metadata: None,
                        structured_output: None,
                        created_at: None,
                    },
                    None,
                ));
                continue;
            }
            for part in content {
                let result = part.as_tool_result()?;
                let mut matches = source.iter().enumerate().filter(|(_, row)| {
                    row.role == "tool"
                        && row.tool_call_id.as_deref() == Some(result.call.wire().as_ref())
                });
                let (index, row) = matches.next()?;
                if matches.next().is_some() {
                    return None;
                }
                let rendered = tool_result_text_cow(&result.content);
                if rendered.as_ref() == TOOL_STUB {
                    compacted_messages.push((stub_stored_with(row, TOOL_STUB), None));
                } else if rendered.as_ref() == message_text_cow(row).as_ref() {
                    compacted_messages.push(retained_row(index));
                } else {
                    compacted_messages.push((stub_stored_with(row, rendered.as_ref()), None));
                }
            }
        }
        compacted_messages.extend((offset..source.len()).map(retained_row));
        let (compacted_messages, source_rows) = compacted_messages.into_iter().unzip();
        Some(Self {
            schema_version: 1,
            source_message_count: source.len(),
            source_hash: ts_history_hash(source)?,
            strategy_key,
            compacted_messages,
            source_rows,
        })
    }

    /// Schema 1, the same strategy, a non-empty replacement, and an unchanged source prefix.
    fn describes(&self, messages: &[StoredMessage], strategy_key: &str) -> bool {
        self.schema_version == 1
            && self.strategy_key == strategy_key
            && self.source_message_count > 0
            && !self.compacted_messages.is_empty()
            && messages
                .get(..self.source_message_count)
                .and_then(ts_history_hash)
                .as_deref()
                == Some(self.source_hash.as_str())
    }

    pub(crate) fn refresh_source_hash(&mut self, source: &[StoredMessage]) -> bool {
        let Some(prefix) = source.get(..self.source_message_count) else {
            return false;
        };
        let Some(hash) = ts_history_hash(prefix) else {
            return false;
        };
        if self.source_hash == hash || self.source_rows.len() != self.compacted_messages.len() {
            return false;
        }
        for (message, offset) in self.compacted_messages.iter_mut().zip(&self.source_rows) {
            if let Some(offset) = offset {
                *message = prefix[*offset].clone();
            }
        }
        self.source_hash = hash;
        true
    }

    pub(crate) fn apply(
        self,
        source: &[StoredMessage],
        history: &[Arc<Message>],
        prompt: &Message,
        strategy_key: &str,
        convert: impl Fn(&StoredMessage) -> Option<Message>,
    ) -> Option<Vec<Arc<Message>>> {
        let prefix = source.get(..self.source_message_count)?;
        if self.schema_version != 1
            || self.strategy_key != strategy_key
            || ts_history_hash(prefix)? != self.source_hash
            || self.compacted_messages.iter().any(|message| {
                !matches!(message.role.as_str(), "user" | "assistant" | "tool")
                    || message
                        .metadata
                        .as_ref()
                        .is_some_and(|meta| meta.contains_key("anthropicCompaction"))
                    || message.thinking.iter().flatten().any(|block| {
                        block
                            .signature
                            .as_deref()
                            .and_then(|signature| serde_json::from_str::<Value>(signature).ok())
                            .is_some_and(|item| item["type"] == "compaction")
                    })
            })
        {
            return None;
        }
        let mut remaining = prefix;
        let mut originals = Vec::new();
        for message in history {
            if remaining.is_empty() {
                break;
            }
            let rows = ts_source_rows(remaining, message).or_else(|| {
                // Older portable checkpoints can cover a stored system message.
                (convert(&remaining[0]).as_ref() == Some(message.as_ref()))
                    .then_some(&remaining[..1])
            })?;
            originals.push((rows, message));
            remaining = &remaining[rows.len()..];
        }
        let mut compacted = self.compacted_messages.as_slice();
        if !remaining.is_empty() {
            if ts_source_rows(remaining, prompt)?.len() != remaining.len() {
                return None;
            }
            // The current prompt stays on Rig's request even when the checkpoint includes it.
            compacted = compacted.strip_suffix(remaining)?;
        }

        let mut replayed = Vec::new();
        while let Some(row) = compacted.first() {
            let mut matches = originals
                .iter()
                .filter(|(rows, _)| compacted.starts_with(rows));
            if let Some((rows, original)) = matches.next()
                && matches.next().is_none()
            {
                replayed.push(Arc::clone(original));
                compacted = &compacted[rows.len()..];
            } else {
                // A summary, a cleared tool result, or indistinguishable rows have no source identity.
                replayed.push(Arc::new(convert(row)?));
                compacted = &compacted[1..];
            }
        }
        replayed.extend(history[originals.len()..].iter().cloned());
        Some(replayed)
    }
}

fn ts_source_rows<'a>(
    source: &'a [StoredMessage],
    message: &Message,
) -> Option<&'a [StoredMessage]> {
    let first = source.first()?;
    match message {
        Message::Assistant(assistant) => (first.role == "assistant"
            && message_text_cow(first).as_ref()
                == AssistantContent::concat_text(&assistant.content)
            && assistant.tool_calls().map(|call| call.id.wire()).eq(first
                .tool_calls
                .iter()
                .flatten()
                .map(|call| call.id.as_str())))
        .then_some(&source[..1]),
        Message::User { content } => {
            if let [UserContent::Text(text)] = content.as_slice() {
                return (first.role == "user" && message_text_cow(first).as_ref() == text.text)
                    .then_some(&source[..1]);
            }
            // Rig groups parallel results into a single message. The TS transcript has one row per result.
            let rows = source.get(..content.len())?;
            (!rows.is_empty()
                && rows.iter().zip(content).all(|(row, part)| {
                    row.role == "tool"
                        && part.as_tool_result().is_some_and(|result| {
                            row.tool_call_id.as_deref() == Some(result.call.wire().as_ref())
                        })
                }))
            .then_some(rows)
        }
        Message::System { .. } => None,
    }
}

fn ts_history_hash(messages: &[StoredMessage]) -> Option<String> {
    let mut value = serde_json::to_value(messages).ok()?;
    for message in value.as_array_mut()? {
        if let Some(fields) = message.as_object_mut()
            && let Some(raw) = fields.remove("createdAt")
            && let Some(raw) = raw.as_str()
            && let Ok(date) = chrono::DateTime::parse_from_rfc3339(raw)
        {
            fields.insert(
                "createdAt".into(),
                json!(
                    date.to_utc()
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                ),
            );
        }
    }
    let mut serialized = String::new();
    stable_js_json(&value, &mut serialized)?;
    Some(rv_core::hash::to_hex(&Sha256::digest(serialized)))
}

fn js_array_index(key: &str) -> u32 {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 {
        return u32::MAX;
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return u32::MAX;
    }
    if !bytes.iter().all(|b| b.is_ascii_digit()) {
        return u32::MAX;
    }
    key.parse::<u32>()
        .ok()
        .filter(|&index| index < u32::MAX)
        .unwrap_or(u32::MAX)
}

fn push_json_escaped_str(output: &mut String, s: &str) -> Option<()> {
    if !s
        .as_bytes()
        .iter()
        .any(|&b| b == b'"' || b == b'\\' || b < 0x20)
    {
        output.push('"');
        output.push_str(s);
        output.push('"');
        return Some(());
    }
    output.push_str(&serde_json::to_string(s).ok()?);
    Some(())
}

// TanStack's stableJson sorts object keys before JSON.stringify applies JavaScript key ordering.
fn stable_js_json(value: &Value, output: &mut String) -> Option<()> {
    match value {
        Value::Object(fields) => {
            let mut sorted: Vec<(u32, &str, &Value)> = fields
                .iter()
                .map(|(k, v)| (js_array_index(k), k.as_str(), v))
                .collect();
            sorted.sort_unstable_by(|(idx_a, a, _), (idx_b, b, _)| {
                idx_a
                    .cmp(idx_b)
                    .then_with(|| a.encode_utf16().cmp(b.encode_utf16()))
            });
            output.push('{');
            for (index, (_, key, value)) in sorted.into_iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                push_json_escaped_str(output, key)?;
                output.push(':');
                stable_js_json(value, output)?;
            }
            output.push('}');
        }
        Value::Array(items) => {
            output.push('[');
            for (index, value) in items.iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                stable_js_json(value, output)?;
            }
            output.push(']');
        }
        Value::Number(number) => {
            let number = number.as_f64()?;
            if number == 0.0 {
                output.push('0');
            } else if (1e-6..1e21).contains(&number.abs()) {
                let _ = write!(output, "{number}");
            } else {
                let scientific = format!("{number:e}");
                let (mantissa, exponent) = scientific.split_once('e')?;
                let _ = write!(output, "{mantissa}e{:+}", exponent.parse::<i32>().ok()?);
            }
        }
        Value::Null => output.push_str("null"),
        Value::Bool(true) => output.push_str("true"),
        Value::Bool(false) => output.push_str("false"),
        Value::String(text) => push_json_escaped_str(output, text)?,
    }
    Some(())
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ContextCheckpoint {
    prefix_len: usize,
    prefix_hash: String,
    provider_id: i64,
    model: String,
    budget: i64,
    compacted: Vec<Message>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    retained_offsets: Vec<Option<usize>>,
}

impl ContextCheckpoint {
    pub(crate) fn new(
        history: &[Arc<Message>],
        compacted: &[Arc<Message>],
        provider_id: i64,
        model: &str,
        budget: i64,
    ) -> Option<Self> {
        let ptr_to_index: HashMap<usize, usize> = history
            .iter()
            .enumerate()
            .map(|(i, original)| (Arc::as_ptr(original) as usize, i))
            .collect();
        Some(Self {
            prefix_len: history.len(),
            prefix_hash: history_hash(history)?,
            provider_id,
            model: model.to_owned(),
            budget,
            compacted: compacted
                .iter()
                .map(|message| (**message).clone())
                .collect(),
            retained_offsets: compacted
                .iter()
                .map(|message| ptr_to_index.get(&(Arc::as_ptr(message) as usize)).copied())
                .collect(),
        })
    }

    pub(crate) fn apply(
        &self,
        history: &[Arc<Message>],
        provider_id: i64,
        model: &str,
        budget: i64,
    ) -> Option<Vec<Arc<Message>>> {
        let (prefix, rest) = history.split_at_checked(self.prefix_len)?;
        if self.provider_id != provider_id
            || self.model != model
            || self.budget != budget
            || history_hash(prefix)? != self.prefix_hash
        {
            return None;
        }
        Some(
            self.compacted
                .iter()
                .enumerate()
                .map(|(index, message)| {
                    self.retained_offsets
                        .get(index)
                        .copied()
                        .flatten()
                        .and_then(|offset| prefix.get(offset))
                        .filter(|original| original.as_ref() == message)
                        .cloned()
                        .unwrap_or_else(|| Arc::new(message.clone()))
                })
                .chain(rest.iter().cloned())
                .collect(),
        )
    }
}

fn history_hash(history: &[Arc<Message>]) -> Option<String> {
    let encoded = serde_json::to_vec(&history.iter().map(Arc::as_ref).collect::<Vec<_>>()).ok()?;
    Some(rv_core::hash::to_hex(&Sha256::digest(encoded)))
}

pub(crate) struct Summarizer {
    pub provider: ProviderSummary,
    pub api_key: String,
    pub model: String,
}

pub(crate) async fn compact_stored(
    messages: &[StoredMessage],
    max_tokens: i64,
    keep_recent_tokens: i64,
    summarizer: &Summarizer,
) -> ServiceResult<Option<Vec<StoredMessage>>> {
    let before = token_sum(messages);
    if before <= max_tokens || group_stored(messages).len() <= 1 {
        return Ok(None);
    }
    let mut current = messages.to_vec();
    let mut changed = false;
    if let Some(cleared) = clear_stored_tool_results(&current, 2) {
        current = cleared;
        changed = true;
    }
    if token_sum(&current) <= max_tokens {
        return Ok(reduced(messages, current, before, changed));
    }
    if let Some(digested) = compact_bulky_stored_tool_results(&current, 1) {
        current = digested;
        changed = true;
    }
    if token_sum(&current) <= max_tokens {
        return Ok(reduced(messages, current, before, changed));
    }
    if let Some(next) = summarize_stored(&current, keep_recent_tokens, summarizer).await? {
        current = next;
        changed = true;
    }
    if token_sum(&current) <= max_tokens {
        return Ok(reduced(messages, current, before, changed));
    }
    if let Some(evicted) = evict_stored(&current, keep_recent_tokens, max_tokens) {
        current = evicted;
        changed = true;
    }
    Ok(reduced(messages, current, before, changed))
}

fn reduced(
    original: &[StoredMessage],
    next: Vec<StoredMessage>,
    before: i64,
    changed: bool,
) -> Option<Vec<StoredMessage>> {
    let after = token_sum(&next);
    if !changed || after >= before || next == original {
        None
    } else {
        Some(next)
    }
}

pub(crate) async fn compact_rig_history(
    preamble: &str,
    history: &[Arc<Message>],
    prompt: &Message,
    budget: i64,
    summarizer: &Summarizer,
) -> Option<Vec<Arc<Message>>> {
    if rig_total(preamble, history, prompt) <= budget || history.is_empty() {
        return None;
    }
    let keep_recent = (budget / 2).max(128);
    let mut current = history.to_vec();
    let mut changed = false;
    if let Some(cleared) = clear_rig_tool_results(&current, prompt, 2) {
        current = cleared;
        changed = true;
    }
    if rig_total(preamble, &current, prompt) <= budget {
        return changed.then_some(current);
    }
    let keep_full = if is_tool_result_turn(prompt) { 0 } else { 1 };
    if let Some(digested) = compact_bulky_rig_tool_results(&current, keep_full) {
        current = digested;
        changed = true;
    }
    if rig_total(preamble, &current, prompt) <= budget {
        return changed.then_some(current);
    }
    if let Some(summarized) = summarize_rig(&current, prompt, keep_recent, summarizer).await {
        current = summarized;
        changed = true;
    }
    if rig_total(preamble, &current, prompt) <= budget {
        return changed.then_some(current);
    }
    if let Some(evicted) = evict_rig(preamble, &current, prompt, budget) {
        current = evicted;
        changed = true;
    }
    changed.then_some(current)
}

fn token_sum(messages: &[StoredMessage]) -> i64 {
    messages.iter().map(estimate_message_tokens_cjk).sum()
}

pub(crate) fn stored_group_count(messages: &[StoredMessage]) -> usize {
    group_stored(messages).len()
}

fn group_stored(messages: &[StoredMessage]) -> Vec<std::ops::Range<usize>> {
    let mut groups = Vec::new();
    let mut index = 0;
    while index < messages.len() {
        let calls = messages[index]
            .tool_calls
            .as_ref()
            .is_some_and(|calls| !calls.is_empty());
        if messages[index].role == "assistant" && calls {
            let start = index;
            index += 1;
            while index < messages.len() && messages[index].role == "tool" {
                index += 1;
            }
            groups.push(start..index);
        } else {
            let start = index;
            index += 1;
            groups.push(start..index);
        }
    }
    groups
}

/// Returns true if a tool output carries active skill instructions or UTF-8
/// reference text that must never be cleared during tool-result pruning
/// (skipping base64 binary assets).
fn is_protected_skill_tool(tool_name: Option<&str>, content: &str) -> bool {
    if content.contains("<skill_content") || content.contains("<skill_resource") {
        return true;
    }
    match tool_name {
        Some("load_skill") => {
            !content.trim().is_empty()
                && content != TOOL_STUB
                && !content.contains("already loaded earlier in this conversation")
        }
        Some("read_skill_resource") => {
            if content.trim().is_empty() || content == TOOL_STUB {
                return false;
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(content) {
                let encoding = parsed
                    .get("encoding")
                    .and_then(Value::as_str)
                    .unwrap_or("utf8");
                let path = parsed.get("path").and_then(Value::as_str).unwrap_or("");
                encoding != "base64" && !path.starts_with("assets/")
            } else {
                !looks_like_base64_blob(content.trim())
            }
        }
        _ => false,
    }
}

fn looks_like_base64_blob(text: &str) -> bool {
    text.len() >= 128
        && !text.chars().any(char::is_whitespace)
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

/// Returns a compact receipt string for undoable edit batches (`update_tags`,
/// `set_cover`, `undo_edit`) so `batchId` is never lost during tool pruning.
fn compact_edit_batch_receipt(tool_name: Option<&str>, content: &str) -> Option<String> {
    let name = tool_name?;
    if !matches!(
        name,
        tool_name::UPDATE_TAGS | tool_name::SET_COVER | tool_name::UNDO_EDIT
    ) {
        return None;
    }
    let parsed: Value = serde_json::from_str(content).ok()?;
    let batch_id = parsed.get("batchId").and_then(Value::as_i64)?;
    if name == tool_name::UNDO_EDIT {
        let count = parsed
            .get("restoredTrackIds")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        return Some(format!(
            "[Undo receipt: batchId={batch_id} undone ({count} tracks restored)]"
        ));
    }
    let ids = parsed
        .get("updatedTrackIds")
        .and_then(Value::as_array)
        .map(|arr| {
            let sample: Vec<String> = arr
                .iter()
                .take(5)
                .filter_map(Value::as_i64)
                .map(|id| id.to_string())
                .collect();
            let suffix = if arr.len() > 5 { ", ..." } else { "" };
            (arr.len(), format!("[{}{suffix}]", sample.join(",")))
        })
        .unwrap_or((0, "[]".to_owned()));
    Some(format!(
        "[Edit receipt ({name}): batchId={batch_id}, updated={} tracks {} — reversible via undo_edit({{\"batchId\":{batch_id}}})]",
        ids.0, ids.1
    ))
}

/// Compactly summarizes bulky `search_tracks`, `get_tracks`, `album_tracks`,
/// `list_albums`, `list_values`, or `list_artist_variants` JSON payloads into a
/// concise digest preserving counts and sample IDs.
pub(crate) fn summarize_bulky_library_json(
    tool_name: Option<&str>,
    content: &str,
) -> Option<String> {
    if content.len() < BULKY_JSON_CHAR_THRESHOLD {
        return None;
    }
    let name = tool_name?;
    if !matches!(
        name,
        tool_name::SEARCH_TRACKS
            | tool_name::GET_TRACKS
            | tool_name::ALBUM_TRACKS
            | tool_name::LIST_ALBUMS
            | tool_name::LIST_ARTIST_VARIANTS
            | tool_name::LIST_VALUES
    ) {
        return None;
    }
    let parsed: Value = serde_json::from_str(content).ok()?;
    match name {
        tool_name::SEARCH_TRACKS => {
            let rows = parsed.get("rows").and_then(Value::as_array)?;
            let total = parsed
                .get("total")
                .and_then(Value::as_i64)
                .unwrap_or(rows.len() as i64);
            let sample = sample_track_summaries(rows, 8);
            Some(format!(
                "[Compacted search_tracks: total={total}, returned={}, sample={sample}]",
                rows.len()
            ))
        }
        tool_name::GET_TRACKS | tool_name::ALBUM_TRACKS => {
            let rows = parsed
                .as_array()
                .or_else(|| parsed.get("rows").and_then(Value::as_array))?;
            let total = parsed
                .get("total")
                .and_then(Value::as_i64)
                .unwrap_or(rows.len() as i64);
            let sample = sample_track_summaries(rows, 8);
            Some(format!(
                "[Compacted {name}: total={total}, returned={}, sample={sample}]",
                rows.len()
            ))
        }
        tool_name::LIST_ALBUMS => {
            let rows = parsed
                .as_array()
                .or_else(|| parsed.get("rows").and_then(Value::as_array))?;
            let total = parsed
                .get("total")
                .and_then(Value::as_i64)
                .unwrap_or(rows.len() as i64);
            let mut out = String::with_capacity(256);
            let _ = write!(
                out,
                "[Compacted list_albums: total={total}, returned={}, sample=[",
                rows.len()
            );
            for (idx, album) in rows.iter().take(6).enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                let key = album.get("key").and_then(Value::as_str).unwrap_or("?");
                let title = album.get("title").and_then(Value::as_str).unwrap_or("?");
                let _ = write!(out, "{title}({key})");
            }
            out.push_str("]]");
            Some(out)
        }
        tool_name::LIST_ARTIST_VARIANTS | tool_name::LIST_VALUES => {
            let rows = parsed
                .as_array()
                .or_else(|| parsed.get("rows").and_then(Value::as_array))?;
            let total = parsed
                .get("total")
                .and_then(Value::as_i64)
                .unwrap_or(rows.len() as i64);
            let mut out = String::with_capacity(256);
            let _ = write!(
                out,
                "[Compacted {name}: total={total}, returned={}, sample=[",
                rows.len()
            );
            for (idx, entry) in rows.iter().take(8).enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                let label = entry
                    .get("name")
                    .or_else(|| entry.get("value"))
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                let count = entry
                    .get("trackCount")
                    .or_else(|| entry.get("count"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let _ = write!(out, "{label}:{count}");
            }
            out.push_str("]]");
            Some(out)
        }
        _ => None,
    }
}

fn sample_track_summaries(rows: &[Value], max_items: usize) -> String {
    let mut out = String::with_capacity(max_items.min(rows.len()) * 32 + 8);
    out.push('[');
    for (idx, row) in rows.iter().take(max_items).enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        let id = row.get("id").and_then(Value::as_i64).unwrap_or(0);
        let title = row
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("<untitled>");
        let artist = row.get("artist").and_then(Value::as_str).unwrap_or("?");
        let _ = write!(out, "#{id} \"{title}\" ({artist})");
    }
    if rows.len() > max_items {
        out.push_str(", ...");
    }
    out.push(']');
    out
}

fn clear_stored_tool_results(
    messages: &[StoredMessage],
    keep: usize,
) -> Option<Vec<StoredMessage>> {
    let prunable_indexes: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| {
            message.role == "tool"
                && !is_protected_skill_tool(
                    message.name.as_deref(),
                    message_text_cow(message).as_ref(),
                )
        })
        .map(|(index, _)| index)
        .collect();
    if prunable_indexes.len() <= keep {
        return None;
    }
    let to_prune: BTreeSet<usize> = prunable_indexes[..prunable_indexes.len() - keep]
        .iter()
        .copied()
        .collect();
    let mut changed = false;
    let next = messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            if to_prune.contains(&index) {
                let text = message_text_cow(message);
                let replacement =
                    compact_edit_batch_receipt(message.name.as_deref(), text.as_ref())
                        .unwrap_or_else(|| TOOL_STUB.to_owned());
                if text.as_ref() != replacement {
                    changed = true;
                    return stub_stored_with(message, &replacement);
                }
            }
            message.clone()
        })
        .collect();
    changed.then_some(next)
}

fn compact_bulky_stored_tool_results(
    messages: &[StoredMessage],
    keep_full: usize,
) -> Option<Vec<StoredMessage>> {
    let candidates: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m.role == "tool"
                && !is_protected_skill_tool(m.name.as_deref(), message_text_cow(m).as_ref())
        })
        .map(|(idx, _)| idx)
        .collect();
    if candidates.len() <= keep_full {
        return None;
    }
    let eligible: BTreeSet<usize> = candidates[..candidates.len() - keep_full]
        .iter()
        .copied()
        .collect();
    let mut changed = false;
    let next = messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            if eligible.contains(&index) {
                let text = message_text_cow(message);
                if let Some(digest) =
                    summarize_bulky_library_json(message.name.as_deref(), text.as_ref())
                    && digest.len() < text.len()
                {
                    changed = true;
                    return stub_stored_with(message, &digest);
                }
            }
            message.clone()
        })
        .collect();
    changed.then_some(next)
}

fn stub_stored_with(message: &StoredMessage, replacement: &str) -> StoredMessage {
    let mut next = message.clone();
    next.content = Value::String(replacement.to_owned());
    if replacement == TOOL_STUB {
        next.error = None;
    }
    if let Some(metadata) = &mut next.metadata {
        metadata.remove("toolResult");
    }
    next
}

#[derive(Default)]
struct PreservedHeadContext {
    skills: Vec<(String, String)>,
    undo_batches: Vec<(i64, String)>,
    user_intent: Option<String>,
}

impl PreservedHeadContext {
    fn has_critical_metadata(&self) -> bool {
        !self.skills.is_empty() || !self.undo_batches.is_empty()
    }

    fn format_attachment(&self, include_intent: bool) -> String {
        let mut out = String::new();
        let mut first = true;
        let mut push_sep = |buf: &mut String| {
            if !first {
                buf.push_str("\n\n");
            }
            first = false;
        };
        if include_intent && let Some(intent) = &self.user_intent {
            push_sep(&mut out);
            out.push_str("Original user request:\n");
            out.push_str(intent);
        }
        if !self.undo_batches.is_empty() {
            push_sep(&mut out);
            out.push_str("Active undoable edit batches (pass batchId to undo_edit to revert): ");
            for (idx, (id, desc)) in self.undo_batches.iter().enumerate() {
                if idx > 0 {
                    out.push_str("; ");
                }
                let _ = write!(out, "batchId={id} ({desc})");
            }
        }
        for (name, content) in &self.skills {
            push_sep(&mut out);
            if content.contains("<skill_content") || content.contains("<skill_resource") {
                out.push_str(content);
            } else if let Some((skill, path)) = name.split_once(':') {
                let _ = write!(
                    out,
                    "<skill_resource skill=\"{skill}\" path=\"{path}\">\n{content}\n</skill_resource>"
                );
            } else {
                let _ = write!(
                    out,
                    "<skill_content name=\"{name}\">\n{content}\n</skill_content>"
                );
            }
        }
        out
    }
}

#[derive(Debug, Clone)]
struct SkillCallMeta {
    name: String,
    path: Option<String>,
}

fn parse_skill_call_map(fn_name: &str, args: &Map<String, Value>) -> Option<SkillCallMeta> {
    match fn_name {
        "load_skill" => {
            let name = args.get("name")?.as_str()?.trim();
            (!name.is_empty()).then(|| SkillCallMeta {
                name: name.to_owned(),
                path: None,
            })
        }
        "read_skill_resource" => {
            let name = args
                .get("skill")
                .or_else(|| args.get("name"))?
                .as_str()?
                .trim();
            let path = args.get("path")?.as_str()?.trim();
            (!name.is_empty() && !path.is_empty()).then(|| SkillCallMeta {
                name: name.to_owned(),
                path: Some(path.to_owned()),
            })
        }
        _ => None,
    }
}

fn collect_stored_skill_call_meta(messages: &[StoredMessage]) -> BTreeMap<String, SkillCallMeta> {
    let mut map = BTreeMap::new();
    for msg in messages {
        if msg.role != "assistant" {
            continue;
        }
        if let Some(calls) = &msg.tool_calls {
            for call in calls {
                let fn_name = call.function.name.as_str();
                if matches!(fn_name, "load_skill" | "read_skill_resource")
                    && let Ok(Value::Object(args)) =
                        serde_json::from_str::<Value>(&call.function.arguments)
                    && let Some(meta) = parse_skill_call_map(fn_name, &args)
                {
                    map.insert(call.id.clone(), meta);
                }
            }
        }
        if let Some(replay_msg) = msg
            .metadata
            .as_ref()
            .and_then(|m| m.get("assistantReplay"))
            .and_then(|r| r.get("message"))
            && let Ok(assistant_msg) =
                rig::completion::message::AssistantMessage::deserialize(replay_msg)
        {
            for block in assistant_msg.content {
                if let AssistantContent::ToolCall(call) = block {
                    let fn_name = call.function.name.as_str();
                    if matches!(fn_name, "load_skill" | "read_skill_resource")
                        && let Some(meta) = parse_skill_call_map(fn_name, &call.function.arguments)
                    {
                        map.entry(call.id.wire().into_owned()).or_insert(meta);
                    }
                }
            }
        }
    }
    map
}

fn collect_rig_skill_call_meta(messages: &[Arc<Message>]) -> BTreeMap<String, SkillCallMeta> {
    let mut map = BTreeMap::new();
    for msg in messages {
        if let Message::Assistant(assistant) = msg.as_ref() {
            for block in &assistant.content {
                if let AssistantContent::ToolCall(call) = block {
                    let fn_name = call.function.name.as_str();
                    if matches!(fn_name, "load_skill" | "read_skill_resource")
                        && let Some(meta) = parse_skill_call_map(fn_name, &call.function.arguments)
                    {
                        map.insert(call.id.wire().into_owned(), meta);
                    }
                }
            }
        }
    }
    map
}

fn extract_preserved_stored(
    head: &[StoredMessage],
    tail: &[StoredMessage],
) -> PreservedHeadContext {
    let mut skills_map = BTreeMap::<String, String>::new();
    let mut batches = BTreeMap::<i64, String>::new();
    let mut undone = BTreeSet::<i64>::new();
    let mut user_intent = None;
    let mut call_meta = collect_stored_skill_call_meta(head);
    call_meta.extend(collect_stored_skill_call_meta(tail));

    for msg in head {
        let text = message_text_cow(msg);
        if msg.role == "user"
            && user_intent.is_none()
            && !text.trim().is_empty()
            && !text.starts_with(COMPACTION_SUMMARY_HEADING)
        {
            user_intent = Some(truncate_chars(&text, 400));
        }
        collect_skill_blocks_from_text(&text, &mut skills_map);
        if msg.role == "tool" {
            let meta = msg
                .tool_call_id
                .as_deref()
                .and_then(|cid| call_meta.get(cid));
            collect_tool_preservation(
                msg.name.as_deref(),
                msg.tool_call_id.as_deref(),
                meta,
                &text,
                &mut skills_map,
                &mut batches,
                &mut undone,
            );
        }
    }
    // Check if any batch in head was already undone in tail, or skill already reloaded in tail.
    for msg in tail {
        if msg.role == "tool" {
            let text = message_text_cow(msg);
            let mut tail_skills = BTreeMap::new();
            let mut tail_batches = BTreeMap::new();
            let meta = msg
                .tool_call_id
                .as_deref()
                .and_then(|cid| call_meta.get(cid));
            collect_tool_preservation(
                msg.name.as_deref(),
                msg.tool_call_id.as_deref(),
                meta,
                &text,
                &mut tail_skills,
                &mut tail_batches,
                &mut undone,
            );
            for reloaded in tail_skills.keys() {
                skills_map.remove(reloaded);
            }
        }
    }
    for id in &undone {
        batches.remove(id);
    }
    let undo_batches: Vec<(i64, String)> = batches
        .into_iter()
        .rev()
        .take(MAX_RECENT_UNDO_BATCHES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    PreservedHeadContext {
        skills: skills_map.into_iter().collect(),
        undo_batches,
        user_intent,
    }
}

fn collect_head_preservation_for_msg(
    msg: &Message,
    call_meta: &BTreeMap<String, SkillCallMeta>,
    skills_map: &mut BTreeMap<String, String>,
    batches: &mut BTreeMap<i64, String>,
    undone: &mut BTreeSet<i64>,
    user_intent: &mut Option<String>,
) -> bool {
    let mut touched = false;
    match msg {
        Message::User { content } => {
            for part in content {
                match part {
                    UserContent::Text(text) => {
                        if user_intent.is_none()
                            && !text.text.trim().is_empty()
                            && !text.text.starts_with(COMPACTION_SUMMARY_HEADING)
                        {
                            *user_intent = Some(truncate_chars(&text.text, 400));
                            touched = true;
                        }
                        if text.text.contains("<skill_content")
                            || text.text.contains("<skill_resource")
                        {
                            collect_skill_blocks_from_text(&text.text, skills_map);
                            touched = true;
                        }
                    }
                    UserContent::ToolResult(result) => {
                        let rendered = tool_result_text_cow(&result.content);
                        if rendered.contains("<skill_content")
                            || rendered.contains("<skill_resource")
                        {
                            collect_skill_blocks_from_text(rendered.as_ref(), skills_map);
                            touched = true;
                        }
                        let name = result.name.as_str();
                        if matches!(
                            name,
                            "load_skill"
                                | "read_skill_resource"
                                | tool_name::UPDATE_TAGS
                                | tool_name::SET_COVER
                                | tool_name::UNDO_EDIT
                        ) {
                            let cid = result.call.wire();
                            let meta = call_meta.get(cid.as_ref());
                            collect_tool_preservation(
                                Some(name),
                                Some(cid.as_ref()),
                                meta,
                                rendered.as_ref(),
                                skills_map,
                                batches,
                                undone,
                            );
                            touched = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        Message::System { content } => {
            if content.contains("<skill_content") || content.contains("<skill_resource") {
                collect_skill_blocks_from_text(content, skills_map);
                touched = true;
            }
        }
        Message::Assistant(assistant) => {
            let mut text_blocks = assistant.content.iter().filter_map(|b| match b {
                AssistantContent::Text(t) => Some(t.text.as_str()),
                _ => None,
            });
            if let Some(first) = text_blocks.next() {
                if let Some(second) = text_blocks.next() {
                    let mut combined = String::with_capacity(first.len() + second.len() + 1);
                    combined.push_str(first);
                    combined.push('\n');
                    combined.push_str(second);
                    for rest in text_blocks {
                        combined.push('\n');
                        combined.push_str(rest);
                    }
                    if combined.contains("<skill_content") || combined.contains("<skill_resource") {
                        collect_skill_blocks_from_text(&combined, skills_map);
                        touched = true;
                    }
                } else if first.contains("<skill_content") || first.contains("<skill_resource") {
                    collect_skill_blocks_from_text(first, skills_map);
                    touched = true;
                }
            }
        }
    }
    touched
}

struct RigTailIndex {
    last_user_text_idx: Option<usize>,
    last_skill_idx: BTreeMap<String, usize>,
    all_undone: BTreeSet<i64>,
}

fn scan_rig_tail_index(
    history: &[Arc<Message>],
    call_meta: &BTreeMap<String, SkillCallMeta>,
) -> RigTailIndex {
    let mut last_user_text_idx = None;
    let mut last_skill_idx = BTreeMap::new();
    let mut all_undone = BTreeSet::new();
    let mut tail_skills = BTreeMap::new();
    let mut tail_batches = BTreeMap::new();

    for (idx, msg) in history.iter().enumerate() {
        if let Message::User { content } = msg.as_ref() {
            if content
                .iter()
                .any(|part| matches!(part, UserContent::Text(_)))
            {
                last_user_text_idx = Some(idx);
            }
            for part in content {
                if let UserContent::ToolResult(result) = part {
                    let name = result.name.as_str();
                    if matches!(
                        name,
                        "load_skill" | "read_skill_resource" | tool_name::UNDO_EDIT
                    ) {
                        let rendered = tool_result_text_cow(&result.content);
                        tail_skills.clear();
                        tail_batches.clear();
                        let cid = result.call.wire();
                        let meta = call_meta.get(cid.as_ref());
                        collect_tool_preservation(
                            Some(name),
                            Some(cid.as_ref()),
                            meta,
                            rendered.as_ref(),
                            &mut tail_skills,
                            &mut tail_batches,
                            &mut all_undone,
                        );
                        for reloaded in tail_skills.keys() {
                            last_skill_idx.insert(reloaded.clone(), idx);
                        }
                    }
                }
            }
        }
    }

    RigTailIndex {
        last_user_text_idx,
        last_skill_idx,
        all_undone,
    }
}

fn extract_preserved_rig(head: &[Arc<Message>], tail: &[Arc<Message>]) -> PreservedHeadContext {
    let mut skills_map = BTreeMap::<String, String>::new();
    let mut batches = BTreeMap::<i64, String>::new();
    let mut undone = BTreeSet::<i64>::new();
    let mut user_intent = None;
    let mut call_meta = collect_rig_skill_call_meta(head);
    call_meta.extend(collect_rig_skill_call_meta(tail));

    for msg in head {
        collect_head_preservation_for_msg(
            msg.as_ref(),
            &call_meta,
            &mut skills_map,
            &mut batches,
            &mut undone,
            &mut user_intent,
        );
    }
    for msg in tail {
        if let Message::User { content } = msg.as_ref() {
            for part in content {
                if let UserContent::ToolResult(result) = part {
                    let rendered = tool_result_text_cow(&result.content);
                    let mut tail_skills = BTreeMap::new();
                    let mut tail_batches = BTreeMap::new();
                    let cid = result.call.wire();
                    let meta = call_meta.get(cid.as_ref());
                    collect_tool_preservation(
                        Some(result.name.as_str()),
                        Some(cid.as_ref()),
                        meta,
                        rendered.as_ref(),
                        &mut tail_skills,
                        &mut tail_batches,
                        &mut undone,
                    );
                    for reloaded in tail_skills.keys() {
                        skills_map.remove(reloaded);
                    }
                }
            }
        }
    }
    for id in &undone {
        batches.remove(id);
    }
    let undo_batches: Vec<(i64, String)> = batches
        .into_iter()
        .rev()
        .take(MAX_RECENT_UNDO_BATCHES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    PreservedHeadContext {
        skills: skills_map.into_iter().collect(),
        undo_batches,
        user_intent,
    }
}

fn collect_skill_blocks_from_text(text: &str, skills: &mut BTreeMap<String, String>) {
    let mut rest = text;
    while let Some(start) = rest.find("<skill_content") {
        let slice = &rest[start..];
        let Some(end_rel) = slice.find("</skill_content>") else {
            break;
        };
        let full_end = end_rel + "</skill_content>".len();
        let block = &slice[..full_end];
        let name = extract_xml_attr(block, "name")
            .unwrap_or_else(|| format!("skill-{}", skills.len() + 1));
        skills.insert(name, truncate_chars(block, MAX_PRESERVED_SKILL_CHARS));
        rest = &slice[full_end..];
    }
    let mut res_rest = text;
    while let Some(start) = res_rest.find("<skill_resource") {
        let slice = &res_rest[start..];
        let Some(end_rel) = slice.find("</skill_resource>") else {
            break;
        };
        let full_end = end_rel + "</skill_resource>".len();
        let block = &slice[..full_end];
        let skill = extract_xml_attr(block, "skill").unwrap_or_else(|| "skill".to_owned());
        let path = extract_xml_attr(block, "path")
            .unwrap_or_else(|| format!("resource-{}", skills.len() + 1));
        skills.insert(
            format!("{skill}:{path}"),
            truncate_chars(block, MAX_PRESERVED_SKILL_CHARS),
        );
        res_rest = &slice[full_end..];
    }
}

fn extract_xml_attr(tag_prefix: &str, attr: &str) -> Option<String> {
    let header_end = tag_prefix.find('>')?;
    let header = &tag_prefix[..header_end];
    let mut search_from = 0;
    while let Some(pos) = header[search_from..].find(attr) {
        let abs = search_from + pos;
        let rest = &header[abs + attr.len()..];
        if let Some(after_eq) = rest.strip_prefix("=\"") {
            let boundary_ok = abs == 0 || header.as_bytes()[abs - 1].is_ascii_whitespace();
            if boundary_ok {
                let end = after_eq.find('"')?;
                return Some(after_eq[..end].to_owned());
            }
        }
        search_from = abs + attr.len();
    }
    None
}

fn collect_tool_preservation(
    tool_name: Option<&str>,
    call_id: Option<&str>,
    call_meta: Option<&SkillCallMeta>,
    text: &str,
    skills: &mut BTreeMap<String, String>,
    batches: &mut BTreeMap<i64, String>,
    undone: &mut BTreeSet<i64>,
) {
    match tool_name {
        Some("load_skill") => {
            if let Ok(parsed) = serde_json::from_str::<Value>(text)
                && parsed.is_object()
            {
                let name = parsed
                    .get("skill")
                    .and_then(Value::as_str)
                    .or_else(|| call_meta.map(|m| m.name.as_str()))
                    .unwrap_or("skill");
                let content = parsed.get("content").and_then(Value::as_str).unwrap_or("");
                if !content.trim().is_empty()
                    && !content.contains("already loaded earlier in this conversation")
                {
                    skills.insert(
                        name.to_owned(),
                        truncate_chars(content.trim(), MAX_PRESERVED_SKILL_CHARS),
                    );
                }
            } else {
                let trimmed = text.trim();
                if !trimmed.is_empty()
                    && trimmed != TOOL_STUB
                    && !trimmed.contains("<skill_content")
                    && !trimmed.contains("already loaded earlier in this conversation")
                {
                    let name = call_meta
                        .map(|m| m.name.clone())
                        .or_else(|| call_id.map(|cid| format!("skill-{cid}")))
                        .unwrap_or_else(|| "skill".to_owned());
                    skills.insert(name, truncate_chars(trimmed, MAX_PRESERVED_SKILL_CHARS));
                }
            }
        }
        Some("read_skill_resource") => {
            if let Ok(parsed) = serde_json::from_str::<Value>(text)
                && parsed.is_object()
            {
                let encoding = parsed
                    .get("encoding")
                    .and_then(Value::as_str)
                    .unwrap_or("utf8");
                let path = parsed
                    .get("path")
                    .and_then(Value::as_str)
                    .or_else(|| call_meta.and_then(|m| m.path.as_deref()))
                    .unwrap_or("");
                if encoding == "base64" || path.starts_with("assets/") {
                    return;
                }
                let skill = parsed
                    .get("skill")
                    .and_then(Value::as_str)
                    .or_else(|| call_meta.map(|m| m.name.as_str()))
                    .unwrap_or("skill");
                let content = parsed.get("content").and_then(Value::as_str).unwrap_or("");
                if !content.trim().is_empty() {
                    let key = if path.is_empty() {
                        format!("{skill}:resource")
                    } else {
                        format!("{skill}:{path}")
                    };
                    skills.insert(
                        key,
                        truncate_chars(content.trim(), MAX_PRESERVED_SKILL_CHARS),
                    );
                }
            } else {
                let trimmed = text.trim();
                if trimmed.is_empty()
                    || trimmed == TOOL_STUB
                    || trimmed.contains("<skill_resource")
                    || looks_like_base64_blob(trimmed)
                    || call_meta
                        .and_then(|m| m.path.as_deref())
                        .is_some_and(|p| p.starts_with("assets/"))
                {
                    return;
                }
                let key = match call_meta {
                    Some(SkillCallMeta {
                        name,
                        path: Some(p),
                    }) => format!("{name}:{p}"),
                    Some(SkillCallMeta { name, path: None }) => format!("{name}:resource"),
                    None => call_id
                        .map_or_else(|| "skill:resource".to_owned(), |cid| format!("skill:{cid}")),
                };
                skills.insert(key, truncate_chars(trimmed, MAX_PRESERVED_SKILL_CHARS));
            }
        }
        Some(tool_name::UPDATE_TAGS | tool_name::SET_COVER) => {
            let name = tool_name.unwrap_or("edit");
            if let Ok(parsed) = serde_json::from_str::<Value>(text)
                && let Some(batch_id) = parsed.get("batchId").and_then(Value::as_i64)
            {
                let count = parsed
                    .get("updatedTrackIds")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                batches.insert(batch_id, format!("{name}, {count} tracks"));
            } else if let Some(batch_id) = parse_batch_id_from_receipt_stub(text) {
                batches.insert(batch_id, name.to_owned());
            }
        }
        Some(tool_name::UNDO_EDIT) => {
            if let Ok(parsed) = serde_json::from_str::<Value>(text)
                && let Some(batch_id) = parsed.get("batchId").and_then(Value::as_i64)
            {
                undone.insert(batch_id);
            } else if let Some(batch_id) = parse_batch_id_from_receipt_stub(text) {
                undone.insert(batch_id);
            }
        }
        _ => {}
    }
}

fn parse_batch_id_from_receipt_stub(text: &str) -> Option<i64> {
    let pos = text.find("batchId=")? + "batchId=".len();
    let rest = &text[pos..];
    let end = rest
        .as_bytes()
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse::<i64>().ok()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    match crate::output_cap::clip_chars(text, max_chars) {
        None => text.to_owned(),
        Some(clipped) => format!("{clipped}…"),
    }
}

async fn summarize_stored(
    messages: &[StoredMessage],
    keep_recent_tokens: i64,
    summarizer: &Summarizer,
) -> ServiceResult<Option<Vec<StoredMessage>>> {
    let system = messages
        .iter()
        .take_while(|message| message.role == "system")
        .count();
    let (prefix, messages) = messages.split_at(system);
    let groups = group_stored(messages);
    let group_costs: Vec<i64> = groups
        .iter()
        .map(|group| {
            messages[group.clone()]
                .iter()
                .map(estimate_message_tokens_cjk)
                .sum()
        })
        .collect();
    let cut = head_cut_indexed(&groups, &group_costs, keep_recent_tokens, 0);
    if cut == 0 {
        return Ok(None);
    }
    let head_end = groups[cut].start;
    let preserved = extract_preserved_stored(&messages[..head_end], &messages[head_end..]);
    let summary = summarize_text(
        &messages[..head_end]
            .iter()
            .map(render_stored)
            .collect::<Vec<_>>()
            .join("\n"),
        summarizer,
    )
    .await?;
    let body = if preserved.has_critical_metadata() {
        format!(
            "{COMPACTION_SUMMARY_PREFIX}{summary}\n\n{}",
            preserved.format_attachment(false)
        )
    } else {
        format!("{COMPACTION_SUMMARY_PREFIX}{summary}")
    };
    let mut next = prefix.to_vec();
    next.push(summary_message_with_body(body));
    next.extend(messages[head_end..].iter().cloned());
    Ok(Some(next))
}

fn evict_stored(
    messages: &[StoredMessage],
    keep_recent_tokens: i64,
    max_tokens: i64,
) -> Option<Vec<StoredMessage>> {
    let system = messages
        .iter()
        .take_while(|message| message.role == "system")
        .count();
    let (prefix, messages) = messages.split_at(system);
    let groups = group_stored(messages);
    let group_costs: Vec<i64> = groups
        .iter()
        .map(|group| {
            messages[group.clone()]
                .iter()
                .map(estimate_message_tokens_cjk)
                .sum()
        })
        .collect();
    let cut = head_cut_indexed(&groups, &group_costs, keep_recent_tokens, 0);
    if cut == 0 {
        return None;
    }
    let head_end = groups[cut].start;
    let tail = &messages[head_end..];
    let preserved = extract_preserved_stored(&messages[..head_end], tail);
    let tail_has_user = tail.iter().any(|m| m.role == "user");
    let mut next: Vec<StoredMessage> = prefix.to_vec();
    if preserved.has_critical_metadata() || (!tail_has_user && preserved.user_intent.is_some()) {
        let attachment = preserved.format_attachment(true);
        if !attachment.is_empty() {
            let candidate =
                summary_message_with_body(format!("{COMPACTION_SUMMARY_PREFIX}{attachment}"));
            let base_tokens: i64 = next
                .iter()
                .chain(tail.iter())
                .map(estimate_message_tokens_cjk)
                .sum();
            if preserved.has_critical_metadata()
                || base_tokens + estimate_message_tokens_cjk(&candidate) <= max_tokens
            {
                next.push(candidate);
            }
        }
    }
    next.extend(tail.iter().cloned());
    Some(next)
}

fn render_stored(message: &StoredMessage) -> String {
    let text = message_text_cow(message);
    if message.role == "tool"
        && let Some(digest) = summarize_bulky_library_json(message.name.as_deref(), &text)
    {
        return format!(
            "tool({}): {digest}",
            message.name.as_deref().unwrap_or("tool")
        );
    }
    format!("{}: {text}", message.role)
}

fn summary_message_with_body(body: String) -> StoredMessage {
    StoredMessage {
        role: "user".to_owned(),
        content: Value::String(body),
        id: Some(Uuid::new_v4().to_string()),
        name: None,
        tool_call_id: None,
        tool_calls: None,
        thinking: None,
        block_order: None,
        error: None,
        mid_conversation_change: None,
        metadata: None,
        structured_output: None,
        created_at: Some(rv_core::now_iso()),
    }
}

async fn summarize_text(source: &str, summarizer: &Summarizer) -> ServiceResult<String> {
    let agent = build_agent(
        &summarizer.provider,
        &summarizer.api_key,
        &summarizer.model,
        None,
        "Summarize the conversation faithfully and briefly. Preserve user intent, chosen conventions, track IDs in scope, and any edit batchId numbers.",
        Vec::new(),
        None,
    )?;
    let summary = agent
        .prompt(format!("Summarize the earlier turns:\n{source}"))
        .max_turns(1)
        .await
        .map_err(crate::agent::classify_prompt_error)?
        .output();
    if summary.trim().is_empty() {
        return Err(ServiceError::new(
            rv_core::RpcErrorCode::ProviderError,
            "Compaction summarizer returned an empty summary",
        ));
    }
    Ok(summary)
}

fn head_cut_indexed(
    groups: &[std::ops::Range<usize>],
    group_costs: &[i64],
    keep_recent_tokens: i64,
    pinned_tail: usize,
) -> usize {
    if groups.is_empty() {
        return 0;
    }
    let floor_tail = pinned_tail.max(1).min(groups.len());
    let mut kept = 0_i64;
    let mut cut = groups.len();
    while cut > 0 {
        let tail_if_included = groups.len() - (cut - 1);
        if tail_if_included < floor_tail {
            break;
        }
        let size = group_costs[cut - 1];
        if kept > 0 && kept + size > keep_recent_tokens {
            break;
        }
        kept += size;
        cut -= 1;
        if groups.len() - cut <= floor_tail && size > keep_recent_tokens && kept == size {
            break;
        }
    }
    while cut > 0 && groups.len() - cut < floor_tail {
        cut -= 1;
    }
    cut.min(groups.len().saturating_sub(floor_tail))
}

pub(crate) fn rig_total(preamble: &str, history: &[Arc<Message>], prompt: &Message) -> i64 {
    (4 + estimate_text_tokens_cjk(preamble))
        + history
            .iter()
            .map(|message| estimate_rig_message(message))
            .sum::<i64>()
        + estimate_rig_message(prompt)
}

fn estimate_rig_message(message: &Message) -> i64 {
    match message {
        Message::System { content } => 4 + estimate_text_tokens_cjk(content),
        Message::User { content } => {
            let mut tokens = 4;
            for part in content {
                tokens += match part {
                    UserContent::Text(text) => estimate_text_tokens_cjk(&text.text),
                    UserContent::ToolResult(result) => estimate_tool_result(result),
                    UserContent::Image(_)
                    | UserContent::Audio(_)
                    | UserContent::Video(_)
                    | UserContent::Document(_) => 256,
                };
            }
            tokens
        }
        Message::Assistant(message) => {
            let mut tokens = 4;
            for block in &message.content {
                tokens += match block {
                    AssistantContent::Text(text) => estimate_text_tokens_cjk(&text.text),
                    AssistantContent::Reasoning(reasoning) => {
                        estimate_text_tokens_cjk(&reasoning.text)
                    }
                    AssistantContent::ToolCall(call) => {
                        8 + estimate_text_tokens_cjk(call.function.name.as_str())
                            + estimate_json_object_tokens(&call.function.arguments)
                    }
                    AssistantContent::Image(_) | AssistantContent::Opaque(_) | _ => 256,
                };
            }
            tokens
        }
    }
}

fn estimate_tool_result(result: &ToolResult) -> i64 {
    let mut tokens = 8 + estimate_text_tokens_cjk(result.name.as_str());
    for item in &result.content {
        tokens += match item {
            ToolResultContent::Text(text) => estimate_text_tokens_cjk(&text.text),
            ToolResultContent::Json { value } => estimate_json_tokens(value),
            ToolResultContent::Image(_) => 256,
        };
    }
    tokens
}

fn tool_result_text_cow(items: &[ToolResultContent]) -> Cow<'_, str> {
    match items {
        [] => Cow::Borrowed(""),
        [ToolResultContent::Text(text)] => Cow::Borrowed(text.text.as_str()),
        [ToolResultContent::Image(_)] => Cow::Borrowed("image"),
        [ToolResultContent::Json { value }] => Cow::Owned(value.to_string()),
        many => {
            let mut out = String::new();
            for (idx, item) in many.iter().enumerate() {
                if idx > 0 {
                    out.push('\n');
                }
                match item {
                    ToolResultContent::Text(text) => out.push_str(&text.text),
                    ToolResultContent::Json { value } => {
                        let _ = write!(out, "{value}");
                    }
                    ToolResultContent::Image(_) => out.push_str("image"),
                }
            }
            Cow::Owned(out)
        }
    }
}

fn group_rig(messages: &[Arc<Message>]) -> Vec<std::ops::Range<usize>> {
    let mut groups = Vec::new();
    let mut index = 0;
    while index < messages.len() {
        if assistant_has_calls(&messages[index]) {
            let start = index;
            index += 1;
            while index < messages.len() && is_tool_result_turn(&messages[index]) {
                index += 1;
            }
            groups.push(start..index);
        } else {
            let start = index;
            index += 1;
            groups.push(start..index);
        }
    }
    groups
}

fn assistant_has_calls(message: &Message) -> bool {
    match message {
        Message::Assistant(message) => message
            .content
            .iter()
            .any(|block| matches!(block, AssistantContent::ToolCall(_))),
        _ => false,
    }
}

fn is_tool_result_turn(message: &Message) -> bool {
    match message {
        Message::User { content } => {
            !content.is_empty()
                && content
                    .iter()
                    .all(|part| matches!(part, UserContent::ToolResult(_)))
        }
        _ => false,
    }
}

fn pinned_tail(
    groups: &[std::ops::Range<usize>],
    history: &[Arc<Message>],
    prompt: &Message,
) -> usize {
    if !is_tool_result_turn(prompt) {
        return 0;
    }
    let Some(last) = groups.last() else {
        return 0;
    };
    usize::from(assistant_has_calls(&history[last.start]))
}

fn clear_rig_tool_results(
    history: &[Arc<Message>],
    prompt: &Message,
    keep: usize,
) -> Option<Vec<Arc<Message>>> {
    let mut locs = Vec::new();
    for (index, message) in history.iter().enumerate() {
        if let Message::User { content } = message.as_ref() {
            for (part, item) in content.iter().enumerate() {
                if let UserContent::ToolResult(result) = item {
                    let rendered = tool_result_text_cow(&result.content);
                    if !is_protected_skill_tool(Some(result.name.as_str()), rendered.as_ref()) {
                        locs.push((index, part));
                    }
                }
            }
        }
    }
    let prompt_results = match prompt {
        Message::User { content } => content
            .iter()
            .filter(|part| match part {
                UserContent::ToolResult(result) => !is_protected_skill_tool(
                    Some(result.name.as_str()),
                    tool_result_text_cow(&result.content).as_ref(),
                ),
                _ => false,
            })
            .count(),
        _ => 0,
    };
    let total = locs.len() + prompt_results;
    if total <= keep {
        return None;
    }
    let clear_count = total - keep;
    let clear_in_history = clear_count.min(locs.len());
    if clear_in_history == 0 {
        return None;
    }
    let mut next = history.to_vec();
    let mut changed = false;
    for (index, part) in locs.into_iter().take(clear_in_history) {
        let Some(updated) = stub_rig_message(&next[index], part) else {
            continue;
        };
        changed = true;
        next[index] = Arc::new(updated);
    }
    changed.then_some(next)
}

fn compact_bulky_rig_tool_results(
    history: &[Arc<Message>],
    keep_full: usize,
) -> Option<Vec<Arc<Message>>> {
    let mut locs = Vec::new();
    for (index, message) in history.iter().enumerate() {
        if let Message::User { content } = message.as_ref() {
            for (part, item) in content.iter().enumerate() {
                if let UserContent::ToolResult(result) = item {
                    let rendered = tool_result_text_cow(&result.content);
                    if !is_protected_skill_tool(Some(result.name.as_str()), rendered.as_ref()) {
                        locs.push((index, part));
                    }
                }
            }
        }
    }
    if locs.len() <= keep_full {
        return None;
    }
    let eligible_len = locs.len() - keep_full;
    let mut next = history.to_vec();
    let mut changed = false;
    for (index, part) in locs.into_iter().take(eligible_len) {
        let Message::User { content } = next[index].as_ref() else {
            continue;
        };
        let UserContent::ToolResult(result) = &content[part] else {
            continue;
        };
        let rendered = tool_result_text_cow(&result.content);
        let Some(digest) =
            summarize_bulky_library_json(Some(result.name.as_str()), rendered.as_ref())
        else {
            continue;
        };
        if digest.len() >= rendered.len() {
            continue;
        }
        let mut updated_content = content.clone();
        updated_content[part] = UserContent::ToolResult(ToolResult {
            call: result.call.clone(),
            name: result.name.clone(),
            content: vec![ToolResultContent::text(digest)],
            is_error: result.is_error,
        });
        next[index] = Arc::new(Message::User {
            content: updated_content,
        });
        changed = true;
    }
    changed.then_some(next)
}

fn stub_rig_message(message: &Message, part: usize) -> Option<Message> {
    let Message::User { content } = message else {
        return None;
    };
    let UserContent::ToolResult(result) = content.get(part)? else {
        return None;
    };
    let replacement = {
        let rendered = tool_result_text_cow(&result.content);
        let next_text = compact_edit_batch_receipt(Some(result.name.as_str()), rendered.as_ref())
            .unwrap_or_else(|| TOOL_STUB.to_owned());
        if rendered.as_ref() == next_text {
            return None;
        }
        next_text
    };
    let mut content = content.clone();
    let UserContent::ToolResult(result) = &content[part] else {
        return None;
    };
    content[part] = UserContent::ToolResult(ToolResult {
        call: result.call.clone(),
        name: result.name.clone(),
        content: vec![ToolResultContent::text(replacement)],
        is_error: result.is_error,
    });
    Some(Message::User { content })
}

async fn summarize_rig(
    history: &[Arc<Message>],
    prompt: &Message,
    keep_recent_tokens: i64,
    summarizer: &Summarizer,
) -> Option<Vec<Arc<Message>>> {
    let system = history
        .iter()
        .take_while(|message| matches!(message.as_ref(), Message::System { .. }))
        .count();
    let (system, history) = history.split_at(system);
    let groups = group_rig(history);
    let pinned = pinned_tail(&groups, history, prompt);
    let group_costs: Vec<i64> = groups
        .iter()
        .map(|group| {
            history[group.clone()]
                .iter()
                .map(|message| estimate_rig_message(message))
                .sum()
        })
        .collect();
    let cut = head_cut_indexed(&groups, &group_costs, keep_recent_tokens, pinned);
    if cut == 0 {
        return None;
    }
    let head_end = groups[cut].start;
    let preserved = extract_preserved_rig(&history[..head_end], &history[head_end..]);
    let source = history[..head_end]
        .iter()
        .map(|message| render_rig(message))
        .collect::<Vec<_>>()
        .join("\n");
    let summary = summarize_text(&source, summarizer).await.ok()?;
    let body = if preserved.has_critical_metadata() {
        format!(
            "{COMPACTION_SUMMARY_PREFIX}{summary}\n\n{}",
            preserved.format_attachment(false)
        )
    } else {
        format!("{COMPACTION_SUMMARY_PREFIX}{summary}")
    };
    let mut next = system.to_vec();
    next.push(Arc::new(Message::user(body)));
    next.extend(history[head_end..].iter().cloned());
    Some(next)
}

fn evict_rig(
    preamble: &str,
    history: &[Arc<Message>],
    prompt: &Message,
    budget: i64,
) -> Option<Vec<Arc<Message>>> {
    let system_count = history
        .iter()
        .take_while(|message| matches!(message.as_ref(), Message::System { .. }))
        .count();
    let (system, history) = history.split_at(system_count);
    let groups = group_rig(history);
    let pinned = pinned_tail(&groups, history, prompt);
    let max_drop = groups.len().saturating_sub(pinned);
    if max_drop == 0 {
        return None;
    }

    // Precompute message token costs once so eviction runs in O(G) instead of O(G^2 * M).
    let fixed_cost = (4 + estimate_text_tokens_cjk(preamble))
        + system
            .iter()
            .map(|msg| estimate_rig_message(msg))
            .sum::<i64>()
        + estimate_rig_message(prompt);
    let msg_costs: Vec<i64> = history
        .iter()
        .map(|msg| estimate_rig_message(msg))
        .collect();
    let total_history_cost: i64 = msg_costs.iter().sum();
    let mut dropped_cost = 0_i64;
    let mut prev_start = 0_usize;

    // Precompute skill-call metadata, tail reload/undo indices, and last user message once in O(M)
    // so every candidate eviction point evaluates in O(1) incremental work instead of O(G * M).
    let call_meta = collect_rig_skill_call_meta(history);
    let tail_index = scan_rig_tail_index(history, &call_meta);
    let prompt_is_user_text = matches!(
        prompt,
        Message::User { content } if content.iter().any(|p| matches!(p, UserContent::Text(_)))
    );

    let mut head_skills = BTreeMap::<String, String>::new();
    let mut head_batches = BTreeMap::<i64, String>::new();
    let mut head_undone = BTreeSet::<i64>::new();
    let mut head_user_intent = None;
    let mut prev_tail_has_user = true;
    let mut cached_has_critical = false;
    let mut cached_candidate: Option<Arc<Message>> = None;
    let mut cached_candidate_cost = 0_i64;

    for drop in 1..=max_drop {
        let start = groups
            .get(drop)
            .map(|group| group.start)
            .unwrap_or(history.len());
        dropped_cost += msg_costs[prev_start..start].iter().sum::<i64>();

        let mut need_rebuild = drop == 1;
        for msg in &history[prev_start..start] {
            if collect_head_preservation_for_msg(
                msg.as_ref(),
                &call_meta,
                &mut head_skills,
                &mut head_batches,
                &mut head_undone,
                &mut head_user_intent,
            ) {
                need_rebuild = true;
            }
        }
        if !need_rebuild
            && head_skills.keys().any(|k| {
                tail_index
                    .last_skill_idx
                    .get(k)
                    .is_some_and(|&idx| idx >= prev_start && idx < start)
            })
        {
            need_rebuild = true;
        }
        prev_start = start;

        let remaining_total = fixed_cost + (total_history_cost - dropped_cost);
        let tail = &history[start..];
        let tail_has_user = prompt_is_user_text
            || tail_index
                .last_user_text_idx
                .is_some_and(|idx| idx >= start);
        if tail_has_user != prev_tail_has_user {
            need_rebuild = true;
            prev_tail_has_user = tail_has_user;
        }

        if need_rebuild {
            let undo_batches: Vec<(i64, String)> = head_batches
                .iter()
                .filter(|(id, _)| !tail_index.all_undone.contains(id))
                .rev()
                .take(MAX_RECENT_UNDO_BATCHES)
                .map(|(id, desc)| (*id, desc.clone()))
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let preserved = PreservedHeadContext {
                skills: head_skills
                    .iter()
                    .filter(|(k, _)| {
                        !tail_index
                            .last_skill_idx
                            .get(*k)
                            .is_some_and(|&idx| idx >= start)
                    })
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                undo_batches,
                user_intent: head_user_intent.clone(),
            };
            cached_has_critical = preserved.has_critical_metadata();
            cached_candidate =
                if cached_has_critical || (!tail_has_user && preserved.user_intent.is_some()) {
                    let attachment = preserved.format_attachment(true);
                    (!attachment.is_empty()).then(|| {
                        Arc::new(Message::user(format!(
                            "{COMPACTION_SUMMARY_PREFIX}{attachment}"
                        )))
                    })
                } else {
                    None
                };
            cached_candidate_cost = cached_candidate
                .as_ref()
                .map_or(0, |c| estimate_rig_message(c));
        }

        if remaining_total + cached_candidate_cost <= budget || drop == max_drop {
            let mut next = system.to_vec();
            if let Some(candidate) = cached_candidate
                && (cached_has_critical || remaining_total + cached_candidate_cost <= budget)
            {
                next.push(candidate);
            }
            next.extend(tail.iter().cloned());
            return Some(next);
        }
    }
    None
}

fn render_rig(message: &Message) -> String {
    match message {
        Message::System { content } => format!("system: {content}"),
        Message::User { content } => {
            let text = content
                .iter()
                .map(|part| match part {
                    UserContent::Text(text) => text.text.clone(),
                    UserContent::ToolResult(result) => {
                        let rendered = tool_result_text_cow(&result.content);
                        summarize_bulky_library_json(Some(result.name.as_str()), rendered.as_ref())
                            .unwrap_or_else(|| rendered.into_owned())
                    }
                    _ => String::new(),
                })
                .collect::<Vec<_>>()
                .join("\n");
            format!("user: {text}")
        }
        Message::Assistant(message) => format!("assistant: {}", message.text()),
    }
}

#[cfg(test)]
mod eviction_tests {
    use super::*;
    use rig::completion::message::{AssistantContent, AssistantMessage};
    use rig::message::{CallId, ToolName, ToolResult};
    use std::time::Instant;

    fn call_msg(cid: &str, name: &str, args: Value) -> Arc<Message> {
        Arc::new(Message::Assistant(AssistantMessage::new(vec![
            AssistantContent::tool_call(cid, ToolName::new(name).unwrap(), args),
        ])))
    }

    fn result_msg(cid: &str, name: &str, text: String) -> Arc<Message> {
        Arc::new(Message::tool_results(vec![ToolResult {
            call: CallId::from_wire(cid),
            name: ToolName::new(name).unwrap(),
            content: vec![ToolResultContent::text(text)],
            is_error: false,
        }]))
    }

    fn text_assistant(text: String) -> Arc<Message> {
        Arc::new(Message::Assistant(AssistantMessage::new(vec![
            AssistantContent::text(text),
        ])))
    }

    fn long_fixture_history(turns: usize) -> (Vec<Arc<Message>>, Message) {
        let mut history = Vec::with_capacity(turns * 4 + 4);
        history.push(Arc::new(Message::user(
            "Fix missing genres across my lossless albums.",
        )));
        history.push(call_msg(
            "call_skill_1",
            "load_skill",
            json!({"name": "tag-clean"}),
        ));
        history.push(result_msg(
            "call_skill_1",
            "load_skill",
            json!({
                "skill": "tag-clean",
                "content": "Normalize album tags carefully without deleting files."
            })
            .to_string(),
        ));

        let bulky = json!({
            "tracks": (0..10)
                .map(|j| json!({"id": j, "title": format!("Track {j} padding text for realistic compaction payload size"), "artist": "Artist Name"}))
                .collect::<Vec<_>>()
        })
        .to_string();

        for i in 0..turns {
            let cid = format!("call_turn_{i}");
            let tool_name = if i % 30 == 5 {
                "update_tags"
            } else if i == turns / 2 {
                "load_skill"
            } else {
                "search_tracks"
            };
            let args = if tool_name == "load_skill" {
                json!({"name": "tag-clean"})
            } else {
                json!({})
            };
            history.push(call_msg(&cid, tool_name, args));
            let payload = if i % 30 == 5 {
                json!({"batchId": (i + 1) as i64, "updatedTrackIds": [1, 2, 3]}).to_string()
            } else if i == turns / 2 {
                json!({"skill": "tag-clean", "content": "Reloaded tag-clean guidance."}).to_string()
            } else {
                bulky.clone()
            };
            history.push(result_msg(&cid, tool_name, payload));
            history.push(text_assistant(format!(
                "Processed batch turn {i}: reviewed track metadata and continuing cleanly."
            )));
            if i % 20 == 19 {
                history.push(Arc::new(Message::user(format!(
                    "Great, keep going with turn group {i}."
                ))));
            }
        }
        let prompt = Message::user("Finish summarizing the remaining tracks.");
        (history, prompt)
    }

    #[test]
    fn evict_rig_long_thread_benchmark() {
        let (history, prompt) = long_fixture_history(200);
        let total = rig_total("System prompt", &history, &prompt);
        let budget = total / 4;

        // Warm once then measure 10 runs to get a stable timing.
        let sample = evict_rig("System prompt", &history, &prompt, budget)
            .expect("long thread should evict over-budget history");
        assert!(sample.len() < history.len());

        let t0 = Instant::now();
        for _ in 0..10 {
            let evicted = evict_rig("System prompt", &history, &prompt, budget).unwrap();
            std::hint::black_box(evicted.len());
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!(
            "\n[MM-AI COMPACTION EVICT BENCHMARK]\n\
             evict_rig_10x_{}msgs_ms={elapsed_ms:.2} per_call_ms={:.3}",
            history.len(),
            elapsed_ms / 10.0
        );
    }

    fn evict_rig_reference(
        preamble: &str,
        history: &[Arc<Message>],
        prompt: &Message,
        budget: i64,
    ) -> Option<Vec<Arc<Message>>> {
        let system_count = history
            .iter()
            .take_while(|message| matches!(message.as_ref(), Message::System { .. }))
            .count();
        let (system, history) = history.split_at(system_count);
        let groups = group_rig(history);
        let pinned = pinned_tail(&groups, history, prompt);
        let max_drop = groups.len().saturating_sub(pinned);
        if max_drop == 0 {
            return None;
        }
        let fixed_cost = (4 + estimate_text_tokens_cjk(preamble))
            + system
                .iter()
                .map(|msg| estimate_rig_message(msg))
                .sum::<i64>()
            + estimate_rig_message(prompt);
        let msg_costs: Vec<i64> = history.iter().map(|m| estimate_rig_message(m)).collect();
        let total_history_cost: i64 = msg_costs.iter().sum();
        let mut dropped_cost = 0_i64;
        let mut prev_start = 0_usize;

        for drop in 1..=max_drop {
            let start = groups
                .get(drop)
                .map(|group| group.start)
                .unwrap_or(history.len());
            dropped_cost += msg_costs[prev_start..start].iter().sum::<i64>();
            prev_start = start;
            let remaining_total = fixed_cost + (total_history_cost - dropped_cost);
            let tail = &history[start..];
            let preserved = extract_preserved_rig(&history[..start], tail);
            let prompt_is_user_text = matches!(
                prompt,
                Message::User { content } if content.iter().any(|p| matches!(p, UserContent::Text(_)))
            );
            let tail_has_user = prompt_is_user_text
                || tail.iter().any(|m| {
                    matches!(
                        m.as_ref(),
                        Message::User { content } if content.iter().any(|p| matches!(p, UserContent::Text(_)))
                    )
                });
            let candidate = if preserved.has_critical_metadata()
                || (!tail_has_user && preserved.user_intent.is_some())
            {
                let attachment = preserved.format_attachment(true);
                (!attachment.is_empty()).then(|| {
                    Arc::new(Message::user(format!(
                        "Summary of earlier conversation:\n{attachment}"
                    )))
                })
            } else {
                None
            };
            let candidate_cost = candidate.as_ref().map_or(0, |c| estimate_rig_message(c));
            if remaining_total + candidate_cost <= budget || drop == max_drop {
                let mut next = system.to_vec();
                if let Some(candidate) = candidate
                    && (preserved.has_critical_metadata()
                        || remaining_total + candidate_cost <= budget)
                {
                    next.push(candidate);
                }
                next.extend(tail.iter().cloned());
                return Some(next);
            }
        }
        None
    }

    #[test]
    fn evict_rig_matches_reference_across_reloads_undos_and_user_intent() {
        let mut history = vec![
            Arc::new(Message::System {
                content: "Global <skill_content name=\"sys-skill\">system rule</skill_content>"
                    .into(),
            }),
            Arc::new(Message::user("Primary intent: clean classic jazz tags.")),
            call_msg("c1", "load_skill", json!({"name": "jazz"})),
            result_msg(
                "c1",
                "load_skill",
                json!({"skill": "jazz", "content": "Early jazz skill text."}).to_string(),
            ),
            text_assistant("Loaded jazz skill.".into()),
        ];
        // Add 15 edit batches with batch 103 undone later in tail and batch 104 undone in head.
        for b in 101..=115_i64 {
            let cid = format!("c_edit_{b}");
            history.push(call_msg(
                &cid,
                if b % 2 == 0 {
                    "set_cover"
                } else {
                    "update_tags"
                },
                json!({}),
            ));
            history.push(result_msg(
                &cid,
                if b % 2 == 0 {
                    "set_cover"
                } else {
                    "update_tags"
                },
                json!({"batchId": b, "updatedTrackIds": [b]}).to_string(),
            ));
            if b == 104 {
                history.push(call_msg("c_undo_104", "undo_edit", json!({})));
                history.push(result_msg(
                    "c_undo_104",
                    "undo_edit",
                    json!({"batchId": 104}).to_string(),
                ));
            }
        }
        // Later assistant/tool turns + reload of "jazz" + undo of 103 in middle + read_skill_resource.
        for k in 0..8 {
            let cid = format!("c_mid_{k}");
            history.push(call_msg(&cid, "search_tracks", json!({})));
            history.push(result_msg(
                &cid,
                "search_tracks",
                json!({"tracks": [1, 2, 3]}).to_string(),
            ));
            history.push(text_assistant(format!("Step {k}: detailed analysis.")));
        }
        history.push(Arc::new(Message::user("Secondary user follow-up.")));
        history.push(call_msg("c_undo_103", "undo_edit", json!({})));
        history.push(result_msg(
            "c_undo_103",
            "undo_edit",
            json!({"batchId": 103}).to_string(),
        ));
        history.push(call_msg("c2", "load_skill", json!({"name": "jazz"})));
        history.push(result_msg(
            "c2",
            "load_skill",
            json!({"skill": "jazz", "content": "Reloaded fresh jazz skill text."}).to_string(),
        ));

        let prompt_tool = Message::tool_results(vec![ToolResult {
            call: CallId::from_wire("c_last"),
            name: ToolName::new("get_tracks").unwrap(),
            content: vec![ToolResultContent::text("ok")],
            is_error: false,
        }]);
        let prompt_user = Message::user("Continue.");

        let full_cost = rig_total("sys", &history, &prompt_user);
        for prompt in [&prompt_user, &prompt_tool] {
            for frac in [2, 3, 4, 8, 16] {
                let budget = full_cost / frac;
                let expected = evict_rig_reference("sys", &history, prompt, budget);
                let actual = evict_rig("sys", &history, prompt, budget);
                assert_eq!(actual, expected, "mismatch at budget={budget} (1/{frac})");
            }
        }
    }
}
