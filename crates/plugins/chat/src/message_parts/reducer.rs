//! Live stream reducer state, its public API, receipt binding, and run completion.

use super::*;

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// How a live run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    Success,
    Cancelled,
    Failed,
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
/// Folds `AgentStreamWireEvent` chunks into one streaming assistant message.
#[derive(Clone, Debug)]
pub struct StreamReducer {
    pub(super) parts: Vec<MessagePart>,
    pub(super) message_id: String,
    pub(super) text_open: bool,
    pub(super) thinking_open: bool,
    pub(super) thinking_ids: HashMap<String, usize>,
    pub(super) ignored_text_ids: HashSet<String>,
    pub snapshot_prefix: Vec<ChatMessage>,
    pub state: Value,
    pub compacted_tokens: Option<i64>,
    pub(super) post_compaction_text: Option<String>,
    pub last_tool_result_id: Option<String>,
    pub(super) incomplete_finish: bool,
    pub(super) finish_pending_tools: HashSet<String>,
    pub(super) started_at: Option<Instant>,
    pub(super) usage_acc: RunUsageAccumulator,
    pub(super) usage: Option<ChatTurnUsage>,
    pub(super) latency_ms: Option<u64>,
    pub(super) tps: Option<f64>,
    pub finished: bool,
    pub outcome: Option<RunOutcome>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub(super) pending_receipts: VecDeque<EditReceiptInfo>,
    pub(super) seen_seq_order: VecDeque<u64>,
    pub(super) seen_seqs: HashSet<u64>,
}

pub(crate) const PROVISIONAL_MESSAGE_ID: &str = "live-assistant";

impl Default for StreamReducer {
    fn default() -> Self {
        Self {
            parts: Vec::new(),
            message_id: PROVISIONAL_MESSAGE_ID.to_owned(),
            text_open: false,
            thinking_open: false,
            thinking_ids: HashMap::new(),
            ignored_text_ids: HashSet::new(),
            snapshot_prefix: Vec::new(),
            state: Value::Null,
            compacted_tokens: None,
            post_compaction_text: None,
            last_tool_result_id: None,
            incomplete_finish: false,
            finish_pending_tools: HashSet::new(),
            started_at: None,
            usage_acc: RunUsageAccumulator::new(),
            usage: None,
            latency_ms: None,
            tps: None,
            finished: false,
            outcome: None,
            error_code: None,
            error_message: None,
            pending_receipts: VecDeque::new(),
            seen_seq_order: VecDeque::new(),
            seen_seqs: HashSet::new(),
        }
    }
}

impl StreamReducer {
    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub(crate) fn message_id(&self) -> &str {
        &self.message_id
    }

    pub(crate) fn post_compaction_tokens(&self) -> i64 {
        self.post_compaction_text
            .as_deref()
            .map_or(0, rv_ai::estimate_text_tokens_cjk)
    }

    pub(crate) fn resolve_approval(&mut self, call_id: &str, decision: ToolApprovalDecision) {
        for part in &mut self.parts {
            if let MessagePart::ToolApproval(approval) = part
                && approval.request.call_id == call_id
            {
                approval.status = ToolApprovalStatus::Resolved(decision);
            }
        }
    }

