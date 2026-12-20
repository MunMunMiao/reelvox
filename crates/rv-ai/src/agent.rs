//! Multi-turn library agent.
//!
//! Streams Rig events as AG-UI chunks (`RUN_*`, `TEXT_MESSAGE_*`,
//! `TOOL_CALL_*`) immediately without buffering, repairs dangling `tool_call`
//! history on mid-turn cancellation/drop across OpenAI Responses, Chat
//! Completions, and Anthropic Messages, and records per-turn telemetry.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::adapter::build_agent_with_client;
use crate::compaction::{
    CHECKPOINT_NAMESPACE, ContextCheckpoint, TS_CHECKPOINT_NAMESPACE, TsCheckpoint,
};
use crate::error::{ServiceError, ServiceResult};
use crate::library_tools::{EditReceipt, LibraryToolsDeps, create_agent_library_tools};
use crate::mcp::{McpApprovalGate, McpApprovalRequest, McpManager};
use crate::persistence::{
    ChatPersistence, MessageLog, StoredFunction, StoredMessage, StoredThinking, StoredToolCall,
    estimate_message_tokens_cjk, message_text, message_text_cow, reconcile_incoming_messages,
    repair_tool_call_history,
};
use crate::providers::ProvidersRepository;
use crate::skills::{ChatSlashCommandEntry, SkillsService};
use futures::StreamExt;
use rig::agent::{
    AgentHook, CompletionCallAction, CompletionCallEvent, HookContext, MultiTurnStreamItem,
};
use rig::completion::message::{
    AssistantContent, AssistantMessage, Message, ToolCall as RigToolCall,
};
use rig::completion::{FinishReason, PromptError};
use rig::message::{Origin, Reasoning, ToolResult, ToolResultContent};
use rig::run::RequestPatch;
use rig::streaming::{Item, Part, PartKind, StreamEvent};
use rig::tool::ToolExecutionError;
use rv_core::{
    AgentCompactResult, AgentRunStatus, AgentStatusPayload, AgentStreamStartParams,
    AgentStreamWireEvent, BackendEvent, ChatTurnUsage, McpToolPolicy, ProviderKind, RpcErrorCode,
    RpcErrorPayload, RunUsageAccumulator, ToolApprovalDecision, ToolApprovalRequestPayload,
};
use rv_db::LibraryDatabase;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

const MAX_TURNS: usize = 12;
const MAX_TELEMETRY_HISTORY: usize = 64;

/// Per-run agent telemetry capturing TTFT, total latency, token consumption,
/// tool-call latency, compaction savings, and cancellation recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTurnTelemetry {
    pub stream_id: String,
    pub conversation_id: i64,
    pub provider_kind: ProviderKind,
    pub model: String,
    pub ttft_ms: Option<u64>,
    pub turn_latency_ms: u64,
    pub llm_turns: u32,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub reasoning_tokens: u64,
    pub tool_call_count: u32,
    pub tool_call_latency_ms: u64,
    pub compaction_count: u32,
    pub compaction_tokens_saved: i64,
    pub cancelled: bool,
    pub failed: bool,
    pub repaired_tool_calls: usize,
}

/// Aggregate telemetry snapshot across agent runs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTelemetrySummary {
    pub total_runs: u64,
    pub cancelled_runs: u64,
    pub failed_runs: u64,
    pub total_turn_latency_ms: u64,
    pub last_ttft_ms: Option<u64>,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub total_reasoning_tokens: u64,
    pub total_tool_calls: u64,
    pub total_tool_call_latency_ms: u64,
    pub total_compactions: u64,
    pub total_compaction_tokens_saved: i64,
    pub total_repaired_tool_calls: u64,
    pub recent_turns: Vec<AgentTurnTelemetry>,
}

#[derive(Default)]
struct TelemetryState {
    total_runs: u64,
    cancelled_runs: u64,
    failed_runs: u64,
    total_turn_latency_ms: u64,
    last_ttft_ms: Option<u64>,
    total_prompt_tokens: u64,
    total_completion_tokens: u64,
    total_reasoning_tokens: u64,
    total_tool_calls: u64,
    total_tool_call_latency_ms: u64,
    total_compactions: u64,
    total_compaction_tokens_saved: i64,
    total_repaired_tool_calls: u64,
    recent: VecDeque<AgentTurnTelemetry>,
}

impl TelemetryState {
    fn record_turn(&mut self, entry: AgentTurnTelemetry) {
        self.total_runs = self.total_runs.saturating_add(1);
        if entry.cancelled {
            self.cancelled_runs = self.cancelled_runs.saturating_add(1);
        }
        if entry.failed {
            self.failed_runs = self.failed_runs.saturating_add(1);
        }
        self.total_turn_latency_ms = self
            .total_turn_latency_ms
            .saturating_add(entry.turn_latency_ms);
        if entry.ttft_ms.is_some() {
            self.last_ttft_ms = entry.ttft_ms;
        }
        self.total_prompt_tokens = self.total_prompt_tokens.saturating_add(entry.prompt_tokens);
        self.total_completion_tokens = self
            .total_completion_tokens
            .saturating_add(entry.completion_tokens);
        self.total_reasoning_tokens = self
            .total_reasoning_tokens
            .saturating_add(entry.reasoning_tokens);
        self.total_tool_calls = self
            .total_tool_calls
            .saturating_add(u64::from(entry.tool_call_count));
        self.total_tool_call_latency_ms = self
            .total_tool_call_latency_ms
            .saturating_add(entry.tool_call_latency_ms);
        self.total_compactions = self
            .total_compactions
            .saturating_add(u64::from(entry.compaction_count));
        self.total_compaction_tokens_saved = self
            .total_compaction_tokens_saved
            .saturating_add(entry.compaction_tokens_saved);
        self.total_repaired_tool_calls = self
            .total_repaired_tool_calls
            .saturating_add(entry.repaired_tool_calls as u64);
        if self.recent.len() >= MAX_TELEMETRY_HISTORY {
            self.recent.pop_front();
        }
        self.recent.push_back(entry);
    }

    fn record_manual_compaction(&mut self, saved_tokens: i64) {
        if saved_tokens > 0 {
            self.total_compactions = self.total_compactions.saturating_add(1);
            self.total_compaction_tokens_saved = self
                .total_compaction_tokens_saved
                .saturating_add(saved_tokens);
        }
    }

    fn snapshot(&self) -> AgentTelemetrySummary {
        AgentTelemetrySummary {
            total_runs: self.total_runs,
            cancelled_runs: self.cancelled_runs,
            failed_runs: self.failed_runs,
            total_turn_latency_ms: self.total_turn_latency_ms,
            last_ttft_ms: self.last_ttft_ms,
            total_prompt_tokens: self.total_prompt_tokens,
            total_completion_tokens: self.total_completion_tokens,
            total_reasoning_tokens: self.total_reasoning_tokens,
            total_tool_calls: self.total_tool_calls,
            total_tool_call_latency_ms: self.total_tool_call_latency_ms,
            total_compactions: self.total_compactions,
            total_compaction_tokens_saved: self.total_compaction_tokens_saved,
            total_repaired_tool_calls: self.total_repaired_tool_calls,
            recent_turns: self.recent.iter().cloned().collect(),
        }
    }
}

struct ActiveRun {
    conversation_id: i64,
    cancel: tokio::sync::watch::Sender<bool>,
}

#[derive(Default)]
struct RunState {
    streams: HashMap<String, ActiveRun>,
    compacting: HashSet<i64>,
}

struct PendingToolApproval {
    stream_id: String,
    conversation_id: i64,
    server_id: i64,
    raw_name: String,
    sender: oneshot::Sender<ToolApprovalDecision>,
}

struct ConversationGuard<'a> {
    service: &'a AgentService,
    conversation_id: i64,
    stream_id: Option<&'a str>,
    needs_db_tool_repair: AtomicBool,
}

impl Drop for ConversationGuard<'_> {
    fn drop(&mut self) {
        if self.needs_db_tool_repair.load(Ordering::Acquire) {
            match self
                .service
                .persistence
                .repair_dangling_tool_calls_in_db(self.conversation_id)
            {
                Ok(repaired) if repaired > 0 => {
                    {
                        let mut telemetry =
                            crate::lock_unpoisoned(&self.service.telemetry, "agent telemetry");
                        telemetry.total_repaired_tool_calls = telemetry
                            .total_repaired_tool_calls
                            .saturating_add(repaired as u64);
                    }
                    tracing::debug!(
                        conversation_id = self.conversation_id,
                        repaired,
                        "repaired dangling tool calls after mid-turn task drop"
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(%error, "failed to repair dangling tool calls on drop");
                }
            }
        }
        if let Some(stream_id) = self.stream_id {
            self.service.clear_pending_approvals_for_stream(stream_id);
        }
        let mut active = crate::lock_unpoisoned(&self.service.active, "agent active runs");
        if let Some(stream_id) = self.stream_id {
            active.streams.remove(stream_id);
            drop(active);
            self.service.emit_status();
        } else {
            active.compacting.remove(&self.conversation_id);
        }
    }
}

pub struct AgentService {
    db: LibraryDatabase,
    providers: ProvidersRepository,
    skills: SkillsService,
    persistence: ChatPersistence,
    mcp: Arc<McpManager>,
    emit: Arc<dyn Fn(BackendEvent) + Send + Sync>,
    library: LibraryToolsDeps,
    active: Mutex<RunState>,
    pending_approvals: Arc<Mutex<HashMap<String, PendingToolApproval>>>,
    telemetry: Mutex<TelemetryState>,
}

crate::impl_debug_non_exhaustive!(AgentService);

