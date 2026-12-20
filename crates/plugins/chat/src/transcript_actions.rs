//! Transcript interactions: copy feedback, error banner, disclosures, write diffs, undo, and locate.

use super::*;

impl ChatView {
    pub(crate) fn note_user_copied(&mut self, id: &str, cx: &mut Context<Self>) {
        self.copied_user = Some(id.to_owned());
        self.arm_copy_reset(cx);
        cx.notify();
    }

    pub(crate) fn note_reply_copied(&mut self, id: &str, cx: &mut Context<Self>) {
        self.copied_reply = Some(id.to_owned());
        self.arm_copy_reset(cx);
        cx.notify();
    }

    pub(crate) fn note_code_copied(&mut self, id: String, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.copied_code.insert(id.clone(), now);
        cx.spawn(async move |pane, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = pane.update(cx, |pane, cx| {
                if pane.copied_code.get(&id) == Some(&now) {
                    pane.copied_code.remove(&id);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn arm_copy_reset(&mut self, cx: &mut Context<Self>) {
        self.copy_generation = self.copy_generation.wrapping_add(1);
        let generation = self.copy_generation;
        let (tx, rx) = futures::channel::oneshot::channel();
        self.host.services().tokio(cx).spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let _ = tx.send(());
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            if rx.await.is_ok() {
                let _ = this.update(cx, |pane, cx| {
                    if pane.copy_generation == generation {
                        pane.copied_reply = None;
                        pane.copied_user = None;
                        pane.error_copied = false;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        self.conversation.visible_error = None;
        self.conversation.error_details_open = false;
        self.sync_active_transcript_scroller(false, cx);
        cx.notify();
    }

    pub(crate) fn toggle_error_details(&mut self, cx: &mut Context<Self>) {
        self.conversation.error_details_open = !self.conversation.error_details_open;
        self.sync_active_transcript_scroller(false, cx);
        cx.notify();
    }

    pub(crate) fn note_error_copied(&mut self, cx: &mut Context<Self>) {
        self.error_copied = true;
        self.arm_copy_reset(cx);
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn jump_to_bottom(&mut self, cx: &mut Context<Self>) {
        if let Some(scroller) = self.conversation.scroller.clone() {
            scroller.update(cx, |state, cx| state.scroll_to_end(cx));
        }
        self.conversation.scroller_sync.last_scrolled_up = false;
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn toggle_trace(&mut self, message_id: &str, group_id: &str, cx: &mut Context<Self>) {
        let groups = self
            .conversation
            .trace_open
            .entry(message_id.to_owned())
            .or_default();
        toggle_set(groups, group_id);
        if groups.is_empty() {
            self.conversation.trace_open.remove(message_id);
        }
        self.conversation.disclosure_rev = self.conversation.disclosure_rev.wrapping_add(1);
        self.sync_active_transcript_scroller(false, cx);
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn toggle_tool_row(&mut self, id: &str, cx: &mut Context<Self>) {
        toggle_set(&mut self.conversation.tool_open, id);
        self.conversation.disclosure_rev = self.conversation.disclosure_rev.wrapping_add(1);
        self.sync_active_transcript_scroller(false, cx);
        cx.notify();
    }

    pub(crate) fn toggle_compaction(&mut self, id: &str, cx: &mut Context<Self>) {
        toggle_set(&mut self.conversation.compaction_open, id);
        self.conversation.disclosure_rev = self.conversation.disclosure_rev.wrapping_add(1);
        self.sync_active_transcript_scroller(false, cx);
        cx.notify();
    }

    pub(crate) fn toggle_write_details(&mut self, id: &str, cx: &mut Context<Self>) {
        toggle_set(&mut self.conversation.details_open, id);
        self.conversation.disclosure_rev = self.conversation.disclosure_rev.wrapping_add(1);
        self.sync_active_transcript_scroller(false, cx);
        cx.notify();
    }

    pub(crate) fn toggle_approval_args(&mut self, call_id: &str, cx: &mut Context<Self>) {
        toggle_set(&mut self.conversation.approval_args_open, call_id);
        self.conversation.disclosure_rev = self.conversation.disclosure_rev.wrapping_add(1);
        self.sync_active_transcript_scroller(false, cx);
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn resolve_tool_approval(
        &mut self,
        call_id: String,
        decision: rv_core::ToolApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        if self.conversation.resolved_approvals.contains_key(&call_id) {
            return;
        }
        self.conversation
            .resolved_approvals
            .insert(call_id.clone(), decision);
        self.conversation
            .reducer
            .resolve_approval(&call_id, decision);
        if let Some(ChatMessage::Assistant { parts, .. }) = &mut self.conversation.folded_live {
            for part in parts {
                if let MessagePart::ToolApproval(approval) = part
                    && approval.request.call_id == call_id
                {
                    approval.status = message_parts::ToolApprovalStatus::Resolved(decision);
                }
            }
        }
        for message in &mut self.conversation.persisted {
            if let ChatMessage::Assistant { parts, .. } = message {
                for part in parts {
                    if let MessagePart::ToolApproval(approval) = part
                        && approval.request.call_id == call_id
                    {
                        approval.status = message_parts::ToolApprovalStatus::Resolved(decision);
                    }
                }
            }
        }
        self.conversation.note_live_dirty();
        self.conversation.persisted_rev = self.conversation.persisted_rev.wrapping_add(1);
        self.conversation.disclosure_rev = self.conversation.disclosure_rev.wrapping_add(1);
        self.sync_active_transcript_scroller(false, cx);
        cx.notify();

        let app = self.app();
        self.spawn_blocking_io(
            cx,
            move || {
                app.resolve_tool_approval(&rv_core::ResolveToolApprovalParams { call_id, decision })
            },
            move |pane, result, cx| {
                match result {
                    Ok(_) => {
                        if decision == rv_core::ToolApprovalDecision::AlwaysAllow {
                            pane.host.services().bump_ai_catalog(cx);
                        }
                    }
                    Err(error) => {
                        let msg =
                            friendly_code(pane.locale(cx), error.code.as_str(), &error.message);
                        pane.host.services().push_toast(msg, ToastTone::Err, cx);
                    }
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn toggle_diff(&mut self, call_id: &str, batch_id: i64, cx: &mut Context<Self>) {
        if !toggle_set(&mut self.conversation.diff_open, call_id) {
            self.conversation.disclosure_rev = self.conversation.disclosure_rev.wrapping_add(1);
            self.sync_active_transcript_scroller(false, cx);
            cx.notify();
            return;
        }
        self.conversation.disclosure_rev = self.conversation.disclosure_rev.wrapping_add(1);
        if !matches!(
            self.diff_state.get(&batch_id),
            Some(DiffFetch::Loading | DiffFetch::Ready(_))
        ) {
            self.fetch_diff(batch_id, cx);
        }
        self.sync_active_transcript_scroller(false, cx);
        cx.notify();
    }

    pub(crate) fn retry_diff(&mut self, batch_id: i64, cx: &mut Context<Self>) {
        if matches!(
            self.diff_state.get(&batch_id),
            Some(DiffFetch::Loading | DiffFetch::Ready(_))
        ) {
            return;
        }
        self.fetch_diff(batch_id, cx);
        cx.notify();
    }

    fn fetch_diff(&mut self, batch_id: i64, cx: &mut Context<Self>) {
        self.diff_state.insert(batch_id, DiffFetch::Loading);
        self.diff_rev = self.diff_rev.wrapping_add(1);
        let app = self.app();
        self.spawn_blocking_io(
            cx,
            move || app.batch_diff(&UndoBatchParams { batch_id }),
            move |pane, loaded, cx| {
                pane.diff_state.insert(
                    batch_id,
                    match loaded {
                        Ok(diff) => DiffFetch::Ready(diff),
                        Err(error) => DiffFetch::Failed(error.to_string()),
                    },
                );
                pane.diff_rev = pane.diff_rev.wrapping_add(1);
                pane.sync_active_transcript_scroller(false, cx);
                cx.notify();
            },
        );
    }

    pub(crate) fn undo_write(&mut self, batch_id: i64, cx: &mut Context<Self>) {
        if self.undone_batches.contains(&batch_id) || self.undo_busy.contains(&batch_id) {
            return;
        }
        let app = self.app();
        self.undo_busy.insert(batch_id);
        self.diff_rev = self.diff_rev.wrapping_add(1);
        self.sync_active_transcript_scroller(false, cx);
        self.spawn_io(
            cx,
            async move { app.undo_batch(&UndoBatchParams { batch_id }).await },
            move |pane, result, cx| {
                pane.undo_busy.remove(&batch_id);
                pane.diff_rev = pane.diff_rev.wrapping_add(1);
                match result {
                    Ok(_) => {
                        pane.undone_batches.insert(batch_id);
                        pane.toast(cx, "agent.tool.undone", ToastTone::Ok);
                        pane.host.services().reload_after_write(cx);
                        if pane.diff_state.contains_key(&batch_id) {
                            pane.fetch_diff(batch_id, cx);
                        }
                    }
                    Err(_) => pane.toast(cx, "agent.tool.undoFailed", ToastTone::Err),
                }
                pane.sync_active_transcript_scroller(false, cx);
                cx.notify();
            },
        );
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn locate_written_track(&mut self, track_id: i64, cx: &mut Context<Self>) {
        if self.locating_track.is_some() {
            return;
        }
        self.locating_track = Some(LocateTrack::ResolvingWorklist(track_id));
        let app = self.app();
        self.spawn_blocking_io(
            cx,
            move || app.track_worklists(&TrackWorklistsParams { track_id }),
            move |pane, worklists, cx| {
                let host = pane.host.services();
                let active_worklist = host.active_worklist_id(cx);
                let target = worklists.ok().and_then(|result| {
                    result
                        .worklist_ids
                        .iter()
                        .copied()
                        .find(|id| Some(*id) == active_worklist)
                        .or_else(|| result.worklist_ids.first().copied())
                });
                if let Some(worklist_id) = target {
                    pane.locating_track = Some(LocateTrack::LocatingInLibrary(track_id));
                    host.locate_track(track_id, Some(worklist_id), cx);
                } else {
                    pane.locating_track = None;
                    pane.toast(cx, "agent.write.locateMissing", ToastTone::Warn);
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    pub(super) fn finish_written_track_locate(
        &mut self,
        track_id: i64,
        located: bool,
        cx: &mut Context<Self>,
    ) {
        if self.locating_track != Some(LocateTrack::LocatingInLibrary(track_id)) {
            return;
        }
        self.locating_track = None;
        if located && self.host.services().active_track_id(cx) == Some(track_id) {
            self.toast(cx, "agent.write.locateToast", ToastTone::Ok);
        }
        cx.notify();
    }
}

pub(super) fn move_trace_disclosure(
    trace_open: &mut HashMap<String, HashSet<String>>,
    previous_id: &str,
    next_id: &str,
) {
    if previous_id != next_id
        && let Some(groups) = trace_open.remove(previous_id)
    {
        trace_open
            .entry(next_id.to_owned())
            .or_default()
            .extend(groups);
    }
}

fn toggle_set(set: &mut HashSet<String>, id: &str) -> bool {
    if set.contains(id) {
        set.remove(id);
        false
    } else {
        set.insert(id.to_owned());
        true
    }
}
