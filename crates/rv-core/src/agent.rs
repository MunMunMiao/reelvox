//! Providers, skills, agent conversations, and MCP server contracts.

use crate::ids::{
    AgentMessageRole, McpAuthKind, McpConnectionState, ProviderKind, ReasoningEffort,
    SkillSourceKind,
};
use crate::locale::Locale;
use crate::wire::wire_structs;
use crate::workspace::{WindowBounds, WorkspaceState};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The only transport the contract accepts today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum McpTransport {
    #[serde(rename = "streamable-http")]
    StreamableHttp,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AgentStreamWireEvent {
    Chunk {
        #[serde(rename = "streamId")]
        stream_id: String,
        chunk: Value,
    },
    End {
        #[serde(rename = "streamId")]
        stream_id: String,
        #[serde(deserialize_with = "Option::deserialize")]
        error: Option<crate::health::RpcErrorPayload>,
    },
}

wire_structs! {
    camel pub struct ProviderSummary {
        id: i64, kind: ProviderKind, name: String, base_url: String, default_model: String,
        visible_models: Vec<String>, options: BTreeMap<String, Value>, enabled: bool,
        is_default: bool, has_api_key: bool, @null created_at: String,
    }
    #[derive(Copy)]
    camel pub struct ProviderTestResult {
        #[serde(deserialize_with = "crate::wire::literal_true")] ok: bool,
        latency_ms: f64, model_count: i64,
    }
    camel eq pub struct SkillSummary {
        name: String, description: String, source: SkillSourceKind, enabled: bool,
        overridden: bool, @null license: String, @null compatibility: String,
        allowed_tools: Vec<String>, @null dir_path: String, resources: Vec<String>,
        warnings: Vec<String>,
    }
    camel eq pub struct SkillDetail {
        #[serde(flatten)] summary: SkillSummary, body: String, raw_markdown: String,
    }
    camel eq pub struct ConversationSummary {
        id: i64, provider_id: i64, model: String, @null title: String,
        @null worklist_id: i64, created_at: String, message_count: i64,
    }
    camel pub struct AgentMessageRow {
        id: i64, conversation_id: i64, role: String, message: Value, created_at: String,
    }
    plain pub struct AgentMessagesPage { rows: Vec<AgentMessageRow>, total: i64 }
    #[derive(Copy)]
    camel eq pub struct AgentCompactResult {
        compacted: bool, messages_before: i64, messages_after: i64,
        tokens_before: i64, tokens_after: i64,
    }
    camel eq pub struct AgentRunStatus {
        active_streams: i64, running_conversation_ids: Vec<i64>,
    }
    plain pub struct AgentStreamMessageInput {
        @opt id: String, role: AgentMessageRole, @opt content: String,
        @opt parts: Vec<BTreeMap<String, Value>>,
    }
    camel pub struct AgentStreamStartParams {
        conversation_id: i64, @opt provider_id: i64, @opt model: String,
        @opt reasoning_effort: ReasoningEffort, @opt worklist_id: i64,
        @opt selected_track_ids: Vec<i64>, @opt prompt: String,
        @opt messages: Vec<AgentStreamMessageInput>, @opt skill_names: Vec<String>,
        @opt max_tokens: i64,
    }
    camel eq pub struct McpServerSummary {
        id: i64, name: String, transport: McpTransport, url: String, enabled: bool,
        tool_policy: BTreeMap<String, bool>, auth_kind: McpAuthKind, @null client_id: String,
        allow_insecure_http: bool, secret_configured: bool, header_names: Vec<String>,
    }
    camel eq pub struct McpServerStatus {
        server_id: i64, name: String, state: McpConnectionState, tool_count: i64,
        @null last_error: String,
    }
    camel pub struct McpToolInfo {
        server_id: i64, qualified_name: String, raw_name: String, description: String,
        enabled: bool, input_schema: Value,
    }
    #[derive(Default)]
    camel eq pub struct McpSecretInput {
        @opt token: String, @opt headers: BTreeMap<String, String>, @opt client_secret: String,
    }
    camel pub struct CreateProviderInput {
        kind: ProviderKind, name: String, @opt base_url: String, default_model: String,
        @opt visible_models: Vec<String>, @opt options: BTreeMap<String, Value>,
        @opt enabled: bool, @opt is_default: bool, @opt api_key: String,
    }
    camel pub struct UpdateProviderInput {
        id: i64, @opt name: String, @opt base_url: String, @opt default_model: String,
        @opt visible_models: Vec<String>, @opt options: BTreeMap<String, Value>, @opt enabled: bool,
    }
    plain eq pub struct IdParams { id: i64 }
    camel eq pub struct SetApiKeyParams { id: i64, api_key: String }
    plain eq pub struct NameParams { name: String }
    camel eq pub struct InstallSkillParams { source_path: String, @opt overwrite: bool }
    plain eq pub struct SetSkillEnabledParams { name: String, enabled: bool }
    #[derive(Default)]
    camel eq pub struct ConversationsListParams { @opt worklist_id: i64 }
    camel eq pub struct CreateConversationInput {
        provider_id: i64, @opt model: String, @opt title: String, @patch worklist_id: i64,
    }
    camel eq pub struct RenameConversationParams { conversation_id: i64, title: String }
    camel eq pub struct ConversationIdParams { conversation_id: i64 }
    camel eq pub struct MessagesListParams {
        conversation_id: i64, @opt limit: i64, @opt before_id: i64,
    }
    camel eq pub struct CreateMcpServerInput {
        name: String, url: String, @opt enabled: bool,
        @opt tool_policy: BTreeMap<String, bool>, @opt auth_kind: McpAuthKind,
        @opt client_id: String, @opt allow_insecure_http: bool, @opt secret: McpSecretInput,
    }
    camel eq pub struct UpdateMcpServerInput {
        id: i64, @opt name: String, @opt url: String, @opt enabled: bool,
        @opt tool_policy: BTreeMap<String, bool>, @opt auth_kind: McpAuthKind,
        @patch client_id: String, @opt allow_insecure_http: bool,
    }
    plain eq pub struct SetMcpSecretParams { id: i64, #[serde(flatten)] secret: McpSecretInput }
    #[derive(Default)]
    plain eq pub struct McpToolsParams { @opt id: i64 }
    camel eq pub struct OpenToolWindowInput {
        window_id: String, tab_id: String, title: String, @opt bounds: WindowBounds,
    }
    camel eq pub struct WindowIdParams { window_id: String }
    camel eq pub struct SyncWorkspaceParams { workspace: WorkspaceState, sender_window_id: String }
    plain eq pub struct OpenImageViewerInput {
        src: String, title: String, @opt subtitle: String, @opt locale: Locale,
    }
    #[derive(Copy)]
    plain eq pub struct OpenedResult { opened: bool }
    camel eq pub struct LocateTrackParams { track_id: i64, @opt worklist_id: i64 }
}
