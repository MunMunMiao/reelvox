//! Prompt submission, run launch and teardown, stop, and the follow-up queue.

use std::sync::Mutex;

use rv_plugin_api::{KeepAliveId, KeepAliveKind};
use tokio::task::AbortHandle;

use super::*;

pub(super) const CHAT_STREAM_KEEP_ALIVE_TTL: Duration = Duration::from_secs(60);

pub(super) enum StreamNote {
    ConversationCreated(ConversationSummary),
    Started(String),
    Event(AgentStreamWireEvent),
    Failed(String),
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
pub struct LocalRun {
    pub(super) token: u64,
    pub stream_id: Option<String>,
    pub(super) stop_requested: Arc<AtomicBool>,
    stream_id_slot: Arc<Mutex<Option<String>>>,
    worker: AbortHandle,
    pub(super) keep_alive: Option<KeepAliveId>,
    task_id: Option<u64>,
    #[cfg_attr(
        not(feature = "test-support"),
        expect(dead_code, reason = "Inspected by chat integration tests")
    )]
    pub prompt: String,
    pub(super) submitted_draft: Option<String>,
}

rv_core::impl_debug_non_exhaustive!(LocalRun);

fn request_stop(app: &AppService, stop: &AtomicBool, stream_id: &Mutex<Option<String>>) {
    stop.store(true, Ordering::Relaxed);
    let id = stream_id
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    if let Some(id) = id {
        app.cancel_agent_stream(&id);
    }
}

impl LocalRun {
    fn release(&self, host: &PluginHost, cx: &mut App) {
        let services = host.services();
        if let Some(task) = self.task_id {
            services.unregister_tab_task(task, cx);
        }
        if let Some(lease) = self.keep_alive {
            services.release_keep_alive(lease, cx);
        }
    }
}

