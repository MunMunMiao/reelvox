//! AG-UI chunk handlers for the stream reducer, plus JSON-patch and tool-result helpers.

use super::*;

impl StreamReducer {
    pub(super) fn open_thinking(&mut self, chunk: &Value) -> usize {
        self.text_open = false;
        let id = chunk.get("messageId").and_then(Value::as_str);
        if let Some(index) = id.and_then(|id| self.thinking_ids.get(id)) {
            return *index;
        }
        if id.is_none()
            && self.thinking_open
            && matches!(self.parts.last(), Some(MessagePart::Thinking { .. }))
        {
            return self.parts.len() - 1;
        }
        let index = self.parts.len();
        if let Some(id) = id {
            self.thinking_ids.insert(id.to_owned(), index);
        }
        self.thinking_open = true;
        self.parts.push(MessagePart::Thinking {
            content: String::new(),
            redacted: chunk.get("redacted").and_then(Value::as_bool) == Some(true),
        });
        index
    }

    pub(super) fn push_thinking(&mut self, chunk: &Value) {
        let index = self.open_thinking(chunk);
        if let MessagePart::Thinking { content, redacted } = &mut self.parts[index] {
            *redacted |= chunk.get("redacted").and_then(Value::as_bool) == Some(true);
            content.push_str(&chunk_delta(chunk));
        }
    }

    pub(super) fn redact_thinking(&mut self, chunk: &Value) {
        // Tool-call signatures are opaque provider data, with no reasoning row to redact.
        if chunk.get("subtype").and_then(Value::as_str) == Some("tool-call") {
            return;
        }
        let id = chunk.get("entityId").or_else(|| chunk.get("messageId"));
        let index = if let Some(index) = id
            .and_then(Value::as_str)
            .and_then(|id| self.thinking_ids.get(id))
        {
            *index
        } else {
            let index = self.open_thinking(&serde_json::json!({"messageId": id}));
            self.thinking_open = false;
            index
        };
        if let MessagePart::Thinking { redacted, .. } = &mut self.parts[index] {
            *redacted = true;
        }
    }

    pub(super) fn open_text(&mut self, chunk: &Value) {
        self.thinking_open = false;
        if matches!(
            chunk.get("role").and_then(Value::as_str),
            Some("user" | "system" | "developer")
        ) {
            if let Some(id) = chunk.get("messageId").and_then(Value::as_str) {
                self.ignored_text_ids.insert(id.to_owned());
            }
            return;
        }
        if let Some(id) = chunk.get("messageId").and_then(Value::as_str)
            && id != self.message_id
        {
            if self.message_id != PROVISIONAL_MESSAGE_ID {
                self.text_open = false;
            }
            self.message_id = id.to_owned();
        }
        if !self.text_open {
            self.text_open = true;
            self.parts.push(MessagePart::Text(String::new()));
        }
    }

    pub(super) fn push_text(&mut self, chunk: &Value) {
        if chunk
            .get("messageId")
            .and_then(Value::as_str)
            .is_some_and(|id| self.ignored_text_ids.contains(id))
            || matches!(
                chunk.get("role").and_then(Value::as_str),
                Some("user" | "system" | "developer")
            )
        {
            return;
        }
        self.open_text(chunk);
        let delta = chunk_delta(chunk);
        if self.text_open
            && let Some(MessagePart::Text(content)) = self.parts.last_mut()
        {
            content.push_str(&delta);
            if let Some(text) = &mut self.post_compaction_text {
                text.push_str(&delta);
            }
        }
    }

    pub(super) fn start_tool(&mut self, chunk: &Value) {
        let id = chunk
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or("tool")
            .to_owned();
        let name = chunk
            .get("toolCallName")
            .or_else(|| chunk.get("toolName"))
            .and_then(Value::as_str)
            .unwrap_or("tool")
            .to_owned();
        if self.parts.iter().any(|part| match part {
            MessagePart::ToolCall(call) => call.id == id,
            _ => false,
        }) {
            return;
        }
        self.text_open = false;
        self.thinking_open = false;
        let receipt = self.claim_pending_receipt(&id, &name);
        self.parts.push(MessagePart::ToolCall(ToolCallState {
            id,
            name,
            arguments: String::new(),
            result_content: None,
            error: None,
            status: ToolStatus::Pending,
            receipt,
        }));
    }