impl AgentService {
    /// Runs a synchronous chat-persistence call (a whole-conversation read or rewrite) on the
    /// blocking pool, or inline when no Tokio runtime is running.
    async fn with_persistence<T: Send + 'static>(
        &self,
        work: impl FnOnce(&ChatPersistence) -> ServiceResult<T> + Send + 'static,
    ) -> ServiceResult<T> {
        let persistence = self.persistence.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => runtime
                .spawn_blocking(move || work(&persistence))
                .await
                .map_err(|error| {
                    ServiceError::internal(format!("Chat persistence task failed: {error}"))
                })?,
            Err(_) => work(&persistence),
        }
    }

    pub fn new(
        db: LibraryDatabase,
        providers: ProvidersRepository,
        skills: SkillsService,
        persistence: ChatPersistence,
        mcp: Arc<McpManager>,
        emit: Arc<dyn Fn(BackendEvent) + Send + Sync>,
        library: LibraryToolsDeps,
    ) -> Self {
        Self {
            db,
            providers,
            skills,
            persistence,
            mcp,
            emit,
            library,
            active: Mutex::default(),
            pending_approvals: Arc::new(Mutex::new(HashMap::new())),
            telemetry: Mutex::default(),
        }
    }

    /// Resolves an in-flight `McpToolPolicy::NeedsApproval` request keyed by `approval_id`
    /// (`ToolApprovalRequestPayload.call_id`).
    ///
    /// - `AllowOnce`: unblocks the waiting tool call for this invocation only.
    /// - `AlwaysAllow`: persists `McpToolPolicy::AlwaysAllow` to `mcp_servers.tool_policy` and runs.
    /// - `Reject`: returns a user-declined tool result without calling the remote MCP server.
    pub fn resolve_tool_approval(
        &self,
        approval_id: &str,
        decision: ToolApprovalDecision,
    ) -> ServiceResult<()> {
        let trimmed = approval_id.trim();
        if trimmed.is_empty() {
            return Err(ServiceError::invalid_arg("Approval ID must be non-empty"));
        }
        let entry = crate::lock_unpoisoned(&self.pending_approvals, "pending tool approvals")
            .remove(trimmed)
            .ok_or_else(|| {
                ServiceError::not_found(format!(
                    "Tool approval request \"{trimmed}\" is not pending or already expired"
                ))
            })?;
        if decision == ToolApprovalDecision::AlwaysAllow {
            self.mcp.set_mcp_tool_policy(
                entry.server_id,
                &entry.raw_name,
                McpToolPolicy::AlwaysAllow,
            )?;
        }
        let _ = entry.sender.send(decision);
        Ok(())
    }

    /// Returns the unified `/` slash-command catalog combining built-in session commands
    /// (`/compact`, `/new`, `/undo`, `/clear`) with active library skills.
    pub fn list_slash_commands(&self) -> ServiceResult<Vec<ChatSlashCommandEntry>> {
        self.skills.list_slash_commands()
    }

    fn clear_pending_approvals_for_stream(&self, stream_id: &str) {
        crate::lock_unpoisoned(&self.pending_approvals, "pending tool approvals")
            .retain(|_, entry| entry.stream_id != stream_id);
    }

    fn clear_pending_approvals_for_conversation(&self, conversation_id: i64) {
        crate::lock_unpoisoned(&self.pending_approvals, "pending tool approvals")
            .retain(|_, entry| entry.conversation_id != conversation_id);
    }

    pub fn telemetry_snapshot(&self) -> AgentTelemetrySummary {
        crate::lock_unpoisoned(&self.telemetry, "agent telemetry").snapshot()
    }

    pub fn last_turn_telemetry(&self, conversation_id: i64) -> Option<AgentTurnTelemetry> {
        crate::lock_unpoisoned(&self.telemetry, "agent telemetry")
            .recent
            .iter()
            .rev()
            .find(|entry| entry.conversation_id == conversation_id)
            .cloned()
    }

    pub fn get_status(&self) -> AgentRunStatus {
        let active = crate::lock_unpoisoned(&self.active, "agent active runs");
        let mut ids: Vec<i64> = active
            .streams
            .values()
            .map(|run| run.conversation_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        AgentRunStatus {
            active_streams: active.streams.len() as i64,
            running_conversation_ids: ids,
        }
    }

    fn emit_status(&self) {
        let status = self.get_status();
        (self.emit)(BackendEvent::AgentStatus(AgentStatusPayload {
            active_streams: status.active_streams,
            running_conversation_ids: status.running_conversation_ids,
        }));
    }

    pub fn cancel_stream(&self, stream_id: &str) -> bool {
        let found = {
            let active = crate::lock_unpoisoned(&self.active, "agent active runs");
            let Some(run) = active.streams.get(stream_id) else {
                return false;
            };
            if run.cancel.send(true).is_err() {
                tracing::debug!("cancel watcher already dropped");
            }
            true
        };
        if found {
            self.clear_pending_approvals_for_stream(stream_id);
        }
        found
    }

    pub fn cancel_conversation(&self, conversation_id: i64) -> i64 {
        let cancelled = {
            let active = crate::lock_unpoisoned(&self.active, "agent active runs");
            let mut cancelled = 0_i64;
            for run in active.streams.values() {
                if run.conversation_id == conversation_id {
                    if run.cancel.send(true).is_err() {
                        tracing::debug!("cancel watcher already dropped");
                    }
                    cancelled += 1;
                }
            }
            cancelled
        };
        if cancelled > 0 {
            self.clear_pending_approvals_for_conversation(conversation_id);
        }
        cancelled
    }

    pub fn dispose(&self) {
        {
            let active = crate::lock_unpoisoned(&self.active, "agent active runs");
            for run in active.streams.values() {
                if run.cancel.send(true).is_err() {
                    tracing::debug!("cancel watcher already dropped");
                }
            }
        }
        crate::lock_unpoisoned(&self.pending_approvals, "pending tool approvals").clear();
    }

    pub async fn stream_chat<F>(
        &self,
        stream_id: &str,
        params: AgentStreamStartParams,
        mut on_chunk: F,
    ) -> ServiceResult<()>
    where
        F: FnMut(Value),
    {
        self.stream_chat_wire(stream_id, params, |event| {
            if let AgentStreamWireEvent::Chunk { chunk, .. } = event {
                on_chunk(chunk);
            }
        })
        .await
    }

    pub async fn stream_chat_wire<F>(
        &self,
        stream_id: &str,
        params: AgentStreamStartParams,
        mut on_wire: F,
    ) -> ServiceResult<()>
    where
        F: FnMut(AgentStreamWireEvent),
    {
        let run_started_at = Instant::now();
        let conversation = self.persistence.get_conversation(params.conversation_id)?;
        let provider_id = params.provider_id.unwrap_or(conversation.provider_id);
        let provider = self.providers.get_provider(provider_id)?;
        let api_key = self.providers.resolve_api_key(&provider)?;
        let model = params.model.clone().unwrap_or(conversation.model.clone());
        let model = model.trim().to_owned();
        let incoming = extract_incoming_messages(&params)?;
        let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(false);
        let run_guard = {
            let mut active = crate::lock_unpoisoned(&self.active, "agent active runs");
            if active.streams.contains_key(stream_id)
                || active
                    .streams
                    .values()
                    .any(|run| run.conversation_id == conversation.id)
                || active.compacting.contains(&conversation.id)
            {
                return Err(ServiceError::conflict(format!(
                    "Conversation {} already has an active operation",
                    conversation.id
                )));
            }
            active.streams.insert(
                stream_id.to_owned(),
                ActiveRun {
                    conversation_id: conversation.id,
                    cancel: cancel_tx,
                },
            );
            ConversationGuard {
                service: self,
                conversation_id: conversation.id,
                stream_id: Some(stream_id),
                needs_db_tool_repair: AtomicBool::new(false),
            }
        };
        self.emit_status();
        let conversation_id = conversation.id;
        let (stored, message_log) = self
            .with_persistence(move |persistence| {
                persistence.load_stored_messages_logged(conversation_id)
            })
            .await?;
        let reconciled = reconcile_incoming_messages(&stored, &incoming);
        let Some(reconciled_prompt_index) = reconciled
            .iter()
            .rposition(|message| message.role == "user")
        else {
            return Err(ServiceError::invalid_arg(
                "Agent stream request requires a user message",
            ));
        };
        if conversation.title.is_none()
            && let Some(prompt) = incoming.iter().find_map(|message| {
                if message.role == "user" {
                    let text = message_text(message);
                    if text.trim().is_empty() {
                        None
                    } else {
                        Some(text)
                    }
                } else {
                    None
                }
            })
            && let Err(error) = self
                .persistence
                .rename_conversation(conversation.id, &derive_auto_chat_title(&prompt))
        {
            tracing::warn!(%error, "failed to derive conversation title");
        }
        let (mut transcript, is_retry) = assemble_transcript(&stored, &reconciled);
        let is_cutoff = transcript.len() < stored.len();
        let replaces_stored_turn = is_retry || is_cutoff;
        let prompt_index = transcript.len() - reconciled.len() + reconciled_prompt_index;
        // Repair any dangling tool_calls in the historical prefix before building Rig messages
        // so follow-up turns after mid-turn cancellation never fail with 400 protocol errors.
        let mut repaired_tool_calls = 0_usize;
        if prompt_index > 0 {
            let mut prefix = transcript[..prompt_index].to_vec();
            let fixed = repair_tool_call_history(&mut prefix);
            if fixed > 0 {
                repaired_tool_calls += fixed;
                let suffix = transcript.split_off(prompt_index);
                transcript = prefix;
                let repaired_prompt_idx = transcript.len();
                transcript.extend(suffix);
                return self
                    .finish_prepared_stream(
                        stream_id,
                        &params,
                        &conversation,
                        provider,
                        api_key,
                        model,
                        transcript,
                        message_log,
                        repaired_prompt_idx,
                        replaces_stored_turn,
                        repaired_tool_calls,
                        run_started_at,
                        run_guard,
                        &mut cancel_rx,
                        &mut on_wire,
                    )
                    .await;
            }
        }
        self.finish_prepared_stream(
            stream_id,
            &params,
            &conversation,
            provider,
            api_key,
            model,
            transcript,
            message_log,
            prompt_index,
            replaces_stored_turn,
            repaired_tool_calls,
            run_started_at,
            run_guard,
            &mut cancel_rx,
            &mut on_wire,
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "consumes the prepared turn's parts by value; a one-use struct would only rename them"
    )]
    async fn finish_prepared_stream<F>(
        &self,
        stream_id: &str,
        params: &AgentStreamStartParams,
        conversation: &rv_core::ConversationSummary,
        provider: rv_core::ProviderSummary,
        api_key: String,
        model: String,
        transcript: Vec<StoredMessage>,
        mut message_log: MessageLog,
        prompt_index: usize,
        replaces_stored_turn: bool,
        mut repaired_tool_calls: usize,
        run_started_at: Instant,
        run_guard: ConversationGuard<'_>,
        cancel_rx: &mut tokio::sync::watch::Receiver<bool>,
        on_wire: &mut F,
    ) -> ServiceResult<()>
    where
        F: FnMut(AgentStreamWireEvent),
    {
        let effective_api_url = provider
            .api_url
            .as_deref()
            .unwrap_or_else(|| provider.kind.default_api_url());
        let replay_scope = rv_core::hash::to_hex(&Sha256::digest(format!(
            "{}\n{}",
            provider.id,
            effective_api_url.trim().trim_end_matches('/'),
        )));
        let anthropic_model = (provider.kind == ProviderKind::Anthropic
            && provider.id == conversation.provider_id
            && model == conversation.model)
            .then_some(conversation.model.as_str());
        let (history, prompt) =
            split_prompt(&transcript, prompt_index, &replay_scope, anthropic_model);
        let scoped = params.worklist_id.or(conversation.worklist_id);
        let (edit_tx, mut edit_rx) = mpsc::unbounded_channel::<EditReceipt>();
        let (approval_tx, mut approval_rx) =
            mpsc::unbounded_channel::<ToolApprovalRequestPayload>();
        let mut library = library_deps_with_scope(&self.library, scoped);
        library.default_worklist_id = scoped;
        let previous_edit = library.on_edit.clone();
        library.on_edit = Arc::new(move |receipt| {
            if edit_tx.send(receipt.clone()).is_err() {
                tracing::debug!("edit receipt listener dropped");
            }
            previous_edit(receipt);
        });
        let approval_gate: McpApprovalGate = {
            let pending = Arc::clone(&self.pending_approvals);
            let approval_tx = approval_tx.clone();
            let gate_cancel_rx = cancel_rx.clone();
            let gate_stream_id = stream_id.to_owned();
            let gate_conversation_id = conversation.id;
            Arc::new(move |request: McpApprovalRequest| {
                let pending = Arc::clone(&pending);
                let approval_tx = approval_tx.clone();
                let mut cancel_watch = gate_cancel_rx.clone();
                let stream_id = gate_stream_id.clone();
                let conversation_id = gate_conversation_id;
                Box::pin(async move {
                    if *cancel_watch.borrow() {
                        return Err(ToolExecutionError::other(
                            "Tool approval cancelled because the agent run was stopped.",
                        ));
                    }
                    let call_id = format!("approval-{}", Uuid::new_v4());
                    let (tx, rx) = oneshot::channel::<ToolApprovalDecision>();
                    crate::lock_unpoisoned(&pending, "pending tool approvals").insert(
                        call_id.clone(),
                        PendingToolApproval {
                            stream_id,
                            conversation_id,
                            server_id: request.server_id,
                            raw_name: request.raw_name.clone(),
                            sender: tx,
                        },
                    );
                    let payload = ToolApprovalRequestPayload {
                        call_id: call_id.clone(),
                        conversation_id,
                        server_id: request.server_id,
                        server_name: request.server_name,
                        raw_name: request.raw_name,
                        display_title: request.display_title,
                        arguments: request.arguments,
                    };
                    if approval_tx.send(payload).is_err() {
                        crate::lock_unpoisoned(&pending, "pending tool approvals").remove(&call_id);
                        return Err(ToolExecutionError::other(
                            "Agent stream closed while awaiting tool approval.",
                        ));
                    }
                    tokio::select! {
                        decision = rx => match decision {
                            Ok(decision) => Ok(decision),
                            Err(_) => Err(ToolExecutionError::other(
                                "Tool approval cancelled before user responded.",
                            )),
                        },
                        changed = cancel_watch.changed() => {
                            crate::lock_unpoisoned(&pending, "pending tool approvals")
                                .remove(&call_id);
                            let _ = changed;
                            Err(ToolExecutionError::other(
                                "Tool approval cancelled because the agent run was stopped.",
                            ))
                        }
                    }
                })
            })
        };
        let mut tools = create_agent_library_tools(library);
        let skills = self
            .skills
            .agent_integration(params.skill_names.as_deref(), provider.kind)?;
        tools.extend(skills.tools);
        tools.extend(self.mcp.build_agent_tools_with_gate(approval_gate)?);
        let mut preamble = build_system_prompt(params);
        if !skills.instructions.is_empty() {
            preamble.push_str("\n\n");
            preamble.push_str(&skills.instructions);
        }
        // `params.max_tokens` is the context-window budget, not a completion cap.
        let context_budget_tokens = params.max_tokens.unwrap_or(64_000).max(1);
        let http_client = self
            .providers
            .http_client_for(Some(effective_api_url), None)?;
        let agent = build_agent_with_client(
            &provider,
            &api_key,
            &model,
            params.reasoning_effort,
            &preamble,
            tools,
            None,
            Some(http_client.clone()),
        )?;
        let (compaction_tx, mut compaction_rx) = mpsc::unbounded_channel();
        let checkpoints = Arc::new(Mutex::new(RunCheckpoints::default()));
        let mut builder = agent
            .prompt(prompt)
            .max_turns(MAX_TURNS)
            .add_hook(ContextBudgetHook {
                budget: context_budget_tokens,
                preamble: preamble.clone(),
                provider: provider.clone(),
                api_key: api_key.clone(),
                model: model.clone(),
                http_client: Some(http_client),
                db: self.db.clone(),
                conversation_id: conversation.id,
                updates: compaction_tx,
                source: Arc::from(&transcript[..=prompt_index]),
                checkpoints: Arc::clone(&checkpoints),
                defer_checkpoints: replaces_stored_turn,
                anthropic_model: anthropic_model.map(str::to_owned),
                replay_scope: replay_scope.clone(),
            });
        if !history.is_empty() {
            builder = builder.history(history);
        }
        let run_id = stream_id.to_owned();
        let thread_id = conversation.id.to_string();
        let mut seq = 0_u64;
        emit_wire(
            on_wire,
            &run_id,
            json!({"type": "RUN_STARTED", "threadId": thread_id, "runId": run_id}),
            &mut seq,
        );
        emit_wire(
            on_wire,
            &run_id,
            json!({"type": "CUSTOM", "name": "skills:state", "value": skills.state}),
            &mut seq,
        );
        let mut stream = builder.stream();
        let mut saw_error = false;
        let mut cancelled = false;
        let mut run_error: Option<ServiceError> = None;
        let mut accumulator = RunUsageAccumulator::new();
        let previous_message_count = transcript.len();
        let mut persisted = transcript;
        // `persisted[..saved_prefix]` is exactly what `message_log` says is stored, so each
        // save only serializes and writes the messages after it. The turn's first save
        // compares the whole (possibly cut-off or repaired) transcript once.
        let mut saved_prefix = 0_usize;
        let mut assistant = AssistantTurn::default();
        let mut wire_tool_ids = HashMap::new();
        let mut tool_start_times = HashMap::<String, Instant>::new();
        let mut native_transcript = Vec::new();
        let mut turn: u32 = 0;
        let mut llm_turns: u32 = 0;
        let mut ttft_ms: Option<u64> = None;
        let mut tool_call_count: u32 = 0;
        let mut tool_call_latency_ms: u64 = 0;
        let mut compaction_count: u32 = 0;
        let mut compaction_tokens_saved: i64 = 0;
        let conversation_id = conversation.id;

        let mut note_compaction = |update: &Value| {
            compaction_count = compaction_count.saturating_add(1);
            if let (Some(before), Some(after)) = (
                update.get("tokensBefore").and_then(Value::as_i64),
                update.get("tokensAfter").and_then(Value::as_i64),
            ) && before > after
            {
                compaction_tokens_saved = compaction_tokens_saved.saturating_add(before - after);
            }
        };

        let result = async {
            loop {
                tokio::select! {
                    biased;
                    changed = cancel_rx.changed() => {
                        if changed.is_err() || *cancel_rx.borrow() {
                            cancelled = true;
                            break;
                        }
                    }
                    Some(update) = compaction_rx.recv() => {
                        note_compaction(&update);
                        emit_wire(on_wire, &run_id, json!({"type": "CUSTOM", "name": "context_compacted", "value": update}), &mut seq);
                    }
                    Some(approval) = approval_rx.recv() => {
                        emit_wire(
                            on_wire,
                            &run_id,
                            json!({
                                "type": "CUSTOM",
                                "name": "tool_approval_requested",
                                "value": approval,
                            }),
                            &mut seq,
                        );
                    }
                    Some(receipt) = edit_rx.recv() => {
                        emit_edit_receipt(on_wire, &run_id, &receipt, &mut seq);
                    }
                    next = stream.next() => {
                        let Some(next) = next else { break };
                        let mut emit = |chunk| emit_wire(on_wire, &run_id, chunk, &mut seq);
                        let item = match next {
                            Ok(item) => item,
                            Err(error) => {
                                saw_error = true;
                                let classified = classify_prompt_error(error);
                                run_error = Some(classified.clone());
                                assistant.close_stream(&run_id, turn, &mut emit);
                                emit(json!({"type": "RUN_ERROR", "message": classified.message, "code": classified.code.as_str(), "threadId": thread_id, "runId": run_id}));
                                break;
                            }
                        };
                        match item {
                            MultiTurnStreamItem::StreamAssistantItem(Item::Event(event)) => {
                                if ttft_ms.is_none() {
                                    ttft_ms = Some(run_started_at.elapsed().as_millis() as u64);
                                }
                                if let Some((call_id, wire_id)) = assistant.stream_event(event, &run_id, turn, &mut emit) {
                                    tool_start_times.entry(call_id.clone()).or_insert_with(Instant::now);
                                    wire_tool_ids.insert(call_id, wire_id);
                                }
                            }
                            MultiTurnStreamItem::ToolCall { tool_call } => {
                                if ttft_ms.is_none() {
                                    ttft_ms = Some(run_started_at.elapsed().as_millis() as u64);
                                }
                                let cid = tool_call.id.wire().to_string();
                                tool_start_times.entry(cid).or_insert_with(Instant::now);
                                assistant.tool_call(&tool_call, &run_id, turn, &mut emit);
                            }
                            MultiTurnStreamItem::ToolResult { tool_result } => {
                                tool_call_count = tool_call_count.saturating_add(1);
                                let call_id = tool_result.call.wire().to_string();
                                if let Some(started) = tool_start_times.remove(&call_id) {
                                    tool_call_latency_ms = tool_call_latency_ms
                                        .saturating_add(started.elapsed().as_millis() as u64);
                                }
                                let output = tool_result_text(&tool_result.content);
                                let error = tool_result.is_error.then(|| match output.trim() {
                                    "" => "Tool execution failed".to_owned(),
                                    _ => output.clone(),
                                });
                                let message_id = format!("tool-{call_id}");
                                let wire_id = wire_tool_ids.remove(&call_id).unwrap_or_else(|| call_id.clone());
                                let mut chunk = json!({"type": "TOOL_CALL_RESULT", "messageId": message_id, "toolCallId": wire_id, "content": output, "role": "tool"});
                                if let Some(error) = &error {
                                    chunk["error"] = json!(error);
                                }
                                // Emit TOOL_CALL_RESULT & edit receipts to UI immediately before SQLite write.
                                emit(chunk);
                                drain_edit_receipts(&mut edit_rx, on_wire, &run_id, &mut seq);
                                if !assistant.calls.is_empty() {
                                    persisted.push(std::mem::take(&mut assistant).into_message(
                                        text_message_id(&run_id, turn), None,
                                    ));
                                    turn = turn.saturating_add(1);
                                }
                                persisted.push(StoredMessage {
                                    role: "tool".to_owned(),
                                    error,
                                    content: Value::String(output),
                                    id: Some(message_id),
                                    name: Some(tool_result.name.to_string()),
                                    tool_call_id: Some(call_id),
                                    metadata: Some(Map::from_iter([("toolResult".to_owned(), json!(&tool_result))])),
                                    created_at: Some(rv_core::now_iso()),
                                    ..StoredMessage::default()
                                });
                                // Mark that a partial tool turn is in SQLite in case the future is dropped/aborted.
                                run_guard.needs_db_tool_repair.store(true, Ordering::Release);
                                match self.persistence.save_stored_messages_logged(&mut message_log, &persisted, saved_prefix) {
                                    Ok(()) => saved_prefix = persisted.len(),
                                    Err(error) => {
                                        // The log may have been re-read: compare everything next time.
                                        saved_prefix = 0;
                                        tracing::warn!(%error, "failed to checkpoint tool turn");
                                    }
                                }
                            }
                            MultiTurnStreamItem::CompletionCall(call) => {
                                llm_turns = llm_turns.saturating_add(1);
                                assistant.close_stream(&run_id, turn, &mut emit);
                                let usage = usage_json(&call.usage);
                                accumulator.add_chunk(Some(&usage), None);
                                let finish_reason = call.finish_reason.as_ref().map_or_else(
                                    || "stop".to_owned(),
                                    finish_reason_name,
                                );
                                emit(json!({
                                    "type": "RUN_FINISHED", "threadId": thread_id, "runId": run_id,
                                    "finishReason": finish_reason, "usage": usage,
                                }));
                            }
                            MultiTurnStreamItem::FinalResponse(response) => {
                                if ttft_ms.is_none() {
                                    ttft_ms = Some(run_started_at.elapsed().as_millis() as u64);
                                }
                                if assistant.text.is_empty() {
                                    assistant.write_text(Part::new(0), &response.output(), &run_id, turn, &mut emit);
                                }
                                native_transcript = response.messages;
                            }
                            _ => {}
                        }
                    }
                }
            }
            Ok::<(), ServiceError>(())
        }
        .await;

        assistant.close_stream(&run_id, turn, &mut |chunk| {
            emit_wire(on_wire, &run_id, chunk, &mut seq);
        });
        while let Ok(update) = compaction_rx.try_recv() {
            note_compaction(&update);
            emit_wire(
                on_wire,
                &run_id,
                json!({"type": "CUSTOM", "name": "context_compacted", "value": update}),
                &mut seq,
            );
        }
        drain_edit_receipts(&mut edit_rx, on_wire, &run_id, &mut seq);
        let succeeded = !cancelled && !saw_error;
        let accumulated_usage = accumulator.to_usage();
        let final_usage = succeeded.then_some(accumulated_usage).flatten();
        if !assistant.is_empty() {
            persisted
                .push(assistant.into_message(text_message_id(&run_id, turn), final_usage.as_ref()));
        } else if let Some(usage) = final_usage.as_ref()
            && let Some(last) = persisted
                .iter_mut()
                .rev()
                .take_while(|message| message.role != "user")
                .find(|message| message.role == "assistant")
        {
            let mut meta = last.metadata.clone().unwrap_or_default();
            meta.insert(
                "usage".to_owned(),
                serde_json::to_value(usage).unwrap_or(Value::Null),
            );
            last.metadata = Some(meta);
        }
        let interrupted_cutoff =
            replaces_stored_turn && !succeeded && persisted.len() == previous_message_count;
        if !interrupted_cutoff {
            attach_assistant_replay(
                &mut persisted[previous_message_count..],
                native_transcript,
                &replay_scope,
            );
            // Only messages after the prompt (the last user message) changed since the last
            // save: replay metadata, usage, the final assistant turn.
            let mut unchanged_prefix = saved_prefix.min(prompt_index + 1);
            // If cancelled or errored mid-tool-call, synthesize cancelled tool responses
            // immediately so no dangling tool_calls remain in SQLite.
            if !succeeded {
                let fixed = repair_tool_call_history(&mut persisted);
                if fixed > 0 {
                    unchanged_prefix = 0;
                }
                repaired_tool_calls += fixed;
            }
            let RunCheckpoints {
                native,
                mut portable,
            } = std::mem::take(&mut *crate::lock_unpoisoned(
                &checkpoints,
                "agent checkpoints",
            ));
            let saved = if replaces_stored_turn && succeeded {
                if let Some(checkpoint) = &mut portable {
                    checkpoint.refresh_source_hash(&persisted);
                }
                self.persistence.save_logged_with_checkpoints(
                    &mut message_log,
                    &persisted,
                    unchanged_prefix,
                    native.as_ref(),
                    portable.as_ref(),
                )
            } else {
                self.persistence.save_stored_messages_logged(
                    &mut message_log,
                    &persisted,
                    unchanged_prefix,
                )
            };
            match saved {
                Ok(()) => {
                    run_guard
                        .needs_db_tool_repair
                        .store(false, Ordering::Release);
                    // Final provider replay metadata can change the rows hashed during a tool turn.
                    if !replaces_stored_turn
                        && succeeded
                        && let Some(mut checkpoint) = portable
                        && checkpoint.refresh_source_hash(&persisted)
                        && let Err(error) = self.persistence.save_context_checkpoint(
                            conversation_id,
                            TS_CHECKPOINT_NAMESPACE,
                            &checkpoint,
                        )
                    {
                        tracing::warn!(%error, "failed to save final TanStack context checkpoint");
                    }
                }
                Err(error) if succeeded => {
                    emit_wire(
                        on_wire,
                        &run_id,
                        json!({"type": "RUN_ERROR", "message": error.message, "code": error.code.as_str(), "threadId": thread_id, "runId": run_id}),
                        &mut seq,
                    );
                    run_error = Some(error);
                }
                Err(_) => {}
            }
        } else {
            run_guard
                .needs_db_tool_repair
                .store(false, Ordering::Release);
        }

        let turn_telemetry = AgentTurnTelemetry {
            stream_id: run_id.clone(),
            conversation_id,
            provider_kind: provider.kind,
            model,
            ttft_ms,
            turn_latency_ms: run_started_at.elapsed().as_millis() as u64,
            llm_turns,
            prompt_tokens: accumulated_usage.map_or(0, |u| u.input_tokens),
            completion_tokens: accumulated_usage.map_or(0, |u| u.output_tokens),
            reasoning_tokens: accumulated_usage
                .and_then(|u| u.reasoning_tokens)
                .unwrap_or(0),
            tool_call_count,
            tool_call_latency_ms,
            compaction_count,
            compaction_tokens_saved,
            cancelled,
            failed: saw_error || run_error.is_some(),
            repaired_tool_calls,
        };
        crate::lock_unpoisoned(&self.telemetry, "agent telemetry").record_turn(turn_telemetry);

        drop(run_guard);
        if cancelled {
            emit_wire(
                on_wire,
                &run_id,
                json!({"type": "RUN_ERROR", "message": "Agent response was cancelled", "code": "cancelled", "threadId": thread_id, "runId": run_id}),
                &mut seq,
            );
        }
        let end_error = if cancelled {
            Some(ServiceError::cancelled("Agent response was cancelled").to_payload())
        } else {
            run_error.as_ref().map(ServiceError::to_payload)
        };
        on_wire(wire_end(&run_id, end_error));
        result
    }

    pub async fn compact_conversation(
        &self,
        conversation_id: i64,
    ) -> ServiceResult<AgentCompactResult> {
        let _guard = {
            let mut active = crate::lock_unpoisoned(&self.active, "agent active runs");
            if active
                .streams
                .values()
                .any(|run| run.conversation_id == conversation_id)
                || !active.compacting.insert(conversation_id)
            {
                return Err(ServiceError::conflict(format!(
                    "Cannot compact conversation {conversation_id} while a run is active"
                )));
            }
            ConversationGuard {
                service: self,
                conversation_id,
                stream_id: None,
                needs_db_tool_repair: AtomicBool::new(false),
            }
        };
        let conversation = self.persistence.get_conversation(conversation_id)?;
        let (messages, message_log) = self
            .with_persistence(move |persistence| {
                persistence.load_stored_messages_logged(conversation_id)
            })
            .await?;
        let messages_before = messages.len() as i64;
        let tokens_before: i64 = messages.iter().map(estimate_message_tokens_cjk).sum();
        if messages.len() <= 2 {
            return Ok(AgentCompactResult {
                compacted: false,
                messages_before,
                messages_after: messages_before,
                tokens_before,
                tokens_after: tokens_before,
            });
        }
        let groups = crate::compaction::stored_group_count(&messages);
        let target_tokens = ((tokens_before as f64) * 0.75).floor().max(128.0) as i64;
        if tokens_before <= target_tokens || groups <= 1 {
            return Ok(AgentCompactResult {
                compacted: false,
                messages_before,
                messages_after: messages_before,
                tokens_before,
                tokens_after: tokens_before,
            });
        }
        let provider = match self.providers.get_provider(conversation.provider_id) {
            Ok(provider) => provider,
            Err(error) if error.code == RpcErrorCode::NotFound => {
                self.providers.resolve_fallback_provider()?.ok_or(error)?
            }
            Err(error) => return Err(error),
        };
        let model = if provider.id == conversation.provider_id {
            conversation.model.clone()
        } else {
            provider
                .models
                .iter()
                .find(|entry| entry.enabled)
                .map(|entry| entry.id.clone())
                .unwrap_or_else(|| conversation.model.clone())
        };
        let api_key = self.providers.resolve_api_key(&provider)?;
        let effective_api_url = provider
            .api_url
            .as_deref()
            .unwrap_or_else(|| provider.kind.default_api_url());
        let http_client = self
            .providers
            .http_client_for(Some(effective_api_url), None)
            .ok();
        let keep_recent_tokens = ((tokens_before as f64) / 2.0).floor().max(128.0) as i64;
        let Some(next) = crate::compaction::compact_stored(
            &messages,
            target_tokens,
            keep_recent_tokens,
            &crate::compaction::Summarizer {
                provider,
                api_key,
                model,
                http_client,
            },
        )
        .await?
        else {
            return Ok(AgentCompactResult {
                compacted: false,
                messages_before,
                messages_after: messages_before,
                tokens_before,
                tokens_after: tokens_before,
            });
        };
        let tokens_after: i64 = next.iter().map(estimate_message_tokens_cjk).sum();
        let messages_after = next.len() as i64;
        self.with_persistence(move |persistence| {
            let mut message_log = message_log;
            persistence.save_stored_messages_logged(&mut message_log, &next, 0)?;
            persistence.clear_compaction_metadata(conversation_id)
        })
        .await?;
        crate::lock_unpoisoned(&self.telemetry, "agent telemetry")
            .record_manual_compaction(tokens_before - tokens_after);
        Ok(AgentCompactResult {
            compacted: true,
            messages_before,
            messages_after,
            tokens_before,
            tokens_after,
        })
    }
}