impl ChatView {
    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn submit_composer(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().to_string();
        self.submit_text(text, true, cx);
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn submit_text(&mut self, draft: String, from_composer: bool, cx: &mut Context<Self>) {
        if self.busy_action {
            return;
        }
        let text = draft.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if from_composer {
            match text.as_str() {
                "/compact" => {
                    self.execute_slash_command(input_events::SlashCommandKind::Compact, cx);
                    return;
                }
                "/new" => {
                    self.execute_slash_command(input_events::SlashCommandKind::New, cx);
                    return;
                }
                "/undo" => {
                    self.execute_slash_command(input_events::SlashCommandKind::Undo, cx);
                    return;
                }
                "/clear" => {
                    self.execute_slash_command(input_events::SlashCommandKind::Clear, cx);
                    return;
                }
                _ => {}
            }
        }
        self.running = self.app().agent_status().running_conversation_ids;
        let streaming = self.is_streaming();
        if streaming || self.conversation.loading_latest || self.conversation.checkpoint_pending {
            if !streaming {
                self.conversation.queue_ready = true;
            }
            self.queue_seq += 1;
            self.conversation.queued.push(QueuedPrompt {
                id: self.queue_seq,
                text,
            });
            if from_composer {
                self.clear_submitted_draft(cx);
            }
            if !streaming && !self.conversation.loading_latest {
                self.reload_messages(false, cx);
            }
            cx.notify();
            return;
        }
        let Some(provider) = self.effective_provider() else {
            self.conversation.visible_error = Some(VisibleError {
                message: self.t(cx, "agent.provider.title"),
                details: self.t(cx, "agent.provider.body"),
                code: "secret-missing".to_owned(),
            });
            self.sync_active_transcript_scroller(false, cx);
            cx.notify();
            return;
        };
        let model = self.effective_model(provider).to_owned();
        let effort = model_effort::effective_effort_for_selection(
            provider,
            &model,
            self.chat.reasoning_effort,
        );
        let mut selected = if self.attach_selected_tracks {
            let ids = self.selected_tracks(cx).to_vec();
            (!ids.is_empty()).then_some(ids)
        } else {
            None
        };
        if self.attach_playing_track
            && let Some(playing_id) = self.host.services().active_track_id(cx)
        {
            let list = selected.get_or_insert_with(Vec::new);
            if !list.contains(&playing_id) {
                list.push(playing_id);
            }
        }
        let mut prompt_text = text;
        if !self.attached_files.is_empty() {
            let mut appendix = String::new();
            for file in &self.attached_files {
                if let Some(snippet) = &file.content_snippet {
                    appendix.push_str(&format!(
                        "\n\n---\nFile: {}\n```\n{snippet}\n```",
                        file.name
                    ));
                } else {
                    appendix.push_str(&format!("\n\n[Attached: {} ({})]", file.name, file.path));
                }
            }
            prompt_text.push_str(&appendix);
        }
        let skills =
            (!self.chat.attached_skills.is_empty()).then(|| self.chat.attached_skills.clone());
        let conversation_id = self.chat.conversation_id;
        let params = AgentStreamStartParams {
            conversation_id: conversation_id.unwrap_or_default(),
            provider_id: Some(provider.id),
            model: Some(model),
            reasoning_effort: effort,
            worklist_id: self.session_worklist().or_else(|| {
                if selected.is_some() || self.attach_worklist_summary {
                    self.host.services().active_worklist_id(cx)
                } else {
                    None
                }
            }),
            selected_track_ids: selected,
            prompt: Some(prompt_text),
            messages: None,
            skill_names: skills,
            max_tokens: Some(CONTEXT_BUDGET),
        };
        if from_composer && conversation_id.is_some() {
            self.clear_submitted_draft(cx);
        }
        self.launch_run(params, from_composer.then_some(draft), cx);
    }

    pub(super) fn clear_submitted_draft(&mut self, cx: &mut Context<Self>) {
        self.force_skill_picker = false;
        self.slash_dismissed = false;
        self.chat.draft.clear();
        self.pending_composer = Some(String::new());
        self.write_chat(cx);
    }

    fn launch_run(
        &mut self,
        mut params: AgentStreamStartParams,
        submitted_draft: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let conversation_id = self.chat.conversation_id;
        let create = conversation_id.is_none();
        self.busy_action = create;
        if create {
            self.retry_creation = Some(params.clone());
        }
        let prompt = params.prompt.clone().expect("composer prompt");
        self.conversation.optimistic_user = Some(prompt.clone());
        self.conversation.optimistic_after_row =
            self.conversation.rows.last().map_or(0, |row| row.id);
        self.conversation.folded_live = None;
        self.conversation.folded_snapshot.clear();
        self.conversation.reducer.reset();
        self.conversation.outcome = None;
        self.conversation.streaming = true;
        self.conversation.active_stream_id = None;
        self.conversation.visible_error = None;
        self.conversation.live_status = None;
        self.conversation.note_live_dirty();
        self.sync_active_transcript_scroller(false, cx);
        if self.conversation.scroller.is_some() {
            self.jump_to_bottom(cx);
        }

        self.run_generation += 1;
        let token = self.run_generation;
        let stop_requested = Arc::new(AtomicBool::new(false));
        let stream_id_slot = Arc::new(Mutex::new(None));
        let app = self.app();
        let services = self.host.services();
        let keep_alive = self.host.tab_id().map(|tab| {
            services.acquire_keep_alive(
                tab,
                KeepAliveKind::BackgroundWork,
                CHAT_STREAM_KEEP_ALIVE_TTL,
                cx,
            )
        });
        let worker_stop = stop_requested.clone();
        let worker_stream_id = stream_id_slot.clone();
        let worker_app = app.clone();
        let (tx, rx) = futures::channel::mpsc::unbounded();
        let title = (!self.tab_title.trim().is_empty()).then(|| self.tab_title.clone());
        #[cfg(any(test, feature = "test-support"))]
        let start_gate = self.start_gate.take();
        let worker = services.tokio(cx).spawn(async move {
            let app = worker_app;
            let stop_requested = worker_stop;
            if create {
                let input = CreateConversationInput {
                    provider_id: params.provider_id.expect("composer provider"),
                    model: params.model.clone(),
                    title,
                    worklist_id: None,
                };
                match app.agent_conversation_create(input) {
                    Ok(created) => {
                        params.conversation_id = created.id;
                        if tx.unbounded_send(StreamNote::ConversationCreated(created)).is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = tx.unbounded_send(StreamNote::Failed(error.message));
                        return;
                    }
                }
            }
            #[cfg(any(test, feature = "test-support"))]
            if let Some(gate) = start_gate {
                let _ = gate.await;
            }
            match app.start_agent_stream_with_channel(params) {
                Ok((id, mut events)) => {
                    *worker_stream_id.lock().unwrap_or_else(|error| error.into_inner()) =
                        Some(id.clone());
                    if stop_requested.load(Ordering::Relaxed) {
                        app.cancel_agent_stream(&id);
                    }
                    let _ = tx.unbounded_send(StreamNote::Started(id.clone()));
                    while let Some(event) = events.recv().await {
                        if stop_requested.load(Ordering::Relaxed)
                            && matches!(&event, AgentStreamWireEvent::Chunk { chunk, .. }
                                if chunk.get("type").and_then(serde_json::Value::as_str) == Some("RUN_STARTED"))
                        {
                            // A stream ID is available before the agent registers its cancel handle.
                            app.cancel_agent_stream(&id);
                        }
                        let _ = tx.unbounded_send(StreamNote::Event(event));
                    }
                }
                Err(error) => {
                    let _ = tx.unbounded_send(StreamNote::Failed(error.message));
                }
            }
        });
        let abort = worker.abort_handle();
        let task_id = self.host.tab_id().map(|tab| {
            let stop = stop_requested.clone();
            let stream_id = stream_id_slot.clone();
            services.register_tab_task(
                tab,
                abort.clone(),
                Some(Box::new(move || request_stop(&app, &stop, &stream_id))),
                keep_alive,
                cx,
            )
        });
        let previous = self.local_runs.insert(
            conversation_id,
            LocalRun {
                token,
                stream_id: None,
                stop_requested,
                stream_id_slot,
                worker: abort,
                keep_alive,
                task_id,
                prompt,
                submitted_draft,
            },
        );
        debug_assert!(previous.is_none());
        self.watch_stream(conversation_id, token, rx, cx);
        cx.notify();
    }

    fn watch_stream(
        &self,
        mut conversation_id: Option<i64>,
        token: u64,
        mut notes: futures::channel::mpsc::UnboundedReceiver<StreamNote>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            while let Some(note) = notes.next().await {
                let _ = this.update(cx, |pane, cx| {
                    pane.on_stream_note(&mut conversation_id, token, note, cx);
                });
            }
            let _ = this.update(cx, |pane, cx| {
                if pane
                    .local_runs
                    .get(&conversation_id)
                    .is_some_and(|run| run.token == token)
                {
                    let error = pane.t(cx, "agent.error.code.other");
                    pane.on_stream_note(&mut conversation_id, token, StreamNote::Failed(error), cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn release_local_run(&mut self, conversation_id: Option<i64>, cx: &mut App) {
        if let Some(run) = self.local_runs.remove(&conversation_id) {
            run.release(&self.host, cx);
        }
    }

    pub(super) fn cancel_local_runs(&mut self, cx: &mut App) {
        for (_, run) in self.local_runs.drain() {
            request_stop(&self.app, &run.stop_requested, &run.stream_id_slot);
            run.worker.abort();
            run.release(&self.host, cx);
        }
    }

    pub(super) fn finish_stream(
        &mut self,
        conversation_id: Option<i64>,
        error: Option<rv_core::RpcErrorPayload>,
        cx: &mut Context<Self>,
    ) {
        if self.chat.conversation_id != conversation_id {
            return;
        }
        let locale = self.locale(cx);
        let view = &mut self.conversation;
        view.reducer.apply_end(error.as_ref());
        let outcome = view.reducer.outcome.unwrap_or(RunOutcome::Failed);
        view.outcome = Some(outcome);
        if outcome == RunOutcome::Failed {
            view.visible_error = Some(if let Some(error) = &error {
                let code = error.code.as_str();
                VisibleError {
                    message: friendly_code(locale, code, &error.message),
                    details: error.to_string(),
                    code: code.to_owned(),
                }
            } else {
                reducer_error(&view.reducer, locale)
            });
        }
        if let Some(live @ ChatMessage::Assistant { .. }) = view.reducer.live_message()
            && matches!(&live, ChatMessage::Assistant { parts, usage, .. } if !parts.is_empty() || usage.is_some())
        {
            view.remember_run_metrics(&live);
            view.folded_live = Some(live);
        }
        view.streaming = false;
        if let Some(context) = &mut view.context_override
            && view.active_stream_id.as_deref() == Some(&context.stream_id)
        {
            context.reply_tokens = view.reducer.post_compaction_tokens();
        }
        view.active_stream_id = None;
        view.folded_snapshot = std::mem::take(&mut view.reducer.snapshot_prefix);
        view.reducer.reset();
        view.note_live_dirty();
        view.live_status = Some(
            rv_i18n::t(
                locale,
                match outcome {
                    RunOutcome::Success => "agent.announce.completed",
                    RunOutcome::Cancelled => "agent.status.cancelled",
                    RunOutcome::Failed => "agent.status.failed",
                },
            )
            .to_owned(),
        );
        view.queue_ready = outcome == RunOutcome::Success;
        view.checkpoint_pending = conversation_id.is_some();
        self.running = self.app().agent_status().running_conversation_ids;
        self.sync_active_transcript_scroller(false, cx);
        if let Some(id) = conversation_id {
            self.reload_messages_for(id, false, cx);
        }
        self.reload_conversations(cx);
        if outcome == RunOutcome::Success {
            // Agent tools write through rv-ai's own repository handle, which emits no
            // `LibraryChanged`, so a finished run always reloads.
            self.host.services().reload_library(cx);
        }
        cx.notify();
    }

    pub(super) fn flush_queue(&mut self, cx: &mut Context<Self>) {
        if !self.conversation.queue_ready
            || self.conversation.loading_latest
            || self.conversation.checkpoint_pending
            || self.is_streaming()
            || self.busy_action
            || self.effective_provider().is_none()
            || self.conversation.queued.is_empty()
        {
            return;
        }
        let next = self.conversation.queued.remove(0);
        self.submit_text(next.text, false, cx);
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn stop_run(&mut self, cx: &mut Context<Self>) {
        if !self.is_streaming() {
            return;
        }
        let app = self.app();
        if let Some(run) = self.local_runs.get(&self.chat.conversation_id) {
            request_stop(&app, &run.stop_requested, &run.stream_id_slot);
        } else if let Some(conversation_id) = self.chat.conversation_id {
            app.agent_cancel(&ConversationIdParams { conversation_id });
        }
        cx.notify();
    }

    pub(super) fn can_stop(&self) -> bool {
        self.local_runs
            .get(&self.chat.conversation_id)
            .map_or(!self.busy_action, |run| {
                !run.stop_requested.load(Ordering::Relaxed)
            })
    }

    pub(crate) fn edit_queued(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(index) = self
            .conversation
            .queued
            .iter()
            .position(|item| item.id == id)
        {
            let item = self.conversation.queued.remove(index);
            self.chat.draft = item.text.clone();
            self.pending_composer = Some(item.text);
            self.write_chat(cx);
            cx.notify();
        }
    }

    pub(crate) fn cancel_queued(&mut self, id: u64, cx: &mut Context<Self>) {
        self.conversation.queued.retain(|item| item.id != id);
        cx.notify();
    }

    /// Run one queued follow-up immediately. Stop leaves the queue in place;
    /// this is how the user flushes an item without waiting for the next success.
    pub(crate) fn send_queued_now(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.is_streaming() || self.busy_action {
            return;
        }
        let Some(index) = self
            .conversation
            .queued
            .iter()
            .position(|item| item.id == id)
        else {
            return;
        };
        let item = self.conversation.queued.remove(index);
        if self.conversation.loading_latest || self.conversation.checkpoint_pending {
            self.conversation.queued.insert(0, item);
            self.conversation.queue_ready = true;
            if !self.conversation.loading_latest {
                self.reload_messages(false, cx);
            }
            cx.notify();
            return;
        }
        self.submit_text(item.text, false, cx);
    }

    pub(crate) fn retry_last(&mut self, cx: &mut Context<Self>) {
        if self.is_streaming() || self.busy_action {
            return;
        }
        if self.chat.conversation_id.is_none()
            && let Some(params) = self.retry_creation.clone()
        {
            let submitted_draft = params.prompt.clone().map(|prompt| {
                if self.chat.draft.trim() == prompt {
                    self.chat.draft.clone()
                } else {
                    prompt
                }
            });
            self.launch_run(params, submitted_draft, cx);
            return;
        }
        let prompt = self
            .conversation
            .cached_messages()
            .iter()
            .rev()
            .find_map(|message| match message.as_ref() {
                transcript_cache::CachedMessage::User { content, .. } => Some(content.to_string()),
                _ => None,
            });
        if let Some(prompt) = prompt {
            self.conversation.visible_error = None;
            self.sync_active_transcript_scroller(false, cx);
            self.submit_text(prompt, false, cx);
        }
    }
}

pub(super) fn friendly_code(locale: rv_core::Locale, code: &str, fallback: &str) -> String {
    let key = format!("agent.error.code.{code}");
    let translated = rv_i18n::t(locale, &key);
    if translated == key {
        fallback.to_owned()
    } else {
        translated.to_owned()
    }
}

pub(super) fn reducer_error(reducer: &StreamReducer, locale: rv_core::Locale) -> VisibleError {
    let code = reducer.error_code.as_deref().unwrap_or("other");
    let message = reducer
        .error_message
        .as_deref()
        .unwrap_or_else(|| rv_i18n::t(locale, "agent.error.code.other"));
    VisibleError {
        message: friendly_code(locale, code, message),
        details: format!("{code}: {message}"),
        code: code.to_owned(),
    }
}
