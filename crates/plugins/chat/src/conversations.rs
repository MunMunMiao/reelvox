//! Conversation history: select, switch, create, rename, delete, and compact.

use super::*;

impl ChatView {
    pub(crate) fn toggle_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.history_open;
        self.dismiss_popovers(window, cx);
        if !was_open {
            self.history_focus.focus(window, cx);
            self.history_open = true;
            self.history_scroll.set_offset(gpui_kit::Point::default());
        }
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn select_conversation(&mut self, id: i64, cx: &mut Context<Self>) {
        self.history_open = false;
        if self.chat.conversation_id == Some(id) || self.busy_action {
            cx.notify();
            return;
        }
        let target = session_run_id(id);
        let invocation = Invocation {
            track_ids: vec![],
            worklist_id: None,
            arg: Some(id.to_string().into()),
        };
        if self
            .host
            .services()
            .has_running_tab(CHAT_PLUGIN, &target, cx)
        {
            self.host
                .services()
                .run_plugin_command(CHAT_PLUGIN, "open-session", invocation, cx);
            cx.notify();
            return;
        }
        if self.host.run_id(cx).as_deref().is_some_and(is_blank_run_id)
            && !self.is_streaming()
            && self.host.rebind_run_id(target, cx)
        {
            if let Some(conversation) = self
                .conversations
                .iter()
                .find(|conversation| conversation.id == id)
                .cloned()
            {
                self.tab_title = self.resolve_session_title(conversation.title.as_deref(), cx);
                self.chat.provider_id = Some(conversation.provider_id);
                self.chat.model = Some(conversation.model);
                self.chat.reasoning_effort = None;
            } else {
                self.tab_title = self.t(cx, "agent.tab.defaultTitle");
            }
            self.set_conversation(Some(id), cx);
            return;
        }
        self.host
            .services()
            .run_plugin_command(CHAT_PLUGIN, "open-session", invocation, cx);
        cx.notify();
    }

    fn set_conversation(&mut self, id: Option<i64>, cx: &mut Context<Self>) {
        self.switch_conversation_view(id);
        self.write_chat(cx);
        self.sync_active_transcript_scroller(false, cx);
        self.reload_messages(false, cx);
        cx.notify();
    }