fn build_system_prompt(params: &AgentStreamStartParams) -> String {
    let mut out = String::with_capacity(384);
    out.push_str(
        "You are the Reelvox desktop assistant. Use the library and MCP tools to inspect tracks, fix metadata tags cleanly, import files, manage playlists, and run audio workflows safely.\n",
    );
    if let Some(worklist_id) = params.worklist_id {
        let _ = writeln!(out, "Target worklistId: {worklist_id}.");
    } else {
        out.push_str(
            "You operate across the whole library without being locked to any specific playlist. Call list_worklists to inspect playlists and pass explicit worklistId arguments when needed.\n",
        );
    }
    let selected = params.selected_track_ids.as_deref().unwrap_or(&[]);
    if selected.is_empty() {
        out.push_str(
            "Use search_tracks / get_tracks / library_overview / list_worklists tools to discover tracks and playlists.\n",
        );
    } else {
        let _ = write!(out, "Highlighted track IDs ({}): ", selected.len());
        for (idx, id) in selected.iter().take(50).enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{id}");
        }
        out.push_str(".\n");
    }
    out.push_str(
        "Every tag/cover edit automatically records an undo batch so changes remain reversible.",
    );
    out
}

fn library_deps_with_scope(deps: &LibraryToolsDeps, worklist: Option<i64>) -> LibraryToolsDeps {
    LibraryToolsDeps {
        db: deps.db.clone(),
        default_worklist_id: worklist.or(deps.default_worklist_id),
        media: deps.media.clone(),
        emit: deps.emit.clone(),
        on_edit: deps.on_edit.clone(),
    }
}

