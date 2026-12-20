//! Providers, skills, MCP, and the library agent runtime.

#![forbid(unsafe_code)]

mod adapter;
mod agent;
mod compaction;
mod error;
mod library_tools;
mod loopback;
mod mcp;
mod oauth;
mod output_cap;
mod persistence;
mod providers;
mod proxy;
mod skills;
pub mod tool_name;
mod url_policy;

pub use adapter::{
    build_agent, build_agent_with_client, effective_reasoning_effort, generation_options,
    is_known_anthropic_model, is_known_gemini_model, require_model,
};
pub use agent::{
    AgentService, AgentTelemetrySummary, AgentTurnTelemetry, chat_usage_from_metadata,
    classify_agent_error, derive_auto_chat_title, extract_incoming_messages, wire_end,
};
pub use compaction::{
    COMPACTION_SUMMARY_HEADING, COMPACTION_SUMMARY_PREFIX, PortableCheckpoint,
    StaleCompactionCheckpoint, compaction_history_hash, compaction_strategy_key,
    estimate_active_context_tokens, load_portable_checkpoint,
};
pub use error::{ServiceError, ServiceResult};
pub use library_tools::{
    BoxFuture, DEFAULT_SEARCH_LIMIT, EditReceipt, LibraryToolMediaOps, LibraryToolsDeps,
    MAX_COLLECTION_PAGE, MAX_TOOL_PAYLOAD_BYTES, coalesce_track_edits, create_library_tools,
    to_library_query, tool_names,
};
pub use loopback::spawn_loopback_get;
pub use mcp::{
    McpManager, StreamableHttpTransport, TransportError, extract_mcp_tool_inputs,
    has_read_only_name_prefix, humanize_mcp_tool_name, is_valid_mcp_header_name,
    is_valid_mcp_header_value, normalize_mcp_prefix, sanitize_mcp_description,
    sanitize_mcp_tool_name, to_json_schema, validate_mcp_url,
};
pub use oauth::{
    AuthorizationServerMetadata, CallbackSession, ClientInformation, McpOAuthProvider, OAuthTokens,
    ProtectedResourceMetadata, pkce_s256, random_state, resource_metadata_url,
    start_callback_server,
};
pub use persistence::{
    ChatPersistence, MessageLog, StoredFunction, StoredMessage, StoredThinking, StoredToolCall,
    estimate_json_tokens, estimate_message_tokens_cjk, estimate_text_tokens_cjk, message_text,
    meta_key, reconcile_incoming_messages, repair_tool_call_history,
};
pub use providers::{
    ProbeRequest, ProvidersRepository, build_models_probe_request, validate_provider_base_url,
    validate_provider_url,
};
pub use proxy::{
    DEFAULT_PROXY_PROBE_URL, GLOBAL_PROXY_SECRET_KEY, GLOBAL_PROXY_SECRET_NAMESPACE,
    MCP_PROXY_SECRET_NAMESPACE, ProxySecretScope, build_client_for_resolved_proxy,
    build_global_http_client, build_mcp_http_client, clear_global_proxy_password,
    has_global_proxy_password, load_global_proxy_settings, set_global_proxy_password,
    should_bypass_proxy, test_proxy_connectivity,
};
pub use skills::{
    BTreeMapJson, BuiltinSlashCommandId, ChatSlashCommandEntry, ChatSlashCommandKind, ParsedSkill,
    SkillIssue, SkillParseError, SkillsService, builtin_skill_parse_count, builtin_slash_commands,
    parse_skill, parse_slash_command, render_skill_markdown, validate_skill,
};
pub use url_policy::{
    UrlProblem, mcp_url_problem, provider_base_url_problem, provider_optional_url_problem,
    remote_skill_url_problem,
};

pub use rv_core::RunUsageAccumulator;

#[cfg(test)]
mod cap_tests;
#[cfg(test)]
mod parity_tests;
#[cfg(test)]
mod tests;

/// Crate name marker so the workspace member links its dependencies.
pub const CRATE_NAME: &str = "rv-ai";

/// Locks a synchronous mutex, recovering its inner value if a previous holder panicked.
pub(crate) fn lock_unpoisoned<'a, T>(
    mutex: &'a std::sync::Mutex<T>,
    name: &'static str,
) -> std::sync::MutexGuard<'a, T> {
    mutex.lock().unwrap_or_else(|poison| {
        tracing::warn!(mutex = name, "recovering poisoned mutex");
        poison.into_inner()
    })
}

pub(crate) use rv_core::impl_debug_non_exhaustive;
