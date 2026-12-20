//! Rebuilding chat messages from persisted agent rows, and context-size estimates.

use super::*;

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Rebuild chat rows from persisted TanStack messages.
///
/// Consecutive `assistant` and `tool` rows that sit between user turns become
/// one assistant bubble. A user row whose text starts with the compaction
/// prefix becomes a divider.
pub fn agent_message_rows_to_messages(
    rows: &[AgentMessageRow],
) -> (Vec<ChatMessage>, HashMap<String, ChatTurnUsage>) {
    let mut messages = Vec::new();
    let mut usage_map = HashMap::new();
    let mut index = 0;
    while index < rows.len() {
        let stored = parse_stored(&rows[index].message);
        let role = stored
            .as_ref()
            .map(|message| message.role.as_str())
            .unwrap_or(rows[index].role.as_str());
        if role == "user" || role == "system" {
            let text = stored.as_ref().map(message_text).unwrap_or_default();
            if let Some(summary) = text.strip_prefix(COMPACTION_PREFIX) {
                messages.push(ChatMessage::CompactionDivider {
                    id: format!("compact-{}", rows[index].id),
                    summary: summary.to_owned(),
                });
            } else if role == "user" {
                messages.push(ChatMessage::User {
                    id: stored
                        .as_ref()
                        .and_then(|message| message.id.clone())
                        .unwrap_or_else(|| format!("stored-user-{}", rows[index].id)),
                    content: text,
                });
            }
            index += 1;
            continue;
        }
        if role != "assistant" && role != "tool" {
            index += 1;
            continue;
        }
        let mut parts = Vec::new();
        let mut id = format!("assistant-{}", rows[index].id);
        let mut turn_usage = None;
        while index < rows.len() {
            let Some(stored) = parse_stored(&rows[index].message) else {
                index += 1;
                continue;
            };
            if stored.role == "user" || stored.role == "system" {
                break;
            }
            if stored.role == "assistant" {
                if let Some(message_id) = stored.id.clone() {
                    id = message_id;
                }
                push_assistant_parts(&mut parts, &stored);
                if let Some(parsed) = rv_ai::chat_usage_from_metadata(stored.metadata.as_ref()) {
                    turn_usage = Some(parsed);
                }
            } else if stored.role == "tool" {
                attach_tool_result(&mut parts, &stored, &rows[index].message);
            }
            index += 1;
        }
        if let Some(usage) = turn_usage {
            usage_map.insert(id.clone(), usage);
        }
        settle_tools(&mut parts);
        messages.push(ChatMessage::Assistant {
            id,
            parts,
            streaming: false,
            usage: turn_usage,
            latency_ms: None,
            tps: None,
        });
    }
    (messages, usage_map)
}

pub(super) fn push_assistant_parts(parts: &mut Vec<MessagePart>, stored: &StoredMessage) {
    let mut thinking: Vec<_> = stored
        .thinking
        .iter()
        .flatten()
        .map(|block| {
            Some(MessagePart::Thinking {
                content: block.content.clone(),
                redacted: block.redacted.unwrap_or(false),
            })
        })
        .collect();
    let mut calls: Vec<_> = stored
        .tool_calls
        .iter()
        .flatten()
        .map(|call| {
            Some(ToolCallState {
                id: call.id.clone(),
                name: call.function.name.clone(),
                arguments: call.function.arguments.clone(),
                result_content: None,
                error: None,
                status: ToolStatus::Running,
                receipt: None,
            })
        })
        .collect();
    let text: Vec<_> = message_text(stored).encode_utf16().collect();
    let mut rest = text.as_slice();
    for block in stored.block_order.iter().flatten() {
        let part = match block.get("type").and_then(Value::as_str) {
            Some("thinking") => block
                .get("index")
                .and_then(Value::as_u64)
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| thinking.get_mut(index))
                .and_then(Option::take),
            Some("text") => block.get("length").and_then(Value::as_u64).map(|length| {
                let boundary = usize::try_from(length)
                    .unwrap_or(usize::MAX)
                    .min(rest.len());
                let (prefix, suffix) = rest.split_at(boundary);
                rest = suffix;
                // A slice through a surrogate pair displays an isolated unit as U+FFFD.
                MessagePart::Text(String::from_utf16_lossy(prefix))
            }),
            Some("tool-call") => block
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| {
                    calls
                        .iter_mut()
                        .find(|call| call.as_ref().is_some_and(|call| call.id == id))
                })
                .and_then(Option::take)
                .map(MessagePart::ToolCall),
            _ => None,
        };
        if let Some(part) = part {
            parts.push(part);
        }
    }
    parts.extend(thinking.into_iter().flatten());
    let rest = String::from_utf16_lossy(rest);
    if !rest.trim().is_empty() {
        parts.push(MessagePart::Text(rest));
    }
    parts.extend(calls.into_iter().flatten().map(MessagePart::ToolCall));
}

pub(super) fn attach_tool_result(parts: &mut [MessagePart], stored: &StoredMessage, raw: &Value) {
    let Some(call_id) = stored.tool_call_id.clone() else {
        return;
    };
    let content = message_text(stored);
    let (failed, error) = tool_failure(raw);
    for part in parts.iter_mut().rev() {
        if let MessagePart::ToolCall(call) = part
            && call.id == call_id
        {
            call.result_content = Some(content);
            call.error = error;
            call.status = if failed {
                ToolStatus::Error
            } else {
                ToolStatus::Complete
            };
            return;
        }
    }
}

pub(crate) fn parse_stored(value: &Value) -> Option<StoredMessage> {
    serde_json::from_value(value.clone()).ok()
}

#[cfg(feature = "test-support")]
/// `Context · 1.2k` at or above one thousand tokens, otherwise `~420 tok` (localized).
pub fn format_context_budget(locale: Locale, tokens: i64) -> String {
    if tokens >= 1000 {
        let label = t(locale, "agent.compaction.label");
        format!("{label} · {:.1}k", tokens as f64 / 1000.0)
    } else {
        t_args(
            locale,
            "agent.compaction.tokensApprox",
            &[("tokens", &tokens.to_string())],
        )
    }
}