    /// Resets the single-session transcript view when binding this tab to conversation `id`.
    pub(super) fn switch_conversation_view(&mut self, id: Option<i64>) {
        self.conversation = ConversationView::default();
        self.chat.conversation_id = id;
        self.conversation.worklist = self.active_conversation().map(|item| item.worklist_id);
        self.retry_creation = None;
        self.busy_action = false;
        self.compacting = false;
        self.rename_open = false;
        self.pending_rename = None;
        self.delete_armed = false;
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn new_chat(&mut self, cx: &mut Context<Self>) {
        if self.busy_action {
            return;
        }
        self.close_popovers_without_focus(cx);
        self.host.services().launch_default(CHAT_PLUGIN, cx);
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn begin_rename(&mut self, cx: &mut Context<Self>) {
        if self.chat.conversation_id.is_none() || self.busy_action {
            return;
        }
        let seed = self.display_title(cx);
        self.rename_open = true;
        self.history_open = false;
        self.delete_armed = false;
        self.pending_rename = Some(seed);
        cx.notify();
    }

    pub(crate) fn arm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat.conversation_id.is_none() || self.busy_action {
            return;
        }
        self.history_open = false;
        self.rename_open = false;
        self.delete_armed = true;
        self.delete_cancel_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn has_exportable_messages(&self) -> bool {
        !self.conversation.cached_messages().is_empty()
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn export_markdown_text(&self, cx: &App) -> String {
        let title = if !self.tab_title.trim().is_empty() {
            self.tab_title.clone()
        } else {
            self.active_conversation()
                .and_then(|conversation| conversation.title.as_ref())
                .filter(|title| !title.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| self.t(cx, "agent.tab.defaultTitle"))
        };
        let messages = self.conversation.cached_messages();
        if messages.is_empty() {
            return String::new();
        }
        let mut out = format!("# {title}\n");
        let assistant_role = self.t(cx, "agent.role.assistant");
        for item in messages.iter() {
            match item.as_ref() {
                transcript_cache::CachedMessage::User { content, .. } => {
                    out.push_str("\n## User\n\n");
                    out.push_str(content.as_ref());
                    out.push('\n');
                }
                transcript_cache::CachedMessage::Assistant { plain_text, .. } => {
                    if !plain_text.trim().is_empty() {
                        out.push_str(&format!("\n## {assistant_role}\n\n"));
                        out.push_str(plain_text.as_ref());
                        out.push('\n');
                    }
                }
                transcript_cache::CachedMessage::CompactionDivider { summary, .. } => {
                    if !summary.trim().is_empty() {
                        out.push_str("\n---\n\n");
                        out.push_str(summary.as_ref());
                        out.push('\n');
                    }
                }
            }
        }
        out
    }

    pub(crate) fn export_markdown(&mut self, cx: &mut Context<Self>) {
        if self.busy_action {
            return;
        }
        let markdown = self.export_markdown_text(cx);
        if markdown.trim().is_empty() {
            return;
        }
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(markdown.clone()));
        if self.host.services().native_dialogs_enabled(cx) {
            let raw_title = self.display_title(cx);
            let safe_name: String = raw_title
                .chars()
                .map(|ch| {
                    if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                        '-'
                    } else {
                        ch
                    }
                })
                .collect();
            let filename = format!("{}.md", safe_name.trim());
            self.spawn_io(
                cx,
                async move {
                    let handle = rfd::AsyncFileDialog::new()
                        .set_file_name(filename)
                        .save_file()
                        .await?;
                    tokio::fs::write(handle.path(), markdown.as_bytes())
                        .await
                        .ok()
                },
                |pane, saved, cx| {
                    if saved.is_some() {
                        pane.toast(cx, "agent.menu.exportSuccess", ToastTone::Ok);
                    }
                },
            );
        } else {
            self.toast(cx, "agent.menu.exportSuccess", ToastTone::Ok);
        }
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn clear_display(&mut self, cx: &mut Context<Self>) {
        if self.is_streaming() || self.busy_action {
            return;
        }
        let worklist = self.conversation.worklist;
        self.conversation = ConversationView::default();
        self.conversation.worklist = worklist;
        self.sync_active_transcript_scroller(true, cx);
        cx.notify();
    }

    pub(crate) fn undo_latest_batch(&mut self, cx: &mut Context<Self>) {
        if self.busy_action {
            return;
        }
        let latest = self
            .conversation
            .cached_messages()
            .iter()
            .rev()
            .find_map(|msg| match msg.as_ref() {
                transcript_cache::CachedMessage::Assistant { raw, .. } => tool_calls(raw)
                    .into_iter()
                    .rev()
                    .filter_map(message_parts::result_batch)
                    .map(|b| b.batch_id)
                    .find(|id| !self.undone_batches.contains(id) && !self.undo_busy.contains(id)),
                _ => None,
            })
            .or_else(|| {
                self.host
                    .services()
                    .last_edit_batch_id(cx)
                    .filter(|id| !self.undone_batches.contains(id) && !self.undo_busy.contains(id))
            });
        if let Some(batch_id) = latest {
            self.undo_write(batch_id, cx);
        } else {
            self.toast(cx, "agent.slash.noUndoBatch", ToastTone::Warn);
        }
    }

    pub(crate) fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.rename_open = false;
        self.pending_rename = None;
        self.restore_history_focus = !self.host.services().modal_open(cx);
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn commit_rename(&mut self, cx: &mut Context<Self>) {
        if !self.rename_open || self.busy_action {
            return;
        }
        let Some(conversation_id) = self.chat.conversation_id else {
            return;
        };
        let title = self.rename.read(cx).value().trim().to_owned();
        if title.is_empty() {
            return;
        }
        if title.chars().count() > 200 {
            self.toast(cx, "agent.menu.renameError", ToastTone::Warn);
            return;
        }
        let app = self.app();
        self.busy_action = true;
        #[cfg(any(test, feature = "test-support"))]
        let gate = self.rename_gate.take();
        self.spawn_io(
            cx,
            async move {
                #[cfg(any(test, feature = "test-support"))]
                if let Some(gate) = gate {
                    let _ = gate.await;
                }
                app.agent_conversation_rename(&RenameConversationParams {
                    conversation_id,
                    title: title.clone(),
                })
                .map(|summary| (summary, title))
            },
            move |pane, result, cx| {
                if pane.chat.conversation_id != Some(conversation_id) {
                    return;
                }
                pane.busy_action = false;
                match result {
                    Ok((summary, title)) => {
                        pane.conversations_epoch = pane.conversations_epoch.wrapping_add(1);
                        let resolved = pane.resolve_session_title(
                            summary.title.as_deref().or(Some(title.as_str())),
                            cx,
                        );
                        if pane.tab_title != resolved {
                            pane.tab_title = resolved.clone();
                            pane.host.set_title(Some(resolved), cx);
                        }
                        pane.rename_open = false;
                        pane.restore_history_focus = !pane.host.services().modal_open(cx);
                        if let Some(slot) = pane
                            .conversations
                            .iter_mut()
                            .find(|conversation| conversation.id == summary.id)
                        {
                            *slot = summary;
                        }
                    }
                    Err(error) => pane.push_rpc_error_toast(&error, cx),
                }
                cx.notify();
            },
        );
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn delete_active(&mut self, cx: &mut Context<Self>) {
        if self.busy_action {
            return;
        }
        let Some(conversation_id) = self.chat.conversation_id else {
            return;
        };
        let app = self.app();
        self.busy_action = true;
        self.history_open = false;
        self.delete_armed = false;
        self.restore_history_focus = true;
        self.spawn_blocking_io(
            cx,
            move || app.agent_conversation_delete(&ConversationIdParams { conversation_id }),
            move |pane, result, cx| {
                if pane.chat.conversation_id != Some(conversation_id) {
                    pane.reload_conversations(cx);
                    return;
                }
                pane.busy_action = false;
                match result {
                    Ok(_) => {
                        pane.conversations_epoch = pane.conversations_epoch.wrapping_add(1);
                        pane.conversations.retain(|item| item.id != conversation_id);
                        if let Some(tab_id) = pane.tab_id.clone() {
                            pane.host.services().close_tab(&tab_id, cx);
                            if pane.host.services().tab(&tab_id, cx).is_some() {
                                if !pane.host.rebind_run_id("new", cx) {
                                    let _ = pane.host.rebind_run_id(format!("new:{tab_id}"), cx);
                                }
                                pane.tab_title = String::new();
                                pane.host.set_title(None, cx);
                                pane.set_conversation(None, cx);
                            }
                        } else {
                            pane.tab_title = String::new();
                            pane.set_conversation(None, cx);
                        }
                    }
                    Err(error) => pane.push_rpc_error_toast(&error, cx),
                }
                cx.notify();
            },
        );
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn compact_active(&mut self, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.conversation_id else {
            return;
        };
        if self.is_streaming() || self.busy_action {
            return;
        }
        let app = self.app();
        self.busy_action = true;
        self.compacting = true;
        self.history_open = false;
        self.plus_open = false;
        self.sync_active_transcript_scroller(false, cx);
        self.spawn_io(
            cx,
            async move {
                app.agent_compact(&ConversationIdParams { conversation_id })
                    .await
            },
            move |pane, result, cx| {
                if pane.chat.conversation_id != Some(conversation_id) {
                    return;
                }
                pane.busy_action = false;
                pane.compacting = false;
                pane.sync_active_transcript_scroller(false, cx);
                match result {
                    Ok(AgentCompactResult {
                        compacted: true,
                        messages_before,
                        messages_after,
                        ..
                    }) => {
                        let count = messages_before.saturating_sub(messages_after).to_string();
                        let message =
                            pane.t_args(cx, "agent.compaction.completed", &[("count", &count)]);
                        pane.host.services().push_toast(message, ToastTone::Ok, cx);
                        pane.reload_messages(true, cx);
                    }
                    Ok(_) => pane.toast(cx, "agent.compaction.completedUnknown", ToastTone::Ok),
                    Err(_) => pane.toast(cx, "agent.compaction.failed", ToastTone::Err),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn push_rpc_error_toast(&self, error: &rv_core::RpcErrorPayload, cx: &mut Context<Self>) {
        let message = friendly_code(self.locale(cx), error.code.as_str(), &error.message);
        self.host.services().push_toast(message, ToastTone::Err, cx);
    }
}
