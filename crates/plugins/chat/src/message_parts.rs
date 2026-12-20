//! Transcript parts, write-tool summaries, and the live stream reducer.
//!
//! Shapes follow the stored transcript and the AG-UI chunks emitted by `rv-ai`.

mod chunks;
mod reducer;
mod stored;
mod write_output;

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;

use rv_ai::{StoredMessage, message_text};
use rv_core::{
    AgentMessageRow, ChatTurnUsage, Locale, RunUsageAccumulator, ToolApprovalDecision,
    ToolApprovalRequestPayload,
};
use rv_i18n::{t, t_args};
use serde_json::{Map, Value};

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
pub use chunks::result_batch;
use chunks::{apply_patch, settle_tools, tool_failure};
pub(crate) use reducer::PROVISIONAL_MESSAGE_ID;
#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
pub use reducer::{RunOutcome, StreamReducer};
pub(crate) use rv_ai::estimate_active_context_tokens as estimate_context_tokens;
#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
pub use stored::agent_message_rows_to_messages;
#[cfg(feature = "test-support")]
pub use stored::format_context_budget;
pub(crate) use stored::parse_stored;
use stored::{attach_tool_result, push_assistant_parts};
pub(crate) use write_output::{format_json_text, parse_json_object};
#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
pub use write_output::{format_structured_write_summary, parse_batch_write_output};

use rv_ai::COMPACTION_SUMMARY_PREFIX as COMPACTION_PREFIX;
use rv_ai::tool_name;

/// Whether `name` renders as a write receipt instead of a trace row.
pub(crate) fn is_write_tool_name(name: &str) -> bool {
    tool_name::WRITES.contains(&name)
}

