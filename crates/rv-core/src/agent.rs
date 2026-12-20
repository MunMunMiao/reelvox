//! AI providers, model catalogs, SQLite skills, agent conversations, visual network MCP servers,
//! 3-state tool permission policy, inline tool approval, and aggregate MCP health contracts.

use crate::ids::{
    AgentMessageRole, McpAuthKind, McpConnectionState, McpToolPolicy, OpenaiApiMode, ProviderKind,
    ReasoningEffort, SkillRefreshSchedule, SkillSourceKind, ToolApprovalDecision,
};
use crate::locale::Locale;
use crate::net::McpProxySetting;
use crate::wire::wire_structs;
use crate::workspace::{WindowBounds, WorkspaceState};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The only MCP transport Reelvox accepts (100% network Streamable HTTP / HTTPS; zero local stdio or JSON editing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum McpTransport {
    #[default]
    #[serde(rename = "streamable-http")]
    StreamableHttp,
}

/// How a model entry entered a provider's catalog (`AutoFetched` vs `Manual`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModelSource {
    #[default]
    AutoFetched,
    Manual,
}

const fn default_true() -> bool {
    true
}

/// One model row belonging to an AI provider (`UNIQUE(provider_id, id)` in SQLite).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default)]
    pub source: ModelSource,
    #[serde(default)]
    pub supported_reasoning_efforts: Vec<ReasoningEffort>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl ProviderModelEntry {
    /// Human-facing label shown in the Settings `模型列表` and AI Chat `供应商 > 模型列表 > 思考等级` menu.
    pub fn effective_label(&self) -> &str {
        self.display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.id)
    }

    /// Whether this model exposes a 3rd-level `思考等级` cascading submenu in AI Chat.
    pub fn supports_reasoning(&self) -> bool {
        !self.supported_reasoning_efforts.is_empty()
    }
}

/// Deserializes `tool_policy` maps from either the UI v2 3-state [`McpToolPolicy`] strings
/// (`"always-allow" | "needs-approval" | "disabled"`) or legacy v1 booleans (`false -> Disabled`, `true -> AlwaysAllow`).
pub fn deserialize_mcp_tool_policy_map<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, McpToolPolicy>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum PolicyOrBool {
        Policy(McpToolPolicy),
        Bool(bool),
    }

    let raw = BTreeMap::<String, PolicyOrBool>::deserialize(deserializer)?;
    let mut out = BTreeMap::new();
    for (name, val) in raw {
        let policy = match val {
            PolicyOrBool::Policy(p) => p,
            PolicyOrBool::Bool(true) => McpToolPolicy::AlwaysAllow,
            PolicyOrBool::Bool(false) => McpToolPolicy::Disabled,
        };
        out.insert(name, policy);
    }
    Ok(out)
}

fn deserialize_opt_mcp_tool_policy_map<'de, D>(
    deserializer: D,
) -> Result<Option<BTreeMap<String, McpToolPolicy>>, D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_mcp_tool_policy_map(deserializer).map(Some)
}

/// Structured input parameter metadata extracted from an MCP tool's JSON Schema
/// (rendered as clean visual pills in `工具与权限` without exposing raw JSON schema).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolInputField {
    pub name: String,
    pub type_label: String,
    pub required: bool,
    pub description: String,
}

/// Aggregate MCP connection health displayed on the right end of the `24px` permanent bottom status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum McpAggregateHealth {
    /// Zero enabled MCP servers — hide the `● MCP` indicator on the `24px` bottom bar.
    #[default]
    Hidden,
    /// Green (`Status::Ok`): every enabled MCP server is `Connected`.
    #[serde(rename_all = "camelCase")]
    Healthy { enabled_count: usize },
    /// Yellow (`Status::Warn`): at least 1 enabled server has an issue AND at least 1 is healthy.
    #[serde(rename_all = "camelCase")]
    Degraded {
        healthy_count: usize,
        enabled_count: usize,
    },
    /// Red (`Status::Err`): all enabled MCP servers have issues (`0` healthy).
    #[serde(rename_all = "camelCase")]
    AllFailed { enabled_count: usize },
}

impl McpAggregateHealth {
    /// Computes the 3-color aggregate MCP status across all enabled MCP servers:
    /// - `0` enabled -> [`Self::Hidden`]
    /// - All enabled `Connected` -> [`Self::Healthy`] (Green)
    /// - `1..enabled` have issues -> [`Self::Degraded`] (Yellow)
    /// - All enabled have issues (`0` `Connected`) -> [`Self::AllFailed`] (Red)
    pub fn from_servers(servers: &[McpServerSummary], statuses: &[McpServerStatus]) -> Self {
        let mut enabled_count = 0usize;
        let mut healthy_count = 0usize;
        for server in servers.iter().filter(|s| s.enabled) {
            enabled_count += 1;
            let state = statuses
                .iter()
                .find(|st| st.server_id == server.id)
                .map(|st| st.state)
                .unwrap_or(McpConnectionState::Disconnected);
            if state == McpConnectionState::Connected {
                healthy_count += 1;
            }
        }
        if enabled_count == 0 {
            Self::Hidden
        } else if healthy_count == enabled_count {
            Self::Healthy { enabled_count }
        } else if healthy_count == 0 {
            Self::AllFailed { enabled_count }
        } else {
            Self::Degraded {
                healthy_count,
                enabled_count,
            }
        }
    }
}