    pub(super) fn push_tool_args(&mut self, chunk: &Value) {
        let id = chunk
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let known = self.parts.iter().any(|part| match part {
            MessagePart::ToolCall(call) => id.as_ref().is_none_or(|wanted| &call.id == wanted),
            _ => false,
        });
        if !known {
            self.start_tool(chunk);
        }
        let delta = chunk_delta(chunk);
        if let Some(call) = self.tool_mut(id.as_deref()) {
            call.arguments.push_str(&delta);
        }
    }

    pub(super) fn finish_tool_args(&mut self, chunk: &Value) {
        let id = chunk.get("toolCallId").and_then(Value::as_str);
        if let Some(call) = self.tool_mut(id) {
            if call.status == ToolStatus::Pending {
                call.status = ToolStatus::Running;
            }
            if call.arguments.trim().is_empty()
                && let Some(input) = chunk.get("input")
            {
                call.arguments = input
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| input.to_string());
            }
        }
    }

    pub(super) fn finish_tool_result(&mut self, chunk: &Value) {
        self.last_tool_result_id = chunk
            .get("messageId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let id = chunk.get("toolCallId").and_then(Value::as_str);
        if let Some(id) = id {
            self.finish_pending_tools.remove(id);
        }
        let content = tool_result_content(chunk.get("content"));
        let (failed, error) = tool_failure(chunk);
        if self.tool_mut(id).is_none() && id.is_some() && chunk.get("toolCallName").is_some() {
            self.start_tool(chunk);
        }
        if let Some(call) = self.tool_mut(id) {
            call.result_content = content;
            call.error = error;
            call.status = if failed {
                ToolStatus::Error
            } else {
                ToolStatus::Complete
            };
        }
        self.match_batch_receipts();
    }

    pub(super) fn apply_messages_snapshot(&mut self, chunk: &Value) {
        let Some(messages) = chunk.get("messages").and_then(Value::as_array) else {
            return;
        };
        let previous_id = std::mem::replace(&mut self.message_id, PROVISIONAL_MESSAGE_ID.into());
        let previous_text_open = self.text_open;
        let old_parts = std::mem::take(&mut self.parts);
        self.snapshot_prefix.clear();
        self.thinking_ids.clear();
        self.text_open = false;
        self.thinking_open = false;
        for (index, raw) in messages.iter().enumerate() {
            let Some(message) = parse_stored(raw) else {
                continue;
            };
            match message.role.as_str() {
                "user" | "system" | "developer" => {
                    if !self.parts.is_empty() {
                        settle_tools(&mut self.parts);
                        self.snapshot_prefix.push(ChatMessage::Assistant {
                            id: self.message_id.clone(),
                            parts: std::mem::take(&mut self.parts),
                            streaming: false,
                            usage: None,
                            latency_ms: None,
                            tps: None,
                        });
                    }
                    self.message_id = format!("snapshot-assistant-{index}");
                    self.thinking_ids.clear();
                    let content = message_text(&message);
                    if let Some(summary) = content.strip_prefix(COMPACTION_PREFIX) {
                        self.snapshot_prefix.push(ChatMessage::CompactionDivider {
                            id: message
                                .id
                                .unwrap_or_else(|| format!("snapshot-compaction-{index}")),
                            summary: summary.to_owned(),
                        });
                    } else if message.role == "user" && !content.is_empty() {
                        self.snapshot_prefix.push(ChatMessage::User {
                            id: message
                                .id
                                .unwrap_or_else(|| format!("snapshot-user-{index}")),
                            content,
                        });
                    }
                }
                "assistant" => {
                    if let Some(id) = &message.id {
                        self.message_id.clone_from(id);
                    }
                    push_assistant_parts(&mut self.parts, &message);
                }
                "tool" => attach_tool_result(&mut self.parts, &message, raw),
                "reasoning" => {
                    let index = self.open_thinking(&serde_json::json!({"messageId": message.id}));
                    self.parts[index] = MessagePart::Thinking {
                        content: message_text(&message),
                        redacted: raw.get("encryptedValue").is_some_and(Value::is_string)
                            || raw.get("redacted").and_then(Value::as_bool) == Some(true),
                    };
                    self.thinking_open = false;
                }
                "activity" => {
                    self.apply_activity(&serde_json::json!({
                        "messageId": message.id,
                        "activityType": raw.get("activityType"),
                        "content": message.content
                    }));
                }
                _ => {}
            }
        }
        self.text_open = matches!(self.parts.last(), Some(MessagePart::Text(_)))
            && (self.message_id != previous_id || previous_text_open || old_parts.is_empty());
        for part in &mut self.parts {
            if let MessagePart::ToolCall(call) = part
                && let Some(receipt) = old_parts.iter().find_map(|old| match old {
                    MessagePart::ToolCall(old) if old.id == call.id => old.receipt.clone(),
                    _ => None,
                })
            {
                call.receipt = Some(receipt);
            }
        }
        for old in old_parts {
            if let MessagePart::ToolApproval(approval) = old
                && !self.parts.iter().any(|part| {
                    matches!(part, MessagePart::ToolApproval(cur)
                        if cur.request.call_id == approval.request.call_id)
                })
            {
                self.parts.push(MessagePart::ToolApproval(approval));
            }
        }
        self.match_batch_receipts();
    }

    pub(super) fn apply_activity(&mut self, chunk: &Value) {
        let (Some(id), Some(kind)) = (
            chunk.get("messageId").and_then(Value::as_str),
            chunk.get("activityType").and_then(Value::as_str),
        ) else {
            return;
        };
        let existing = self.parts.iter_mut().find(
            |part| matches!(part, MessagePart::Activity { id: current, .. } if current == id),
        );
        if let Some(content) = chunk.get("content").filter(|content| content.is_object()) {
            if let Some(part) = existing {
                if chunk.get("replace").and_then(Value::as_bool) != Some(false) {
                    *part = MessagePart::Activity {
                        id: id.to_owned(),
                        kind: kind.to_owned(),
                        content: content.clone(),
                    };
                }
            } else {
                self.text_open = false;
                self.thinking_open = false;
                self.parts.push(MessagePart::Activity {
                    id: id.to_owned(),
                    kind: kind.to_owned(),
                    content: content.clone(),
                });
            }
        } else if let Some(MessagePart::Activity {
            kind: current,
            content,
            ..
        }) = existing
            && current == kind
            && let Some(patch) = chunk.get("patch")
        {
            apply_patch(content, patch);
        }
    }

    pub(super) fn push_tool_approval(&mut self, request: ToolApprovalRequestPayload) {
        if let Some(existing) = self.parts.iter_mut().find_map(|part| match part {
            MessagePart::ToolApproval(state) if state.request.call_id == request.call_id => {
                Some(state)
            }
            _ => None,
        }) {
            existing.request = request;
            return;
        }
        self.text_open = false;
        self.thinking_open = false;
        self.parts
            .push(MessagePart::ToolApproval(ToolApprovalState {
                request,
                status: ToolApprovalStatus::Pending,
            }));
    }

    pub(super) fn apply_custom(&mut self, chunk: &Value) {
        if chunk.get("name").and_then(Value::as_str) == Some("tool_approval_requested") {
            let source = chunk.get("value").unwrap_or(chunk);
            if let Ok(payload) =
                serde_json::from_value::<ToolApprovalRequestPayload>(source.clone())
            {
                self.push_tool_approval(payload);
            }
            return;
        }
        if chunk.get("name").and_then(Value::as_str) == Some("context_compacted") {
            self.compacted_tokens = chunk
                .pointer("/value/tokensAfter")
                .and_then(Value::as_i64)
                .filter(|n| *n >= 0);
            if self.compacted_tokens.is_some() {
                self.post_compaction_text = Some(String::new());
            }
            return;
        }
        if !matches!(
            chunk.get("name").and_then(Value::as_str),
            Some("edit_receipt" | "write_receipt")
        ) {
            return;
        }
        let Some(value) = chunk.get("value") else {
            return;
        };
        let tool = value
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let tool_call_id = [value, chunk]
            .into_iter()
            .find_map(|source| {
                source
                    .get("toolCallId")
                    .or_else(|| source.get("tool_call_id"))
                    .and_then(Value::as_str)
            })
            .map(str::to_owned);
        let batch_id = value
            .get("batchId")
            .or_else(|| value.get("batch_id"))
            .and_then(Value::as_i64);
        let track_ids = value
            .get("trackIds")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        let receipt = EditReceiptInfo {
            tool_call_id,
            tool,
            batch_id,
            track_ids,
        };
        self.bind_receipt(receipt);
    }
}