pub fn classify_agent_error(message: &str, is_aborted: bool) -> ServiceError {
    if is_aborted {
        return ServiceError::cancelled("Agent response was cancelled");
    }
    let redacted = rv_secrets::redact_sensitive_text(message);
    let lower = redacted.to_ascii_lowercase();
    if lower.contains("401")
        || lower.contains("403")
        || lower.contains("unauthorized")
        || lower.contains("invalid api key")
        || lower.contains("authentication")
    {
        return ServiceError::auth_failed(redacted);
    }
    if lower.contains("429") || lower.contains("rate limit") || lower.contains("too many requests")
    {
        return ServiceError::rate_limited(redacted);
    }
    if lower.contains("econnrefused")
        || lower.contains("enotfound")
        || lower.contains("etimedout")
        || lower.contains("fetch failed")
        || lower.contains("network")
        || lower.contains("socket")
    {
        return ServiceError::network_error(redacted);
    }
    ServiceError::provider_error(redacted)
}

pub(crate) fn classify_prompt_error(error: PromptError) -> ServiceError {
    let report = match error {
        PromptError::Provider(error) => error.report(),
        PromptError::Report(report) => report,
        PromptError::Cancelled { .. } => return classify_agent_error("", true),
        other => return classify_agent_error(&other.to_string(), false),
    };
    let envelope = report
        .provider_response
        .as_ref()
        .and_then(|response| response.envelope_json());
    let message = envelope
        .as_ref()
        .and_then(|value| {
            let detail = value.get("error").unwrap_or(value);
            detail
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| detail.as_str())
        })
        .unwrap_or(&report.message);
    match (report.http_status, report.kind.code()) {
        (Some(401 | 403), _) => ServiceError::auth_failed(message),
        (Some(429), _) => ServiceError::rate_limited(message),
        (None, "http" | "timeout") => ServiceError::network_error(message),
        (_, "cancelled") => classify_agent_error("", true),
        _ => classify_agent_error(message, false),
    }
}