    pub(crate) fn keep_receipts_from(&mut self, message: &ChatMessage) {
        if let ChatMessage::Assistant { parts, .. } = message {
            for (source, destination) in parts.iter().zip(&mut self.parts) {
                if let (MessagePart::ToolCall(source), MessagePart::ToolCall(destination)) =
                    (source, destination)
                {
                    destination.receipt.clone_from(&source.receipt);
                }
            }
        }
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    /// Returns false when this `(stream, seq)` was already applied.
    ///
    /// Chunks without `seq` are always applied. Repeated tokens such as `" "`
    /// are real deltas, not duplicates.
    pub fn apply_chunk(&mut self, chunk: &Value) -> bool {
        let kind = chunk.get("type").and_then(Value::as_str).unwrap_or("");
        if !self.remember(chunk) {
            return false;
        }
        match kind {
            "RUN_STARTED" => {
                self.started_at.get_or_insert_with(Instant::now);
            }
            "REASONING_START" | "REASONING_MESSAGE_START" => {
                self.open_thinking(chunk);
            }
            "REASONING_MESSAGE_CONTENT" | "REASONING_MESSAGE_CHUNK" => self.push_thinking(chunk),
            "REASONING_MESSAGE_END" | "REASONING_END" => self.thinking_open = false,
            "REASONING_ENCRYPTED_VALUE" | "REASONING_REDACTED" => self.redact_thinking(chunk),
            "TEXT_MESSAGE_START" => self.open_text(chunk),
            "TEXT_MESSAGE_CONTENT" | "TEXT_MESSAGE_CHUNK" => self.push_text(chunk),
            "TEXT_MESSAGE_END" => self.text_open = false,
            "TOOL_CALL_START" => self.start_tool(chunk),
            "TOOL_CALL_ARGS" | "TOOL_CALL_CHUNK" => self.push_tool_args(chunk),
            "TOOL_CALL_END" => self.finish_tool_args(chunk),
            "TOOL_CALL_RESULT" => self.finish_tool_result(chunk),
            "MESSAGES_SNAPSHOT" => self.apply_messages_snapshot(chunk),
            "STATE_SNAPSHOT" => {
                if let Some(snapshot) = chunk.get("snapshot") {
                    self.state = snapshot.clone();
                }
            }
            "STATE_DELTA" => {
                if let Some(patch) = chunk.get("delta") {
                    apply_patch(&mut self.state, patch);
                }
            }
            "ACTIVITY_SNAPSHOT" | "ACTIVITY_DELTA" => self.apply_activity(chunk),
            "CUSTOM" => self.apply_custom(chunk),
            "RUN_FINISHED" => self.on_run_finished(chunk),
            "RUN_ERROR" => self.on_run_error(chunk),
            _ => {}
        }
        true
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn apply_end(&mut self, error: Option<&rv_core::RpcErrorPayload>) {
        if let Some(error) = error {
            self.usage = None;
            self.outcome = Some(if error.code == rv_core::RpcErrorCode::Cancelled {
                RunOutcome::Cancelled
            } else {
                RunOutcome::Failed
            });
            if self.error_message.is_none() {
                self.error_code = Some(error.code.as_str().to_owned());
                self.error_message = Some(error.message.clone());
            }
        }
        if self.outcome.is_none() {
            self.outcome = Some(
                if self.incomplete_finish
                    || !self.finish_pending_tools.is_empty()
                    || self.has_pending_tools()
                {
                    RunOutcome::Failed
                } else {
                    RunOutcome::Success
                },
            );
        }
        self.settle_pending_receipts();
        self.finish();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn live_message(&self) -> Option<ChatMessage> {
        if self.parts.is_empty()
            && self.usage.is_none()
            && !self.text_open
            && !self.thinking_open
            && self.started_at.is_none()
        {
            return None;
        }
        Some(ChatMessage::Assistant {
            id: self.message_id.clone(),
            parts: self.parts.clone(),
            streaming: !self.finished,
            usage: self.usage,
            latency_ms: self.latency_ms,
            tps: self.tps,
        })
    }

    fn remember(&mut self, chunk: &Value) -> bool {
        let Some(seq) = chunk.get("seq").and_then(Value::as_u64) else {
            return true;
        };
        if !self.seen_seqs.insert(seq) {
            return false;
        }
        self.seen_seq_order.push_back(seq);
        while self.seen_seq_order.len() > 2048 {
            if let Some(old) = self.seen_seq_order.pop_front() {
                self.seen_seqs.remove(&old);
            }
        }
        true
    }

    pub(super) fn bind_receipt(&mut self, receipt: EditReceiptInfo) {
        let mut matches = self.parts.iter_mut().filter_map(|part| {
            let MessagePart::ToolCall(call) = part else {
                return None;
            };
            let matched = is_write_tool_name(&call.name)
                && (receipt.tool.is_empty() || call.name == receipt.tool)
                && match &receipt.tool_call_id {
                    Some(id) => &call.id == id,
                    None => result_batch(call)
                        .is_some_and(|batch| Some(batch.batch_id) == receipt.batch_id),
                };
            matched.then_some(call)
        });
        if let Some(call) = matches.next()
            && matches.next().is_none()
        {
            call.receipt = Some(receipt);
        } else {
            self.pending_receipts.push_back(receipt);
        }
    }

    pub(super) fn match_batch_receipts(&mut self) {
        let pending = std::mem::take(&mut self.pending_receipts);
        for receipt in pending {
            self.bind_receipt(receipt);
        }
    }

    fn settle_pending_receipts(&mut self) {
        self.match_batch_receipts();
        let pending = std::mem::take(&mut self.pending_receipts);
        for receipt in &pending {
            let Some(batch_id) = receipt.batch_id.filter(|id| *id > 0) else {
                continue;
            };
            if receipt.tool_call_id.is_some() || !is_batch_write_tool_name(&receipt.tool) {
                continue;
            }
            let mut candidates = self.parts.iter_mut().filter_map(|part| match part {
                MessagePart::ToolCall(call)
                    if call.name == receipt.tool
                        && matches!(
                            call.status,
                            ToolStatus::Pending | ToolStatus::Running | ToolStatus::Stopped
                        ) =>
                {
                    Some(call)
                }
                _ => None,
            });
            let candidate = candidates.next();
            if candidates.next().is_none()
                && pending
                    .iter()
                    .filter(|other| other.tool == receipt.tool)
                    .count()
                    == 1
                && let Some(call) = candidate.filter(|call| call.receipt.is_none())
            {
                call.receipt = Some(receipt.clone());
            } else {
                // The batch committed, but the result never identified its invocation.
                let id = format!("receipt-batch-{batch_id}");
                if self.tool_mut(Some(&id)).is_none() {
                    self.parts.push(MessagePart::ToolCall(ToolCallState {
                        id,
                        name: receipt.tool.clone(),
                        arguments: String::new(),
                        result_content: None,
                        error: None,
                        status: ToolStatus::Complete,
                        receipt: Some(receipt.clone()),
                    }));
                }
            }
        }
    }

    pub(super) fn claim_pending_receipt(
        &mut self,
        id: &str,
        name: &str,
    ) -> Option<EditReceiptInfo> {
        if !is_write_tool_name(name) {
            return None;
        }
        let matching = |receipt: &EditReceiptInfo| receipt.tool.is_empty() || receipt.tool == name;
        let index = self
            .pending_receipts
            .iter()
            .position(|receipt| matching(receipt) && receipt.tool_call_id.as_deref() == Some(id))?;
        self.pending_receipts.remove(index)
    }

    fn on_run_finished(&mut self, chunk: &Value) {
        self.text_open = false;
        self.thinking_open = false;
        self.usage_acc
            .add_chunk(chunk.get("usage"), chunk.get("metadata"));
        let reason = chunk.get("finishReason").and_then(Value::as_str);
        let outcome = chunk.pointer("/outcome/type").and_then(Value::as_str);
        // CompletionCall events can arrive before the associated tool starts.
        // End is the boundary for the whole run.
        self.incomplete_finish = !matches!(reason, None | Some("stop"));
        self.finish_pending_tools = chunk
            .pointer("/outcome/pendingToolCallIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| {
                !self.parts.iter().any(|part| {
                    matches!(part, MessagePart::ToolCall(call)
                    if call.id == *id && !call.status.is_active())
                })
            })
            .map(str::to_owned)
            .collect();
        match outcome {
            Some("cancelled") => {
                self.outcome = Some(RunOutcome::Cancelled);
            }
            None | Some("success") => {}
            _ => {
                self.outcome.get_or_insert(RunOutcome::Failed);
            }
        }
    }

    fn has_pending_tools(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, MessagePart::ToolCall(call) if call.status.is_active()))
    }