/// Apply one RFC 6902 update atomically, leaving the last snapshot on malformed input.
pub(super) fn apply_patch(state: &mut Value, patch: &Value) {
    let Some(ops) = patch.as_array() else { return };
    let mut next = state.clone();
    for op in ops {
        if patch_operation(&mut next, op).is_none() {
            return;
        }
    }
    *state = next;
}

fn patch_operation(state: &mut Value, op: &Value) -> Option<()> {
    let path = op.get("path")?.as_str()?;
    match op.get("op")?.as_str()? {
        "add" => patch_destination(state, path, Some(op.get("value")?.clone()), true),
        "replace" => patch_destination(state, path, Some(op.get("value")?.clone()), false),
        "remove" => patch_destination(state, path, None, false),
        "test" => (state.pointer(path)? == op.get("value")?).then_some(()),
        kind @ ("copy" | "move") => {
            let from = op.get("from")?.as_str()?;
            let value = state.pointer(from)?.clone();
            if kind == "move" {
                if path
                    .strip_prefix(from)
                    .is_some_and(|tail| tail.starts_with('/'))
                {
                    return None;
                }
                patch_destination(state, from, None, false)?;
            }
            patch_destination(state, path, Some(value), true)
        }
        _ => None,
    }
}

fn patch_destination(state: &mut Value, path: &str, value: Option<Value>, add: bool) -> Option<()> {
    if path.is_empty() {
        *state = value.unwrap_or(Value::Null);
        return Some(());
    }
    let (parent, key) = path.rsplit_once('/')?;
    match state.pointer_mut(parent)? {
        Value::Object(fields) => {
            let key = key.replace("~1", "/").replace("~0", "~");
            if let Some(value) = value {
                if !add && !fields.contains_key(&key) {
                    return None;
                }
                fields.insert(key, value);
            } else {
                fields.remove(&key)?;
            }
        }
        Value::Array(items) => {
            let index = if add && key == "-" {
                items.len()
            } else {
                if key.starts_with('+') || (key.len() > 1 && key.starts_with('0')) {
                    return None;
                }
                key.parse::<usize>().ok()?
            };
            match value {
                Some(value) if add && index <= items.len() => items.insert(index, value),
                Some(value) if !add => *items.get_mut(index)? = value,
                None if index < items.len() => {
                    items.remove(index);
                }
                _ => return None,
            }
        }
        _ => return None,
    }
    Some(())
}

