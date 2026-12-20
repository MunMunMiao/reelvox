//! Bootstrap, host event handling, and catalog/conversation/message loading.

use super::*;

impl ChatView {
    pub(super) fn bootstrap(&mut self, cx: &mut Context<Self>) {
        self.pull_tab(cx);
        self.running = self.app.agent_status().running_conversation_ids;
        self.reload_catalog(cx);
        self.reload_conversations(cx);
    }

    pub(super) fn on_host_event(&mut self, event: &HostEvent, cx: &mut Context<Self>) {
        match event {
            HostEvent::AiCatalogChanged => self.reload_catalog(cx),
            HostEvent::AgentStatus {
                running_conversation_ids,
            } => {
                if self.running == *running_conversation_ids {
                    return;
                }
                let finished = self.chat.conversation_id.is_some_and(|id| {
                    self.running.contains(&id) && !running_conversation_ids.contains(&id)
                });
                self.running.clone_from(running_conversation_ids);
                if finished {
                    self.reload_messages(false, cx);
                    self.reload_conversations(cx);
                    if !self.conversation.streaming && self.conversation.outcome.is_none() {
                        self.conversation.queue_ready = true;
                    }
                }
                self.sync_active_transcript_scroller(false, cx);
                cx.notify();
            }
            HostEvent::TabStateChanged { tab_id } if self.tab_id.as_ref() == Some(tab_id) => {
                self.pull_tab(cx);
            }
            HostEvent::SelectionChanged => cx.notify(),
            HostEvent::LocateFinished { track_id } => {
                self.finish_written_track_locate(*track_id, true, cx)
            }
            HostEvent::LocateFailed { track_id } => {
                self.finish_written_track_locate(*track_id, false, cx)
            }
            _ => {}
        }
    }

    pub(super) fn pull_tab(&mut self, cx: &mut Context<Self>) {
        let Some(record) = self
            .tab_id
            .as_deref()
            .and_then(|id| self.host.services().tab(id, cx))
        else {
            return;
        };
        let Some(chat) = ChatTabState::from_record(&record) else {
            return;
        };
        let title = record.title.unwrap_or_default();
        if self.chat == chat && self.tab_title == title {
            return;
        }
        self.tab_title = title;
        let conversation_changed = chat.conversation_id != self.chat.conversation_id;
        if conversation_changed {
            self.switch_conversation_view(chat.conversation_id);
        }
        if chat.draft != self.chat.draft && (!self.composer_focused || !self.draft_dirty) {
            self.pending_composer = Some(chat.draft.clone());
            self.draft_dirty = false;
        }
        self.chat = chat;
        if conversation_changed {
            self.sync_active_transcript_scroller(false, cx);
            self.reload_messages(false, cx);
        }
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn write_chat(&mut self, cx: &mut Context<Self>) {
        self.draft_dirty = false;
        self.draft_save_seq = self.draft_save_seq.wrapping_add(1);
        let Some(tab_id) = self.tab_id.as_deref() else {
            return;
        };
        let title = self
            .chat
            .conversation_id
            .and_then(|_| (!self.tab_title.trim().is_empty()).then(|| self.tab_title.clone()));
        self.host
            .services()
            .set_tab_state_and_title(tab_id, encode_state(&self.chat), title, cx);
    }

    /// Runs synchronous `work` (chat persistence, SQLite) on the Tokio blocking pool.
    pub(super) fn spawn_blocking_io<T: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        spawn_blocking(&self.host, cx, work, then);
    }

    /// Runs an async `future` on the app Tokio runtime.
    pub(super) fn spawn_io<T: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        future: impl std::future::Future<Output = T> + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        spawn_task(&self.host, cx, future, then);
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn reload_catalog(&mut self, cx: &mut Context<Self>) {
        let app = self.app();
        self.catalog_gen = self.catalog_gen.wrapping_add(1);
        let generation = self.catalog_gen;
        self.spawn_blocking_io(
            cx,
            move || {
                (
                    app.providers_list(),
                    app.skills_list(),
                    app.mcp_statuses(),
                    app.mcp_tools(&rv_core::McpToolsParams { id: None }),
                )
            },
            move |pane, (providers, skills, mcp, mcp_tools), cx| {
                if pane.catalog_gen != generation {
                    return;
                }
                if let Ok(providers) = providers {
                    pane.providers = providers;
                }
                if let Ok(skills) = skills {
                    pane.skills = skills;
                }
                if let Ok(mcp) = mcp {
                    pane.mcp = mcp;
                }
                if let Ok(mcp_tools) = mcp_tools {
                    pane.mcp_tools = mcp_tools;
                }
                pane.catalog_loaded = true;
                cx.notify();
            },
        );
    }