pub fn derive_auto_chat_title(prompt: &str) -> String {
    let mut collapsed = String::with_capacity(prompt.len().min(128));
    for word in prompt.split_whitespace() {
        if !collapsed.is_empty() {
            collapsed.push(' ');
        }
        collapsed.push_str(word);
    }
    let trimmed = collapsed.trim_start_matches(|ch: char| "\"'“”‘’`#>*- \t".contains(ch));
    if trimmed.is_empty() {
        return "新对话".to_owned();
    }
    let first = trimmed
        .split(['。', '！', '？', '!', '?', '\n'])
        .next()
        .unwrap_or(trimmed)
        .trim();
    let candidate = if first.is_empty() { trimmed } else { first };
    let Some((end_24, _)) = candidate.char_indices().nth(24) else {
        return candidate.to_owned();
    };
    let raw_slice = &candidate[..end_24];
    let clipped = raw_slice
        .trim_end()
        .trim_end_matches(|ch: char| "，、,;；:".contains(ch) || ch.is_whitespace());
    let head = if clipped.is_empty() {
        raw_slice
    } else {
        clipped
    };
    format!("{head}…")
}

pub fn extract_incoming_messages(
    params: &AgentStreamStartParams,
) -> ServiceResult<Vec<StoredMessage>> {
    let mut out = Vec::new();
    if let Some(messages) = &params.messages {
        for message in messages {
            if message.role == rv_core::AgentMessageRole::System {
                continue;
            }
            let mut text = message.content.clone().unwrap_or_default();
            if text.is_empty()
                && let Some(parts) = &message.parts
            {
                text = parts
                    .iter()
                    .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|part| part.get("content").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("");
            }
            out.push(StoredMessage {
                role: role_name(message.role),
                content: Value::String(text),
                id: message.id.clone(),
                ..StoredMessage::default()
            });
        }
    }
    if out.is_empty()
        && let Some(prompt) = params
            .prompt
            .as_deref()
            .filter(|text| !text.trim().is_empty())
    {
        out.push(StoredMessage::new("user", Value::String(prompt.to_owned())));
    }
    if out.is_empty() {
        return Err(ServiceError::invalid_arg(
            "Agent stream request requires a non-empty prompt or messages",
        ));
    }
    Ok(out)
}

fn role_name(role: rv_core::AgentMessageRole) -> String {
    match role {
        rv_core::AgentMessageRole::User => "user",
        rv_core::AgentMessageRole::Assistant => "assistant",
        rv_core::AgentMessageRole::System => "system",
        rv_core::AgentMessageRole::Tool => "tool",
    }
    .to_owned()
}

fn assemble_transcript(
    stored: &[StoredMessage],
    reconciled: &[StoredMessage],
) -> (Vec<StoredMessage>, bool) {
    // A retry replaces the suffix starting at the last matching user message.
    let retry_index = match reconciled {
        [matched] if matched.role == "user" => matched.id.as_deref().and_then(|id| {
            stored
                .iter()
                .rposition(|message| message.role == "user" && message.id.as_deref() == Some(id))
        }),
        _ => None,
    };
    let cutoff = retry_index.unwrap_or(stored.len());
    let transcript = stored[..cutoff].iter().chain(reconciled).cloned().collect();
    (transcript, retry_index.is_some())
}