pub(super) fn settle_tools(parts: &mut [MessagePart]) {
    for part in parts {
        match part {
            MessagePart::ToolCall(call) if call.status.is_active() => {
                call.status = ToolStatus::Stopped;
            }
            MessagePart::ToolApproval(approval)
                if approval.status == ToolApprovalStatus::Pending =>
            {
                approval.status = ToolApprovalStatus::Cancelled;
            }
            _ => {}
        }
    }
}

pub(super) fn tool_failure(value: &Value) -> (bool, Option<String>) {
    let metadata = value.pointer("/metadata/tanstack").unwrap_or(&Value::Null);
    let error = [value, metadata]
        .into_iter()
        .find_map(|object| {
            ["errorText", "error"].into_iter().find_map(|key| {
                object
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
            })
        })
        .map(str::to_owned);
    let failed = error.is_some()
        || metadata.get("state").and_then(Value::as_str) == Some("output-error")
        || [value, metadata]
            .iter()
            .any(|object| object.get("isError").and_then(Value::as_bool) == Some(true));
    (failed, error)
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
pub fn result_batch(call: &ToolCallState) -> Option<BatchWriteOutput> {
    if !is_batch_write_tool_name(&call.name)
        || !matches!(call.status, ToolStatus::Complete | ToolStatus::Stopped)
    {
        return None;
    }
    if call.status == ToolStatus::Complete
        && let Some(batch) = call
            .result_content
            .as_ref()
            .and_then(|content| parse_batch_write_output(&Value::String(content.clone())))
    {
        return Some(batch);
    }
    let receipt = call.receipt.as_ref()?;
    Some(BatchWriteOutput {
        batch_id: receipt.batch_id.filter(|id| *id > 0)?,
        updated_track_ids: receipt.track_ids.clone(),
    })
}

fn chunk_delta(chunk: &Value) -> String {
    chunk
        .get("delta")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn tool_result_content(content: Option<&Value>) -> Option<String> {
    let content = content?;
    match content {
        Value::String(text) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| text.clone())
        }
        Value::Array(parts) => {
            let text = parts
                .iter()
                .filter_map(|part| {
                    if part.get("type").and_then(Value::as_str) == Some("text") {
                        part.get("content")
                            .and_then(Value::as_str)
                            .or_else(|| part.get("text").and_then(Value::as_str))
                    } else {
                        None
                    }
                })
                .collect::<String>();
            let trimmed = text.trim();
            (!trimmed.is_empty()).then_some(text)
        }
        other => Some(other.to_string()),
    }
}
