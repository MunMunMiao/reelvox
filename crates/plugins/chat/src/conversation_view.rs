//! Per-conversation transcript state: persisted pages, folded live replies, and the context meter.

use super::*;

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
#[derive(Debug)]
pub struct CompactedContext {
    pub tokens: i64,
    pub history_count: Option<usize>,
    pub stream_id: String,
    pub tool_result_id: Option<String>,
    pub reply_tokens: i64,
}

impl CompactedContext {
    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn completed_tokens(
        &self,
        messages: &[rv_ai::StoredMessage],
        portable: Option<&context_checkpoint::PortableCheckpoint>,
    ) -> i64 {
        let tool_end = self.tool_result_id.as_deref().and_then(|id| {
            messages
                .iter()
                .rposition(|message| message.role == "tool" && message.id.as_deref() == Some(id))
                .map(|index| index + 1)
        });
        let covered = tool_end.or_else(|| {
            let count = portable?.source_message_count;
            (count <= messages.len()
                && self.history_count.is_some_and(|history| count > history)
                && self.tool_result_id.is_none())
            .then_some(count)
        });
        // When the persisted boundary is unknown, only wire deltas establish what came after it.
        self.tokens
            .saturating_add(covered.map_or(self.reply_tokens, |count| {
                estimate_context_tokens(&messages[count..])
            }))
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ContextMeterCheckpoint {
    pub tokens: i64,
    pub(super) source_count: usize,
    pub(super) source_hash: String,
    pub(super) strategy_key: String,
}

pub(super) fn checkpoint_context_tokens(
    messages: &[rv_ai::StoredMessage],
    checkpoint: Option<&ContextMeterCheckpoint>,
    portable: Result<Option<&context_checkpoint::PortableCheckpoint>, &()>,
) -> i64 {
    let Ok(portable) = portable else {
        return estimate_context_tokens(messages);
    };
    let portable = portable.filter(|checkpoint| checkpoint.source_message_count <= messages.len());
    if let Some(checkpoint) = checkpoint
        && portable.is_none_or(|portable| portable.source_message_count <= checkpoint.source_count)
        && checkpoint.source_count <= messages.len()
    {
        return checkpoint.tokens.saturating_add(estimate_context_tokens(
            &messages[checkpoint.source_count..],
        ));
    }
    if let Some(portable) = portable {
        return estimate_context_tokens(&portable.compacted_messages).saturating_add(
            estimate_context_tokens(&messages[portable.source_message_count..]),
        );
    }
    estimate_context_tokens(messages)
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
#[derive(Default)]
pub struct ConversationView {
    pub rows: Vec<AgentMessageRow>,
    pub persisted: Vec<ChatMessage>,
    pub folded_live: Option<ChatMessage>,
    pub(super) folded_snapshot: Vec<ChatMessage>,
    pub optimistic_user: Option<String>,
    pub optimistic_after_row: i64,
    pub persisted_context_tokens: i64,
    pub(super) persisted_message_count: Option<usize>,
    pub message_total: i64,
    pub(super) messages_epoch: u64,
    pub loading_latest: bool,
    pub has_older: bool,
    pub loading_older: bool,
    pub reducer: StreamReducer,
    pub streaming: bool,
    pub active_stream_id: Option<String>,
    pub(super) visible_error: Option<VisibleError>,
    pub error_details_open: bool,
    pub queued: Vec<QueuedPrompt>,
    pub trace_open: HashMap<String, HashSet<String>>,
    pub tool_open: HashSet<String>,
    pub(super) diff_open: HashSet<String>,
    pub(super) details_open: HashSet<String>,
    pub(super) compaction_open: HashSet<String>,
    pub resolved_approvals: HashMap<String, rv_core::ToolApprovalDecision>,
    pub approval_args_open: HashSet<String>,
    pub(super) recovered_approvals: HashMap<String, Vec<message_parts::ToolApprovalState>>,
    pub(super) scroller: Option<Entity<transcript_scroller::TranscriptScrollerState>>,
    pub(super) scroller_sub: Option<Subscription>,
    pub(super) scroller_sync: transcript_scroller::TranscriptScrollerSync,
    pub(super) disclosure_rev: u64,
    pub(super) run_metrics: HashMap<String, (Option<u64>, Option<f64>)>,
    pub(super) receipts: HashMap<String, EditReceiptInfo>,
    pub(super) recovered_receipts: HashMap<String, Vec<ToolCallState>>,
    pub live_status: Option<String>,
    pub(super) earlier_epoch: u64,
    pub worklist: Option<Option<i64>>,
    pub(super) context_override: Option<CompactedContext>,
    pub(super) queue_ready: bool,
    pub checkpoint_pending: bool,
    pub outcome: Option<RunOutcome>,
    pub(super) persisted_rev: u64,
    pub(super) live_rev: u64,
    pub(super) transcript_cache: std::cell::RefCell<transcript_cache::TranscriptCache>,
    #[cfg(any(test, feature = "test-support"))]
    pub perf: std::cell::RefCell<test_support::TranscriptPerfStats>,
}

rv_core::impl_debug_non_exhaustive!(ConversationView);

impl ConversationView {
    pub(super) fn run_start(&self) -> usize {
        let cursor = if self.optimistic_after_row == 0 {
            self.rows.len()
        } else {
            self.rows
                .partition_point(|row| row.id <= self.optimistic_after_row)
        };
        let message_id = self
            .folded_live
            .as_ref()
            .map(ChatMessage::id)
            .unwrap_or_else(|| self.reducer.message_id());
        let prefix = self
            .active_stream_id
            .as_ref()
            .map(|id| format!("msg-{id}-"));
        self.rows[..cursor]
            .iter()
            .position(|row| {
                row.role == "assistant"
                    && row.message["id"].as_str().is_some_and(|id| {
                        id == message_id
                            || prefix.as_ref().is_some_and(|prefix| id.starts_with(prefix))
                    })
            })
            .map_or(cursor, |index| {
                self.rows[..index]
                    .iter()
                    .rposition(|row| row.role == "user")
                    .unwrap_or(0)
            })
    }

    pub(super) fn checkpointed_user(&self) -> Option<ChatMessage> {
        if !self.streaming || !self.reducer.snapshot_prefix.is_empty() {
            return None;
        }
        let row = self.rows.get(self.run_start())?;
        if row.role != "user" {
            return None;
        }
        message_parts::agent_message_rows_to_messages(std::slice::from_ref(row))
            .0
            .into_iter()
            .find(|message| matches!(message, ChatMessage::User { .. }))
    }

    pub(super) fn invalidate_earlier(&mut self) {
        self.earlier_epoch = self.earlier_epoch.wrapping_add(1);
        self.loading_older = false;
        self.has_older = false;
    }

    pub(super) fn apply_latest_page(&mut self, page: AgentMessagesPage, reset_window: bool) {
        if !reset_window
            && page.total >= self.message_total
            && let Some(first) = page.rows.first()
        {
            self.rows
                .truncate(self.rows.partition_point(|row| row.id < first.id));
            self.rows.extend(page.rows);
        } else {
            self.invalidate_earlier();
            self.rows = page.rows;
        }
        self.message_total = page.total;
        self.refresh_persisted_messages();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn refresh_persisted_messages(&mut self) {
        self.has_older = (self.rows.len() as i64) < self.message_total;
        // Checkpointed rows beyond this cursor are already represented by the live turn.
        let end = if self.streaming {
            self.run_start()
        } else {
            self.rows.len()
        };
        self.persisted = message_parts::agent_message_rows_to_messages(&self.rows[..end]).0;
        if !self.streaming {
            if let Some(live) = self.folded_live.as_ref() {
                let index = self
                    .persisted
                    .iter()
                    .rposition(|message| message.id() == live.id())
                    .or_else(|| {
                        (self.rows.last()?.id > self.optimistic_after_row
                            && replay_matches(
                                live,
                                self.persisted.last()?,
                                self.outcome == Some(RunOutcome::Cancelled),
                            ))
                        .then(|| self.persisted.len() - 1)
                    });
                if let Some(index) = index {
                    let live = self.folded_live.take().expect("folded turn");
                    let mut replay = self.persisted[index].clone();
                    self.reconcile_replay(&live, &mut replay);
                    self.persisted[index] = replay;
                    self.folded_snapshot.clear();
                } else if self.outcome == Some(RunOutcome::Cancelled)
                    && self
                        .rows
                        .last()
                        .is_some_and(|row| row.id > self.optimistic_after_row && row.role == "user")
                    && matches!(live, ChatMessage::Assistant { parts, .. } if parts.iter().all(|part| {
                        matches!(part, MessagePart::ToolCall(call) if dropped_tool(call))
                    }))
                {
                    self.folded_live = None;
                    self.folded_snapshot.clear();
                }
            }
            if self.optimistic_user.is_some()
                && self
                    .rows
                    .iter()
                    .any(|row| row.id > self.optimistic_after_row && row.role == "user")
            {
                self.optimistic_user = None;
            }
        }
        for message in &mut self.persisted {
            let ChatMessage::Assistant {
                id,
                parts,
                latency_ms,
                tps,
                ..
            } = message
            else {
                continue;
            };
            if let Some(&(latency, speed)) = self.run_metrics.get(id) {
                *latency_ms = latency;
                *tps = speed;
            }
            for part in parts.iter_mut() {
                if let MessagePart::ToolCall(call) = part
                    && let Some(receipt) = self.receipts.get(&call.id)
                {
                    call.receipt = Some(receipt.clone());
                }
            }
            if let Some(recovered) = self.recovered_receipts.get(id) {
                for receipt in recovered {
                    if !parts.iter().any(|part| {
                        matches!(part, MessagePart::ToolCall(call)
                        if call.id == receipt.id || replay_tool_matches(receipt, call))
                    }) {
                        parts.push(MessagePart::ToolCall(receipt.clone()));
                    }
                }
            }
            if let Some(approvals) = self.recovered_approvals.get(id) {
                for approval in approvals {
                    let mut approval = approval.clone();
                    if let Some(&decision) = self.resolved_approvals.get(&approval.request.call_id)
                    {
                        approval.status = message_parts::ToolApprovalStatus::Resolved(decision);
                    }
                    if !parts.iter().any(|part| {
                        matches!(part, MessagePart::ToolApproval(existing)
                            if existing.request.call_id == approval.request.call_id)
                    }) {
                        if let Some(pos) = parts.iter().position(|part| {
                            matches!(part, MessagePart::ToolCall(call)
                                if call.id == approval.request.call_id)
                        }) {
                            parts.insert(pos, MessagePart::ToolApproval(approval));
                        } else {
                            parts.push(MessagePart::ToolApproval(approval));
                        }
                    }
                }
            }
        }
        self.persisted_rev = self.persisted_rev.wrapping_add(1);
        self.live_rev = self.live_rev.wrapping_add(1);
    }

    pub(super) fn note_live_dirty(&mut self) {
        self.live_rev = self.live_rev.wrapping_add(1);
    }

    pub(super) fn remember_run_metrics(&mut self, message: &ChatMessage) {
        if let ChatMessage::Assistant {
            id,
            latency_ms,
            tps,
            ..
        } = message
            && (latency_ms.is_some() || tps.is_some())
        {
            self.run_metrics.insert(id.clone(), (*latency_ms, *tps));
        }
    }

    pub(super) fn reconcile_replay(&mut self, previous: &ChatMessage, next: &mut ChatMessage) {
        let ChatMessage::Assistant { id, parts, .. } = next else {
            return;
        };
        move_trace_disclosure(&mut self.trace_open, previous.id(), id);
        if previous.id() != id
            && let Some(metrics) = self.run_metrics.remove(previous.id())
        {
            self.run_metrics.insert(id.clone(), metrics);
        }
        let old_calls = tool_calls(previous);
        let mut new_calls: Vec<_> = parts
            .iter_mut()
            .filter_map(|part| match part {
                MessagePart::ToolCall(call) => Some(call),
                _ => None,
            })
            .collect();
        let ordered = old_calls.len() == new_calls.len()
            && old_calls
                .iter()
                .zip(&new_calls)
                .all(|(old, new)| old.name == new.name);
        let mut used = HashSet::new();
        for (index, old) in old_calls.into_iter().enumerate() {
            let matched = new_calls
                .iter()
                .position(|next| next.id == old.id)
                .or_else(|| {
                    let mut matches = new_calls.iter().enumerate().filter(|(index, next)| {
                        !used.contains(index) && replay_tool_matches(old, next)
                    });
                    let first = matches.next()?.0;
                    matches.next().is_none().then_some(first)
                })
                .or_else(|| {
                    (ordered && replay_tool_matches(old, new_calls[index])).then_some(index)
                });
            let Some(index) = matched.filter(|index| used.insert(*index)) else {
                continue;
            };
            let next = &mut new_calls[index];
            if old.id != next.id {
                for set in [
                    &mut self.tool_open,
                    &mut self.diff_open,
                    &mut self.details_open,
                ] {
                    if set.remove(&old.id) {
                        set.insert(next.id.clone());
                    }
                }
                self.receipts.remove(&old.id);
            }
            if let Some(mut receipt) = old.receipt.clone() {
                if receipt.tool_call_id.is_some() {
                    receipt.tool_call_id = Some(next.id.clone());
                }
                self.receipts.insert(next.id.clone(), receipt.clone());
                next.receipt = Some(receipt);
            }
        }
        let recovered: Vec<_> = tool_calls(previous)
            .into_iter()
            .filter(|call| {
                is_recovered_receipt(call)
                    && !new_calls.iter().any(|next| replay_tool_matches(call, next))
            })
            .cloned()
            .collect();
        if !recovered.is_empty() {
            self.recovered_receipts.insert(id.clone(), recovered);
        }
        if let ChatMessage::Assistant {
            parts: prev_parts, ..
        } = previous
        {
            let approvals: Vec<_> = prev_parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::ToolApproval(approval) => {
                        let mut approval = approval.clone();
                        if let Some(&decision) =
                            self.resolved_approvals.get(&approval.request.call_id)
                        {
                            approval.status = message_parts::ToolApprovalStatus::Resolved(decision);
                        }
                        Some(approval)
                    }
                    _ => None,
                })
                .collect();
            if !approvals.is_empty() {
                self.recovered_approvals.insert(id.clone(), approvals);
            }
        }
    }
}