fn split_prompt(
    messages: &[StoredMessage],
    index: usize,
    replay_scope: &str,
    anthropic_model: Option<&str>,
) -> (Vec<Message>, String) {
    let prompt = message_text(&messages[index]);
    let history = to_rig_history(&messages[..index], replay_scope, anthropic_model);
    (history, prompt)
}

/// Converts a slice of `StoredMessage` rows into Rig `Message`s while coalescing
/// consecutive `tool` rows into a single `Message::tool_results(...)` turn so
/// parallel tool calls replay cleanly across Anthropic Messages, OpenAI
/// Responses, and OpenAI Chat Completions.
pub(crate) fn to_rig_history(
    messages: &[StoredMessage],
    replay_scope: &str,
    anthropic_model: Option<&str>,
) -> Vec<Message> {
    let mut history = Vec::with_capacity(messages.len());
    let mut index = 0;
    while index < messages.len() {
        if messages[index].role == "tool" {
            let mut results = Vec::new();
            while index < messages.len() && messages[index].role == "tool" {
                if let Some(result) = to_rig_tool_result(&messages[index]) {
                    results.push(result);
                }
                index += 1;
            }
            if !results.is_empty() {
                history.push(Message::tool_results(results));
            }
        } else {
            if let Some(message) = to_rig_message(&messages[index], replay_scope, anthropic_model) {
                history.push(message);
            }
            index += 1;
        }
    }
    history
}

fn to_rig_tool_result(message: &StoredMessage) -> Option<ToolResult> {
    if let Some(result) = message
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get("toolResult"))
        && let Ok(result) = ToolResult::deserialize(result)
    {
        return Some(result);
    }
    let name =
        rig::message::ToolName::new(message.name.clone().unwrap_or_else(|| "tool".to_owned()))
            .ok()?;
    let call = rig::message::CallId::from_wire(message.tool_call_id.clone().unwrap_or_default());
    let text = message_text_cow(message);
    let text = if text.is_empty() {
        message.error.clone().unwrap_or_default()
    } else {
        text.into_owned()
    };
    Some(ToolResult {
        call,
        name,
        content: vec![ToolResultContent::text(text)],
        is_error: message.error.is_some(),
    })
}

pub(crate) fn to_rig_message(
    message: &StoredMessage,
    replay_scope: &str,
    anthropic_model: Option<&str>,
) -> Option<Message> {
    match message.role.as_str() {
        "user" => Some(Message::user(message_text(message))),
        "system" => Some(Message::system(message_text(message))),
        "assistant" => {
            if let Some(replay) = message
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.get("assistantReplay"))
                && replay.get("scope").and_then(Value::as_str) == Some(replay_scope)
                && let Some(assistant) = replay.get("message")
                && let Ok(assistant) = AssistantMessage::deserialize(assistant)
            {
                return Some(Message::Assistant(assistant));
            }
            let mut content = ordered_assistant_content(message);
            if content.is_empty() {
                content.push(AssistantContent::text(""));
            }
            let origin = anthropic_model
                .filter(|_| message.thinking.is_some())
                .filter(|_| {
                    message
                        .metadata
                        .as_ref()
                        .is_none_or(|metadata| !metadata.contains_key("assistantReplay"))
                })
                .map(|model| Origin::new("anthropic.messages", "anthropic", model));
            Some(Message::Assistant(
                AssistantMessage::new(content).with_origin(origin),
            ))
        }
        "tool" => to_rig_tool_result(message).map(|result| Message::tool_results(vec![result])),
        _ => None,
    }
}

fn ordered_assistant_content(message: &StoredMessage) -> Vec<AssistantContent> {
    let text: Vec<u16> = message_text(message).encode_utf16().collect();
    let mut cursor = 0;
    let mut thinking: Vec<_> = message
        .thinking
        .iter()
        .flatten()
        .map(|block| Some(thinking_content(block)))
        .collect();
    let mut calls: Vec<_> = message
        .tool_calls
        .iter()
        .flatten()
        .filter_map(|call| {
            let name = rig::message::ToolName::new(&call.function.name).ok()?;
            let args = serde_json::from_str(&call.function.arguments).unwrap_or_else(|_| json!({}));
            Some((
                call.id.as_str(),
                Some(AssistantContent::tool_call(&call.id, name, args)),
            ))
        })
        .collect();
    let mut content = Vec::new();
    for block in message.block_order.iter().flatten() {
        let part = match block["type"].as_str() {
            Some("text") => block["length"]
                .as_u64()
                .and_then(|length| usize::try_from(length).ok())
                .filter(|length| *length > 0 && cursor < text.len())
                .map(|length| {
                    let end = cursor.saturating_add(length).min(text.len());
                    let part = AssistantContent::text(String::from_utf16_lossy(&text[cursor..end]));
                    cursor = end;
                    part
                }),
            Some("thinking") => block["index"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| thinking.get_mut(index))
                .and_then(Option::take),
            Some("tool-call") => block["id"]
                .as_str()
                .and_then(|id| calls.iter_mut().find(|(call_id, _)| *call_id == id))
                .and_then(|(_, call)| call.take()),
            _ => None,
        };
        content.extend(part);
    }
    content.extend(thinking.into_iter().flatten());
    if cursor < text.len() {
        content.push(AssistantContent::text(String::from_utf16_lossy(
            &text[cursor..],
        )));
    }
    content.extend(calls.into_iter().filter_map(|(_, call)| call));
    content
}

fn thinking_content(block: &StoredThinking) -> AssistantContent {
    let redacted = block.redacted == Some(true);
    let content = AssistantContent::Reasoning(Reasoning {
        text: block.content.clone(),
        redacted,
        native: None,
    });
    match &block.signature {
        Some(signature) if redacted => {
            content.with_native(json!({"type": "redacted_thinking", "data": signature}))
        }
        Some(signature) => content.with_native(
            json!({"type": "thinking", "thinking": block.content, "signature": signature}),
        ),
        None => content,
    }
}

fn stored_call_from(call: &RigToolCall) -> StoredToolCall {
    StoredToolCall {
        id: call.id.wire().to_string(),
        call_type: "function".to_owned(),
        function: StoredFunction {
            name: call.function.name.to_string(),
            arguments: serde_json::to_string(&call.function.arguments)
                .unwrap_or_else(|_| "{}".to_owned()),
        },
        metadata: None,
    }
}

fn attach_assistant_replay(
    messages: &mut [StoredMessage],
    native_transcript: Vec<Message>,
    replay_scope: &str,
) {
    let native_turns = native_transcript
        .into_iter()
        .filter_map(|message| match message {
            Message::Assistant(assistant) => Some(assistant),
            _ => None,
        })
        .collect::<Vec<_>>();
    if native_turns.len()
        != messages
            .iter()
            .filter(|message| message.role == "assistant")
            .count()
    {
        return;
    }
    let stored_turns = messages
        .iter_mut()
        .filter(|message| message.role == "assistant");
    for (stored, native) in stored_turns.zip(native_turns) {
        if native.origin.is_some()
            && AssistantContent::concat_text(&native.content) == message_text(stored)
            && native.tool_calls().map(|call| call.id.wire()).eq(stored
                .tool_calls
                .iter()
                .flatten()
                .map(|call| call.id.as_str()))
            && native.content.iter().any(|part| {
                part.native_item().is_some()
                    || matches!(
                        part,
                        AssistantContent::Image(_) | AssistantContent::Opaque(_)
                    )
            })
        {
            stored.metadata.get_or_insert_with(Map::new).insert(
                "assistantReplay".to_owned(),
                json!({ "scope": replay_scope, "message": native }),
            );
        }
    }
}

fn assistant_message(
    text: &str,
    calls: Vec<StoredToolCall>,
    thinking: Option<Vec<StoredThinking>>,
    usage: Option<&ChatTurnUsage>,
    message_id: String,
    block_order: Option<Vec<Value>>,
) -> StoredMessage {
    let mut metadata = Map::new();
    if let Some(usage) = usage {
        metadata.insert(
            "usage".to_owned(),
            serde_json::to_value(usage).unwrap_or(Value::Null),
        );
        if chat_usage_from_metadata(Some(&metadata)).is_none() {
            metadata.remove("usage");
        }
    }
    StoredMessage {
        role: "assistant".to_owned(),
        content: if text.is_empty() {
            Value::Null
        } else {
            Value::String(text.to_owned())
        },
        id: Some(message_id),
        tool_calls: (!calls.is_empty()).then_some(calls),
        thinking,
        block_order,
        metadata: (!metadata.is_empty()).then_some(metadata),
        created_at: Some(rv_core::now_iso()),
        ..StoredMessage::default()
    }
}

fn text_message_id(run_id: &str, turn: u32) -> String {
    format!("msg-{run_id}-{turn}")
}

fn reasoning_message_id(run_id: &str, turn: u32, index: usize) -> String {
    format!("reason-{run_id}-{turn}-{index}")
}

fn emit_edit_receipt(
    on_wire: &mut impl FnMut(AgentStreamWireEvent),
    run_id: &str,
    receipt: &EditReceipt,
    seq: &mut u64,
) {
    emit_wire(
        on_wire,
        run_id,
        json!({
            "type": "CUSTOM",
            "name": "edit_receipt",
            "value": receipt,
        }),
        seq,
    );
}

fn drain_edit_receipts(
    edits: &mut mpsc::UnboundedReceiver<EditReceipt>,
    on_wire: &mut impl FnMut(AgentStreamWireEvent),
    run_id: &str,
    seq: &mut u64,
) {
    while let Ok(receipt) = edits.try_recv() {
        emit_edit_receipt(on_wire, run_id, &receipt, seq);
    }
}