    pub(super) fn reload_conversations(&mut self, cx: &mut Context<Self>) {
        let app = self.app();
        self.conversations_epoch = self.conversations_epoch.wrapping_add(1);
        let epoch = self.conversations_epoch;
        self.spawn_blocking_io(
            cx,
            move || app.agent_conversations_list(&ConversationsListParams { worklist_id: None }),
            move |pane, result, cx| {
                if pane.conversations_epoch != epoch {
                    return;
                }
                if let Ok(conversations) = result {
                    pane.conversations = conversations;
                    if let Some(id) = pane.chat.conversation_id
                        && let Some(conversation) =
                            pane.conversations.iter().find(|item| item.id == id)
                    {
                        let resolved =
                            pane.resolve_session_title(conversation.title.as_deref(), cx);
                        if pane.tab_title != resolved {
                            pane.tab_title = resolved.clone();
                            pane.host.set_title(Some(resolved), cx);
                        }
                    }
                }
                cx.notify();
            },
        );
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn reload_messages(&mut self, reset_window: bool, cx: &mut Context<Self>) {
        if let Some(id) = self.chat.conversation_id {
            self.reload_messages_for(id, reset_window, cx);
        }
    }

    pub(super) fn reload_messages_for(
        &mut self,
        conversation_id: i64,
        reset_window: bool,
        cx: &mut Context<Self>,
    ) {
        if self.chat.conversation_id != Some(conversation_id) {
            return;
        }
        let selection = Some((self.chat.provider_id, self.chat.model.clone()));
        let view = &mut self.conversation;
        view.messages_epoch = view.messages_epoch.wrapping_add(1);
        let epoch = view.messages_epoch;
        if reset_window {
            view.invalidate_earlier();
            view.checkpoint_pending = true;
            view.context_override = None;
        }
        view.loading_latest = true;
        let previous_total = view.message_total;
        let previous_tail = view.rows.last().map(|row| row.id);
        let app = self.app();
        let persistence = app.clone();
        self.spawn_blocking_io(
            cx,
            move || {
                let mut page = app.agent_messages_list(&MessagesListParams {
                    conversation_id,
                    limit: Some(PAGE_SIZE),
                    before_id: None,
                })?;
                // A run can persist more than one page of tool calls and results.
                let missing = page.total - previous_total - page.rows.len() as i64;
                if !reset_window
                    && missing > 0
                    && let Some(first) = page.rows.first()
                    && previous_tail.is_some_and(|tail| tail < first.id)
                {
                    let mut gap = app
                        .agent_messages_list(&MessagesListParams {
                            conversation_id,
                            limit: Some(missing),
                            before_id: Some(first.id),
                        })?
                        .rows;
                    gap.append(&mut page.rows);
                    page.rows = gap;
                }
                let key = conversation_id.to_string();
                let transcript = app.agent_stored_messages_blocking(conversation_id).ok();
                // The conversation's stored scope comes back with its messages, so prompts
                // queued while loading run in that scope.
                let conversation = app
                    .agent_conversation(&ConversationIdParams { conversation_id })
                    .ok();
                let scope = conversation
                    .as_ref()
                    .map(|conversation| conversation.worklist_id);
                let strategy = conversation.and_then(|conversation| {
                    context_checkpoint::resolve_strategy_for(&app, conversation, selection)
                });
                let portable = strategy
                    .as_ref()
                    .zip(transcript.as_ref())
                    .ok_or(())
                    .and_then(|((strategy, _), messages)| {
                        context_checkpoint::load_portable(&app, conversation_id, strategy, messages)
                    });
                let meter_key = strategy.map(|(_, key)| key);
                let checkpoint = (!reset_window && portable.is_ok())
                    .then(|| {
                        app.agent_ui_meta(CONTEXT_METER_NAMESPACE, &key)
                            .ok()
                            .flatten()
                    })
                    .flatten()
                    .and_then(|value| serde_json::from_value::<ContextMeterCheckpoint>(value).ok())
                    .filter(|checkpoint| {
                        meter_key.as_ref() == Some(&checkpoint.strategy_key)
                            && transcript
                                .as_ref()
                                .and_then(|messages| messages.get(..checkpoint.source_count))
                                .and_then(context_checkpoint::source_hash)
                                .as_deref()
                                == Some(checkpoint.source_hash.as_str())
                    });
                Ok::<_, rv_core::RpcErrorPayload>((
                    page, transcript, checkpoint, portable, meter_key, scope,
                ))
            },
            move |pane, result, cx| {
                if pane.chat.conversation_id != Some(conversation_id) {
                    return;
                }
                let view = &mut pane.conversation;
                if view.messages_epoch != epoch {
                    return;
                }
                view.loading_latest = false;
                view.checkpoint_pending = false;
                // The context-meter checkpoint to store (`Some(None)` clears it), written below
                // off the GPUI thread.
                let mut meter_write: Option<Option<serde_json::Value>> = None;
                if let Ok((page, transcript, checkpoint, portable, meter_key, scope)) = result {
                    if view.worklist.is_none() {
                        view.worklist = scope;
                    }
                    view.apply_latest_page(page, reset_window);
                    if let Some(messages) = transcript {
                        let hidden_rows = if view.streaming {
                            view.rows.len() - view.run_start()
                        } else {
                            0
                        };
                        let messages = &messages[..messages.len().saturating_sub(hidden_rows)];
                        view.persisted_message_count = Some(messages.len());
                        let portable = portable.as_ref().map(Option::as_ref);
                        view.persisted_context_tokens =
                            checkpoint_context_tokens(messages, checkpoint.as_ref(), portable);
                        if !view.streaming
                            && view.folded_live.is_none()
                            && view.optimistic_user.is_none()
                            && let Some(context) = view.context_override.take()
                        {
                            let tokens =
                                context.completed_tokens(messages, portable.ok().flatten());
                            view.persisted_context_tokens = tokens;
                            if portable.is_ok()
                                && let Some(strategy_key) = meter_key
                                && let Some(source_hash) = context_checkpoint::source_hash(messages)
                            {
                                let checkpoint = serde_json::json!(ContextMeterCheckpoint {
                                    tokens,
                                    source_count: messages.len(),
                                    source_hash,
                                    strategy_key
                                });
                                meter_write = Some(Some(checkpoint));
                            }
                        }
                    }
                    if reset_window {
                        meter_write = Some(None);
                    }
                    pane.flush_queue(cx);
                    pane.sync_active_transcript_scroller(reset_window, cx);
                }
                if let Some(checkpoint) = meter_write {
                    pane.write_context_meter(&persistence, conversation_id, checkpoint, cx);
                }
                cx.notify();
            },
        );
    }

    /// Stores (or with `None`, clears) a conversation's context-meter checkpoint off the GPUI
    /// thread. The checkpoint is a cache: a failed write only costs a recount later.
    fn write_context_meter(
        &self,
        app: &Arc<AppService>,
        conversation_id: i64,
        checkpoint: Option<serde_json::Value>,
        cx: &mut Context<Self>,
    ) {
        let app = Arc::clone(app);
        self.spawn_blocking_io(
            cx,
            move || {
                let key = conversation_id.to_string();
                match &checkpoint {
                    Some(value) => app.set_agent_ui_meta(CONTEXT_METER_NAMESPACE, &key, value),
                    None => app.delete_agent_ui_meta(CONTEXT_METER_NAMESPACE, &key),
                }
            },
            |_, result, _| {
                if let Err(error) = result {
                    tracing::warn!(%error, "failed to store the context meter checkpoint");
                }
            },
        );
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn load_earlier(&mut self, cx: &mut Context<Self>) {
        let view = &mut self.conversation;
        if view.loading_older || !view.has_older {
            return;
        }
        let (Some(conversation_id), Some(before_id)) = (
            self.chat.conversation_id,
            view.rows.first().map(|row| row.id),
        ) else {
            return;
        };
        view.loading_older = true;
        view.earlier_epoch = view.earlier_epoch.wrapping_add(1);
        let epoch = view.earlier_epoch;
        let app = self.app();
        self.spawn_blocking_io(
            cx,
            move || {
                app.agent_messages_list(&MessagesListParams {
                    conversation_id,
                    limit: Some(PAGE_SIZE),
                    before_id: Some(before_id),
                })
            },
            move |pane, result, cx| {
                pane.complete_earlier_page(conversation_id, epoch, result, cx);
            },
        );
        self.sync_active_transcript_scroller(false, cx);
        cx.notify();
    }

    fn complete_earlier_page(
        &mut self,
        conversation_id: i64,
        epoch: u64,
        result: Result<AgentMessagesPage, rv_core::RpcErrorPayload>,
        cx: &mut Context<Self>,
    ) {
        if self.chat.conversation_id != Some(conversation_id) {
            return;
        }
        let view = &mut self.conversation;
        if view.earlier_epoch != epoch || !view.loading_older {
            return;
        }
        view.loading_older = false;
        if let Ok(mut page) = result {
            if let Some(first) = view.rows.first() {
                page.rows.retain(|row| row.id < first.id);
            }
            if page.rows.is_empty() {
                view.has_older = false;
            } else {
                page.rows.append(&mut view.rows);
                view.rows = page.rows;
                view.refresh_persisted_messages();
            }
        }
        self.sync_active_transcript_scroller(false, cx);
        cx.notify();
    }
}