/// Whether `name` carries a batch id that can be diffed and undone.
pub(crate) fn is_batch_write_tool_name(name: &str) -> bool {
    tool_name::UNDOABLE_WRITES.contains(&name)
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Localized label for one of the 17 library tools. Unknown names pass through.
pub fn resolve_tool_label(locale: Locale, name: &str) -> String {
    let key = match name {
        tool_name::LIBRARY_OVERVIEW => "agent.tool.name.libraryOverview",
        tool_name::SEARCH_TRACKS => "agent.tool.name.searchTracks",
        tool_name::GET_TRACKS => "agent.tool.name.getTracks",
        tool_name::LIST_ALBUMS => "agent.tool.name.listAlbums",
        tool_name::ALBUM_TRACKS => "agent.tool.name.albumTracks",
        tool_name::LIST_VALUES => "agent.tool.name.listValues",
        tool_name::LIST_ARTIST_VARIANTS => "agent.tool.name.listArtistVariants",
        tool_name::UPDATE_TAGS => "agent.tool.name.updateTags",
        tool_name::SET_COVER => "agent.tool.name.setCover",
        tool_name::UNDO_EDIT => "agent.tool.name.undoEdit",
        tool_name::IMPORT_PATHS => "agent.tool.name.importPaths",
        tool_name::REMOVE_FROM_WORKLIST => "agent.tool.name.removeFromWorklist",
        "remove_from_library" => "agent.tool.name.removeFromLibrary",
        tool_name::TRANSCODE_TRACKS => "agent.tool.name.transcode",
        tool_name::LIST_WORKLISTS => "agent.tool.name.listWorklists",
        "load_skill" => "agent.tool.name.activateSkill",
        "read_skill_resource" => "agent.tool.name.readSkillFile",
        _ => return name.to_owned(),
    };
    t(locale, key).to_owned()
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Execution state of one tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolStatus {
    Pending,
    Running,
    Complete,
    Error,
    Stopped,
}

impl ToolStatus {
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::Pending => "agent.tool.status.queued",
            Self::Running => "agent.tool.status.running",
            Self::Complete => "agent.tool.status.completed",
            Self::Error => "agent.tool.status.failed",
            Self::Stopped => "agent.tool.status.cancelled",
        }
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn is_active(self) -> bool {
        matches!(self, Self::Pending | Self::Running)
    }
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// `CUSTOM` `edit_receipt` payload attached to a write card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditReceiptInfo {
    pub tool_call_id: Option<String>,
    pub tool: String,
    pub batch_id: Option<i64>,
    pub track_ids: Vec<i64>,
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// One tool invocation inside an assistant turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCallState {
    pub id: String,
    pub name: String,
    pub arguments: String,
    pub result_content: Option<String>,
    pub error: Option<String>,
    pub status: ToolStatus,
    pub receipt: Option<EditReceiptInfo>,
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Lifecycle of an inline MCP tool approval card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolApprovalStatus {
    Pending,
    Resolved(ToolApprovalDecision),
    Cancelled,
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// State of an inline MCP tool approval request inside an assistant turn.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolApprovalState {
    pub request: ToolApprovalRequestPayload,
    pub status: ToolApprovalStatus,
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Ordered content inside one chat bubble.
#[derive(Clone, Debug, PartialEq)]
pub enum MessagePart {
    Text(String),
    Thinking {
        content: String,
        redacted: bool,
    },
    Activity {
        id: String,
        kind: String,
        content: Value,
    },
    ToolCall(ToolCallState),
    ToolApproval(ToolApprovalState),
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// A rendered transcript row.
#[derive(Clone, Debug, PartialEq)]
pub enum ChatMessage {
    User {
        id: String,
        content: String,
    },
    Assistant {
        id: String,
        parts: Vec<MessagePart>,
        streaming: bool,
        usage: Option<ChatTurnUsage>,
        latency_ms: Option<u64>,
        tps: Option<f64>,
    },
    CompactionDivider {
        id: String,
        summary: String,
    },
}

impl ChatMessage {
    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn id(&self) -> &str {
        match self {
            Self::User { id, .. }
            | Self::Assistant { id, .. }
            | Self::CompactionDivider { id, .. } => id,
        }
    }
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Contiguous thinking and read-tool activity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityItem {
    pub kind: ActivityKind,
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// One row inside an activity group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    Thinking {
        content: String,
        redacted: bool,
    },
    Snapshot {
        id: String,
        kind: String,
        content: Value,
    },
    Tool(ToolCallState),
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Visual segment of an assistant message.
#[derive(Clone, Debug, PartialEq)]
pub enum MessageSegment {
    ActivityGroup {
        id: String,
        items: Vec<ActivityItem>,
    },
    WriteCard {
        id: String,
        call: ToolCallState,
    },
    ToolApproval {
        id: String,
        approval: ToolApprovalState,
    },
    Text {
        id: String,
        content: String,
    },
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Parsed `update_tags` / `set_cover` tool output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchWriteOutput {
    pub batch_id: i64,
    pub updated_track_ids: Vec<i64>,
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Human summary for non-batch write tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructuredWriteDetails {
    pub summary: String,
    pub output_dir: Option<String>,
    pub outputs: Vec<String>,
    pub errors: Vec<String>,
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Group thinking and read tools, and lift write tools into their own cards.
pub fn group_message_parts(parts: &[MessagePart]) -> Vec<MessageSegment> {
    let mut segments = Vec::new();
    let mut pending: Vec<ActivityItem> = Vec::new();
    let mut activity_seq = 0_u32;
    let flush =
        |pending: &mut Vec<ActivityItem>, segments: &mut Vec<MessageSegment>, seq: &mut u32| {
            if pending.is_empty() {
                return;
            }
            segments.push(MessageSegment::ActivityGroup {
                id: format!("activity-{seq}"),
                items: std::mem::take(pending),
            });
            *seq += 1;
        };
    for (index, part) in parts.iter().enumerate() {
        match part {
            MessagePart::Thinking { content, redacted } => {
                if content.trim().is_empty() && !*redacted {
                    continue;
                }
                pending.push(ActivityItem {
                    kind: ActivityKind::Thinking {
                        content: content.clone(),
                        redacted: *redacted,
                    },
                });
            }
            MessagePart::ToolCall(call) => {
                if is_write_tool_name(&call.name) {
                    flush(&mut pending, &mut segments, &mut activity_seq);
                    segments.push(MessageSegment::WriteCard {
                        id: format!("write-{}", call.id),
                        call: call.clone(),
                    });
                } else {
                    pending.push(ActivityItem {
                        kind: ActivityKind::Tool(call.clone()),
                    });
                }
            }
            MessagePart::Activity { id, kind, content } => pending.push(ActivityItem {
                kind: ActivityKind::Snapshot {
                    id: id.clone(),
                    kind: kind.clone(),
                    content: content.clone(),
                },
            }),
            MessagePart::ToolApproval(approval) => {
                flush(&mut pending, &mut segments, &mut activity_seq);
                segments.push(MessageSegment::ToolApproval {
                    id: format!("approval-{}", approval.request.call_id),
                    approval: approval.clone(),
                });
            }
            MessagePart::Text(content) if !content.trim().is_empty() => {
                flush(&mut pending, &mut segments, &mut activity_seq);
                segments.push(MessageSegment::Text {
                    id: format!("text-{index}"),
                    content: content.clone(),
                });
            }
            MessagePart::Text(_) => {}
        }
    }
    flush(&mut pending, &mut segments, &mut activity_seq);
    segments
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Plain text blocks of an assistant turn, separated by blank lines.
pub fn plain_assistant_text(parts: &[MessagePart]) -> String {
    parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text(content) if !content.trim().is_empty() => Some(content.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Trace summary label. Order matches `thinking-trace-group.tsx`.
pub fn trace_summary(
    locale: Locale,
    has_failed_tool: bool,
    is_active: bool,
    has_thinking: bool,
    tool_count: usize,
) -> String {
    if has_failed_tool {
        return t(locale, "agent.trace.failedSummary").to_owned();
    }
    if is_active {
        return t(locale, "agent.trace.thinkingRunning").to_owned();
    }
    if has_thinking && tool_count > 0 {
        return t_args(
            locale,
            "agent.trace.thinkingWithSteps",
            &[("count", &tool_count.to_string())],
        );
    }
    if tool_count == 1 {
        return t(locale, "agent.trace.stepOne").to_owned();
    }
    if tool_count > 1 {
        return t_args(
            locale,
            "agent.trace.stepMany",
            &[("count", &tool_count.to_string())],
        );
    }
    t(locale, "agent.trace.thinkingDone").to_owned()
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Short model name shown on the effort trigger.
///
/// Only a `/` separates a provider prefix. Colon tags such as `qwen2.5:7b` stay intact.
pub fn short_model_name(model: &str) -> String {
    match model.rfind('/') {
        Some(index) if index > 0 && index + 1 < model.len() => model[index + 1..].to_owned(),
        _ => model.to_owned(),
    }
}

#[cfg(feature = "test-support")]
/// Tokens per second with the localized `tok/s` unit.
pub fn format_tokens_per_second(locale: Locale, tps: f64) -> String {
    format!(
        "{tps:.1} {}",
        t(locale, "agent.metrics.tokensPerSecondUnit")
    )
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Error text for a failed tool card.
///
/// Prefers `error`, `message`, or `errorMessage` inside JSON `result_content`,
/// then a raw non-empty string.
pub fn extract_tool_error_text(call: &ToolCallState) -> Option<String> {
    if let Some(error) = call
        .error
        .as_deref()
        .map(str::trim)
        .filter(|error| !error.is_empty())
    {
        return Some(error.to_owned());
    }
    if call.status != ToolStatus::Error {
        return None;
    }
    let content = call.result_content.as_deref()?.trim();
    if content.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(content) {
        if let Some(text) = ["error", "message", "errorMessage"]
            .into_iter()
            .find_map(|key| {
                value
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
            })
        {
            return Some(text.to_owned());
        }
        if value.as_object().is_some() || value.as_array().is_some() {
            return None;
        }
    }
    Some(content.to_owned())
}

/// Localized thinking-effort label.
pub(crate) fn effort_label(locale: Locale, effort: rv_core::ReasoningEffort) -> String {
    let key = match effort {
        rv_core::ReasoningEffort::Off => "agent.effort.off",
        rv_core::ReasoningEffort::Minimal => "agent.effort.minimal",
        rv_core::ReasoningEffort::Low => "agent.effort.low",
        rv_core::ReasoningEffort::Medium => "agent.effort.medium",
        rv_core::ReasoningEffort::High => "agent.effort.high",
        rv_core::ReasoningEffort::Xhigh => "agent.effort.xhigh",
        rv_core::ReasoningEffort::Max => "agent.effort.max",
    };
    t(locale, key).to_owned()
}