fn tool_result_text(content: &[ToolResultContent]) -> String {
    content
        .iter()
        .filter_map(|item| match item {
            ToolResultContent::Text(text) => Some(text.text.clone()),
            ToolResultContent::Json { value } => Some(value.to_string()),
            ToolResultContent::Image(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn usage_json(usage: &rig::completion::Usage) -> Value {
    let prompt = usage.input_tokens.unwrap_or(0);
    let completion = usage.output_tokens.unwrap_or(0);
    let mut value = json!({
        "promptTokens": prompt,
        "completionTokens": completion,
        "totalTokens": usage.total_tokens.unwrap_or(prompt + completion),
    });
    if let Some(reasoning) = usage.reasoning_tokens {
        value["completionTokensDetails"] = json!({"reasoningTokens": reasoning});
    }
    value
}

fn emit_wire(
    on_wire: &mut impl FnMut(AgentStreamWireEvent),
    stream_id: &str,
    mut chunk: Value,
    seq: &mut u64,
) {
    if let Value::Object(map) = &mut chunk {
        *seq = seq.saturating_add(1);
        map.insert("seq".to_owned(), json!(*seq));
    }
    on_wire(AgentStreamWireEvent::Chunk {
        stream_id: stream_id.to_owned(),
        chunk,
    });
}

fn finish_reason_name(reason: &FinishReason) -> String {
    match reason {
        FinishReason::Length => "length".to_owned(),
        FinishReason::ContentFilter => "content_filter".to_owned(),
        FinishReason::ToolCalls => "tool_calls".to_owned(),
        FinishReason::Stop => "stop".to_owned(),
        FinishReason::Other(value) => value.clone(),
        _ => "stop".to_owned(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenBlock {
    Text(Part),
    Thinking(usize),
}

struct StreamingToolCall {
    wire_id: String,
    block_index: usize,
    sent_arguments: bool,
}

#[derive(Default)]
struct AssistantTurn {
    text: String,
    thinking: Vec<(Part, StoredThinking)>,
    calls: Vec<(usize, StoredToolCall)>,
    block_order: Vec<Value>,
    open: Option<OpenBlock>,
    open_message_id: String,
    text_length: usize,
    text_parts: HashSet<Part>,
    streaming_tools: HashMap<Part, StreamingToolCall>,
    completed_part: bool,
}

impl AssistantTurn {
    fn is_empty(&self) -> bool {
        self.block_order.is_empty() && !self.completed_part
    }

    fn into_message(mut self, id: String, usage: Option<&ChatTurnUsage>) -> StoredMessage {
        self.calls.sort_by_key(|(index, _)| *index);
        assistant_message(
            &self.text,
            self.calls.into_iter().map(|(_, call)| call).collect(),
            (!self.thinking.is_empty())
                .then(|| self.thinking.into_iter().map(|(_, block)| block).collect()),
            usage,
            id,
            (!self.block_order.is_empty()).then_some(self.block_order),
        )
    }

    fn stream_event(
        &mut self,
        event: StreamEvent,
        run_id: &str,
        turn: u32,
        emit: &mut impl FnMut(Value),
    ) -> Option<(String, String)> {
        match event {
            StreamEvent::Start {
                part,
                kind: PartKind::ToolCall,
                name: Some(name),
            } => {
                self.close_block(run_id, turn, emit);
                // Rig first exposes the provider's call ID on End. Use a stable ID on the live wire.
                let wire_id = format!("call-{run_id}-{turn}-{}", part.index());
                let block_index = self.block_order.len();
                self.block_order.push(Value::Null);
                emit(
                    json!({"type": "TOOL_CALL_START", "toolCallId": wire_id, "toolCallName": name}),
                );
                self.streaming_tools.insert(
                    part,
                    StreamingToolCall {
                        wire_id,
                        block_index,
                        sent_arguments: false,
                    },
                );
            }
            StreamEvent::Arguments { part, json } => {
                if let Some(tool) = self.streaming_tools.get_mut(&part) {
                    tool.sent_arguments |= !json.is_empty();
                    emit(
                        json!({"type": "TOOL_CALL_ARGS", "toolCallId": tool.wire_id, "delta": json}),
                    );
                }
            }
            StreamEvent::Text { part, text } => self.write_text(part, &text, run_id, turn, emit),
            StreamEvent::Reasoning { part, text } => {
                self.write_reasoning(part, &text, false, run_id, turn, emit);
            }
            StreamEvent::End { part, content } => {
                self.completed_part = true;
                match &content {
                    AssistantContent::Text(text) => {
                        if !self.text_parts.contains(&part) {
                            self.write_text(part, &text.text, run_id, turn, emit);
                        }
                        if self.open == Some(OpenBlock::Text(part)) {
                            self.close_block(run_id, turn, emit);
                        }
                    }
                    AssistantContent::Reasoning(reasoning) => {
                        let index = self
                            .thinking
                            .iter()
                            .rposition(|(existing, _)| *existing == part)
                            .unwrap_or_else(|| {
                                let index = self.thinking.len();
                                self.write_reasoning(
                                    part,
                                    &reasoning.text,
                                    reasoning.redacted,
                                    run_id,
                                    turn,
                                    emit,
                                );
                                index
                            });
                        let block = &mut self.thinking[index].1;
                        block.redacted = reasoning.redacted.then_some(true);
                        block.signature = content
                            .native_item()
                            .and_then(|value| {
                                value.get(if reasoning.redacted {
                                    "data"
                                } else {
                                    "signature"
                                })
                            })
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        if self.open == Some(OpenBlock::Thinking(index)) {
                            self.close_block(run_id, turn, emit);
                        }
                    }
                    AssistantContent::ToolCall(call) => {
                        if let Some(tool) = self.streaming_tools.remove(&part) {
                            let stored = stored_call_from(call);
                            let call_id = stored.id.clone();
                            self.block_order[tool.block_index] =
                                json!({"type": "tool-call", "id": call_id});
                            if !tool.sent_arguments {
                                emit(
                                    json!({"type": "TOOL_CALL_ARGS", "toolCallId": tool.wire_id, "delta": stored.function.arguments}),
                                );
                            }
                            emit(json!({"type": "TOOL_CALL_END", "toolCallId": tool.wire_id}));
                            self.calls.push((tool.block_index, stored));
                            return Some((call_id, tool.wire_id));
                        }
                        self.tool_call(call, run_id, turn, emit);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        None
    }

    fn write_text(
        &mut self,
        part: Part,
        delta: &str,
        run_id: &str,
        turn: u32,
        emit: &mut impl FnMut(Value),
    ) {
        if delta.is_empty() {
            return;
        }
        if self.open != Some(OpenBlock::Text(part)) {
            self.close_block(run_id, turn, emit);
            self.open = Some(OpenBlock::Text(part));
            self.open_message_id = text_message_id(run_id, turn);
            self.text_parts.insert(part);
            emit(
                json!({"type": "TEXT_MESSAGE_START", "messageId": &self.open_message_id, "role": "assistant"}),
            );
        }
        self.text_length += delta.encode_utf16().count();
        self.text.push_str(delta);
        emit(
            json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": &self.open_message_id, "delta": delta}),
        );
    }

    fn write_reasoning(
        &mut self,
        part: Part,
        delta: &str,
        redacted: bool,
        run_id: &str,
        turn: u32,
        emit: &mut impl FnMut(Value),
    ) {
        let index = match self.open {
            Some(OpenBlock::Thinking(index)) if self.thinking[index].0 == part => index,
            _ => {
                self.close_block(run_id, turn, emit);
                let index = self.thinking.len();
                self.thinking.push((
                    part,
                    StoredThinking {
                        content: String::new(),
                        signature: None,
                        redacted: redacted.then_some(true),
                    },
                ));
                self.open = Some(OpenBlock::Thinking(index));
                self.open_message_id = reasoning_message_id(run_id, turn, index);
                self.block_order
                    .push(json!({"type": "thinking", "index": index}));
                emit(
                    json!({"type": "REASONING_START", "messageId": &self.open_message_id, "redacted": redacted}),
                );
                emit(
                    json!({"type": "REASONING_MESSAGE_START", "messageId": &self.open_message_id, "role": "reasoning", "redacted": redacted}),
                );
                index
            }
        };
        if !delta.is_empty() {
            self.thinking[index].1.content.push_str(delta);
            emit(
                json!({"type": "REASONING_MESSAGE_CONTENT", "messageId": &self.open_message_id, "delta": delta}),
            );
        }
    }

    fn tool_call(
        &mut self,
        call: &RigToolCall,
        run_id: &str,
        turn: u32,
        emit: &mut impl FnMut(Value),
    ) {
        if self
            .calls
            .iter()
            .any(|(_, stored)| stored.id == call.id.wire())
        {
            return;
        }
        self.close_block(run_id, turn, emit);
        let stored = stored_call_from(call);
        let block_index = self.block_order.len();
        self.block_order
            .push(json!({"type": "tool-call", "id": stored.id}));
        emit(
            json!({"type": "TOOL_CALL_START", "toolCallId": stored.id, "toolCallName": stored.function.name}),
        );
        emit(
            json!({"type": "TOOL_CALL_ARGS", "toolCallId": stored.id, "delta": stored.function.arguments}),
        );
        emit(json!({"type": "TOOL_CALL_END", "toolCallId": stored.id}));
        self.calls.push((block_index, stored));
    }

    fn close_block(&mut self, run_id: &str, turn: u32, emit: &mut impl FnMut(Value)) {
        match self.open.take() {
            Some(OpenBlock::Text(_)) => {
                let length = std::mem::take(&mut self.text_length);
                self.block_order
                    .push(json!({"type": "text", "length": length}));
                let id = if self.open_message_id.is_empty() {
                    text_message_id(run_id, turn)
                } else {
                    std::mem::take(&mut self.open_message_id)
                };
                emit(json!({"type": "TEXT_MESSAGE_END", "messageId": id}));
            }
            Some(OpenBlock::Thinking(index)) => {
                let id = if self.open_message_id.is_empty() {
                    reasoning_message_id(run_id, turn, index)
                } else {
                    std::mem::take(&mut self.open_message_id)
                };
                emit(json!({"type": "REASONING_MESSAGE_END", "messageId": &id}));
                emit(json!({"type": "REASONING_END", "messageId": id}));
            }
            None => {}
        }
    }

    fn close_stream(&mut self, run_id: &str, turn: u32, emit: &mut impl FnMut(Value)) {
        self.streaming_tools.clear();
        self.block_order.retain(|block| !block.is_null());
        self.close_block(run_id, turn, emit);
    }
}

#[derive(Default)]
struct RunCheckpoints {
    native: Option<ContextCheckpoint>,
    portable: Option<TsCheckpoint>,
}

struct ContextBudgetHook {
    budget: i64,
    preamble: String,
    provider: rv_core::ProviderSummary,
    api_key: String,
    model: String,
    http_client: Option<reqwest::Client>,
    db: LibraryDatabase,
    conversation_id: i64,
    updates: mpsc::UnboundedSender<Value>,
    source: Arc<[StoredMessage]>,
    checkpoints: Arc<Mutex<RunCheckpoints>>,
    defer_checkpoints: bool,
    anthropic_model: Option<String>,
    replay_scope: String,
}

impl AgentHook for ContextBudgetHook {
    fn on_completion_call(
        &self,
        _ctx: &HookContext,
        event: CompletionCallEvent<'_>,
    ) -> impl Future<Output = CompletionCallAction> + Send {
        let history = event.history.to_vec();
        let prompt = event.prompt.clone();
        let first_turn = event.turn == 1;
        let defer_checkpoints = self.defer_checkpoints;
        let budget = self.budget;
        let preamble = self.preamble.clone();
        let summarizer = crate::compaction::Summarizer {
            provider: self.provider.clone(),
            api_key: self.api_key.clone(),
            model: self.model.clone(),
            http_client: self.http_client.clone(),
        };
        let persistence = ChatPersistence::new(self.db.clone());
        let conversation_id = self.conversation_id;
        let updates = self.updates.clone();
        let source = self.source.clone();
        let checkpoints = Arc::clone(&self.checkpoints);
        let anthropic_model = self.anthropic_model.clone();
        let replay_scope = self.replay_scope.clone();
        async move {
            use crate::compaction::{compact_rig_history, rig_total};
            let strategy_key =
                TsCheckpoint::strategy_key(&summarizer.provider, &summarizer.model, budget);

            let apply = |checkpoint: &ContextCheckpoint| {
                checkpoint.apply(&history, summarizer.provider.id, &summarizer.model, budget)
            };
            let staged = crate::lock_unpoisoned(&checkpoints, "agent checkpoints")
                .native
                .as_ref()
                .and_then(apply);
            let native = staged.or_else(|| {
                let value = persistence
                    .meta_get(CHECKPOINT_NAMESPACE, &conversation_id.to_string())
                    .ok()??;
                let checkpoint = serde_json::from_value(value).ok()?;
                apply(&checkpoint)
            });
            let reused_native = native.is_some();
            let reused = native.or_else(|| {
                let value = persistence
                    .meta_get(TS_CHECKPOINT_NAMESPACE, &conversation_id.to_string())
                    .ok()??;
                let checkpoint: TsCheckpoint = serde_json::from_value(value).ok()?;
                checkpoint.apply(&source, &history, &prompt, &strategy_key, |message| {
                    to_rig_message(message, &replay_scope, anthropic_model.as_deref())
                })
            });
            let current = reused.as_deref().unwrap_or(&history);
            let compacted =
                compact_rig_history(&preamble, current, &prompt, budget, &summarizer).await;
            if let Some(next) = &compacted
                && let Some(checkpoint) = ContextCheckpoint::new(
                    &history,
                    next,
                    summarizer.provider.id,
                    &summarizer.model,
                    budget,
                )
            {
                if defer_checkpoints {
                    crate::lock_unpoisoned(&checkpoints, "agent checkpoints").native =
                        Some(checkpoint);
                } else if let Err(error) = persistence.save_context_checkpoint(
                    conversation_id,
                    CHECKPOINT_NAMESPACE,
                    &checkpoint,
                ) {
                    tracing::warn!(%error, "failed to save context compaction checkpoint");
                }
            }
            // A retry can reuse a native summary left by an earlier interrupted attempt.
            if (compacted.is_some() || (defer_checkpoints && reused_native))
                && let Some(next) = compacted.as_deref().or(reused.as_deref())
            {
                let tool_transcript = if first_turn {
                    None
                } else {
                    persistence.load_stored_messages(conversation_id).ok()
                };
                let source = if first_turn {
                    Some(source.as_ref())
                } else {
                    tool_transcript.as_deref()
                };
                if let Some(checkpoint) = source.and_then(|source| {
                    TsCheckpoint::new(source, &history, &prompt, next, strategy_key)
                }) {
                    if !defer_checkpoints
                        && let Err(error) = persistence.save_context_checkpoint(
                            conversation_id,
                            TS_CHECKPOINT_NAMESPACE,
                            &checkpoint,
                        )
                    {
                        tracing::warn!(%error, "failed to save TanStack context checkpoint");
                    } else {
                        crate::lock_unpoisoned(&checkpoints, "agent checkpoints").portable =
                            Some(checkpoint);
                    }
                }
            }
            if let Some(next) = &compacted {
                let _ = updates.send(json!({
                    "messagesBefore": current.len(),
                    "messagesAfter": next.len(),
                    "tokensBefore": rig_total(&preamble, current, &prompt),
                    "tokensAfter": rig_total(&preamble, next, &prompt),
                }));
            }
            match compacted.or(reused) {
                Some(history) => CompletionCallAction::patch(RequestPatch::new().history(history)),
                None => CompletionCallAction::continue_run(),
            }
        }
    }
}

pub fn wire_end(stream_id: &str, error: Option<RpcErrorPayload>) -> AgentStreamWireEvent {
    AgentStreamWireEvent::End {
        stream_id: stream_id.to_owned(),
        error,
    }
}

pub fn chat_usage_from_metadata(metadata: Option<&Map<String, Value>>) -> Option<ChatTurnUsage> {
    let usage = metadata?.get("usage")?;
    ChatTurnUsage::deserialize(usage).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_tools::{BoxFuture, LibraryToolMediaOps};
    use rv_core::{
        ApplyEditsResult, DspPreset, DspWorkspaceSettings, ScanReport, TrackEditPlan,
        TrackForensicsReport, TranscodeStartParams, TranscodeTracksResult, UndoBatchResult,
    };
    use rv_secrets::{AesGcmCipher, SecretStore};

    struct NoopMediaOps;

    impl LibraryToolMediaOps for NoopMediaOps {
        fn apply_track_edits<'a>(
            &'a self,
            _summary: &'a str,
            _edits: &'a [TrackEditPlan],
        ) -> BoxFuture<'a, Result<ApplyEditsResult, String>> {
            Box::pin(async { Err("unused".to_owned()) })
        }

        fn undo_edit_batch<'a>(
            &'a self,
            _batch_id: i64,
        ) -> BoxFuture<'a, Result<UndoBatchResult, String>> {
            Box::pin(async { Err("unused".to_owned()) })
        }

        fn import_library_paths<'a>(
            &'a self,
            _paths: &'a [String],
            _worklist_id: i64,
        ) -> BoxFuture<'a, Result<ScanReport, String>> {
            Box::pin(async { Err("unused".to_owned()) })
        }

        fn transcode_tracks<'a>(
            &'a self,
            _params: &'a TranscodeStartParams,
        ) -> BoxFuture<'a, Result<TranscodeTracksResult, String>> {
            Box::pin(async { Err("unused".to_owned()) })
        }

        fn analyze_audio_forensics<'a>(
            &'a self,
            _track_ids: &'a [i64],
            _force_reanalyze: bool,
        ) -> BoxFuture<'a, Result<Vec<TrackForensicsReport>, String>> {
            Box::pin(async { Err("unused".to_owned()) })
        }

        fn compare_track_masterings<'a>(
            &'a self,
            _track_ids: &'a [i64],
        ) -> BoxFuture<'a, Result<Vec<TrackForensicsReport>, String>> {
            Box::pin(async { Err("unused".to_owned()) })
        }

        fn get_dsp_chain<'a>(&'a self) -> BoxFuture<'a, Result<DspWorkspaceSettings, String>> {
            Box::pin(async { Err("unused".to_owned()) })
        }

        fn apply_dsp_preset<'a>(
            &'a self,
            _preset: DspPreset,
            _enable_dsp: bool,
        ) -> BoxFuture<'a, Result<DspWorkspaceSettings, String>> {
            Box::pin(async { Err("unused".to_owned()) })
        }
    }

    #[test]
    fn agent_service_recovers_from_poisoned_active_and_telemetry_mutexes() {
        let db = LibraryDatabase::open_in_memory().unwrap();
        let secrets = SecretStore::new(db.connection().clone(), Arc::new(AesGcmCipher::generate()));
        let providers = ProvidersRepository::new(db.clone(), secrets.clone());
        let skills = SkillsService::new(db.clone(), std::env::temp_dir().join("rv-agent-poison"));
        let persistence = ChatPersistence::new(db.clone());
        let mcp = Arc::new(McpManager::new(
            db.clone(),
            secrets,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        ));
        let service = AgentService::new(
            db.clone(),
            providers,
            skills,
            persistence,
            mcp,
            Arc::new(|_| {}),
            LibraryToolsDeps {
                db,
                default_worklist_id: None,
                media: Arc::new(NoopMediaOps),
                emit: Arc::new(|_| {}),
                on_edit: Arc::new(|_| {}),
            },
        );
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut active = service.active.lock().unwrap();
            active.compacting.insert(99);
            panic!("poison active mutex");
        }));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut telemetry = service.telemetry.lock().unwrap();
            telemetry.total_runs = 7;
            panic!("poison telemetry mutex");
        }));
        assert!(service.active.is_poisoned());
        assert!(service.telemetry.is_poisoned());

        let status = service.get_status();
        assert_eq!(status.active_streams, 0);
        let summary = service.telemetry_snapshot();
        assert_eq!(summary.total_runs, 7);
        service.dispose();
        assert_eq!(service.get_status().active_streams, 0);
    }
}