/// Inline confirmation request emitted on an AG-UI stream when an MCP tool has [`McpToolPolicy::NeedsApproval`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolApprovalRequestPayload {
    pub call_id: String,
    pub conversation_id: i64,
    pub server_id: i64,
    pub server_name: String,
    pub raw_name: String,
    pub display_title: String,
    pub arguments: BTreeMap<String, Value>,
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
        id: i64,
        kind: ProviderKind,
        name: String,
        @null api_url: String,
        @null models_url: String,
        #[serde(default)] openai_api_mode: OpenaiApiMode,
        #[serde(default)] models: Vec<ProviderModelEntry>,
        options: BTreeMap<String, Value>,
        enabled: bool,
        has_api_key: bool,
        @null created_at: String,
    }
    #[derive(Copy)]
    camel pub struct ProviderTestResult {
        #[serde(deserialize_with = "crate::wire::literal_true")] ok: bool,
        latency_ms: f64,
        model_count: i64,
    }
    camel eq pub struct SkillSummary {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")] display_name: Option<String>,
        description: String,
        source: SkillSourceKind,
        enabled: bool,
        overridden: bool,
        @null license: String,
        @null compatibility: String,
        allowed_tools: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] remote_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] refresh_schedule: Option<SkillRefreshSchedule>,
        #[serde(default, skip_serializing_if = "Option::is_none")] last_synced_at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] last_error: Option<String>,
        resources: Vec<String>,
        warnings: Vec<String>,
    }
    camel eq pub struct SkillDetail {
        #[serde(flatten)] summary: SkillSummary,
        body: String,
        raw_markdown: String,
    }
    camel eq pub struct SaveUserSkillInput {
        @opt original_name: String,
        name: String,
        @opt display_name: String,
        description: String,
        #[serde(default)] allowed_tools: Vec<String>,
        markdown_body: String,
        #[serde(default = "default_true")] enabled: bool,
    }
    camel eq pub struct FetchRemoteSkillInput {
        url: String,
        #[serde(default)] refresh_schedule: SkillRefreshSchedule,
    }
    camel eq pub struct UpdateRemoteSkillSyncInput {
        name: String,
        refresh_schedule: SkillRefreshSchedule,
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
        id: i64,
        name: String,
        transport: McpTransport,
        url: String,
        enabled: bool,
        #[serde(default, deserialize_with = "deserialize_mcp_tool_policy_map")]
        tool_policy: BTreeMap<String, McpToolPolicy>,
        #[serde(default)]
        auth_kind: McpAuthKind,
        #[serde(default)]
        proxy_override: McpProxySetting,
        @null client_id: String,
        allow_insecure_http: bool,
        secret_configured: bool,
        header_names: Vec<String>,
    }
    camel eq pub struct McpServerStatus {
        server_id: i64,
        name: String,
        state: McpConnectionState,
        tool_count: i64,
        @null last_error: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        negotiated_auth: Option<McpAuthKind>,
    }
    camel pub struct McpToolInfo {
        server_id: i64,
        qualified_name: String,
        raw_name: String,
        #[serde(default)]
        display_title: String,
        description: String,
        #[serde(default)]
        is_read_only: bool,
        policy: McpToolPolicy,
        #[serde(default)]
        inputs: Vec<McpToolInputField>,
        input_schema: Value,
    }
    #[derive(Default)]
    camel eq pub struct McpSecretInput {
        @opt token: String,
        @opt headers: BTreeMap<String, String>,
        @opt client_secret: String,
        @opt proxy_password: String,
    }
    camel pub struct CreateProviderInput {
        kind: ProviderKind,
        name: String,
        @opt api_url: String,
        @opt models_url: String,
        @opt openai_api_mode: OpenaiApiMode,
        @opt models: Vec<ProviderModelEntry>,
        @opt options: BTreeMap<String, Value>,
        @opt enabled: bool,
        @opt api_key: String,
    }
    camel pub struct UpdateProviderInput {
        id: i64,
        @opt name: String,
        @patch api_url: String,
        @patch models_url: String,
        @opt openai_api_mode: OpenaiApiMode,
        @opt options: BTreeMap<String, Value>,
        @opt enabled: bool,
    }
    camel eq pub struct UpsertProviderModelInput {
        provider_id: i64,
        @opt original_model_id: String,
        id: String,
        @opt display_name: String,
        #[serde(default)]
        supported_reasoning_efforts: Vec<ReasoningEffort>,
        #[serde(default = "default_true")]
        enabled: bool,
    }
    camel eq pub struct DeleteProviderModelParams {
        provider_id: i64,
        model_id: String,
    }
    plain eq pub struct IdParams { id: i64 }
    camel eq pub struct SetApiKeyParams { id: i64, api_key: String }
    plain eq pub struct NameParams { name: String }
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
        name: String,
        url: String,
        @opt enabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "deserialize_opt_mcp_tool_policy_map")]
        tool_policy: Option<BTreeMap<String, McpToolPolicy>>,
        @opt auth_kind: McpAuthKind,
        @opt proxy_override: McpProxySetting,
        @opt client_id: String,
        @opt allow_insecure_http: bool,
        @opt secret: McpSecretInput,
    }
    camel eq pub struct UpdateMcpServerInput {
        id: i64,
        @opt name: String,
        @opt url: String,
        @opt enabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "deserialize_opt_mcp_tool_policy_map")]
        tool_policy: Option<BTreeMap<String, McpToolPolicy>>,
        @opt auth_kind: McpAuthKind,
        @opt proxy_override: McpProxySetting,
        @patch client_id: String,
        @opt allow_insecure_http: bool,
    }
    camel eq pub struct ResolveToolApprovalParams {
        call_id: String,
        decision: ToolApprovalDecision,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_server(id: i64, enabled: bool) -> McpServerSummary {
        McpServerSummary {
            id,
            name: format!("srv-{id}"),
            transport: McpTransport::StreamableHttp,
            url: "https://mcp.example.com/sse".to_owned(),
            enabled,
            tool_policy: BTreeMap::new(),
            auth_kind: McpAuthKind::Auto,
            proxy_override: McpProxySetting::FollowGlobal,
            client_id: None,
            allow_insecure_http: false,
            secret_configured: false,
            header_names: Vec::new(),
        }
    }

    fn dummy_status(id: i64, state: McpConnectionState) -> McpServerStatus {
        McpServerStatus {
            server_id: id,
            name: format!("srv-{id}"),
            state,
            tool_count: 3,
            last_error: None,
            negotiated_auth: None,
        }
    }

    #[test]
    fn mcp_aggregate_health_implements_green_yellow_red_and_hidden_rules() {
        assert_eq!(
            McpAggregateHealth::from_servers(&[], &[]),
            McpAggregateHealth::Hidden
        );
        assert_eq!(
            McpAggregateHealth::from_servers(
                &[dummy_server(1, false)],
                &[dummy_status(1, McpConnectionState::Error)]
            ),
            McpAggregateHealth::Hidden
        );

        let two = [dummy_server(1, true), dummy_server(2, true)];
        assert_eq!(
            McpAggregateHealth::from_servers(
                &two,
                &[
                    dummy_status(1, McpConnectionState::Connected),
                    dummy_status(2, McpConnectionState::Connected),
                ]
            ),
            McpAggregateHealth::Healthy { enabled_count: 2 }
        );
        assert_eq!(
            McpAggregateHealth::from_servers(
                &two,
                &[
                    dummy_status(1, McpConnectionState::Connected),
                    dummy_status(2, McpConnectionState::AuthRequired),
                ]
            ),
            McpAggregateHealth::Degraded {
                healthy_count: 1,
                enabled_count: 2,
            }
        );
        assert_eq!(
            McpAggregateHealth::from_servers(
                &two,
                &[
                    dummy_status(1, McpConnectionState::Error),
                    dummy_status(2, McpConnectionState::Disconnected),
                ]
            ),
            McpAggregateHealth::AllFailed { enabled_count: 2 }
        );
    }

    #[test]
    fn mcp_tool_policy_map_deserializes_both_3_state_strings_and_legacy_booleans() {
        let json = serde_json::json!({
            "id": 1,
            "name": "devtools",
            "transport": "streamable-http",
            "url": "https://example.com/mcp",
            "enabled": true,
            "toolPolicy": {
                "read_console": true,
                "delete_db": false,
                "write_tag": "needs-approval"
            },
            "authKind": "auto",
            "clientId": null,
            "allowInsecureHttp": false,
            "secretConfigured": false,
            "headerNames": []
        });
        let parsed: McpServerSummary = serde_json::from_value(json).unwrap();
        assert_eq!(parsed.auth_kind, McpAuthKind::Auto);
        assert_eq!(parsed.proxy_override, McpProxySetting::FollowGlobal);
        assert_eq!(
            parsed.tool_policy.get("read_console"),
            Some(&McpToolPolicy::AlwaysAllow)
        );
        assert_eq!(
            parsed.tool_policy.get("delete_db"),
            Some(&McpToolPolicy::Disabled)
        );
        assert_eq!(
            parsed.tool_policy.get("write_tag"),
            Some(&McpToolPolicy::NeedsApproval)
        );
    }
}