    fn finish(&mut self) {
        self.usage = (self.outcome == Some(RunOutcome::Success))
            .then(|| self.usage_acc.to_usage())
            .flatten();
        if !self.finished
            && let Some(started) = self.started_at
        {
            let elapsed = started.elapsed();
            self.latency_ms = Some(elapsed.as_millis() as u64);
            self.tps = self
                .usage
                .filter(|_| !elapsed.is_zero())
                .map(|usage| usage.output_tokens as f64 / elapsed.as_secs_f64());
        } else if self.usage.is_none() {
            self.tps = None;
        }
        self.finished = true;
        settle_tools(&mut self.parts);
        self.text_open = false;
        self.thinking_open = false;
    }

    fn on_run_error(&mut self, chunk: &Value) {
        self.error_code = chunk.get("code").and_then(Value::as_str).map(str::to_owned);
        self.error_message = chunk
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| Some(t(Locale::EnUs, "agent.error.code.other").to_owned()));
        let cancelled = self
            .error_code
            .as_deref()
            .is_some_and(|code| code == "cancelled");
        self.outcome = Some(if cancelled {
            RunOutcome::Cancelled
        } else {
            RunOutcome::Failed
        });
        self.finish();
    }

    pub(super) fn tool_mut(&mut self, id: Option<&str>) -> Option<&mut ToolCallState> {
        if let Some(id) = id {
            for part in self.parts.iter_mut().rev() {
                if let MessagePart::ToolCall(call) = part
                    && call.id == id
                {
                    return Some(call);
                }
            }
            return None;
        }
        self.parts.iter_mut().rev().find_map(|part| match part {
            MessagePart::ToolCall(call) => Some(call),
            _ => None,
        })
    }
}
